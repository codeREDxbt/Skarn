use skarn_protocol::{
    clamp_region_size, ApprovalId, BootstrapState, BufferSnapshotDto, CommandAckDto,
    CommandResultDto, CoreInstanceId, CustomAuthHeaderModeDto, DecisionCommandReplyDto,
    DecisionDto, DecisionEvalProviderReportDto, DecisionEvalReportDto, DecisionProviderKindDto,
    DecisionProviderStatusDto, DecisionProviderTestResultDto, DecisionTelemetryEntryDto,
    EventEnvelope, FileTreeDto, FrontendCommand, FrontendEvent, GeminiTierModeDto,
    GitCommandReplyDto, LayaHardwareProbeDto, LayaLifecycleStateDto, LayaProfileDto,
    LayaSelfTestReportDto, LayaStatusDto, LayoutConstraintsDto, LayoutDto, ModelsDto,
    ProtocolErrorDto, ProviderHarnessConfigDto, RecentProjectDto, RegionId, RequestEnvelope,
    RequestId, SessionId, SettingsPatchDto, SettingsViewDto, SurfaceId, ToastDto, ToastSeverity,
    WorkflowApprovalNeededDto, WorkflowArtifactDto, WorkflowArtifactEventDto, WorkflowFinishedDto,
    WorkflowPhaseDto, WorkflowPhaseEventDto, WorkflowReportDto, WorkflowReportEventDto,
    WorkflowSpecDto, WorkflowStartedDto, WorkflowStatus, WorkflowStepDto, WorkflowStepEventDto,
    WorkspaceId, PROTOCOL_VERSION,
};
use skarn_settings::LayoutSettings;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};
use url::Url;
use uuid::Uuid;

use crate::agents_preferences::AgentPreferencesState;
use crate::events::RuntimeEvent;
use crate::hot_exit;
use crate::lsp_bridge::LspBridge;
use crate::sessions::{ApiKeySource, EngineConfig, SessionEngine};
use crate::workspace::{Workspace, WorkspaceError};
use skarn_protocol::{ApiKeyStatusDto, ConnectResultDto, ConnectionStatus, ModelDto};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppSurface {
    Editor,
    Agents,
}

impl AppSurface {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Editor => "editor",
            Self::Agents => "agents",
        }
    }

    pub fn from_persisted(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("agents") {
            Self::Agents
        } else {
            Self::Editor
        }
    }
}

/// Shell-provided platform capabilities (native UI dialogs, window focus,
/// system tray, external URL opener, native browser preview).
///
/// `crates/skarn-runtime` remains completely decoupled from Tauri, GPUI, or
/// any UI toolkit by routing shell-specific capabilities through this trait.
pub trait HostPlatformServices: Send + Sync {
    /// Open an already-validated external URL in the OS default browser.
    fn open_external_url(&self, _url: &str) -> Result<(), ProtocolErrorDto> {
        Ok(())
    }

    /// Reveal a file or directory in the OS file manager.
    fn reveal_in_file_explorer(&self, path: &std::path::Path) -> Result<(), ProtocolErrorDto> {
        default_reveal_in_file_explorer(path)
    }

    /// Show or hide the OS system tray icon.
    fn sync_tray_icon(&self, _enabled: bool) -> Result<(), ProtocolErrorDto> {
        Ok(())
    }

    /// Create or focus the main editor surface/window.
    fn ensure_editor_window(&self) -> Result<(), ProtocolErrorDto> {
        Ok(())
    }

    /// Open a native folder picker dialog.
    fn pick_folder(&self) -> Result<Option<PathBuf>, ProtocolErrorDto> {
        Err(ProtocolErrorDto {
            code: "unsupported_platform_service".into(),
            message: "Native folder picker is not registered in this host.".into(),
            retryable: false,
            ..Default::default()
        })
    }

    /// Open a native browser preview window for a local/preview URL.
    fn open_browser_preview(&self, _url: &str) -> Result<(), ProtocolErrorDto> {
        Err(ProtocolErrorDto {
            code: "unsupported_platform_service".into(),
            message: "Native browser preview is not registered in this host.".into(),
            retryable: false,
            ..Default::default()
        })
    }
}

/// Default no-op host platform services for headless or unit-test runtimes.
#[derive(Debug, Default)]
pub struct NoopHostPlatformServices;

impl HostPlatformServices for NoopHostPlatformServices {}

/// The `reveal_failed` wire error for a file-manager launch that did not start.
fn reveal_failed(cause: std::io::Error) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "reveal_failed".into(),
        message: format!("Could not open the file manager: {cause}"),
        retryable: true,
        ..Default::default()
    }
}

/// Select `path` in the platform file manager. Windows uses explorer.exe
/// `/select,`; macOS uses Finder's `open -R`; other Unix opens the parent
/// folder.
pub fn default_reveal_in_file_explorer(path: &std::path::Path) -> Result<(), ProtocolErrorDto> {
    #[cfg(target_os = "windows")]
    {
        let mut command = skarn_core::hidden_std_command("explorer.exe");
        if path.is_dir() {
            command.arg(path);
        } else {
            command.arg(format!("/select,{}", path.display()));
        }
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(reveal_failed)?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(reveal_failed)?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if path.is_dir() {
            path
        } else {
            path.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(path)
        };
        std::process::Command::new("xdg-open")
            .arg(target)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(reveal_failed)?;
    }
    Ok(())
}

/// The stable id for a workspace root: `ws_` + FNV-1a of the canonical path,
/// so a restart re-attaches to the same identity (and the frontend's envelope
/// context keeps matching).
pub fn workspace_id_for(root: &std::path::Path) -> WorkspaceId {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in root.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    WorkspaceId::new(format!("ws_{hash:016x}")).expect("hex id is valid")
}

/// How long a snapshot for a workspace that is not currently open is kept
/// before the background pruner removes it. Recovery data must survive a
/// weekend; a week also bounds the disk a stale root can occupy after the user
/// stops opening it.
const HOT_EXIT_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How long the close path waits for an in-flight background snapshot before
/// it writes the final snapshot itself. Bounded so a slow disk can never hold
/// the window open indefinitely.
const HOT_EXIT_QUIESCE_TIMEOUT: Duration = Duration::from_secs(5);

/// An isolated snapshot store for one hermetic test state, so no test ever
/// writes the real `%APPDATA%\skarn\hot-exit` (or legacy `selora-ide\hot-exit`) directory. // skarn-v1-migration-compat
#[cfg(any(test, feature = "test-support"))]
fn test_hot_exit_dir() -> PathBuf {
    std::env::temp_dir().join(format!("skarn-hot-exit-state-{}", Uuid::new_v4()))
}

/// Cached digest of a file's saved baseline.
///
/// The length and modification time only decide whether the cached digest can
/// be reused; restore compares the actual content digest. A changed file with
/// an unchanged stat can therefore only make a snapshot be discarded, never
/// silently restore over newer disk text.
struct HotExitDigest {
    len: u64,
    modified: Option<std::time::SystemTime>,
    digest: String,
}

/// One unit of background hot-exit work.
enum HotExitJob {
    Snapshot {
        app_data_dir: PathBuf,
        root: PathBuf,
        dirty: Vec<hot_exit::DirtyBuffer>,
    },
    Prune {
        app_data_dir: PathBuf,
    },
}

struct HotExitWriterState {
    /// The latest job only: an older queued snapshot is superseded instead of
    /// building a backlog while the user types.
    pending: Option<HotExitJob>,
    writing: bool,
}

/// Serializes hot-exit I/O onto one background thread.
///
/// `submit` only swaps the latest job into a slot, so the UI thread never
/// waits for a snapshot write. A failed write is dropped: recovery is best
/// effort and must never fail an edit or a close.
struct HotExitWriter {
    state: Mutex<HotExitWriterState>,
    signal: Condvar,
    started: std::sync::OnceLock<()>,
    /// Fingerprint of the last successful snapshot per root, so an unchanged
    /// dirty set is not rewritten on every timer tick.
    written: Mutex<HashMap<PathBuf, u64>>,
}

impl HotExitWriter {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(HotExitWriterState {
                pending: None,
                writing: false,
            }),
            signal: Condvar::new(),
            started: std::sync::OnceLock::new(),
            written: Mutex::new(HashMap::new()),
        })
    }

    /// Queue `job`, replacing any job that has not started yet.
    fn submit(self: &Arc<Self>, job: HotExitJob) {
        self.ensure_started();
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            state.pending = Some(job);
        }
        self.signal.notify_one();
    }

    fn ensure_started(self: &Arc<Self>) {
        self.started.get_or_init(|| {
            let worker = Arc::clone(self);
            let _ = std::thread::Builder::new()
                .name("skarn-hot-exit".into())
                .spawn(move || worker.run());
        });
    }

    fn run(self: Arc<Self>) {
        loop {
            let job = {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                loop {
                    if let Some(job) = state.pending.take() {
                        state.writing = true;
                        break job;
                    }
                    state = self
                        .signal
                        .wait(state)
                        .unwrap_or_else(|poison| poison.into_inner());
                }
            };
            self.perform(job);
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            state.writing = false;
            self.signal.notify_all();
        }
    }

    fn perform(&self, job: HotExitJob) {
        match job {
            HotExitJob::Snapshot {
                app_data_dir,
                root,
                dirty,
            } => {
                let fingerprint = hot_exit_fingerprint(&root, &dirty);
                if !dirty.is_empty()
                    && self
                        .written
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .get(&root)
                        == Some(&fingerprint)
                {
                    return;
                }
                // Errors are intentionally ignored: an unwritable app-data
                // directory must not affect the editor.
                if let Ok(report) = hot_exit::save(&app_data_dir, &root, &dirty) {
                    let mut written = self
                        .written
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    if report.saved > 0 {
                        written.insert(root, fingerprint);
                    } else {
                        written.remove(&root);
                    }
                }
            }
            HotExitJob::Prune { app_data_dir } => {
                let _ =
                    hot_exit::prune_stale(&app_data_dir, HOT_EXIT_MAX_AGE, hot_exit::now_unix_ms());
            }
        }
    }

    /// Drop queued work and wait (bounded) for an in-flight write. The close
    /// and workspace-switch paths then write the final snapshot
    /// synchronously, so an older background write cannot land after it.
    fn quiesce(&self) {
        let deadline = Instant::now() + HOT_EXIT_QUIESCE_TIMEOUT;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.pending = None;
        while state.writing {
            if Instant::now() >= deadline {
                return;
            }
            let (guard, _) = self
                .signal
                .wait_timeout(state, Duration::from_millis(25))
                .unwrap_or_else(|poison| poison.into_inner());
            state = guard;
        }
    }

    /// Wait until the latest queued job (and any write it triggers) finishes.
    #[cfg(test)]
    fn flush(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        while state.pending.is_some() || state.writing {
            if Instant::now() >= deadline {
                return;
            }
            let (guard, _) = self
                .signal
                .wait_timeout(state, Duration::from_millis(25))
                .unwrap_or_else(|poison| poison.into_inner());
            state = guard;
        }
    }
}

/// Stable fingerprint of a dirty set. Buffer versions rise on every text
/// change and the digest covers an external-change rebase, so an identical
/// fingerprint means the snapshot on disk is already current.
fn hot_exit_fingerprint(root: &std::path::Path, dirty: &[hot_exit::DirtyBuffer]) -> u64 {
    fn mix(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    mix(&mut hash, root.to_string_lossy().as_bytes());
    for buffer in dirty {
        mix(&mut hash, buffer.path.as_bytes());
        mix(&mut hash, &buffer.version.to_le_bytes());
        mix(&mut hash, &(buffer.text.len() as u64).to_le_bytes());
        match buffer.disk_digest.as_deref() {
            Some(digest) => {
                mix(&mut hash, &[1]);
                mix(&mut hash, digest.as_bytes());
            }
            None => mix(&mut hash, &[0]),
        }
    }
    hash
}

/// What restoring mismatched snapshots produced: buffers the UI must publish
/// and the warnings (disk changed, file gone, unreadable) it must show.
#[derive(Default)]
struct HotExitRestoreReport {
    restored: Vec<BufferSnapshotDto>,
    warnings: Vec<String>,
}

/// Replace the whole document with `replacement`. Used only to install a
/// hot-exit snapshot into a freshly opened (clean) buffer, so the saved
/// baseline stays the disk text and the buffer reports dirty.
fn hot_exit_replace_all(current: &str, replacement: &str) -> skarn_protocol::TextChange {
    let mut line = 0_u32;
    let mut last_line_start = 0_usize;
    for (index, byte) in current.bytes().enumerate() {
        if byte == b'\n' {
            line = line.saturating_add(1);
            last_line_start = index + 1;
        }
    }
    let last_line = &current[last_line_start..];
    let last_line = last_line.strip_suffix('\r').unwrap_or(last_line);
    let utf16_column = last_line
        .chars()
        .map(|character| character.len_utf16() as u32)
        .sum();
    skarn_protocol::TextChange {
        start: skarn_protocol::TextPosition::default(),
        end: skarn_protocol::TextPosition { line, utf16_column },
        replacement: replacement.to_owned(),
    }
}

/// The history a durable journal can prove: its explicit per-step, report and
/// artifact records, with the terminal run report filling only the fields the
/// older format never wrote.
///
/// Every field stays empty when the journal did not record it: the bootstrap
/// must never fabricate progress the journal did not record.
#[derive(Default)]
struct WorkflowRunHistory {
    phases: Vec<String>,
    steps: Vec<skarn_protocol::WorkflowStepDto>,
    reports: Vec<skarn_protocol::WorkflowReportDto>,
    artifacts: Vec<skarn_protocol::WorkflowArtifactDto>,
    /// Per-phase receipt usage, in phase order. See [`workflow_run_history`].
    phase_usage: Vec<skarn_protocol::WorkflowPhaseUsageDto>,
    tokens: u64,
    cost_usd: f64,
    error: Option<String>,
    /// Non-fabricated explanation when part of the journal could not be read.
    note: Option<String>,
}

/// Rebuild a completed (or interrupted) run's history from its journal.
///
/// Explicit records are the source of truth:
///
/// * `engine_step_started` / `engine_step_finished` Ã¢â‚¬â€ every step, its phase
///   and its final status;
/// * `engine_report_item` Ã¢â‚¬â€ every `report(item, artifactId)` that reached the
///   host, with its run-wide ordinal so `report-N` ids never shift;
/// * `engine_artifact` Ã¢â‚¬â€ every artifact with its full markdown/file content,
///   independent of the terminal report or a `null` step value;
/// * `engine_phase_usage` — one additive per-phase usage delta per billed
///   step; a journal written before those records falls back to the step
///   records grouped by phase.
///
/// A journal written before those records existed still loads: steps come
/// from the step records (with an unknown phase), reports from the successful
/// report steps' inputs, and artifacts from the terminal report. Anything the
/// journal cannot prove is omitted, never invented.
fn workflow_run_history(journal: &skarn_workflow::journal::LoadedJournal) -> WorkflowRunHistory {
    use skarn_workflow::{ArtifactContent, ReportItemRecord, StepFinishRecord, StepStartRecord};

    let mut history = WorkflowRunHistory::default();
    let mut terminal: Option<skarn_workflow::WorkflowReport> = None;
    let mut starts: std::collections::BTreeMap<u64, StepStartRecord> =
        std::collections::BTreeMap::new();
    let mut finishes: std::collections::BTreeMap<u64, StepFinishRecord> =
        std::collections::BTreeMap::new();
    let mut report_records: std::collections::BTreeMap<u64, ReportItemRecord> =
        std::collections::BTreeMap::new();
    let mut artifact_records: Vec<skarn_workflow::ArtifactRecord> = Vec::new();
    let mut seen_artifacts = std::collections::HashSet::new();
    let mut has_report_records = false;
    let mut has_artifact_records = false;
    // Explicit per-phase deltas, summed in first-seen phase order.
    let mut phase_usage: Vec<skarn_protocol::WorkflowPhaseUsageDto> = Vec::new();
    // A step whose delta is explicit must never also be counted from its
    // step record: that would double count a resumed journal.
    let mut explicit_steps: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let mut dropped = false;

    for entry in &journal.entries {
        match entry.kind.as_str() {
            "phase_started" => match entry
                .payload
                .get("phase")
                .and_then(serde_json::Value::as_str)
            {
                Some(name) if !name.trim().is_empty() => {
                    if !history.phases.iter().any(|phase| phase == name) {
                        history.phases.push(name.to_owned());
                    }
                }
                _ => dropped = true,
            },
            "engine_step_started" => {
                match serde_json::from_value::<StepStartRecord>(entry.payload.clone()) {
                    Ok(start) => {
                        starts.insert(start.step.index, start);
                    }
                    Err(_) => dropped = true,
                }
            }
            "engine_step_finished" => {
                match serde_json::from_value::<StepFinishRecord>(entry.payload.clone()) {
                    Ok(finish) => {
                        finishes.insert(finish.step.index, finish);
                    }
                    Err(_) => dropped = true,
                }
            }
            "engine_report_item" => {
                has_report_records = true;
                match serde_json::from_value::<ReportItemRecord>(entry.payload.clone()) {
                    // First record per ordinal wins: a resumed run may append
                    // again, and the original live id must not move.
                    Ok(record) => {
                        report_records.entry(record.index).or_insert(record);
                    }
                    Err(_) => dropped = true,
                }
            }
            "engine_artifact" => {
                has_artifact_records = true;
                match serde_json::from_value::<skarn_workflow::ArtifactRecord>(
                    entry.payload.clone(),
                ) {
                    Ok(record) => {
                        if seen_artifacts.insert(record.artifact.id.clone()) {
                            artifact_records.push(record);
                        }
                    }
                    Err(_) => dropped = true,
                }
            }
            "engine_phase_usage" => {
                match serde_json::from_value::<skarn_workflow::PhaseUsageRecord>(
                    entry.payload.clone(),
                ) {
                    Ok(record) if !record.phase.trim().is_empty() => {
                        explicit_steps.insert(record.step_id);
                        add_phase_usage(
                            &mut phase_usage,
                            &record.phase,
                            record.tokens,
                            record.cost_usd,
                        );
                    }
                    _ => dropped = true,
                }
            }
            "engine_run_finished" => {
                match serde_json::from_value::<skarn_workflow::WorkflowReport>(
                    entry.payload.clone(),
                ) {
                    Ok(report) => terminal = Some(report),
                    Err(_) => dropped = true,
                }
            }
            _ => {}
        }
    }

    // Steps in engine order. A terminal report covers a journal that predates
    // the explicit step records; its phase stays unknown (empty).
    if starts.is_empty() {
        if let Some(report) = &terminal {
            history.steps = report
                .steps
                .iter()
                .map(|step| workflow_step_dto(step.clone(), String::new()))
                .collect();
        }
    } else {
        let mut spent_usd = 0.0;
        let mut tokens = 0u64;
        for (index, start) in &starts {
            let finish = finishes.get(index);
            if let Some(finish) = finish {
                spent_usd += finish.cost_usd;
                tokens = tokens.saturating_add(finish.tokens);
            }
            let step = finish.map_or(&start.step, |finish| &finish.step);
            // Finish phase wins for a `phase()` step: it is the marker that
            // just opened. Every other step keeps the phase it started in.
            let phase = finish
                .and_then(|finish| finish.phase.clone())
                .or_else(|| start.phase.clone())
                .unwrap_or_default();
            if step.kind == skarn_workflow::StepKind::Phase
                && !phase.trim().is_empty()
                && !history.phases.iter().any(|known| known == &phase)
            {
                history.phases.push(phase.clone());
            }
            // Fallback for a step record with no explicit delta (a journal written
            // before `engine_phase_usage`, or a mixed older prefix): group the
            // step's own receipt delta by its phase. An explicit delta for the
            // same step wins, so no attempt is counted twice.
            if !explicit_steps.contains(index) {
                if let Some(finish) = finish {
                    if (finish.tokens > 0 || finish.cost_usd > 0.0) && !phase.trim().is_empty() {
                        add_phase_usage(&mut phase_usage, &phase, finish.tokens, finish.cost_usd);
                    }
                }
            }
            let (status, error) = match finish {
                Some(finish) => (
                    workflow_step_status(finish.step.status),
                    finish.step.error.clone(),
                ),
                None => (WorkflowStatus::Running, None),
            };
            history.steps.push(skarn_protocol::WorkflowStepDto {
                id: format!("step-{}", index),
                phase,
                label: if step.detail.is_empty() {
                    workflow_step_label(step.kind).to_owned()
                } else {
                    step.detail.clone()
                },
                status,
                agent: step.agent.clone(),
                detail: error,
            });
        }
        history.cost_usd = spent_usd;
        history.tokens = tokens;
    }

    // Phase summary: phase order first, with explicit zeros for a phase that
    // had no billed step, then any phase that only the usage records named.
    // No usage evidence means no rows at all — the panel then renders no
    // per-phase numbers instead of a fabricated $0 for real spend.
    if !phase_usage.is_empty() {
        let mut ordered = Vec::with_capacity(history.phases.len() + phase_usage.len());
        for name in &history.phases {
            ordered.push(
                phase_usage
                    .iter()
                    .find(|usage| &usage.phase == name)
                    .cloned()
                    .unwrap_or_else(|| skarn_protocol::WorkflowPhaseUsageDto {
                        phase: name.clone(),
                        tokens: 0,
                        cost_usd: 0.0,
                    }),
            );
        }
        for usage in phase_usage {
            if !ordered.iter().any(|known| known.phase == usage.phase) {
                ordered.push(usage);
            }
        }
        history.phase_usage = ordered;
    }

    // Reports: the explicit ordinal is the live `report-N` id.
    if has_report_records {
        for (ordinal, record) in &report_records {
            history.reports.push(skarn_protocol::WorkflowReportDto {
                id: format!("report-{ordinal}"),
                item: workflow_report_item_text(&record.item),
                artifact_id: record.artifact_id.clone(),
                phase: record.phase.clone(),
            });
        }
    } else if let Some(report) = &terminal {
        // Pre-explicit journal: only a report step recorded as Ok can prove the
        // item reached the host. A failed report step is omitted.
        let mut ordinal = 0u64;
        for step in &report.steps {
            if step.kind != skarn_workflow::StepKind::Report
                || step.status != skarn_workflow::StepStatus::Ok
            {
                continue;
            }
            ordinal += 1;
            let Some(items) = starts
                .get(&step.index)
                .and_then(|start| start.inputs.as_array())
            else {
                dropped = true;
                continue;
            };
            let Some(item) = items.first() else {
                dropped = true;
                continue;
            };
            history.reports.push(skarn_protocol::WorkflowReportDto {
                id: format!("report-{ordinal}"),
                item: workflow_report_item_text(item),
                artifact_id: items
                    .get(1)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                phase: starts
                    .get(&step.index)
                    .and_then(|start| start.phase.clone()),
            });
        }
    }

    // Artifacts: explicit records carry content and title even when the step
    // value was null or the terminal report is missing.
    if has_artifact_records {
        for record in &artifact_records {
            let (kind, body) = match &record.artifact.content {
                ArtifactContent::Markdown(body) => ("markdown".to_owned(), body.clone()),
                ArtifactContent::File(path) => ("file".to_owned(), path.clone()),
            };
            history.artifacts.push(skarn_protocol::WorkflowArtifactDto {
                id: record.artifact.id.clone(),
                title: record.artifact.title.clone().unwrap_or_default(),
                kind,
                body,
                phase: record.phase.clone(),
            });
        }
    } else if let Some(report) = &terminal {
        history.artifacts = report
            .artifacts
            .iter()
            .map(|artifact| {
                let (kind, body) = match &artifact.content {
                    ArtifactContent::Markdown(body) => ("markdown".to_owned(), body.clone()),
                    ArtifactContent::File(path) => ("file".to_owned(), path.clone()),
                };
                skarn_protocol::WorkflowArtifactDto {
                    id: artifact.id.clone(),
                    title: artifact.title.clone().unwrap_or_default(),
                    kind,
                    body,
                    phase: None,
                }
            })
            .collect();
    }

    if let Some(report) = terminal {
        history.cost_usd = history.cost_usd.max(report.cost_usd);
        history.tokens = history.tokens.max(report.tokens);
        history.error = report.error;
    }
    if history.error.is_none() {
        history.error = finishes
            .values()
            .rev()
            .find(|finish| finish.step.status == skarn_workflow::StepStatus::Failed)
            .and_then(|finish| finish.step.error.clone());
    }
    if dropped || journal.is_damaged() {
        history.note = Some(
            "Some journal records could not be reconstructed; missing items are omitted.".into(),
        );
    }
    history
}

/// Add one usage delta to a per-phase accumulator (first-seen phase order).
///
/// A blank phase is unphased usage and never becomes a row: the run total
/// still owns it, and the phase summary must not attribute it to a made-up
/// phase. Saturating token addition mirrors [`skarn_workflow::Budget`].
fn add_phase_usage(
    usage: &mut Vec<skarn_protocol::WorkflowPhaseUsageDto>,
    phase: &str,
    tokens: u64,
    cost_usd: f64,
) {
    if phase.trim().is_empty() || !cost_usd.is_finite() || cost_usd < 0.0 {
        return;
    }
    if let Some(existing) = usage.iter_mut().find(|entry| entry.phase == phase) {
        existing.tokens = existing.tokens.saturating_add(tokens);
        existing.cost_usd += cost_usd;
        return;
    }
    usage.push(skarn_protocol::WorkflowPhaseUsageDto {
        phase: phase.to_owned(),
        tokens,
        cost_usd,
    });
}

/// Read a journal's terminal status, preferring the raw
/// `engine_run_finished` record over the typed resume plan.
///
/// The raw record is authoritative when the engine's report payload cannot be
/// fully parsed (for example, only `{"status":"budget_exceeded"}` survived):
/// the shell must still know a cap fired before it offers or accepts a resume.
fn workflow_terminal_status(
    journal: &skarn_workflow::journal::LoadedJournal,
) -> Option<skarn_workflow::journal::RunStatus> {
    journal
        .entries
        .iter()
        .rev()
        .find_map(|entry| {
            if entry.kind != "engine_run_finished" {
                return None;
            }
            match entry
                .payload
                .get("status")
                .and_then(serde_json::Value::as_str)
            {
                Some(status) if status.eq_ignore_ascii_case("completed") => {
                    Some(skarn_workflow::journal::RunStatus::Completed)
                }
                Some(status) if status.eq_ignore_ascii_case("failed") => {
                    Some(skarn_workflow::journal::RunStatus::Failed)
                }
                Some(status) if status.eq_ignore_ascii_case("stopped") => {
                    Some(skarn_workflow::journal::RunStatus::Stopped)
                }
                Some(status)
                    if status.eq_ignore_ascii_case("budget_exceeded")
                        || status.eq_ignore_ascii_case("BudgetExceeded") =>
                {
                    Some(skarn_workflow::journal::RunStatus::BudgetExceeded)
                }
                _ => None,
            }
        })
        .or_else(|| journal.resume_plan().run_status())
}

/// Discover durable runs for the bootstrap. Corrupt or foreign directories are
/// omitted: the panel must never offer to resume something the engine cannot
/// prove it owns.
fn persisted_workflow_runs(root: &std::path::Path) -> Vec<skarn_protocol::WorkflowPersistedRunDto> {
    let mut seen_ids = std::collections::HashSet::new();
    let mut run_ids = Vec::new();
    for rel in [
        skarn_workflow::journal::JOURNAL_DIR,
        skarn_workflow::journal::LEGACY_JOURNAL_DIR,
    ] {
        let dir = root.join(rel);
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !kind.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if seen_ids.insert(name.clone()) {
                run_ids.push(name);
            }
        }
    }
    let mut runs = Vec::new();
    for name in run_ids {
        let id = skarn_workflow::RunId::from(name);
        let Ok(spec) = skarn_workflow::load_workflow_spec(root, &id) else {
            continue;
        };
        let Ok(journal) = skarn_workflow::journal::Journal::load(root, id.clone()) else {
            continue;
        };
        let status = workflow_terminal_status(&journal);
        let ambiguous_command = workflow_has_ambiguous_command(&journal);
        let budget_tripped = status == Some(skarn_workflow::journal::RunStatus::BudgetExceeded);
        let completed = status == Some(skarn_workflow::journal::RunStatus::Completed);
        let (partial_effects, ledger_block) = if completed || budget_tripped {
            (false, None)
        } else {
            match skarn_workflow::partial_effects(root, &id) {
                Ok(partial) if !partial.is_empty() => (
                    true,
                    Some(
                        "Earlier tool effects may already exist for this run. Resume needs an explicit acknowledgement."
                            .to_owned(),
                    ),
                ),
                Ok(_) => (false, None),
                Err(skarn_workflow::WorkflowError::ToolEffectLedger { message }) => (
                    false,
                    Some(format!(
                        "The tool-effect ledger is damaged and cannot be verified: {message}"
                    )),
                ),
                Err(error) => (
                    false,
                    Some(format!(
                        "Partial tool effects cannot be ruled out: {error}"
                    )),
                ),
            }
        };
        let history = workflow_run_history(&journal);
        let (status, detail) = match status {
            Some(skarn_workflow::journal::RunStatus::Completed) => {
                (WorkflowStatus::Completed, None)
            }
            Some(skarn_workflow::journal::RunStatus::Failed) => (
                WorkflowStatus::Failed,
                history
                    .error
                    .clone()
                    .or_else(|| Some("Interrupted after a failed step.".into())),
            ),
            Some(skarn_workflow::journal::RunStatus::Stopped) => (
                WorkflowStatus::Stopped,
                history
                    .error
                    .clone()
                    .or_else(|| Some("Stopped before completion.".into())),
            ),
            Some(skarn_workflow::journal::RunStatus::BudgetExceeded) => (
                WorkflowStatus::Failed,
                history.error.clone().or_else(|| {
                    Some(
                        "Stopped at its cost cap; continuing needs a new confirmed run and budget."
                            .into(),
                    )
                }),
            ),
            None => (
                WorkflowStatus::Pending,
                Some("Interrupted before completion.".into()),
            ),
        };
        runs.push(skarn_protocol::WorkflowPersistedRunDto {
            run_id: id.to_string(),
            name: spec.name,
            status,
            // A completed run is history, never a replay target. A budget trip
            // needs a new consent budget; an interrupted command may already
            // have side effects. Never offer any of them as a silent replay.
            resumable: !completed
                && !ambiguous_command
                && !budget_tripped
                && !journal.is_damaged()
                && !partial_effects
                && ledger_block.is_none(),
            partial_effects,
            detail: if ambiguous_command {
                Some("An interrupted command has ambiguous side effects and cannot resume.".into())
            } else if journal.is_damaged() {
                Some("The run journal is damaged and cannot resume safely.".into())
            } else if let Some(block) = ledger_block {
                Some(block)
            } else {
                detail.or_else(|| history.note.clone())
            },
            phases: history.phases,
            steps: history.steps,
            reports: history.reports,
            artifacts: history.artifacts,
            phase_usage: history.phase_usage,
            tokens: history.tokens,
            cost_usd: history.cost_usd,
        });
    }
    runs.sort_by(|a, b| b.run_id.cmp(&a.run_id));
    runs
}

/// Mirror the engine's fail-closed rule for an interrupted `world.run`: its
/// effects may already exist, so it must not be advertised as replayable.
fn workflow_has_ambiguous_command(journal: &skarn_workflow::journal::LoadedJournal) -> bool {
    let mut started = std::collections::BTreeMap::new();
    let mut finished = std::collections::BTreeMap::new();
    for entry in &journal.entries {
        match entry.kind.as_str() {
            "engine_step_started" => {
                let index = entry
                    .payload
                    .get("step")
                    .and_then(|step| step.get("index"))
                    .and_then(serde_json::Value::as_u64);
                let kind = entry
                    .payload
                    .get("step")
                    .and_then(|step| step.get("kind"))
                    .and_then(serde_json::Value::as_str);
                if let Some(index) = index {
                    started.insert(index, kind == Some("world_run"));
                }
            }
            "engine_step_finished" => {
                let index = entry
                    .payload
                    .get("step")
                    .and_then(|step| step.get("index"))
                    .and_then(serde_json::Value::as_u64);
                let status = entry
                    .payload
                    .get("step")
                    .and_then(|step| step.get("status"))
                    .and_then(serde_json::Value::as_str);
                if let Some(index) = index {
                    finished.insert(index, status == Some("ok"));
                }
            }
            _ => {}
        }
    }
    started
        .iter()
        .any(|(index, is_command)| *is_command && finished.get(index) != Some(&true))
}

fn laya_profile_from_dto(dto: LayaProfileDto) -> skarn_decision::LayaInstallProfile {
    match dto {
        LayaProfileDto::Recommended => skarn_decision::LayaInstallProfile::Recommended,
        LayaProfileDto::CpuOnly => skarn_decision::LayaInstallProfile::CpuOnly,
        LayaProfileDto::GpuAccelerated => skarn_decision::LayaInstallProfile::GpuAccelerated,
        LayaProfileDto::CustomModel => skarn_decision::LayaInstallProfile::CustomModel,
        LayaProfileDto::NotNow => skarn_decision::LayaInstallProfile::NotNow,
    }
}

fn laya_profile_to_dto(profile: skarn_decision::LayaInstallProfile) -> LayaProfileDto {
    match profile {
        skarn_decision::LayaInstallProfile::Recommended => LayaProfileDto::Recommended,
        skarn_decision::LayaInstallProfile::CpuOnly => LayaProfileDto::CpuOnly,
        skarn_decision::LayaInstallProfile::GpuAccelerated => LayaProfileDto::GpuAccelerated,
        skarn_decision::LayaInstallProfile::CustomModel => LayaProfileDto::CustomModel,
        skarn_decision::LayaInstallProfile::NotNow => LayaProfileDto::NotNow,
    }
}

fn laya_probe_to_dto(probe: &skarn_decision::LayaHardwareProbe) -> LayaHardwareProbeDto {
    LayaHardwareProbeDto {
        os: probe.os.clone(),
        arch: probe.arch.clone(),
        logical_cpu_cores: probe.logical_cpu_cores,
        total_ram_bytes: probe.total_ram_bytes,
        available_ram_bytes: probe.available_ram_bytes,
        gpu_present: probe.gpu_present,
        gpu_name: probe.gpu_name.clone(),
        free_disk_bytes: probe.free_disk_bytes,
        laya_dir: probe.laya_dir.clone(),
        recommended_profile: laya_profile_to_dto(probe.recommended_profile),
    }
}

fn laya_lifecycle_to_dto(state: &skarn_decision::LayaLifecycleState) -> LayaLifecycleStateDto {
    match state {
        skarn_decision::LayaLifecycleState::NotInstalled => LayaLifecycleStateDto::NotInstalled,
        skarn_decision::LayaLifecycleState::Installing {
            progress_pct,
            stage,
        } => LayaLifecycleStateDto::Installing {
            progress_pct: *progress_pct,
            stage: stage.clone(),
        },
        skarn_decision::LayaLifecycleState::Ready {
            version,
            profile,
            digest,
        } => LayaLifecycleStateDto::Ready {
            version: version.clone(),
            profile: laya_profile_to_dto(*profile),
            digest: digest.clone(),
        },
        skarn_decision::LayaLifecycleState::Failed { reason } => LayaLifecycleStateDto::Failed {
            reason: skarn_decision::scrub_secrets(reason),
        },
    }
}

fn laya_status_dto(
    manager: &skarn_decision::LayaLifecycleManager,
    selected_profile: skarn_decision::LayaInstallProfile,
    last_self_test: Option<LayaSelfTestReportDto>,
    include_hardware: bool,
) -> LayaStatusDto {
    let meta = manager.active_metadata();
    let lifecycle = laya_lifecycle_to_dto(&manager.state());
    let hardware = if include_hardware {
        Some(laya_probe_to_dto(
            &skarn_decision::LayaHardwareProbe::probe_in(manager.root()),
        ))
    } else {
        None
    };
    LayaStatusDto {
        lifecycle,
        selected_profile: laya_profile_to_dto(selected_profile),
        active_version: meta.as_ref().map(|m| m.active_version.clone()),
        previous_version: meta.and_then(|m| m.previous_version),
        hardware,
        last_self_test,
    }
}

fn build_decision_provider_status_dto(
    ds: &skarn_settings::DecisionProviderSettings,
    sessions: &SessionEngine,
    trust: &crate::workspace::LiveTrustState,
    laya_manager: &skarn_decision::LayaLifecycleManager,
    last_self_test: Option<LayaSelfTestReportDto>,
    include_hardware: bool,
) -> DecisionProviderStatusDto {
    let ws_order = sessions.workspace_provider_order();
    let effective_order = ws_order
        .clone()
        .unwrap_or_else(|| ds.provider_order.clone());
    let keys = sessions.decision_keys();
    DecisionProviderStatusDto {
        laya: laya_status_dto(
            laya_manager,
            ds.laya_profile,
            last_self_test,
            include_hardware,
        ),
        laya_enabled: ds.laya_enabled,
        jev_enabled: ds.jev_enabled,
        jev_model: ds.jev_model.clone(),
        jev_base_url: ds.jev_base_url.clone(),
        jev_key_configured: keys.has_key(DecisionProviderKindDto::Jev),
        gemini_enabled: ds.gemini_enabled,
        gemini_model: ds.gemini_model.clone(),
        gemini_base_url: ds.gemini_base_url.clone(),
        gemini_tier_mode: match ds.gemini_tier_mode {
            skarn_settings::GeminiTierMode::Free => GeminiTierModeDto::Free,
            skarn_settings::GeminiTierMode::Paid => GeminiTierModeDto::Paid,
        },
        gemini_free_tier_acknowledged: ds.gemini_free_tier_acknowledged,
        gemini_key_configured: keys.has_key(DecisionProviderKindDto::Gemini),
        custom_enabled: ds.custom_enabled,
        custom_endpoint_url: ds.custom_endpoint_url.clone(),
        custom_model_id: ds.custom_model_id.clone(),
        custom_auth_header_mode: match ds.custom_auth_header_mode {
            skarn_settings::CustomAuthHeaderMode::Bearer => CustomAuthHeaderModeDto::Bearer,
            skarn_settings::CustomAuthHeaderMode::XApiKey => CustomAuthHeaderModeDto::XApiKey,
        },
        custom_decision_key_configured: keys.has_key(DecisionProviderKindDto::Custom),
        provider_order: ds.provider_order.clone(),
        workspace_provider_order: ws_order,
        effective_provider_order: effective_order,
        effective_local_only: trust.effective_local_only(),
    }
}

fn validate_decision_endpoint_url(raw: &str, label: &str) -> Result<String, ProtocolErrorDto> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = Url::parse(trimmed).map_err(|err| ProtocolErrorDto {
        code: "invalid_decision_provider_url".into(),
        message: format!("{label} endpoint URL `{trimmed}` is invalid: {err}"),
        retryable: false,
        ..Default::default()
    })?;
    let host = parsed.host_str().unwrap_or_default();
    let is_loopback = matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]");
    match parsed.scheme() {
        "https" => Ok(trimmed.to_owned()),
        "http" if is_loopback => Ok(trimmed.to_owned()),
        _ => Err(ProtocolErrorDto {
            code: "invalid_decision_provider_url".into(),
            message: format!(
                "{label} endpoint URL `{trimmed}` must use https:// (http:// is allowed only for loopback addresses)."
            ),
            retryable: false,
            ..Default::default()
        }),
    }
}

fn normalize_provider_order(ids: &[String]) -> Result<Vec<String>, ProtocolErrorDto> {
    let mut out: Vec<String> = Vec::with_capacity(ids.len());
    for raw in ids {
        let id = raw.trim().to_ascii_lowercase();
        if !matches!(id.as_str(), "laya" | "jev" | "gemini" | "custom") {
            return Err(ProtocolErrorDto {
                code: "invalid_decision_provider_order".into(),
                message: format!(
                    "Unknown decision provider `{id}`. Allowed: laya, jev, gemini, custom."
                ),
                retryable: false,
                ..Default::default()
            });
        }
        if !out.contains(&id) {
            out.push(id);
        }
    }
    if out.is_empty() {
        return Err(ProtocolErrorDto {
            code: "invalid_decision_provider_order".into(),
            message: "Decision provider order cannot be empty.".into(),
            retryable: false,
            ..Default::default()
        });
    }
    Ok(out)
}

fn run_blocking_async<F, T>(fut: F) -> T
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build current-thread tokio runtime for blocking decision command");
        rt.block_on(fut)
    })
    .join()
    .expect("decision async command thread panicked")
}

/// The wire view of the settings the web shell consumes. Kept in one place so
/// the startup bootstrap and a persisted `SettingsUpdate` cannot drift.
fn settings_view_with_decisions(
    settings: &skarn_settings::Settings,
    trust: &crate::workspace::LiveTrustState,
    sessions: Option<&SessionEngine>,
    laya_manager: Option<&skarn_decision::LayaLifecycleManager>,
    last_self_test: Option<LayaSelfTestReportDto>,
    app_data_dir: Option<&Path>,
) -> SettingsViewDto {
    let is_legacy_theme = settings.ui.theme == "selora-dark"; // skarn-v1-migration-compat
    let theme = if is_legacy_theme {
        "skarn-dark".to_owned()
    } else {
        settings.ui.theme.clone()
    };
    let (
        jev_key_configured,
        gemini_key_configured,
        custom_decision_key_configured,
        decision_providers,
    ) = match (sessions, laya_manager) {
        (Some(s), Some(laya)) => {
            let status = build_decision_provider_status_dto(
                &settings.decision_providers,
                s,
                trust,
                laya,
                last_self_test,
                false,
            );
            (
                status.jev_key_configured,
                status.gemini_key_configured,
                status.custom_decision_key_configured,
                Some(status),
            )
        }
        _ => (false, false, false, None),
    };
    SettingsViewDto {
        reduced_motion: settings.ui.reduce_motion,
        theme,
        // Â§5.1: the rebindable set, populated from settings.keybinds so a
        // user's egui-side rebind carries into the web shell.
        keybind_command_palette: settings.keybinds.command_palette.clone(),
        keybind_toggle_chat: settings.keybinds.toggle_chat.clone(),
        keybind_fuzzy_find: settings.keybinds.fuzzy_find.clone(),
        keybind_save: settings.keybinds.save.clone(),
        editor_font_size: settings.editor.font_size,
        editor_tab_size: settings.editor.tab_size,
        editor_word_wrap: settings.editor.word_wrap,
        check_for_updates: settings.ui.check_for_updates,
        disabled_providers: known_disabled_providers(&settings.skarn.disabled_providers),
        workspace_trusted: trust.is_trusted(),
        local_only: trust.global_local_only(),
        workspace_local_only: trust.workspace_local_only(),
        effective_local_only: trust.effective_local_only(),
        jev_key_configured,
        gemini_key_configured,
        custom_decision_key_configured,
        decision_providers,
        provider_models: provider_models_to_dto(&settings.skarn.provider_models),
        plane_binaries: plane_binaries_to_dto(&settings.plane_binaries),
        plane_install_root: settings.plane_install_root.clone(),
        default_plane_install_root: app_data_dir
            .map(|d| skarn_fs::display_path(&crate::plane_installer::default_tools_dir(d))),
        last_execution_plane: settings.last_execution_plane.clone(),
        startup_mode: settings.startup_mode,
    }
}

fn set_plane_binary_override(
    overrides: &mut skarn_settings::PlaneBinaryOverrides,
    plane_id: &skarn_protocol::PlaneId,
    resolved_path: String,
) {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => overrides.antigravity = Some(resolved_path),
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => overrides.claude_agent = Some(resolved_path),
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => overrides.codex = Some(resolved_path),
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => overrides.gemini_cli = Some(resolved_path),
        _ => {}
    }
    overrides.sanitize();
}

fn clear_plane_binary_override(
    overrides: &mut skarn_settings::PlaneBinaryOverrides,
    plane_id: &skarn_protocol::PlaneId,
) {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => overrides.antigravity = None,
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => overrides.claude_agent = None,
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => overrides.codex = None,
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => overrides.gemini_cli = None,
        _ => {}
    }
    overrides.sanitize();
}

fn plane_binaries_to_dto(
    src: &skarn_settings::PlaneBinaryOverrides,
) -> skarn_protocol::PlaneBinaryOverridesDto {
    skarn_protocol::PlaneBinaryOverridesDto {
        antigravity: src.antigravity.clone(),
        claude_agent: src.claude_agent.clone(),
        codex: src.codex.clone(),
        gemini_cli: src.gemini_cli.clone(),
    }
}

fn plane_binaries_from_dto(
    dto: &skarn_protocol::PlaneBinaryOverridesDto,
) -> skarn_settings::PlaneBinaryOverrides {
    let mut out = skarn_settings::PlaneBinaryOverrides {
        antigravity: dto.antigravity.clone(),
        claude_agent: dto.claude_agent.clone(),
        codex: dto.codex.clone(),
        gemini_cli: dto.gemini_cli.clone(),
    };
    out.sanitize();
    out
}

fn provider_models_to_dto(
    map: &BTreeMap<String, skarn_settings::ProviderHarnessConfig>,
) -> BTreeMap<String, ProviderHarnessConfigDto> {
    map.iter()
        .map(|(k, v)| {
            (
                k.clone(),
                ProviderHarnessConfigDto {
                    enabled_models: v.enabled_models.clone(),
                    custom_models: v.custom_models.clone(),
                },
            )
        })
        .collect()
}

fn normalize_provider_harness_id(raw: &str) -> Result<String, ProtocolErrorDto> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > skarn_protocol::MAX_ID_LENGTH
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ProtocolErrorDto {
            code: "invalid_provider_id".into(),
            message: "Provider id must be a non-empty identifier without whitespace or control characters.".into(),
            retryable: false,
            ..Default::default()
        });
    }
    Ok(trimmed)
}

fn validate_harness_model_id(raw: &str) -> Result<String, ProtocolErrorDto> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_control) {
        return Err(ProtocolErrorDto {
            code: "invalid_model".into(),
            message:
                "Model id must be non-empty, <= 512 characters, and contain no control characters."
                    .into(),
            retryable: false,
            ..Default::default()
        });
    }
    Ok(trimmed.to_owned())
}

fn is_loopback_base_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    matches!(
        parsed.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
    )
}

fn is_ollama_base_url(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.contains("11434") || lower.contains("ollama")
}

fn permission_mode_to_dto(mode: skarn_decision::PermissionMode) -> skarn_protocol::AgentModeDto {
    match mode {
        skarn_decision::PermissionMode::ReadOnly => skarn_protocol::AgentModeDto::ReadOnly,
        skarn_decision::PermissionMode::Review => skarn_protocol::AgentModeDto::Review,
        skarn_decision::PermissionMode::Auto => skarn_protocol::AgentModeDto::Auto,
        skarn_decision::PermissionMode::Autopilot => skarn_protocol::AgentModeDto::Autopilot,
    }
}

fn permission_mode_from_dto_state(
    mode: skarn_protocol::AgentModeDto,
) -> skarn_decision::PermissionMode {
    match mode {
        skarn_protocol::AgentModeDto::ReadOnly => skarn_decision::PermissionMode::ReadOnly,
        skarn_protocol::AgentModeDto::Review => skarn_decision::PermissionMode::Review,
        skarn_protocol::AgentModeDto::Auto => skarn_decision::PermissionMode::Auto,
        skarn_protocol::AgentModeDto::Autopilot => skarn_decision::PermissionMode::Autopilot,
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct WorkspaceOverridesFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider_order: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    permission_mode: Option<skarn_protocol::AgentModeDto>,
}

fn workspace_override_path(app_data_dir: &std::path::Path, workspace_id: &WorkspaceId) -> PathBuf {
    app_data_dir
        .join("workspaces")
        .join(format!("{}.json", workspace_id.as_str()))
}

fn load_workspace_overrides(
    app_data_dir: &std::path::Path,
    workspace_id: &WorkspaceId,
) -> WorkspaceOverridesFile {
    let path = workspace_override_path(app_data_dir, workspace_id);
    let Ok(bytes) = std::fs::read(path) else {
        return WorkspaceOverridesFile::default();
    };
    serde_json::from_slice::<WorkspaceOverridesFile>(&bytes).unwrap_or_default()
}

fn save_workspace_overrides(
    app_data_dir: &std::path::Path,
    workspace_id: &WorkspaceId,
    overrides: &WorkspaceOverridesFile,
) -> Result<(), String> {
    let path = workspace_override_path(app_data_dir, workspace_id);
    if overrides.local_only.is_none()
        && overrides.provider_order.is_none()
        && overrides.permission_mode.is_none()
    {
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    } else {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let payload = serde_json::to_vec_pretty(overrides).map_err(|e| e.to_string())?;
        std::fs::write(&path, payload).map_err(|e| e.to_string())
    }
}

/// Settings > Providers gate, normalized for the wire: unknown ids
/// (a hand-edited settings.json) are dropped and duplicates collapse, in the
/// user's order. The persisted file is never rewritten here; the next accepted
/// patch persists the normalized list.
fn known_disabled_providers(ids: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::with_capacity(ids.len());
    for id in ids {
        if skarn_settings::is_known_provider(id) && !kept.iter().any(|seen| seen == id) {
            kept.push(id.clone());
        }
    }
    kept
}

/// P1: the `lsp.*` settings as the registry consumes them. Empty path
/// strings mean "resolve from PATH"; empty arg lists keep the built-in
/// arguments (TypeScript's `--stdio`).
fn lsp_server_paths(settings: &skarn_settings::Settings) -> skarn_lsp::LspServerPaths {
    fn path(value: &Option<String>) -> Option<String> {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    }
    skarn_lsp::LspServerPaths {
        rust_analyzer: path(&settings.lsp.rust_analyzer_path),
        typescript_language_server: path(&settings.lsp.typescript_server_path),
        rust_analyzer_args: settings.lsp.rust_analyzer_args.clone(),
        typescript_language_server_args: settings.lsp.typescript_server_args.clone(),
        enabled: settings.lsp.enabled,
    }
}

/// Validate one keybind patch value and return its canonical spelling.
/// `None` means the patch did not carry the field. Garbage is rejected with a
/// typed error before anything touches disk.
fn validate_keybind_patch(
    raw: Option<&str>,
    label: &str,
) -> Result<Option<String>, ProtocolErrorDto> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    match skarn_settings::Keybind::parse(trimmed) {
        Some(keybind) => Ok(Some(keybind.canonical())),
        None => Err(ProtocolErrorDto {
            code: "invalid_settings_keybind".into(),
            message: format!(
                "The {label} keybind must be one chord such as Ctrl+S (got \"{trimmed}\")."
            ),
            retryable: false,
            ..Default::default()
        }),
    }
}

/// Ã‚Â§3.4 (docs/ui/PHASE_Z2_ARCHITECTURE.md): keep the most recent 1024
/// events; a replay request older than the oldest retained event simply
/// yields a gap at the gate and the frontend re-bootstraps Ã¢â‚¬â€ the failure
/// mode is already designed for.
const EVENT_RETENTION_CAP: usize = 1024;

/// The only hosts `OpenExternal` hands to the OS browser: the project's own
/// pages (the repository and the Releases API) plus the provider consoles
/// the Settings view links to. A WebView anchor cannot navigate, so every
/// external link crosses this allowlist; `file:`, `javascript:`, `data:`,
/// UNC paths and unknown hosts are rejected with a typed error.
const EXTERNAL_URL_HOST_ALLOWLIST: &[&str] = &[
    "api.github.com",
    "console.anthropic.com",
    "github.com",
    "ollama.com",
    "open.bigmodel.cn",
    "openrouter.ai",
    "platform.deepseek.com",
    "platform.openai.com",
];

/// Why [`validate_external_url`] refused a link. Dispatch maps this to the
/// `external_url_rejected` protocol error; the tests assert the variants, so
/// proving a rejection never spawns a process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ExternalUrlRejection {
    Empty,
    Backslash,
    Malformed,
    Scheme,
    MissingHost,
    Credentials,
    Port,
    HostNotAllowed,
}

impl ExternalUrlRejection {
    fn message(self) -> &'static str {
        match self {
            Self::Empty => "The link is empty.",
            Self::Backslash => "The link must not contain backslashes.",
            Self::Malformed => "The link is not an absolute URL.",
            Self::Scheme => "Only http and https links can be opened.",
            Self::MissingHost => "The link does not name a host.",
            Self::Credentials => "The link must not embed credentials.",
            Self::Port => "The link must not name a port.",
            Self::HostNotAllowed => "The link's host is not on the allowlist.",
        }
    }

    fn into_protocol_error(self) -> ProtocolErrorDto {
        ProtocolErrorDto {
            code: "external_url_rejected".into(),
            message: format!("Blocked external link: {}", self.message()),
            retryable: false,
            ..Default::default()
        }
    }
}

/// The pure allowlist check behind `OpenExternal` (it never spawns): an
/// absolute `http`/`https` URL whose host is exactly one of
/// [`EXTERNAL_URL_HOST_ALLOWLIST`], with no credentials, no explicit port and
/// no backslashes (Windows reads them as path separators). Returns the
/// normalized URL to hand to the OS browser.
fn validate_external_url(raw: &str) -> Result<String, ExternalUrlRejection> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ExternalUrlRejection::Empty);
    }
    if trimmed.contains('\\') {
        return Err(ExternalUrlRejection::Backslash);
    }
    let parsed = Url::parse(trimmed).map_err(|_| ExternalUrlRejection::Malformed)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ExternalUrlRejection::Scheme);
    }
    let host = parsed.host_str().ok_or(ExternalUrlRejection::MissingHost)?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ExternalUrlRejection::Credentials);
    }
    if parsed.port().is_some() {
        return Err(ExternalUrlRejection::Port);
    }
    if !EXTERNAL_URL_HOST_ALLOWLIST
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(host))
    {
        return Err(ExternalUrlRejection::HostNotAllowed);
    }
    Ok(parsed.to_string())
}

/// The one seam all layout reads and writes route through (Ã‚Â§4.5), so the
/// per-workspace map drops in without touching dispatch. Layout lives in
/// the `layout` section of `settings.json` Ã¢â‚¬â€ not the egui app's
/// `workspace.json` model (Ã‚Â§4.1's decision, with its reasons recorded
/// there).
pub(crate) struct LayoutStore {
    /// The `settings.json` this store persists into. Parameterized so tests
    /// and sandboxed shells point at a tempdir Ã¢â‚¬â€ never the real user profile.
    settings_path: PathBuf,
}

impl LayoutStore {
    pub(crate) fn new(settings_path: PathBuf) -> Self {
        Self { settings_path }
    }

    /// Read the settings file (missing file = first-run defaults). Load
    /// errors propagate: `SaveLayout` maps them to `layout_save_failed`
    /// (Ã‚Â§2.3 item 7) and the in-memory layout is unaffected.
    pub(crate) fn load_settings(
        &self,
    ) -> Result<skarn_settings::Settings, skarn_settings::SkarnError> {
        skarn_settings::Settings::load_from(&self.settings_path)
    }

    /// Ã‚Â§4.5's `load_layout(&Settings)`: the persisted `layout` section as a
    /// sanitized `LayoutDto` (Ã‚Â§4.3 Ã¢â‚¬â€ a persisted value can never wedge the
    /// shell).
    pub(crate) fn load_layout(settings: &skarn_settings::Settings) -> LayoutDto {
        LayoutDto::from(settings.layout.clone()).sanitized()
    }

    /// Ã‚Â§4.5's `persist_layout(&mut Settings, &LayoutDto)`: writes the layout
    /// into the settings' `layout` section and saves the whole file through
    /// the existing atomic temp+rename path (`Settings::save_to`), so every
    /// other section survives.
    pub(crate) fn persist_layout(
        &self,
        settings: &mut skarn_settings::Settings,
        layout: &LayoutDto,
    ) -> Result<(), skarn_settings::SkarnError> {
        settings.layout = LayoutSettings::from(layout.clone());
        settings.save_to(&self.settings_path)
    }

    pub(crate) fn save_settings(
        &self,
        settings: &skarn_settings::Settings,
    ) -> Result<(), skarn_settings::SkarnError> {
        settings.save_to(&self.settings_path)
    }
}

/// The monotonic event log behind `skarn://event` (§2.4/§3.4): one global
/// sequence, the 1024-event replay ring, and the emit path. Extracted in
/// Z3 so the session relays ([`crate::sessions`]) record through the same
/// seam the layout commands do Ã¢â‚¬â€ every event, layout or agent, rides one
/// monotonic sequence.
pub struct EventLog {
    core_instance_id: CoreInstanceId,
    sequence: Mutex<u64>,
    events: Mutex<Vec<EventEnvelope<FrontendEvent>>>,
    /// Serializes sequence assignment with emission. The sequence is assigned
    /// while this guard is held and the event is broadcast before it is
    /// released, so two producers can never deliver n+1 before n.
    emit_lock: Mutex<()>,
    agents: Mutex<crate::events::AgentsProjection>,
    broadcaster: tokio::sync::broadcast::Sender<RuntimeEvent>,
    /// Test-only capture of emission order (the monotonic-delivery test).
    #[cfg(test)]
    emitted: Mutex<Vec<u64>>,
}

impl EventLog {
    pub fn new(core_instance_id: CoreInstanceId) -> Self {
        let (broadcaster, _) = tokio::sync::broadcast::channel(4096);
        Self {
            core_instance_id,
            sequence: Mutex::new(0),
            events: Mutex::new(Vec::new()),
            emit_lock: Mutex::new(()),
            agents: Mutex::new(crate::events::AgentsProjection::default()),
            broadcaster,
            #[cfg(test)]
            emitted: Mutex::new(Vec::new()),
        }
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<RuntimeEvent> {
        self.broadcaster.subscribe()
    }

    pub fn emit_runtime_event(&self, event: RuntimeEvent) {
        let _ = self.broadcaster.send(event);
    }

    pub fn core_instance_id(&self) -> CoreInstanceId {
        self.core_instance_id.clone()
    }

    pub fn agents_snapshot(
        &self,
        engine: &SessionEngine,
        workspace_id: String,
    ) -> skarn_protocol::AgentsSnapshotDto {
        let _order = self.emit_lock.lock().expect("emit lock");
        let mut sessions = engine.live_sessions();
        self.agents
            .lock()
            .expect("agents projection lock")
            .hydrate(&mut sessions);
        engine.redact_live_sessions(&mut sessions);
        skarn_protocol::AgentsSnapshotDto {
            protocol_version: PROTOCOL_VERSION,
            core_instance_id: self.core_instance_id(),
            workspace_id,
            snapshot_sequence: self.snapshot_sequence(),
            selected_session_id: engine.active_session_id(),
            sessions,
        }
    }

    pub fn consume_agent_approval(&self, approval_id: &ApprovalId) {
        let _order = self.emit_lock.lock().expect("emit lock");
        let mut guard = self.agents.lock().expect("agents projection lock");
        guard.consume_approval(approval_id);
        guard.consume_question(approval_id);
    }

    pub fn consume_user_question(&self, question_id: &ApprovalId) {
        let _order = self.emit_lock.lock().expect("emit lock");
        self.agents
            .lock()
            .expect("agents projection lock")
            .consume_question(question_id);
    }

    pub fn remove_agent_session(&self, session_id: &SessionId) {
        let _order = self.emit_lock.lock().expect("emit lock");
        self.agents
            .lock()
            .expect("agents projection lock")
            .remove_session(session_id);
    }

    /// The bootstrap's `snapshot_sequence`: every event recorded so far.
    pub fn snapshot_sequence(&self) -> u64 {
        *self.sequence.lock().expect("sequence lock")
    }

    /// Record and emit (the envelope's session id stays `None`).
    pub fn record(&self, payload: FrontendEvent, request_id: Option<skarn_protocol::RequestId>) {
        self.emit(payload, request_id, None);
    }

    /// Record and emit with the session on the envelope Ã¢â‚¬â€ the Z3 session
    /// events (`ChatDelta` and the agent stream) name their session so the
    /// frontend can route by it without opening every payload.
    pub fn record_session(
        &self,
        payload: FrontendEvent,
        request_id: Option<skarn_protocol::RequestId>,
        session_id: SessionId,
    ) {
        self.emit(payload, request_id, Some(session_id));
    }

    /// The one emission path: assign the sequence, append to the replay ring,
    /// and broadcast before releasing the order guard.
    fn emit(
        &self,
        payload: FrontendEvent,
        request_id: Option<skarn_protocol::RequestId>,
        session_id: Option<SessionId>,
    ) {
        let _order = self.emit_lock.lock().expect("emit lock");
        let event = self.prepare(payload, request_id, session_id);
        #[cfg(test)]
        self.emitted
            .lock()
            .expect("emitted lock")
            .push(event.sequence);
        let _ = self.broadcaster.send(RuntimeEvent::from_envelope(event));
    }

    /// Record without emitting Ã¢â‚¬â€ the Ã‚Â§4.4 boot toast is recorded during
    /// `DesktopState` construction, before any `AppHandle` exists; the
    /// replay flow (Ã‚Â§3.4) delivers it.
    pub(crate) fn push(
        &self,
        payload: FrontendEvent,
        request_id: Option<skarn_protocol::RequestId>,
        session_id: Option<SessionId>,
    ) -> EventEnvelope<FrontendEvent> {
        // A no-emit record still takes the order guard, so it cannot take a
        // sequence that an in-flight emission is about to deliver.
        let _order = self.emit_lock.lock().expect("emit lock");
        self.prepare(payload, request_id, session_id)
    }

    fn prepare(
        &self,
        payload: FrontendEvent,
        request_id: Option<skarn_protocol::RequestId>,
        session_id: Option<SessionId>,
    ) -> EventEnvelope<FrontendEvent> {
        let mut sequence = self.sequence.lock().expect("sequence lock");
        *sequence = sequence.saturating_add(1);
        let mut events = self.events.lock().expect("event lock");
        let event = EventEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: self.core_instance_id.clone(),
            sequence: *sequence,
            request_id,
            session_id,
            payload,
        };
        self.agents
            .lock()
            .expect("agents projection lock")
            .apply(&event);
        events.push(event.clone());
        if events.len() > EVENT_RETENTION_CAP {
            // Keep the most recent 1024; the sequences keep counting.
            let overflow = events.len() - EVENT_RETENTION_CAP;
            events.drain(0..overflow);
        }
        event
    }

    /// The emission order captured by [`EventLog::emit`] (test only).
    #[cfg(test)]
    pub(crate) fn emitted_sequences(&self) -> Vec<u64> {
        self.emitted.lock().expect("emitted lock").clone()
    }

    /// Ã‚Â§3.4's replay backing store for the `get_events_after` command.
    pub fn events_after(&self, sequence: u64) -> Vec<EventEnvelope<FrontendEvent>> {
        self.events
            .lock()
            .expect("event lock")
            .iter()
            .filter(|event| event.sequence > sequence)
            .cloned()
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Phase 8 wave 2 Ã¢â‚¬â€ workflow dispatch (ROADMAP 8c, ARCHITECTURE Ã‚Â§18).
//
// `state.rs` owns the command/event mapping only: `skarn-workflow` runs the
// script, `workflows_host.rs` implements the blocking `Host`, and the run map
// here gives `WorkflowStop`/`WorkflowDecision` their address. The engine is a
// blocking call and always rides `spawn_blocking` (ARCHITECTURE Ã‚Â§18.4).
// ---------------------------------------------------------------------------

/// One run's stop switch: `workflows_host::WorkflowHost::cancel` captured as a
/// closure, so the run map never needs the concrete host type.
pub(crate) type WorkflowCancel = Arc<dyn Fn() + Send + Sync>;

pub(crate) type WorkflowDecide = Arc<
    dyn Fn(Uuid, skarn_ai::AgentDecision) -> Result<(), skarn_workflow::HostError> + Send + Sync,
>;

/// What one run needs from `workflows_host.rs`: the engine host and its stop
/// switch, both built for the workspace root the run was started in.
pub(crate) struct WorkflowHostBundle {
    pub(crate) host: Arc<dyn skarn_workflow::Host>,
    pub(crate) cancel: WorkflowCancel,
    pub(crate) decide: Option<WorkflowDecide>,
}

/// The shell-owned half of the host config: the gateway endpoint, key and
/// model are read from the session engine at run start. The host's cap
/// defaults live in `workflows_host.rs`.
pub(crate) struct WorkflowHostSettings {
    pub(crate) base_url: String,
    pub(crate) api_key: String,
    pub(crate) model: String,
    pub(crate) model_metadata: Option<skarn_ai::Model>,
    pub(crate) model_error: Option<String>,
    pub(crate) catalog_models: Vec<skarn_ai::Model>,
    pub(crate) capability_cache: Arc<crate::sessions::ToolCapabilityCache>,
    pub(crate) caps: skarn_ai::TurnCaps,
    pub(crate) workspace_trusted: bool,
    pub(crate) on_approval: crate::workflows_host::WorkflowApprovalHandler,
    /// Durable run identity for the per-run tool-effect ledger.
    pub(crate) durable_run_id: String,
}

/// Builds one host per run. Production is [`production_workflow_host`]; tests
/// install a fake through [`SkarnRuntime::install_workflow_host_factory`].
pub(crate) type WorkflowHostFactory =
    Arc<dyn Fn(PathBuf, WorkflowHostSettings) -> WorkflowHostBundle + Send + Sync>;

/// The construction contract this slice expects from `workflows_host.rs`:
/// `WorkflowHost::new(root, WorkflowHostConfig) -> Arc<WorkflowHost>`, plus
/// `impl skarn_workflow::Host for WorkflowHost` and `WorkflowHost::cancel`.
/// `WorkflowHostConfig::new(base_url, api_key, model)` is the shell's entry
/// point; every cap stays at the host's §18 defaults. The builder also
/// attaches the per-run tool-effect ledger with
/// `with_tool_effect_ledger(path, run_id)`.
fn production_workflow_host(root: PathBuf, settings: WorkflowHostSettings) -> WorkflowHostBundle {
    // Match the host's own root canonicalization so the ledger lands in the
    // same run directory the engine writes its journal to.
    let ledger_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    let mut config = crate::workflows_host::WorkflowHostConfig::new(
        settings.base_url,
        settings.api_key,
        settings.model,
    )
    .with_turn_caps(settings.caps)
    .with_workspace_trusted(settings.workspace_trusted)
    .with_capability_context(settings.capability_cache, settings.catalog_models)
    .with_tool_effect_ledger(
        skarn_workflow::tool_effects_path(
            &ledger_root,
            &skarn_workflow::RunId::from(settings.durable_run_id.as_str()),
        ),
        settings.durable_run_id,
    )
    .with_approval_handler(settings.on_approval);
    if let Some(model) = settings.model_metadata {
        config = config.with_model(model);
    }
    if let Some(error) = settings.model_error {
        config = config.with_model_error(Some(error));
    }
    let host = crate::workflows_host::WorkflowHost::new(root, config);
    let cancel_host = Arc::clone(&host);
    let decision_host = Arc::clone(&host);
    WorkflowHostBundle {
        host,
        cancel: Arc::new(move || cancel_host.cancel()),
        decide: Some(Arc::new(move |id, decision| {
            decision_host.decide(id, decision)
        })),
    }
}

/// One live run, keyed by the `request_id` the `WorkflowRun` command carried
/// (the id `WorkflowStop`/`WorkflowDecision` name). The host is kept alive for
/// the run's lifetime and its `cancel` closure is the stop switch.
struct ActiveRun {
    /// Kept for the run's lifetime; the engine's own `Arc` clone does the work.
    /// The `WorkflowDecision` slice will read the approval slot through it.
    #[allow(dead_code)]
    host: Arc<dyn skarn_workflow::Host>,
    cancel: WorkflowCancel,
    decide: Option<WorkflowDecide>,
    run_id: String,
    workspace_id: WorkspaceId,
    /// Distinguishes this run from a later run that reuses the request id.
    token: Uuid,
}

/// The bridge from the engine's blocking progress events to `skarn://event`.
///
/// It owns the per-run protocol context (request id, cost cap, latest phase)
/// and the exactly-once guard for `WorkflowFinished`. The sink is an `Fn`, so
/// the mutable pieces are behind locks/atomics; each call is short and takes
/// no `await`.
struct WorkflowStream {
    log: Arc<EventLog>,
    request_id: RequestId,
    workspace_id: WorkspaceId,
    /// The workspace the run was started in. The terminal refresh uses it to
    /// prove the user is still looking at the same workspace.
    workspace_root: PathBuf,
    /// The shell's one open-workspace slot. The terminal refresh locks it,
    /// reloads clean buffers, then releases it before emitting any event.
    workspace: Arc<Mutex<Option<Workspace>>>,
    /// The language-server bridge slot. A clean reload sends the new full
    /// text and retracts stale diagnostics before the next request.
    lsp: Arc<Mutex<Option<LspBridge>>>,
    /// The settings-fed LSP paths/args/enabled, used when this run is the
    /// first thing to start the workspace's bridge. Shared with the shell so
    /// a settings override is never silently dropped on the workflow path.
    lsp_paths: skarn_lsp::LspServerPaths,
    lsp_epoch: Arc<AtomicU64>,
    started_lsp_epoch: u64,
    trust: Arc<crate::workspace::LiveTrustState>,
    max_cost_usd: f64,
    name: String,
    started: AtomicBool,
    /// The most recent `phase()` marker: the engine's steps carry no phase.
    phase: Mutex<String>,
    /// Engine-minted run id, filled by the first (`Run`) event.
    run_id: Arc<Mutex<Option<String>>>,
    finished: AtomicBool,
}

impl WorkflowStream {
    fn record(&self, payload: FrontendEvent) {
        self.log.record(payload, Some(self.request_id.clone()));
    }

    /// The engine emits `Run` before evaluating, so every later event has an
    /// id. The request id is only a defensive fallback for a misbehaving sink.
    fn current_run_id(&self) -> String {
        self.run_id
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
            .unwrap_or_else(|| self.request_id.as_str().to_owned())
    }

    /// Post-run disk refresh (ROADMAP P8 gap 3): a workflow edits files
    /// directly, so open editor tabs must re-read them.
    ///
    /// The refresh only runs when the open workspace is still the one this run
    /// started in Ã¢â‚¬â€ a workspace switch during the run must never update the
    /// new workspace's buffers, raise its conflicts, or sync its language
    /// server. The workspace lock is taken for the reload only: the engine
    /// call already finished, and every event is emitted after the guard is
    /// dropped.
    fn refresh_workspace_buffers(&self) {
        let outcome = {
            let guard = self
                .workspace
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let Some(workspace) = guard.as_ref() else {
                return;
            };
            if workspace.root() != self.workspace_root.as_path()
                || workspace_id_for(workspace.root()) != self.workspace_id
            {
                return;
            }
            workspace.refresh_clean_buffers()
        };
        self.publish_refresh(outcome);
    }

    /// Emit one `BufferSnapshot` per changed clean buffer (after syncing its
    /// language server), one `BufferConflict` per dirty buffer whose disk text
    /// changed, one `BufferConflictCleared` for a marker that no longer
    /// applies, and one warning toast naming files the refresh could not read.
    /// Dirty local text is never replaced here.
    fn publish_refresh(&self, outcome: crate::workspace::BufferRefreshOutcome) {
        let same_workspace = {
            let workspace = self
                .workspace
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            workspace
                .as_ref()
                .is_some_and(|workspace| workspace.root() == self.workspace_root)
        };
        if !same_workspace {
            return;
        }
        for snapshot in outcome.updated {
            self.sync_lsp_reload(&snapshot.path, &snapshot.text);
            self.record(FrontendEvent::BufferSnapshot(snapshot));
        }
        for cleared in outcome.cleared {
            self.record(FrontendEvent::BufferConflictCleared(cleared));
        }
        for skipped in &outcome.skipped {
            let absolute = self.workspace_root.join(skipped.path.as_str());
            self.with_lsp(|bridge| bridge.invalidate_diagnostics(&absolute));
        }
        for conflict in outcome.conflicts {
            self.record(FrontendEvent::BufferConflict(conflict));
        }
        if outcome.skipped.is_empty() {
            return;
        }
        let notes = outcome
            .skipped
            .iter()
            .map(|skipped| format!("'{}' ({})", skipped.path.as_str(), skipped.message))
            .collect::<Vec<_>>();
        self.record(FrontendEvent::Toast(ToastDto {
            severity: ToastSeverity::Warning,
            message: format!(
                "Workflow files changed on disk; the editor {}.",
                notes.join("; ")
            ),
        }));
    }

    /// Send the reloaded text to the language server, then retract this path's
    /// diagnostics from the old text. A bridge that never started has no open
    /// document and no diagnostics, so there is nothing to sync.
    fn sync_lsp_reload(&self, path: &skarn_protocol::WorkspacePath, text: &str) {
        let absolute = self.workspace_root.join(path.as_str());
        self.with_lsp(|bridge| bridge.reload(absolute, text.to_owned()));
    }

    /// Run `action` against the run workspace's bridge, starting it if needed.
    /// Only called after the run's workspace identity matched the open one.
    fn with_lsp(&self, action: impl FnOnce(&LspBridge)) {
        if !self.trust.is_trusted() {
            return;
        }
        let log: Arc<EventLog> = Arc::clone(&self.log);
        let epoch = self.lsp_epoch.clone();
        let started = self.started_lsp_epoch;
        let emit: crate::lsp_bridge::Emit = Arc::new(move |event| {
            if epoch.load(Ordering::SeqCst) != started {
                return;
            }
            log.record(event, None);
        });
        let mut guard = self.lsp.lock().unwrap_or_else(|poison| poison.into_inner());
        if self.lsp_epoch.load(Ordering::SeqCst) != started {
            return;
        }
        if guard.is_none() {
            *guard = Some(LspBridge::start_with_paths(
                self.workspace_root.clone(),
                emit,
                self.lsp_paths.clone(),
            ));
        }
        if let Some(bridge) = guard.as_ref() {
            action(bridge);
        }
    }

    fn record_started(&self, name: String) {
        if !self.started.swap(true, Ordering::SeqCst) {
            self.record(FrontendEvent::WorkflowStarted(WorkflowStartedDto {
                run_id: self.current_run_id(),
                request_id: self.request_id.clone(),
                workspace_id: Some(self.workspace_id.clone()),
                name,
                max_cost_usd: self.max_cost_usd,
            }));
        }
    }

    fn on_approval(&self, id: Uuid, card: skarn_ai::ApprovalCard) {
        if self.finished.load(Ordering::SeqCst) {
            return;
        }
        let (summary, path_or_command, diff_or_input) = match card {
            skarn_ai::ApprovalCard::Diff { path, diff } => {
                (format!("Write {path}"), path, Some(diff))
            }
            skarn_ai::ApprovalCard::Delete { path } => (format!("Delete {path}"), path, None),
            skarn_ai::ApprovalCard::Command { command } => {
                (format!("Run {command}"), command, None)
            }
            // Nested workflow tools are not armed by WorkflowHost. Do not
            // turn an unexpected nested grant into a generic write card.
            skarn_ai::ApprovalCard::Workflow { .. } => return,
            // Phase 9b plan cards belong to a chat session, not a workflow
            // subagent; an unexpected one is never rendered as a write.
            skarn_ai::ApprovalCard::Plan { .. } => return,
            // §19.4 question cards are a chat-session park, never a
            // workflow grant.
            skarn_ai::ApprovalCard::Question(_) => return,
        };
        self.record(FrontendEvent::WorkflowApprovalNeeded(
            WorkflowApprovalNeededDto {
                run_id: self.current_run_id(),
                request_id: self.request_id.clone(),
                approval_id: ApprovalId::new(id.to_string()).expect("UUID is a valid approval id"),
                summary,
                path_or_command,
                diff_or_input,
                can_approve_all_this_turn: false,
            },
        ));
    }

    fn on_event(&self, event: skarn_workflow::WorkflowEvent) {
        use skarn_workflow::WorkflowEvent;
        match event {
            WorkflowEvent::Run { run_id, name } => {
                let run_id = run_id.to_string();
                *self
                    .run_id
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = Some(run_id.clone());
                self.record_started(name);
            }
            WorkflowEvent::Phase { name } => {
                *self
                    .phase
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = name.clone();
                self.record(FrontendEvent::WorkflowPhase(WorkflowPhaseEventDto {
                    run_id: self.current_run_id(),
                    phase: WorkflowPhaseDto {
                        name,
                        status: WorkflowStatus::Running,
                    },
                }));
            }
            WorkflowEvent::Step { step } => {
                let phase = self
                    .phase
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clone();
                self.record(FrontendEvent::WorkflowStep(WorkflowStepEventDto {
                    run_id: self.current_run_id(),
                    step: workflow_step_dto(step, phase),
                }));
            }
            WorkflowEvent::Report { item } => {
                let phase = self
                    .phase
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clone();
                self.record(FrontendEvent::WorkflowReport(WorkflowReportEventDto {
                    run_id: self.current_run_id(),
                    report: WorkflowReportDto {
                        id: format!("report-{}", item.index),
                        item: workflow_report_item_text(&item.item),
                        artifact_id: item.artifact_id,
                        phase: (!phase.trim().is_empty()).then_some(phase),
                    },
                }));
            }
            WorkflowEvent::Artifact { artifact } => {
                let phase = self
                    .phase
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clone();
                let (kind, body) = match artifact.content {
                    skarn_workflow::ArtifactContent::Markdown(body) => {
                        ("markdown".to_owned(), body)
                    }
                    skarn_workflow::ArtifactContent::File(path) => ("file".to_owned(), path),
                };
                self.record(FrontendEvent::WorkflowArtifact(WorkflowArtifactEventDto {
                    run_id: self.current_run_id(),
                    artifact: WorkflowArtifactDto {
                        id: artifact.id,
                        title: artifact.title.unwrap_or_default(),
                        kind,
                        body,
                        phase: (!phase.trim().is_empty()).then_some(phase),
                    },
                }));
            }
            // The protocol union has no `workflow_log` arm; the run log the
            // panel shows is the step/report stream. Engine log lines are
            // intentionally dropped rather than smuggled into a toast.
            WorkflowEvent::Log { .. } => {}
            WorkflowEvent::Finished { report } => {
                if self.finished.swap(true, Ordering::SeqCst) {
                    return;
                }
                let run_id = report.run_id.to_string();
                *self
                    .run_id
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = Some(run_id.clone());
                self.record(FrontendEvent::WorkflowFinished(WorkflowFinishedDto {
                    run_id,
                    request_id: self.request_id.clone(),
                    status: workflow_run_status(report.status),
                    // The engine reports cost, not tokens; the run summary
                    // carries what the host actually meters.
                    tokens: report.tokens,
                    cost_usd: report.cost_usd,
                    max_cost_usd: self.max_cost_usd,
                    phase_usage: self.phase_usage(),
                    error: report.error,
                }));
                // Terminal event recorded: files the run wrote are now safe to
                // reload into clean tabs.
                self.refresh_workspace_buffers();
            }
        }
    }

    /// The defensive terminal event for a run whose engine returned before it
    /// could emit `Finished` (a pre-`Run` rejection, a worker panic, or an
    /// engine contract break). The normal path is guarded by
    /// [`Self::finished`], so this is a no-op after the engine's own terminal
    /// event.
    fn finish_fallback(
        &self,
        status: WorkflowStatus,
        cost_usd: f64,
        tokens: u64,
        error: Option<String>,
    ) {
        if self.finished.swap(true, Ordering::SeqCst) {
            return;
        }
        // Once dispatch accepted a worker, even a persistence preflight
        // failure needs a visible run row, not an orphaned terminal event.
        self.record_started(self.name.clone());
        self.record(FrontendEvent::WorkflowFinished(WorkflowFinishedDto {
            run_id: self.current_run_id(),
            request_id: self.request_id.clone(),
            status,
            tokens,
            cost_usd,
            max_cost_usd: self.max_cost_usd,
            phase_usage: self.phase_usage(),
            error,
        }));
        // A worker that never reached the engine's `Finished` still may have
        // written files before the panic/pre-Run rejection.
        self.refresh_workspace_buffers();
    }

    /// Read phase-attributed receipt deltas after the engine has journaled its
    /// terminal report. This keeps live panels truthful without estimating from
    /// the run-wide total, while bootstrap remains the durable fallback.
    fn phase_usage(&self) -> Vec<skarn_protocol::WorkflowPhaseUsageDto> {
        let run_id = self
            .run_id
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        let Some(run_id) = run_id else {
            return Vec::new();
        };
        let id = skarn_workflow::RunId::from(run_id.as_str());
        let Ok(journal) = skarn_workflow::journal::Journal::load(&self.workspace_root, id) else {
            return Vec::new();
        };
        workflow_run_history(&journal).phase_usage
    }
}

fn workflow_run_status(status: skarn_workflow::RunStatus) -> WorkflowStatus {
    use skarn_workflow::RunStatus;
    match status {
        RunStatus::Pending => WorkflowStatus::Pending,
        RunStatus::Running => WorkflowStatus::Running,
        RunStatus::AwaitingApproval => WorkflowStatus::AwaitingApproval,
        RunStatus::Completed => WorkflowStatus::Completed,
        RunStatus::Failed => WorkflowStatus::Failed,
        RunStatus::Stopped => WorkflowStatus::Stopped,
        // The protocol has no separate budget state; a cap trip is a failure
        // whose `error` names the budget.
        RunStatus::BudgetExceeded => WorkflowStatus::Failed,
    }
}

fn workflow_step_status(status: skarn_workflow::StepStatus) -> WorkflowStatus {
    use skarn_workflow::StepStatus;
    match status {
        StepStatus::Pending => WorkflowStatus::Pending,
        StepStatus::Running => WorkflowStatus::Running,
        StepStatus::Ok => WorkflowStatus::Completed,
        StepStatus::Failed => WorkflowStatus::Failed,
        // No `skipped` arm exists on the wire; `stopped` keeps a journal-skipped
        // step from reading as a success.
        StepStatus::Skipped => WorkflowStatus::Stopped,
    }
}

fn workflow_step_label(kind: skarn_workflow::StepKind) -> &'static str {
    use skarn_workflow::StepKind;
    match kind {
        StepKind::Phase => "phase",
        StepKind::Ask => "agent",
        StepKind::WorldRun => "command",
        StepKind::Files => "files",
        StepKind::Git => "git",
        StepKind::Report => "report",
        StepKind::Artifact => "artifact",
        StepKind::Log => "log",
    }
}

fn workflow_step_dto(step: skarn_workflow::WorkflowStep, phase: String) -> WorkflowStepDto {
    // The engine's `detail` is the human label (`cargo test`, `read
    // src/main.rs`, an ask's instructions truncated to 80 chars); the wire
    // `label` is that action. The wire `detail` is the diagnostic slot, so a
    // failed step puts its error there.
    let label = if step.detail.is_empty() {
        workflow_step_label(step.kind).to_owned()
    } else {
        step.detail
    };
    WorkflowStepDto {
        id: format!("step-{}", step.index),
        phase,
        label,
        status: workflow_step_status(step.status),
        agent: step.agent,
        detail: step.error,
    }
}

fn workflow_report_item_text(item: &serde_json::Value) -> String {
    match item {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn workflow_run_not_found() -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "workflow_run_not_found".into(),
        message: "No workflow run is active for that request.".into(),
        retryable: false,
        ..Default::default()
    }
}

fn workflow_spec_error(error: skarn_workflow::WorkflowError) -> ProtocolErrorDto {
    use skarn_workflow::WorkflowError;
    let code = match error {
        WorkflowError::ScriptTooLarge { .. } => "workflow_script_too_large",
        WorkflowError::Syntax { .. } => "workflow_script_invalid",
        WorkflowError::NonLiteralCommand { .. } => "workflow_command_not_literal",
        _ => "invalid_workflow_spec",
    };
    ProtocolErrorDto {
        code: code.into(),
        message: error.to_string(),
        retryable: false,
        ..Default::default()
    }
}

fn workflow_persistence_error(error: skarn_workflow::WorkflowError) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "workflow_resume_rejected".into(),
        message: error.to_string(),
        retryable: false,
        ..Default::default()
    }
}

/// A run whose cost cap already fired cannot resume: the confirmed grant is
/// spent, and resume never raises it silently. Continuing needs a new run with
/// a newly confirmed budget.
fn workflow_budget_exhausted_error(max_cost_usd: f64, spent_usd: f64) -> ProtocolErrorDto {
    let spend = if spent_usd > 0.0 {
        format!(" (${spent_usd:.2} spent)")
    } else {
        String::new()
    };
    ProtocolErrorDto {
        code: "workflow_budget_exhausted".into(),
        message: format!(
            "This run reached its ${max_cost_usd:.2} cost cap{spend}. A resume cannot raise the confirmed budget: start a new run and confirm a new budget to continue."
        ),
        retryable: false,
        ..Default::default()
    }
}

/// The resume refusal that asks for a second confirmation. It names the count,
/// the first few step/agent labels, and the effect risk in one string (the
/// protocol error has no structured detail slot).
fn workflow_incomplete_asks_message(asks: &[skarn_workflow::IncompleteAsk]) -> String {
    const SHOWN: usize = 3;
    let names = asks
        .iter()
        .take(SHOWN)
        .map(|ask| match &ask.label {
            Some(label) => format!("step {} ({}: {label})", ask.step_id, ask.agent),
            None => format!("step {} ({})", ask.step_id, ask.agent),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let more = asks.len().saturating_sub(SHOWN);
    let suffix = if more > 0 {
        format!(", and {more} more")
    } else {
        String::new()
    };
    format!(
        "Resume would dispatch {} unfinished ask step(s) again: {names}{suffix}. Tools in those steps may already have applied effects. Confirm to resume anyway.",
        asks.len()
    )
}

/// The separate partial-effect refusal. Names what the durable ledger proved,
/// then asks for the separate acknowledgement (never the ordinary Resume).
fn workflow_partial_effects_message(partial: skarn_workflow::PartialEffects) -> String {
    let mut reasons = Vec::new();
    if partial.unfinished_effects > 0 {
        reasons.push(format!(
            "{} tool call(s) started without a recorded finish",
            partial.unfinished_effects
        ));
    }
    if partial.failed_effects > 0 {
        reasons.push(format!(
            "{} tool call(s) reported an error and may have applied part of the effect",
            partial.failed_effects
        ));
    }
    if partial.unfinished_ask_effects > 0 {
        reasons.push(format!(
            "{} side effect(s) belong to an unfinished ask",
            partial.unfinished_ask_effects
        ));
    }
    if partial.unattributed_effects > 0 {
        reasons.push(format!(
            "{} side effect(s) cannot be attributed to a completed step",
            partial.unattributed_effects
        ));
    }
    format!(
        "Resume would replay a run whose tools may already have applied effects ({}). Files or commands may already exist; resume does not undo them. Acknowledge partial effects to resume anyway.",
        reasons.join("; ")
    )
}

/// §18.1's confirmation contract, restated at the command boundary: the size
/// cap and the syntax scan run through [`skarn_workflow::prepare`], and every
/// command the script actually runs must be in the set the user confirmed.
/// The engine re-checks both when the run starts (it refuses to trust the
/// spec); doing it here means a bad request gets a typed command error instead
/// of a phantom run.
fn build_workflow_spec(
    spec: WorkflowSpecDto,
) -> Result<skarn_workflow::WorkflowSpec, ProtocolErrorDto> {
    let WorkflowSpecDto {
        name,
        script,
        commands,
        max_cost_usd,
    } = spec;
    let prepared =
        skarn_workflow::prepare(name, script, max_cost_usd).map_err(workflow_spec_error)?;
    let approved = skarn_workflow::CommandSet::new(commands);
    for command in prepared.command_set.iter() {
        if !approved.contains(command) {
            return Err(ProtocolErrorDto {
                code: "workflow_command_not_confirmed".into(),
                message: format!(
                    "The workflow script runs `{command}`, which is not in the confirmed command set."
                ),
                retryable: false,
                ..Default::default()
            });
        }
    }
    Ok(skarn_workflow::WorkflowSpec {
        name: prepared.name,
        source: prepared.script,
        command_set: approved,
        max_cost_usd: prepared.max_cost_usd,
    })
}

/// What the user chose in the native close prompt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloseChoice {
    Save,
    Discard,
    Cancel,
}

/// The result of the testable close seam. `Close` means the window may close;
/// every other variant must call `api.prevent_close()`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CloseOutcome {
    /// All unsaved edits were saved (or there were none), or the user chose
    /// discard. `saved` counts the buffers written by this close.
    Close { saved: usize },
    /// The user cancelled; nothing was written and the window stays open.
    Stay,
    /// A save failed; the window stays open and the message is shown to the
    /// user. Earlier buffers in `saved` may already be on disk.
    SaveFailed { saved: usize, message: String },
}

fn resolve_editor_open_file_path(workspace_root: Option<&Path>, raw_file: &str) -> String {
    let candidate = Path::new(raw_file);
    if candidate.is_absolute() {
        if let Some(root) = workspace_root {
            if let Ok(rel) = candidate.strip_prefix(root) {
                return rel.to_string_lossy().into_owned();
            }
            if let (Ok(canon_file), Ok(canon_root)) = (
                std::fs::canonicalize(candidate),
                std::fs::canonicalize(root),
            ) {
                if let Ok(rel) = canon_file.strip_prefix(&canon_root) {
                    return rel.to_string_lossy().into_owned();
                }
            }
        }
    }
    raw_file.to_owned()
}

#[derive(Clone)]
pub struct SkarnRuntime {
    log: Arc<EventLog>,
    /// The last persisted view. Behind a lock because `dispatch` takes `&self`
    /// while an accepted `SettingsUpdate` must change what the next bootstrap
    /// (and its event) reports.
    settings: Arc<Mutex<SettingsViewDto>>,
    /// Ã‚Â§2.4: the authoritative in-memory layout, seeded at startup from
    /// settings (Ã‚Â§4) and mutated only by accepted `ToggleSurface` /
    /// `ResizeRegion` commands. The frontend applies changes only from the
    /// `WorkspaceLayoutChanged` event.
    layout: Arc<Mutex<LayoutDto>>,
    /// The persistence seam (Ã‚Â§4.5).
    layout_store: Arc<LayoutStore>,
    /// The Z3 session engine (chat + agent turns) behind the agent dock.
    sessions: Arc<SessionEngine>,
    /// Stage 3: live workspace trust & privacy state shared with `SessionEngine`
    /// and `DesktopWorkspaceReader`, eliminating the startup-only trust latch.
    trust: Arc<crate::workspace::LiveTrustState>,
    /// Phase Z4: the open workspace (file tree, buffers, Git). None until
    /// the folder picker succeeds; every workspace command answers the typed
    /// no_workspace error while it is unset.
    workspace: Arc<Mutex<Option<Workspace>>>,
    /// Lock-free mirror of the open workspace's canonical root. The workspace
    /// mutex can be held for a whole search scan or git network call, so the
    /// commands that must cancel/coordinate work *before* taking it read the
    /// root here instead. Kept in step with `workspace` by attach/detach.
    workspace_root: Arc<Mutex<Option<PathBuf>>>,
    /// Monotonic id of the newest accepted search. A finished scan publishes
    /// only while its id is still current, so two overlapping searches cannot
    /// show the older result set after the newer one.
    search_epoch: Arc<AtomicU64>,
    /// Phase 9 session slice: the buffer the user actually selected. The
    /// bootstrap prefers it over the first buffer in path order. Cleared when
    /// the buffer closes or a different workspace opens.
    active_buffer: Arc<Mutex<Option<skarn_protocol::BufferId>>>,
    /// Phase Z4b: the language-server bridge for the open workspace, created
    /// lazily on the first editor command (it needs an AppHandle to emit).
    lsp: Arc<Mutex<Option<LspBridge>>>,
    /// The settings-fed LSP paths/args/enabled read at boot. A workspace
    /// switch creates a fresh bridge from these, so the overrides are never
    /// silently ignored.
    lsp_paths: skarn_lsp::LspServerPaths,
    /// Incremented on every workspace switch/close. An event emitted by the
    /// previous root's bridge is dropped before it reaches the event log.
    lsp_epoch: Arc<AtomicU64>,
    /// Phase 8 wave 2: the live workflow runs, keyed by their `WorkflowRun`
    /// request id (the id `WorkflowStop`/`WorkflowDecision` name). One entry
    /// per accepted run; the worker removes its own entry on completion.
    workflow_runs: Arc<Mutex<HashMap<RequestId, ActiveRun>>>,
    /// The host constructor. A `Mutex` so the hermetic tests can swap in a
    /// fake host; production never replaces it.
    workflow_hosts: Arc<Mutex<WorkflowHostFactory>>,
    /// Phase 10: the live ConPTY sessions. A workspace switch/close and the
    /// app exit call `close_all`, which kills every session's process tree.
    terminals: crate::terminal::TerminalManager,
    /// P1 hot-exit: the app-data root the snapshot store lives under
    /// (`<settings dir>/hot-exit`). Tests point it at a tempdir.
    hot_exit_dir: Arc<Mutex<PathBuf>>,
    /// P1 hot-exit: the single background writer. Never blocks a command.
    hot_exit_writer: Arc<HotExitWriter>,
    /// P1 hot-exit: the saved-baseline digest per absolute buffer path. The
    /// snapshot stores this digest so restore can prove the disk file did not
    /// move on.
    hot_exit_digests: Arc<Mutex<HashMap<PathBuf, HotExitDigest>>>,
    /// Path to `agent-preferences.json` alongside `settings.json` (None for
    /// purely in-memory test states that must not touch `%APPDATA%`).
    preferences_path: Option<PathBuf>,
    /// Stage 4: isolated Laya runtime lifecycle manager and latest self-test report.
    laya_manager: Arc<skarn_decision::LayaLifecycleManager>,
    laya_last_self_test: Arc<Mutex<Option<LayaSelfTestReportDto>>>,
    /// Pass H1: recently opened project folders (mirrored with `settings.json`).
    recent_projects: Arc<Mutex<Vec<RecentProjectDto>>>,
    /// Phase 1A: boot startup mode (`agents_standalone` | `editor_split` | `restore_last`).
    startup_mode: Arc<Mutex<skarn_protocol::StartupMode>>,
    /// Phase 1A: last focused surface (`"editor"` | `"agents"`).
    last_active_surface: Arc<Mutex<String>>,
    /// Phase 1A: whether closing the last open window keeps the core alive in the system tray.
    keep_running_in_tray: Arc<Mutex<bool>>,
    /// Serializes read-modify-write operations on `settings.json` across commands and focus events.
    settings_io_lock: Arc<Mutex<()>>,
    /// False for `with_settings` no-IO unit tests so background focus tracking never touches `%APPDATA%`.
    persist_settings: bool,
    /// Shell-agnostic platform service hooks (URL open, tray, window focus, native pickers).
    host_services: Arc<std::sync::RwLock<Arc<dyn HostPlatformServices>>>,
    /// Process-authoritative agent preferences shared across surfaces.
    agent_preferences: Arc<AgentPreferencesState>,
    /// Non-blocking startup version checker & explicit CLI updater for external planes.
    plane_updater: Arc<crate::plane_updater::PlaneUpdater>,
    /// Explicit user-triggered one-click installer for external plane CLIs.
    plane_installer: Arc<crate::plane_installer::PlaneInstaller>,
    /// Piped OAuth login controller for Antigravity (`agy acp --login`); cancels on last drop.
    plane_login: Arc<crate::plane_installer::PlaneLoginGuard>,
}

/// How [`SkarnRuntime::launch_workflow`] should open the durable run.
enum WorkflowLaunch {
    /// A newly confirmed run.
    New,
    /// Replay an existing run; the flags are the user's explicit consents:
    /// re-dispatch unfinished asks, and replay effects that may already exist.
    Resume {
        allow_incomplete_asks: bool,
        acknowledge_partial_effects: bool,
    },
}

impl Default for SkarnRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl SkarnRuntime {
    /// The production constructor: `%APPDATA%\skarn\settings.json` (or
    /// the `SKARN_SETTINGS_DIR` / legacy override).
    pub fn new() -> Self {
        let new_path = skarn_settings::Settings::default_path();
        let old_path = skarn_settings::legacy_settings_dir_if_active()
            .map(|dir| dir.join(skarn_settings::SETTINGS_FILE_NAME));
        let state = Self::from_settings_path_with_fallback(new_path, old_path);
        // Attach a workspace at boot ONLY when `SKARN_WORKSPACE_ROOT` (with
        // legacy fallback) is explicitly provided. Never fall back to the
        // executable folder or current working directory — stay in explicit
        // Scratch (No Project) mode instead.
        let boot_root = skarn_settings::env_var_with_legacy_fallback(
            "SKARN_WORKSPACE_ROOT",
            "SELORA_WORKSPACE_ROOT", // skarn-v1-migration-compat
        )
        .map(|root| PathBuf::from(root.trim()))
        .filter(|root| !root.as_os_str().is_empty() && root.is_dir());
        if let Some(root) = boot_root {
            if state.attach_workspace(root).is_ok() {
                // Recover unsaved edits before the window asks for its first
                // bootstrap. There is no `AppHandle` yet, so warnings are
                // recorded (replayed with the boot events) and the restored
                // buffers ride the bootstrap.
                let report = state.hot_exit_restore_workspace();
                for warning in report.warnings {
                    state.log.push(
                        FrontendEvent::Toast(ToastDto {
                            severity: ToastSeverity::Warning,
                            message: warning,
                        }),
                        None,
                        None,
                    );
                }
            }
        }
        state
    }

    /// Hermetic constructor: an explicit settings path. The Ã‚Â§4.4 boot toast
    /// (a settings load/wipe error) is recorded *during construction* Ã¢â‚¬â€ no
    /// `AppHandle` exists yet, so it is recorded, not emitted; the replay
    /// flow (Ã‚Â§3.4) delivers it, and its sequence is Ã¢â€°Â¤ the bootstrap's
    /// `snapshot_sequence`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_settings_path(settings_path: PathBuf) -> Self {
        Self::from_settings_path_with_key(
            settings_path,
            None,
            ApiKeySource::Mutable(Arc::new(Mutex::new(Ok(None)))),
        )
    }

    pub fn from_settings_path_with_fallback(
        settings_path: PathBuf,
        legacy_settings_path: Option<PathBuf>,
    ) -> Self {
        Self::from_settings_path_with_key(
            settings_path,
            legacy_settings_path,
            ApiKeySource::Keyring,
        )
    }

    /// Hermetic constructor backed by [`ApiKeySource::NoKeyring`] so headless
    /// integration tests (e.g. external CLI / ACP planes on Linux CI) never
    /// depend on a desktop secret service / D-Bus keyring.
    #[doc(hidden)]
    pub fn from_settings_path_without_keyring(settings_path: PathBuf) -> Self {
        Self::from_settings_path_with_key(settings_path, None, ApiKeySource::NoKeyring)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_settings_path_with_mutable_key(
        settings_path: PathBuf,
        key: Arc<Mutex<Result<Option<String>, ProtocolErrorDto>>>,
    ) -> Self {
        Self::from_settings_path_with_key(settings_path, None, ApiKeySource::Mutable(key))
    }

    fn from_settings_path_with_key(
        settings_path: PathBuf,
        legacy_settings_path: Option<PathBuf>,
        key_source: ApiKeySource,
    ) -> Self {
        let layout_store = Arc::new(LayoutStore::new(settings_path.clone()));
        // Hot-exit snapshots live beside `settings.json` in the app-data
        // root (`<app-data>/hot-exit`); the settings path is the one place
        // that already resolves `SKARN_SETTINGS_DIR` and `%APPDATA%`.
        let parent_dir = settings_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(std::path::Path::to_path_buf);
        let hot_exit_dir = parent_dir.clone().unwrap_or_else(|| PathBuf::from("."));
        let preferences_path = parent_dir.map(|dir| dir.join("agent-preferences.json"));
        // Same semantics as `Settings::load_or_default`: fall back to the
        // defaults and keep the error for the caller to toast.
        let (mut settings, load_error) = match skarn_settings::load_from_with_legacy_fallback(
            &settings_path,
            legacy_settings_path.as_deref(),
        ) {
            Ok(settings) => (settings, None),
            Err(error) => (skarn_settings::Settings::default(), Some(error)),
        };
        let reconcile_warning = match preferences_path.as_deref() {
            Some(prefs_path) => crate::agents_preferences::reconcile_startup_at(
                &settings_path,
                &mut settings,
                prefs_path,
            )
            .err(),
            None => None,
        };
        let state = Self::from_parts(
            settings,
            layout_store,
            key_source,
            hot_exit_dir,
            preferences_path,
            true,
        );
        if let Some(error) = load_error {
            state.log.push(
                FrontendEvent::Toast(ToastDto {
                    severity: ToastSeverity::Error,
                    message: format!("Settings could not be loaded: {error}"),
                }),
                None,
                None,
            );
        } else if let Some(warning) = reconcile_warning {
            state.log.push(
                FrontendEvent::Toast(ToastDto {
                    severity: ToastSeverity::Warning,
                    message: format!(
                        "Agent preferences could not be reconciled at startup: {warning}"
                    ),
                }),
                None,
                None,
            );
        }
        state
    }

    /// The no-IO constructor for the state tests: settings provided directly,
    /// store at the default path. No test that uses it ever persists, so the
    /// default path is never written; the round-trip tests use
    /// [`SkarnRuntime::from_settings_path`] with a tempdir instead. The
    /// session engine gets a fixed test key (and the gateway follows
    /// `settings.skarn.base_url`, so a loopback mock gateway is just a
    /// settings field) Ã¢â‚¬â€ no test ever touches the real Credential Manager.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_settings(settings: skarn_settings::Settings) -> Self {
        Self::from_parts(
            settings,
            Arc::new(LayoutStore::new(skarn_settings::Settings::default_path())),
            ApiKeySource::Fixed(Some("sk-gw-desktop-test-key".into())),
            test_hot_exit_dir(),
            None,
            false,
        )
    }

    /// The absent-key twin (the first-run `not_connected` path).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_settings_no_key(settings: skarn_settings::Settings) -> Self {
        Self::from_parts(
            settings,
            Arc::new(LayoutStore::new(skarn_settings::Settings::default_path())),
            ApiKeySource::Fixed(None),
            test_hot_exit_dir(),
            None,
            false,
        )
    }

    fn from_parts(
        settings: skarn_settings::Settings,
        layout_store: Arc<LayoutStore>,
        key_source: ApiKeySource,
        hot_exit_dir: PathBuf,
        preferences_path: Option<PathBuf>,
        persist_settings: bool,
    ) -> Self {
        let core_instance_id =
            CoreInstanceId::new(Uuid::new_v4().to_string()).expect("uuid is valid");
        let lsp_paths = lsp_server_paths(&settings);
        let log = Arc::new(EventLog::new(core_instance_id));
        let workspace: Arc<Mutex<Option<Workspace>>> = Arc::new(Mutex::new(None));
        let workspace_root: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
        let lsp: Arc<Mutex<Option<LspBridge>>> = Arc::new(Mutex::new(None));
        let lsp_epoch = Arc::new(AtomicU64::new(0));
        let is_test_override = key_source.is_test_override();
        let sessions = Arc::new(SessionEngine::new(EngineConfig {
            base_url: settings.skarn.base_url.clone(),
            active_model: settings.skarn.active_model.clone(),
            agent: (*settings.agent).clone(),
            key_source,
        }));
        sessions.set_decision_settings(settings.decision_providers.clone());
        sessions.set_provider_models(settings.skarn.provider_models.clone());
        let laya_root = if is_test_override {
            hot_exit_dir.join("laya")
        } else {
            skarn_decision::resolve_laya_root().unwrap_or_else(|_| hot_exit_dir.join("laya"))
        };
        let laya_manager = Arc::new(skarn_decision::LayaLifecycleManager::new(laya_root));
        let laya_last_self_test = Arc::new(Mutex::new(None));
        let trust = sessions.live_trust();

        // Hook post-mutation buffer refresh & LSP reload from SessionEngine / Undo / Reapply.
        let refresh_workspace = Arc::clone(&workspace);
        let refresh_root = Arc::clone(&workspace_root);
        let refresh_lsp = Arc::clone(&lsp);
        let refresh_lsp_paths = lsp_paths.clone();
        let refresh_lsp_epoch = Arc::clone(&lsp_epoch);
        let refresh_trust = Arc::clone(&trust);
        let refresh_log = Arc::clone(&log);
        let refresh_hook: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let Some(expected_root) = refresh_root
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone()
            else {
                return;
            };
            let outcome = {
                let guard = refresh_workspace
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                let Some(open) = guard.as_ref() else {
                    return;
                };
                if open.root() != expected_root.as_path() {
                    return;
                }
                open.refresh_clean_buffers()
            };
            let started_epoch = refresh_lsp_epoch.load(Ordering::SeqCst);
            for snapshot in outcome.updated {
                let abs = expected_root.join(snapshot.path.as_str());
                let emit_log = Arc::clone(&refresh_log);
                let emit_epoch = Arc::clone(&refresh_lsp_epoch);
                let emit: crate::lsp_bridge::Emit = Arc::new(move |event| {
                    if emit_epoch.load(Ordering::SeqCst) == started_epoch {
                        emit_log.push(event, None, None);
                    }
                });
                let mut guard = refresh_lsp
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if refresh_lsp_epoch.load(Ordering::SeqCst) == started_epoch {
                    if guard.is_none() && refresh_trust.is_trusted() {
                        *guard = Some(LspBridge::start_with_paths(
                            expected_root.clone(),
                            emit,
                            refresh_lsp_paths.clone(),
                        ));
                    }
                    if let Some(bridge) = guard.as_ref() {
                        bridge.reload(abs, snapshot.text.clone());
                    }
                }
                drop(guard);
                refresh_log.push(FrontendEvent::BufferSnapshot(snapshot), None, None);
            }
            for cleared in outcome.cleared {
                refresh_log.push(FrontendEvent::BufferConflictCleared(cleared), None, None);
            }
            for skipped in &outcome.skipped {
                let abs = expected_root.join(skipped.path.as_str());
                let guard = refresh_lsp
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if let Some(bridge) = guard.as_ref() {
                    bridge.invalidate_diagnostics(&abs);
                }
            }
            for conflict in outcome.conflicts {
                refresh_log.push(FrontendEvent::BufferConflict(conflict), None, None);
            }
        });

        let grant_store = Arc::clone(&layout_store);
        let sync_grants_hook: crate::sessions::SyncGrantsHook = Arc::new(move |entries| {
            let persisted: Vec<skarn_decision::ScopedGrantEntry> = entries
                .iter()
                .filter(|entry| {
                    matches!(
                        entry.decision,
                        skarn_decision::GrantDecision::AllowProject
                            | skarn_decision::GrantDecision::DenyProject
                    ) && !(entry.decision == skarn_decision::GrantDecision::AllowProject
                        && entry.max_risk >= skarn_decision::RiskLevel::High)
                })
                .cloned()
                .collect();
            if let Ok(mut current) = grant_store.load_settings() {
                current.agent.scoped_grants = persisted;
                let _ = grant_store.save_settings(&current);
            }
        });

        sessions.configure_desktop(
            Arc::clone(&trust),
            Arc::clone(&workspace),
            hot_exit_dir.clone(),
            refresh_hook,
            sync_grants_hook,
        );
        sessions
            .planes()
            .apply_binary_overrides(&settings.plane_binaries);
        let plane_updater = Arc::new(crate::plane_updater::PlaneUpdater::new());
        plane_updater.set_user_binary_overrides(&settings.plane_binaries);
        plane_updater.set_app_data_dir(hot_exit_dir.clone());
        plane_updater.bind_event_log(Arc::clone(&log));
        sessions
            .planes()
            .set_discovery_cache(plane_updater.discovery_cache());
        let plane_installer = Arc::new(crate::plane_installer::PlaneInstaller::new());
        let plane_login = Arc::new(crate::plane_installer::PlaneLoginGuard::new());

        Self {
            log,
            settings: Arc::new(Mutex::new(settings_view_with_decisions(
                &settings,
                &trust,
                Some(sessions.as_ref()),
                Some(laya_manager.as_ref()),
                None,
                Some(hot_exit_dir.as_path()),
            ))),
            // Â§4: the bootstrap reflects the persisted layout; Â§4.3's
            // sanitization runs on load.
            layout: Arc::new(Mutex::new(LayoutStore::load_layout(&settings))),
            layout_store,
            sessions,
            trust,
            workspace,
            workspace_root,
            search_epoch: Arc::new(AtomicU64::new(0)),
            active_buffer: Arc::new(Mutex::new(None)),
            lsp,
            lsp_paths,
            lsp_epoch,
            workflow_runs: Arc::new(Mutex::new(HashMap::new())),
            workflow_hosts: Arc::new(Mutex::new(
                Arc::new(production_workflow_host) as WorkflowHostFactory
            )),
            terminals: crate::terminal::TerminalManager::new(),
            hot_exit_dir: Arc::new(Mutex::new(hot_exit_dir)),
            hot_exit_writer: HotExitWriter::new(),
            hot_exit_digests: Arc::new(Mutex::new(HashMap::new())),
            preferences_path,
            laya_manager,
            laya_last_self_test,
            recent_projects: Arc::new(Mutex::new(
                settings
                    .recent_projects
                    .iter()
                    .map(|p| RecentProjectDto {
                        path: skarn_fs::strip_verbatim_prefix(&p.path).into_owned(),
                        name: p.name.clone(),
                        last_opened_at: p.last_opened_at,
                    })
                    .collect(),
            )),
            startup_mode: Arc::new(Mutex::new(settings.startup_mode)),
            last_active_surface: Arc::new(Mutex::new(skarn_protocol::normalize_surface_name(
                &settings.last_active_surface,
            ))),
            keep_running_in_tray: Arc::new(Mutex::new(settings.keep_running_in_tray)),
            settings_io_lock: Arc::new(Mutex::new(())),
            persist_settings,
            host_services: Arc::new(std::sync::RwLock::new(Arc::new(NoopHostPlatformServices))),
            agent_preferences: Arc::new(AgentPreferencesState::default()),
            plane_updater,
            plane_installer,
            plane_login,
        }
    }

    /// Subscribe to shell-agnostic runtime events (turn deltas, turn done,
    /// model handoffs, agent state changes, approvals, session updates,
    /// sequenced protocol envelopes, and agent preferences updates).
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<RuntimeEvent> {
        self.log.subscribe()
    }

    /// Register shell-provided platform services (Tauri, GPUI, etc.).
    pub fn set_host_services(&self, services: Arc<dyn HostPlatformServices>) {
        if let Ok(mut guard) = self.host_services.write() {
            *guard = services;
        }
    }

    pub fn host_services(&self) -> Arc<dyn HostPlatformServices> {
        self.host_services
            .read()
            .map(|guard| Arc::clone(&*guard))
            .unwrap_or_else(|_| Arc::new(NoopHostPlatformServices))
    }

    pub fn agent_preferences(&self) -> &Arc<AgentPreferencesState> {
        &self.agent_preferences
    }

    pub fn preferences_path(&self) -> Option<&PathBuf> {
        self.preferences_path.as_ref()
    }

    pub fn startup_mode(&self) -> skarn_protocol::StartupMode {
        *self
            .startup_mode
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn last_active_surface(&self) -> String {
        self.last_active_surface
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn keep_running_in_tray(&self) -> bool {
        *self
            .keep_running_in_tray
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn update_persisted_settings<F>(&self, mutate: F) -> Result<(), ProtocolErrorDto>
    where
        F: FnOnce(&mut skarn_settings::Settings) -> Result<(), ProtocolErrorDto>,
    {
        if !self.persist_settings {
            return Ok(());
        }
        let _io = self
            .settings_io_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut settings = self
            .layout_store
            .load_settings()
            .map_err(|error| ProtocolErrorDto {
                code: "settings_load_failed".into(),
                message: format!("Failed to load settings: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        mutate(&mut settings)?;
        self.layout_store
            .save_settings(&settings)
            .map_err(|error| ProtocolErrorDto {
                code: "settings_save_failed".into(),
                message: format!("Failed to save settings: {error}"),
                retryable: true,
                ..Default::default()
            })
    }

    /// Update `last_active_surface` in memory immediately and persist to `settings.json`
    /// off the event-loop thread when `persist_settings` is enabled.
    #[allow(clippy::too_many_arguments)]
    pub fn save_pending_image_attachment(
        &self,
        session_id: &str,
        attachment_id: &str,
        mime_type: &str,
        data_base64: &str,
        name: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Result<(), String> {
        self.sessions.save_pending_image_attachment(
            session_id,
            attachment_id,
            mime_type,
            data_base64,
            name,
            width,
            height,
        )
    }

    pub fn remove_pending_image_attachment(&self, session_id: &str, attachment_id: &str) {
        self.sessions
            .remove_pending_image_attachment(session_id, attachment_id);
    }

    pub fn record_surface_focus(&self, surface: AppSurface) {
        let target = surface.as_str().to_owned();
        {
            let mut guard = self
                .last_active_surface
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *guard == target {
                return;
            }
            *guard = target;
        }
        if !self.persist_settings {
            return;
        }
        let store = Arc::clone(&self.layout_store);
        let io_lock = Arc::clone(&self.settings_io_lock);
        let latest = Arc::clone(&self.last_active_surface);
        crate::async_rt::spawn_blocking(move || {
            let _io = io_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let desired = latest
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            if let Ok(mut settings) = store.load_settings() {
                if settings.last_active_surface != desired {
                    settings.last_active_surface = desired;
                    let _ = store.save_settings(&settings);
                }
            }
        });
    }

    /// Synchronously update and persist `last_active_surface`, returning `true` if changed.
    fn set_last_active_surface_sync(&self, surface: AppSurface) -> Result<bool, ProtocolErrorDto> {
        let target = surface.as_str().to_owned();
        {
            let mut guard = self
                .last_active_surface
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *guard == target {
                return Ok(false);
            }
            *guard = target.clone();
        }
        self.update_persisted_settings(|settings| {
            settings.last_active_surface = target;
            Ok(())
        })?;
        Ok(true)
    }

    pub fn switch_session_for_window(
        &self,
        session_id: &SessionId,
    ) -> Result<(), ProtocolErrorDto> {
        self.sessions.switch_session(session_id)?;
        self.publish_chat_bootstrap(None);
        Ok(())
    }

    fn current_laya_self_test(&self) -> Option<LayaSelfTestReportDto> {
        self.laya_last_self_test
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn decision_provider_status(&self, include_hardware: bool) -> DecisionProviderStatusDto {
        let ds = self.sessions.decision_settings();
        build_decision_provider_status_dto(
            &ds,
            &self.sessions,
            &self.trust,
            &self.laya_manager,
            self.current_laya_self_test(),
            include_hardware,
        )
    }

    fn sync_decision_settings_view(&self, settings: &skarn_settings::Settings) -> SettingsViewDto {
        let app_data_dir = self.hot_exit_app_data_dir();
        let next = settings_view_with_decisions(
            settings,
            &self.trust,
            Some(self.sessions.as_ref()),
            Some(self.laya_manager.as_ref()),
            self.current_laya_self_test(),
            Some(app_data_dir.as_path()),
        );
        *self
            .settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = next.clone();
        next
    }

    fn refresh_decision_view_in_memory(&self) -> DecisionProviderStatusDto {
        let status = self.decision_provider_status(false);
        let mut view = self
            .settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        view.workspace_trusted = self.trust.is_trusted();
        view.local_only = self.trust.global_local_only();
        view.workspace_local_only = self.trust.workspace_local_only();
        view.effective_local_only = self.trust.effective_local_only();
        view.jev_key_configured = status.jev_key_configured;
        view.gemini_key_configured = status.gemini_key_configured;
        view.custom_decision_key_configured = status.custom_decision_key_configured;
        view.decision_providers = Some(status.clone());
        status
    }

    /// Hermetic tests swap the real `workflows_host::WorkflowHost` for a fake
    /// whose commands complete without a gateway. Kept `cfg(test)` so no
    /// production path can silently bypass the real host.
    #[cfg(test)]
    fn install_workflow_host_factory(&self, factory: WorkflowHostFactory) {
        *self
            .workflow_hosts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = factory;
    }

    /// The app-data root the hot-exit store lives under.
    fn hot_exit_app_data_dir(&self) -> PathBuf {
        self.hot_exit_dir
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Point this state's hot-exit store at an isolated directory (tests).
    #[cfg(test)]
    fn set_hot_exit_dir(&self, dir: PathBuf) {
        self.sessions.set_app_data_dir(dir.clone());
        self.plane_updater.set_app_data_dir(dir.clone());
        *self
            .hot_exit_dir
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = dir;
    }

    /// Remember the digest of `text` as the saved baseline for `absolute`.
    /// The metadata is captured from disk after the write, so a later stat
    /// can reuse the digest without re-reading the file.
    fn hot_exit_record_digest(&self, absolute: &std::path::Path, text: &str) {
        let digest = hot_exit::digest_bytes(text.as_bytes());
        self.hot_exit_store_digest(absolute.to_path_buf(), Some(digest));
    }

    fn hot_exit_store_digest(&self, absolute: PathBuf, digest: Option<String>) {
        let mut digests = self
            .hot_exit_digests
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(digest) = digest else {
            digests.remove(&absolute);
            return;
        };
        // A missing stat only removes the cache entry; the next capture
        // re-reads the file.
        let Ok(metadata) = std::fs::metadata(&absolute) else {
            digests.remove(&absolute);
            return;
        };
        digests.insert(
            absolute,
            HotExitDigest {
                len: metadata.len(),
                modified: metadata.modified().ok(),
                digest,
            },
        );
    }

    /// The saved-baseline digest for `absolute`, reusing the cached value
    /// only while the file's length and modification time are unchanged.
    fn hot_exit_digest(&self, absolute: &std::path::Path) -> Option<String> {
        let metadata = std::fs::metadata(absolute).ok()?;
        let modified = metadata.modified().ok();
        {
            let digests = self
                .hot_exit_digests
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(cached) = digests.get(absolute) {
                if cached.len == metadata.len() && cached.modified == modified {
                    return Some(cached.digest.clone());
                }
            }
        }
        let bytes = std::fs::read(absolute).ok()?;
        let digest = hot_exit::digest_bytes(&bytes);
        self.hot_exit_digests
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(
                absolute.to_path_buf(),
                HotExitDigest {
                    len: metadata.len(),
                    modified,
                    digest: digest.clone(),
                },
            );
        Some(digest)
    }

    /// The dirty buffers and the root they belong to, with the disk digest of
    /// each saved baseline. The workspace lock is released before the digest
    /// lookups, so a large save cannot stall another workspace command.
    fn hot_exit_dirty_buffers(&self) -> Option<(PathBuf, Vec<hot_exit::DirtyBuffer>)> {
        let (root, buffers) = {
            let guard = self
                .workspace
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let workspace = guard.as_ref()?;
            (workspace.root().to_path_buf(), workspace.buffers())
        };
        let dirty = buffers
            .into_iter()
            .filter(|buffer| buffer.dirty)
            .map(|buffer| {
                let absolute = root.join(buffer.path.as_str());
                hot_exit::DirtyBuffer {
                    path: buffer.path.as_str().to_owned(),
                    version: buffer.version,
                    text: buffer.text,
                    selection: buffer.selection,
                    disk_digest: self.hot_exit_digest(&absolute),
                }
            })
            .collect();
        Some((root, dirty))
    }

    /// Queue a snapshot of the current dirty buffers. Called after every edit
    /// and save and by the periodic timer; the background writer coalesces
    /// the queue to the latest snapshot and never blocks the caller.
    pub fn hot_exit_capture(&self) {
        let Some((root, dirty)) = self.hot_exit_dirty_buffers() else {
            return;
        };
        self.hot_exit_writer.submit(HotExitJob::Snapshot {
            app_data_dir: self.hot_exit_app_data_dir(),
            root,
            dirty,
        });
    }

    /// Queue an age-based prune of snapshots for roots that are not open.
    /// Fresh snapshots for other roots stay, so their recovery still works.
    pub fn hot_exit_prune_stale(&self) {
        self.hot_exit_writer.submit(HotExitJob::Prune {
            app_data_dir: self.hot_exit_app_data_dir(),
        });
    }

    /// Write the current dirty set synchronously. Empty means "all clean":
    /// the snapshot is removed instead of being left behind. Every failure is
    /// ignored; a close or a workspace switch must never fail because of the
    /// recovery file.
    fn hot_exit_save_sync(&self) {
        let Some((root, dirty)) = self.hot_exit_dirty_buffers() else {
            return;
        };
        let app_data_dir = self.hot_exit_app_data_dir();
        // Stop an older background write from landing after this snapshot.
        self.hot_exit_writer.quiesce();
        let _ = hot_exit::save(&app_data_dir, &root, &dirty);
    }

    /// Restore snapshots for the freshly opened workspace.
    ///
    /// A buffer is restored only when the disk file still exists and its
    /// content still matches the digest recorded when the snapshot was taken.
    /// The text is installed into the buffer (which reports `dirty` because
    /// the saved baseline stays the disk text); the disk file is never
    /// written. A mismatched snapshot is discarded and reported as a warning.
    fn hot_exit_restore_workspace(&self) -> HotExitRestoreReport {
        let mut report = HotExitRestoreReport::default();
        let Some(root) = self.workspace_root_path() else {
            return report;
        };
        let app_data_dir = self.hot_exit_app_data_dir();
        let restore = match hot_exit::restore(&app_data_dir, &root) {
            Ok(Some(restore)) => restore,
            // No snapshot, corrupt file, foreign root or I/O failure: recovery
            // is skipped and startup continues normally.
            Ok(None) | Err(_) => return report,
        };

        for path in restore.missing_files {
            report.warnings.push(format!(
                "Unsaved edits for '{path}' were not restored because the file no longer exists."
            ));
        }
        for buffer in restore.buffers {
            match self.hot_exit_restore_buffer(&root, &buffer) {
                Ok(Some(snapshot)) => report.restored.push(snapshot),
                Ok(None) => {}
                Err(warning) => report.warnings.push(warning),
            }
        }

        if report.restored.is_empty() {
            // Every entry was stale or missing: remove the snapshot so the
            // same warning is not raised on every start.
            let _ = hot_exit::cleanup_workspace(&app_data_dir, &root);
        } else {
            // Replace the snapshot with the buffers that actually restored,
            // which also drops discarded entries and refreshes the digests.
            self.hot_exit_save_sync();
        }
        self.hot_exit_prune_stale();
        report
    }

    fn hot_exit_restore_buffer(
        &self,
        root: &std::path::Path,
        buffer: &hot_exit::HotExitBuffer,
    ) -> Result<Option<BufferSnapshotDto>, String> {
        let changed = format!(
            "Unsaved edits for '{}' were discarded because the file changed on disk.",
            buffer.path
        );
        let changed_since = hot_exit::disk_changed(root, buffer).unwrap_or(true);
        if changed_since {
            return Err(changed);
        }

        let opened = match self.with_workspace(|workspace| workspace.open_file(&buffer.path)) {
            Ok(opened) => opened,
            Err(_) => {
                return Err(format!(
                    "Unsaved edits for '{}' were discarded because the file could not be reopened.",
                    buffer.path
                ))
            }
        };
        // Never replace a buffer that already holds local edits (for example
        // a restore racing a reopen).
        if opened.dirty {
            return Ok(None);
        }
        self.hot_exit_record_digest(&root.join(opened.path.as_str()), &opened.text);

        // Compare the text that `open_file` actually read with the digest in
        // the snapshot. This closes the window between `disk_changed` and the
        // read: a file rewritten in that gap is discarded, not overlaid.
        let disk_matches = buffer
            .disk_digest
            .as_deref()
            .is_some_and(|expected| hot_exit::digest_bytes(opened.text.as_bytes()) == expected);
        if !disk_matches {
            let _ = self.with_workspace(|workspace| workspace.close_buffer(&opened.buffer_id));
            return Err(changed);
        }
        if opened.text == buffer.text {
            // Nothing dirty to replay; the snapshot entry was stale.
            return Ok(None);
        }

        let change = hot_exit_replace_all(&opened.text, &buffer.text);
        if self
            .with_workspace(|workspace| {
                workspace.apply_change(&opened.buffer_id, opened.version, &[change])
            })
            .is_err()
        {
            let _ = self.with_workspace(|workspace| workspace.close_buffer(&opened.buffer_id));
            return Err(format!(
                "Unsaved edits for '{}' could not be replayed and were discarded.",
                buffer.path
            ));
        }
        if let Some(selection) = buffer.selection.clone() {
            let _ = self
                .with_workspace(|workspace| workspace.set_selection(&opened.buffer_id, selection));
        }
        match self.with_workspace(|workspace| workspace.buffer(&opened.buffer_id)) {
            Ok(snapshot) => Ok(Some(snapshot)),
            Err(_) => Ok(None),
        }
    }

    /// Restore and publish: one `BufferSnapshot` per recovered buffer plus a
    /// warning toast for every snapshot that was discarded.
    fn publish_hot_exit_restore(&self, request_id: Option<skarn_protocol::RequestId>) {
        let report = self.hot_exit_restore_workspace();
        for buffer in report.restored {
            self.record_event(FrontendEvent::BufferSnapshot(buffer), request_id.clone());
        }
        for warning in report.warnings {
            self.record_event(
                FrontendEvent::Toast(ToastDto {
                    severity: ToastSeverity::Warning,
                    message: warning,
                }),
                request_id.clone(),
            );
        }
    }

    /// Record the disk digest after a buffer was opened or saved, so the next
    /// snapshot needs no extra disk read.
    fn hot_exit_record_buffer_digest(&self, buffer: &BufferSnapshotDto) {
        if let Some(root) = self.workspace_root_path() {
            let absolute = root.join(buffer.path.as_str());
            self.hot_exit_record_digest(&absolute, &buffer.text);
        }
    }

    /// `KeepBufferEdits` makes the current disk text the saved baseline; the
    /// digest must follow it, or a later restore would misjudge the disk.
    fn hot_exit_keep_buffer_digest(&self, buffer: &BufferSnapshotDto) {
        let Some(root) = self.workspace_root_path() else {
            return;
        };
        let absolute = root.join(buffer.path.as_str());
        if buffer.dirty {
            match std::fs::read(&absolute) {
                Ok(bytes) => {
                    self.hot_exit_store_digest(absolute, Some(hot_exit::digest_bytes(&bytes)))
                }
                Err(_) => self.hot_exit_store_digest(absolute, None),
            }
        } else {
            self.hot_exit_record_digest(&absolute, &buffer.text);
        }
    }

    #[cfg(test)]
    fn hot_exit_flush(&self) {
        self.hot_exit_writer.flush(Duration::from_secs(10));
    }

    /// Persist opened workspace folder into `recent_projects` (in memory and,
    /// when a dedicated settings path is configured, in `settings.json`).
    fn record_recent_project(&self, root: &std::path::Path) {
        let now_ms = skarn_ai::now_millis();
        let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let name = skarn_settings::project_basename(&canonical);
        let path_str = skarn_fs::display_path(&canonical);
        if self.preferences_path.is_some() {
            if let Ok(mut settings) = self.layout_store.load_settings() {
                settings.record_recent_project(&canonical, now_ms);
                let dtos: Vec<RecentProjectDto> = settings
                    .recent_projects
                    .iter()
                    .map(|p| RecentProjectDto {
                        path: skarn_fs::strip_verbatim_prefix(&p.path).into_owned(),
                        name: p.name.clone(),
                        last_opened_at: p.last_opened_at,
                    })
                    .collect();
                let _ = self.layout_store.save_settings(&settings);
                *self
                    .recent_projects
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = dtos;
                return;
            }
        }
        let mut guard = self
            .recent_projects
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let norm_new = skarn_fs::strip_verbatim_prefix(path_str.trim())
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        guard.retain(|entry| {
            skarn_fs::strip_verbatim_prefix(entry.path.trim())
                .replace('\\', "/")
                .trim_end_matches('/')
                .to_ascii_lowercase()
                != norm_new
        });
        guard.insert(
            0,
            RecentProjectDto {
                path: path_str,
                name,
                last_opened_at: now_ms,
            },
        );
        guard.truncate(skarn_settings::MAX_RECENT_PROJECTS);
    }

    /// Attach a workspace root: the service for the explorer/editor/Git and
    /// the agent engine's tool root move together, so "open a folder" means
    /// one thing for the whole app.
    fn attach_workspace(&self, root: PathBuf) -> Result<(), WorkspaceError> {
        // A root change must not lose or leak the previous root's recovery
        // data: write its remaining dirty buffers (or clear the snapshot when
        // the old workspace is clean) before its buffers disappear.
        self.hot_exit_save_sync();
        let workspace = Workspace::open(root)?;
        // A terminal is rooted at the workspace it was opened in; switching
        // roots kills every session (and its process tree) before the new
        // workspace becomes visible.
        self.terminals.close_all();
        // The old root's servers must die before the new workspace becomes
        // visible; `reset_lsp` also invalidates any event still in flight.
        self.reset_lsp();
        let root = workspace.root().to_path_buf();
        let ws_id = workspace_id_for(&root);
        self.record_recent_project(&root);
        let is_trusted = self
            .layout_store
            .load_settings()
            .map(|s| s.is_workspace_trusted(&root))
            .unwrap_or(false);
        self.trust.set_trusted(is_trusted);
        if !is_trusted {
            self.sessions.revoke_live_trust();
        }
        let overrides = load_workspace_overrides(&self.hot_exit_app_data_dir(), &ws_id);
        self.trust.set_workspace_local_only(overrides.local_only);
        self.sessions
            .set_workspace_provider_order(overrides.provider_order);
        self.refresh_decision_view_in_memory();
        self.sessions().set_workspace_root(Some(root.clone()));
        self.plane_updater.set_workspace_root(Some(root.clone()));
        let rules_dto = self.sessions.load_and_cache_rules(&root, is_trusted);
        self.record_event(FrontendEvent::RulesLoaded(rules_dto), None);
        *self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(workspace);
        *self
            .workspace_root
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(root);
        *self
            .active_buffer
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        self.hot_exit_digests
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
        Ok(())
    }

    /// Close the open folder: no buffers, no language servers, no
    /// diagnostics. The bootstrap then reports the no-workspace state.
    fn detach_workspace(&self) {
        // Snapshot the remaining dirty buffers before they disappear; a clean
        // workspace removes its snapshot instead of leaving a stale one.
        self.hot_exit_save_sync();
        self.terminals.close_all();
        self.reset_lsp();
        self.trust.set_workspace_local_only(None);
        let global_trusted = self
            .layout_store
            .load_settings()
            .map(|s| s.agent.workspace_trusted)
            .unwrap_or(false);
        self.trust.set_trusted(global_trusted);
        self.sessions.set_workspace_provider_order(None);
        self.refresh_decision_view_in_memory();
        self.sessions().set_workspace_root(None);
        self.plane_updater.set_workspace_root(None);
        *self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        *self
            .workspace_root
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        self.hot_exit_digests
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
    }

    /// Invalidate and drop the language-server bridge. The epoch bump makes
    /// any event the old manager already queued a no-op.
    fn reset_lsp(&self) {
        self.lsp_epoch.fetch_add(1, Ordering::SeqCst);
        let previous = self
            .lsp
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(bridge) = previous {
            bridge.shutdown();
        }
    }

    /// The live bridge's diagnostics and server states (empty before the
    /// first editor command started it).
    fn lsp_snapshot(
        &self,
    ) -> (
        Vec<skarn_protocol::DiagnosticDto>,
        Vec<skarn_protocol::LspServerStateDto>,
    ) {
        let guard = self.lsp.lock().unwrap_or_else(|poison| poison.into_inner());
        match guard.as_ref() {
            Some(bridge) => (bridge.diagnostics(), bridge.server_states()),
            None => (Vec::new(), Vec::new()),
        }
    }

    /// Map a workspace-service failure onto the wire error shape.
    fn workspace_error(error: WorkspaceError) -> ProtocolErrorDto {
        ProtocolErrorDto {
            code: error.code.into(),
            message: error.message,
            retryable: error.code == "stale_buffer_version" || error.code == "io_error",
            ..Default::default()
        }
    }

    /// The typed error every workspace command answers before a folder is open.
    fn no_workspace_error() -> ProtocolErrorDto {
        ProtocolErrorDto {
            code: "no_workspace".into(),
            message: "Open a folder first.".into(),
            retryable: false,
            ..Default::default()
        }
    }

    /// Run `action` against the open workspace, or answer the typed
    /// `no_workspace` error the empty states already handle.
    fn with_workspace<T>(
        &self,
        action: impl FnOnce(&Workspace) -> Result<T, WorkspaceError>,
    ) -> Result<T, ProtocolErrorDto> {
        let guard = self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match guard.as_ref() {
            Some(workspace) => action(workspace).map_err(Self::workspace_error),
            None => Err(Self::no_workspace_error()),
        }
    }

    /// Run a Git command against the active session's effective workspace root
    /// (its linked worktree when isolated, otherwise the open workspace).
    fn with_effective_git_workspace<T>(
        &self,
        action: impl FnOnce(&Workspace) -> Result<T, WorkspaceError>,
    ) -> Result<T, ProtocolErrorDto> {
        if let Some(root) = self.sessions.active_worktree_root() {
            let ws = Workspace::open(root).map_err(Self::workspace_error)?;
            return action(&ws).map_err(Self::workspace_error);
        }
        self.with_workspace(action)
    }

    /// Canonical effective workspace root for the active session.
    pub fn active_effective_workspace_root(&self) -> Option<PathBuf> {
        self.sessions
            .active_effective_workspace_root()
            .or_else(|| self.workspace_root_path())
    }

    /// Access the Skarn-managed Git worktree manager rooted under `app_data_dir/worktrees`.
    pub fn worktree_manager(&self) -> skarn_git::WorktreeManager {
        self.sessions.worktree_manager()
    }

    /// Prepare one interactive search: read the root without the workspace
    /// mutex, then cancel the search already running on that root.
    ///
    /// Cancelling here — before any lock is taken — is what lets a second
    /// query stop a stale monorepo scan. The running scan notices the token
    /// and returns, so the request never queues behind the whole scan.
    fn prepare_search(&self) -> Result<(PathBuf, WorkspaceId, u64), ProtocolErrorDto> {
        let root = self
            .workspace_root_hint()
            .ok_or_else(Self::no_workspace_error)?;
        // Take the generation before cancelling so a result that finishes
        // after this point can tell it has already been superseded.
        let epoch = self.search_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        skarn_fs::search::cancel_interactive_search(&root);
        let workspace_id = workspace_id_for(&root);
        Ok((root, workspace_id, epoch))
    }

    /// Run one search off the workspace mutex and publish its hits only while
    /// this request is still the newest and the same workspace is open. A
    /// superseded search is silent: the newer request owns the panel, so the
    /// old reply is not an error.
    fn run_search(
        &self,
        request_id: RequestId,
        query: &skarn_protocol::SearchQueryDto,
    ) -> Result<CommandResultDto, ProtocolErrorDto> {
        let (root, workspace_id, epoch) = self.prepare_search()?;
        match crate::workspace::search_root(&root, query).map_err(Self::workspace_error) {
            Ok(results) => {
                let still_current = self.search_epoch.load(Ordering::SeqCst) == epoch;
                if still_current
                    && self
                        .current_workspace_id()
                        .as_ref()
                        .map(WorkspaceId::as_str)
                        == Some(workspace_id.as_str())
                {
                    self.record_event(FrontendEvent::SearchResults(results), Some(request_id));
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            Err(error) if error.code == "search_cancelled" => {
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            Err(error) => Err(error),
        }
    }

    /// Run a git network operation with only an owned repository handle: the
    /// workspace guard is dropped before the call, so a 180 s fetch/pull/push
    /// no longer queues save/tree/search behind it. The result is published
    /// only when the workspace did not change while the operation ran.
    fn run_git_network<T>(
        &self,
        action: impl FnOnce(&crate::workspace::GitNetwork) -> Result<T, WorkspaceError>,
    ) -> Result<Option<T>, ProtocolErrorDto> {
        let handle = self.with_workspace(|workspace| Ok(workspace.git_network()))?;
        let workspace_id = workspace_id_for(handle.root());
        let value = action(&handle).map_err(Self::workspace_error)?;
        if self
            .current_workspace_id()
            .as_ref()
            .map(WorkspaceId::as_str)
            != Some(workspace_id.as_str())
        {
            return Ok(None);
        }
        Ok(Some(value))
    }

    pub fn explorer_with_workspace<T>(
        &self,
        id: &str,
        action: impl FnOnce(&Workspace) -> Result<T, String>,
    ) -> Result<T, String> {
        let guard = self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let workspace = guard.as_ref().ok_or("Open a folder first.")?;
        if workspace_id_for(workspace.root()).as_str() != id {
            return Err("The active workspace changed. Try again.".into());
        }
        action(workspace)
    }

    pub fn explorer_publish(
        &self,
        workspace_id: &str,
        closed: Vec<skarn_protocol::BufferSnapshotDto>,
    ) {
        if self.current_workspace_id().as_ref().map(|id| id.as_str()) != Some(workspace_id) {
            return;
        }
        for buffer in closed {
            self.forget_closed_buffer(&buffer.buffer_id);
            if let Some(root) = self.workspace_root_path() {
                let absolute = root.join(buffer.path.as_str());
                self.with_lsp(|bridge| {
                    bridge.close(absolute.clone());
                    bridge.unbind_buffer(&absolute);
                });
            }
        }
        self.record_event(
            FrontendEvent::BootstrapState(Box::new(self.bootstrap())),
            None,
        );
    }

    /// Record a buffer as the user's active one, but only if it is actually
    /// open. The bootstrap then reports it instead of path order.
    fn set_active_buffer(&self, buffer_id: &skarn_protocol::BufferId) {
        let open = self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .map(|workspace| workspace.buffer(buffer_id).is_ok())
            .unwrap_or(false);
        if open {
            *self
                .active_buffer
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(buffer_id.clone());
        }
    }

    /// After a close, drop a stale selection so the next bootstrap falls back
    /// to the first remaining buffer.
    fn forget_closed_buffer(&self, buffer_id: &skarn_protocol::BufferId) {
        let mut active = self
            .active_buffer
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if active.as_ref() == Some(buffer_id) {
            *active = None;
        }
    }

    /// The open workspace's canonical root, if any.
    fn workspace_root_path(&self) -> Option<PathBuf> {
        let guard = self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard
            .as_ref()
            .map(|workspace| workspace.root().to_path_buf())
    }

    /// The same root read from the lock-free mirror. Use this when the caller
    /// must act *before* taking the workspace mutex (search cancel, git
    /// network); attach/detach keep it in step with `workspace`.
    fn workspace_root_hint(&self) -> Option<PathBuf> {
        self.workspace_root
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Address an LSP position request at the buffer's absolute path. The
    /// document must already be open in the manager (the tab's OpenFile did
    /// it); an unknown buffer is a silent no-op.
    fn request_lsp(
        &self,
        buffer_id: &skarn_protocol::BufferId,
        action: impl FnOnce(&LspBridge, PathBuf),
    ) {
        let Ok(snapshot) = self.with_workspace(|workspace| workspace.buffer(buffer_id)) else {
            return;
        };
        if let Some(root) = self.workspace_root_path() {
            let absolute = root.join(snapshot.path.as_str());
            self.with_lsp(|bridge| action(bridge, absolute));
        }
    }

    /// Run `action` against the language-server bridge, starting it on first
    /// use (it needs an `AppHandle` to emit through). A missing server is the
    /// manager's story to tell (one toast), never a command failure.
    fn with_lsp(&self, action: impl FnOnce(&LspBridge)) {
        let _ = self.with_lsp_result(action);
    }

    /// [`Self::with_lsp`] with a value. `None` means no workspace was open.
    fn with_lsp_result<T>(&self, action: impl FnOnce(&LspBridge) -> T) -> Option<T> {
        // Untrusted workspaces must never auto-spawn language servers.
        if !self.trust.is_trusted() {
            return None;
        }
        // A concurrent OpenFolderAt/CloseFolder can race this lazy start.
        // Re-check the root and epoch under the bridge lock: once we hold it,
        // `reset_lsp` cannot run, so a bridge we create here belongs to the
        // workspace the shell currently reports.
        for _ in 0..3 {
            let root = self.workspace_root_path()?;
            let started_at = self.lsp_epoch.load(Ordering::SeqCst);
            let mut guard = self.lsp.lock().unwrap_or_else(|poison| poison.into_inner());
            if self.workspace_root_path().as_ref() != Some(&root)
                || self.lsp_epoch.load(Ordering::SeqCst) != started_at
            {
                continue;
            }
            if guard.is_none() {
                let log = Arc::clone(&self.log);
                let epoch = Arc::clone(&self.lsp_epoch);
                let emit: crate::lsp_bridge::Emit = Arc::new(move |event| {
                    // A bridge from a workspace that has since been switched or
                    // closed must not record anything against the new epoch.
                    if epoch.load(Ordering::SeqCst) != started_at {
                        return;
                    }
                    log.record(event, None);
                });
                *guard = Some(LspBridge::start_with_paths(
                    root.clone(),
                    emit,
                    self.lsp_paths.clone(),
                ));
            }
            return guard.as_ref().map(action);
        }
        None
    }

    /// Restart one language server for the open workspace.
    fn restart_lsp(
        &self,
        language: &str,
    ) -> Result<skarn_protocol::LspServerStateDto, ProtocolErrorDto> {
        match self.with_lsp_result(|bridge| bridge.restart(language)) {
            Some(result) => result,
            None => Err(ProtocolErrorDto {
                code: "no_workspace".into(),
                message: "Open a folder first.".into(),
                retryable: false,
                ..Default::default()
            }),
        }
    }

    /// The id the frontend's envelope context should carry right now.
    fn current_workspace_id(&self) -> Option<WorkspaceId> {
        let guard = self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard
            .as_ref()
            .map(|workspace| workspace_id_for(workspace.root()))
    }

    /// Core epoch accessor retained for reconnect/event adapter wiring.
    #[allow(dead_code)]
    pub fn core_instance_id(&self) -> CoreInstanceId {
        self.log.core_instance_id()
    }

    /// The Z3 seams the boot probe and tests reach in through.
    pub fn event_log(&self) -> Arc<EventLog> {
        Arc::clone(&self.log)
    }
    pub fn sessions(&self) -> Arc<SessionEngine> {
        Arc::clone(&self.sessions)
    }
    fn enrich_plane_descriptor(
        &self,
        mut desc: skarn_protocol::PlaneDescriptor,
    ) -> skarn_protocol::PlaneDescriptor {
        if desc.id.is_native_skarn() {
            desc.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
            return desc;
        }
        if !desc.available {
            desc.auth_state = skarn_protocol::PlaneAuthState::NotInstalled;
            desc.models.clear();
            desc.slash_commands.clear();
            desc.account_label = None;
            return desc;
        }
        let cached = self.plane_updater.cached_discovery(&desc.id);
        let update = self.plane_updater.update_for(&desc.id);
        match (cached, update) {
            (Some(c), Some(u)) => {
                if c.auth_state != skarn_protocol::PlaneAuthState::Unknown
                    || u.auth_state == skarn_protocol::PlaneAuthState::Unknown
                {
                    desc.auth_state = c.auth_state;
                    desc.models = c.models;
                    desc.account_label = c.account_label;
                    desc.slash_commands = if !c.slash_commands.is_empty() {
                        c.slash_commands
                    } else {
                        u.slash_commands
                    };
                } else {
                    desc.auth_state = u.auth_state;
                    desc.models = u.available_models;
                    desc.account_label = u.account_label;
                    desc.slash_commands = if !u.slash_commands.is_empty() {
                        u.slash_commands
                    } else {
                        c.slash_commands
                    };
                }
            }
            (Some(c), None) => {
                desc.auth_state = c.auth_state;
                desc.models = c.models;
                desc.account_label = c.account_label;
                desc.slash_commands = c.slash_commands;
            }
            (None, Some(u)) => {
                desc.auth_state = u.auth_state;
                desc.models = u.available_models;
                desc.account_label = u.account_label;
                desc.slash_commands = u.slash_commands;
            }
            (None, None) => {}
        }
        if matches!(
            desc.auth_state,
            skarn_protocol::PlaneAuthState::AuthRequired
                | skarn_protocol::PlaneAuthState::NotInstalled
        ) {
            desc.models.clear();
            desc.slash_commands.clear();
            desc.account_label = None;
        }
        desc
    }
    fn plane_descriptor(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> Option<skarn_protocol::PlaneDescriptor> {
        self.sessions
            .planes()
            .get(plane_id)
            .map(|p| self.enrich_plane_descriptor(p.descriptor()))
    }
    fn is_plane_ready(desc: &skarn_protocol::PlaneDescriptor) -> bool {
        desc.available
            && !matches!(
                desc.auth_state,
                skarn_protocol::PlaneAuthState::AuthRequired
                    | skarn_protocol::PlaneAuthState::NotInstalled
            )
    }
    /// Resolve `(resolved_plane_id, matched_requested)` for session creation.
    /// Falls back cleanly to `native_skarn` when the requested or persisted plane
    /// is unregistered, uninstalled, or `AuthRequired`.
    fn resolve_session_creation_plane(
        &self,
        explicit_plane: Option<&skarn_protocol::PlaneId>,
    ) -> (skarn_protocol::PlaneId, bool) {
        let candidate = explicit_plane.cloned().or_else(|| {
            let raw = self
                .settings
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .last_execution_plane
                .clone()?;
            skarn_protocol::PlaneId::new(raw).ok()
        });
        let Some(requested) = candidate else {
            return (skarn_protocol::PlaneId::native_skarn(), true);
        };
        if requested.is_native_skarn() {
            return (skarn_protocol::PlaneId::native_skarn(), true);
        }
        if self
            .plane_descriptor(&requested)
            .is_some_and(|desc| Self::is_plane_ready(&desc))
        {
            (requested, true)
        } else {
            (skarn_protocol::PlaneId::native_skarn(), false)
        }
    }
    /// Return the effective default execution plane seeded from persisted
    /// `settings.last_execution_plane`, falling back to `native_skarn` when
    /// uninstalled or `AuthRequired`.
    pub fn effective_default_plane(&self) -> skarn_protocol::PlaneId {
        self.resolve_session_creation_plane(None).0
    }
    /// Persist the last-selected execution plane in `settings.json` without
    /// creating a session.
    pub fn set_last_execution_plane(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> Result<BootstrapState, ProtocolErrorDto> {
        self.apply_settings_update(
            SettingsPatchDto {
                last_execution_plane: Some(plane_id.as_str().to_owned()),
                ..Default::default()
            },
            None,
        )
    }
    fn guard_plane_usage_snapshot(
        &self,
        mut snap: skarn_protocol::PlaneUsageSnapshotDto,
    ) -> skarn_protocol::PlaneUsageSnapshotDto {
        if snap.plane_id.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
            let desc = self.plane_descriptor(&snap.plane_id);
            let is_authenticated = desc
                .as_ref()
                .is_some_and(|d| d.auth_state == skarn_protocol::PlaneAuthState::Authenticated);
            let has_login_prompt = snap
                .note
                .as_deref()
                .is_some_and(|n| n.to_ascii_lowercase().contains("agy acp --login"));
            if is_authenticated
                && (snap.status == skarn_protocol::PlaneUsageStatus::AuthRequired
                    || has_login_prompt)
            {
                snap.status = skarn_protocol::PlaneUsageStatus::Unavailable;
                snap.groups.clear();
                if snap.plan_label.is_none() {
                    snap.plan_label = desc.and_then(|d| {
                        d.account_label
                            .filter(|l| !l.eq_ignore_ascii_case("Google OAuth (isolated)"))
                    });
                }
                snap.note = Some("Quota meter unavailable in isolated ACP mode".to_owned());
            }
        }
        snap
    }
    fn finalize_new_session(
        &self,
        session_id: &SessionId,
        explicit_plane: Option<skarn_protocol::PlaneId>,
        model_id: Option<String>,
        reasoning_effort: Option<String>,
    ) -> Result<(), ProtocolErrorDto> {
        let (resolved_plane, matched_requested) =
            self.resolve_session_creation_plane(explicit_plane.as_ref());
        if !resolved_plane.is_native_skarn() {
            self.sessions
                .set_session_plane(session_id, resolved_plane)?;
        }
        if matched_requested {
            if let Some(trimmed_model) =
                model_id.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                self.sessions.set_active_session_model(trimmed_model);
            }
        }
        if let Some(effort) = reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.sessions
                .set_session_reasoning_effort(session_id, Some(effort.to_owned()))?;
        }
        Ok(())
    }
    /// List all registered execution planes (`NativeSkarn` first, then sorted by id).
    pub fn available_planes(&self) -> Vec<skarn_protocol::PlaneDescriptor> {
        self.sessions
            .available_planes()
            .into_iter()
            .map(|d| self.enrich_plane_descriptor(d))
            .collect()
    }
    /// Return the current cached, secret-free usage snapshots across all registered planes.
    pub fn plane_usage_map(
        &self,
    ) -> std::collections::BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUsageSnapshotDto>
    {
        self.sessions
            .plane_usage_map()
            .into_iter()
            .map(|(id, snap)| (id, self.guard_plane_usage_snapshot(snap)))
            .collect()
    }
    /// Return the current cached, secret-free usage snapshot for a single plane.
    pub fn plane_usage(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> skarn_protocol::PlaneUsageSnapshotDto {
        self.guard_plane_usage_snapshot(self.sessions.plane_usage(plane_id))
    }
    /// Trigger a non-blocking TTL-cached background usage refresh (`force = false`).
    /// Coalesces with any in-flight probe and honors `USAGE_CACHE_TTL` (60s).
    pub fn refresh_plane_usage_if_stale(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> Result<(), ProtocolErrorDto> {
        self.sessions.refresh_plane_usage(
            self.event_log(),
            plane_id,
            false,
            self.workspace_root_path(),
        )
    }
    /// Access the external plane CLI updater (used by offline tests to inject fake CLIs/URLs).
    pub fn plane_updater(&self) -> Arc<crate::plane_updater::PlaneUpdater> {
        Arc::clone(&self.plane_updater)
    }
    /// Return the current cached external plane CLI version/update status map.
    pub fn plane_updates_map(
        &self,
    ) -> std::collections::BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUpdateInfoDto>
    {
        self.plane_updater.snapshot()
    }
    /// Return the current cached external plane CLI install state map.
    pub fn plane_installs_map(
        &self,
    ) -> std::collections::BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneInstallState>
    {
        self.plane_installer.snapshot()
    }
    /// Resolve a plane descriptor by id, falling back to `NativeSkarn` when unavailable.
    pub fn resolve_plane(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> skarn_protocol::PlaneDescriptor {
        let desc = self
            .sessions
            .planes()
            .resolve_for_session(plane_id)
            .map(|r| r.plane.descriptor())
            .unwrap_or_else(|_| skarn_protocol::PlaneDescriptor::native_skarn());
        self.enrich_plane_descriptor(desc)
    }
    /// Resolve the active execution plane descriptor for `session_id`.
    pub fn session_plane(
        &self,
        session_id: &skarn_protocol::SessionId,
    ) -> skarn_protocol::PlaneDescriptor {
        let desc = self
            .sessions
            .resolve_session_plane(session_id)
            .map(|r| r.plane.descriptor())
            .unwrap_or_else(|_| skarn_protocol::PlaneDescriptor::native_skarn());
        self.enrich_plane_descriptor(desc)
    }

    /// Cancel a single running subagent by ID without killing its siblings or parent turn.
    pub fn cancel_subagent(&self, id: &str) -> bool {
        self.sessions.cancel_subagent(id)
    }

    /// Return the normalized list of persisted trusted workspace paths.
    pub fn trusted_workspaces(&self) -> Vec<PathBuf> {
        self.layout_store
            .load_settings()
            .map(|s| s.trusted_workspaces)
            .unwrap_or_default()
    }

    /// Return `true` if `path` is present in the persisted `trusted_workspaces` list
    /// (canonicalized and stripped of Windows `\\?\` prefix).
    pub fn is_workspace_trusted(&self, path: &Path) -> bool {
        self.layout_store
            .load_settings()
            .map(|s| s.is_workspace_trusted(path))
            .unwrap_or(false)
    }

    /// Persist trust for `path` in `trusted_workspaces` and unlock live permissions
    /// immediately if `path` is the currently attached workspace.
    pub fn trust_workspace(&self, path: &Path) -> Result<BootstrapState, ProtocolErrorDto> {
        let _settings_io = self
            .settings_io_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut settings = self
            .layout_store
            .load_settings()
            .map_err(|error| ProtocolErrorDto {
                code: "settings_load_failed".into(),
                message: format!("Failed to load settings: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        let normalized = settings.trust_workspace(path);
        let is_active = self
            .workspace_root_path()
            .is_some_and(|root| skarn_decision::same_path(&root, &normalized));
        if is_active {
            self.trust.set_trusted(true);
            self.sessions.set_queue_allowed(true);
        }
        self.layout_store
            .save_settings(&settings)
            .map_err(|error| ProtocolErrorDto {
                code: "settings_save_failed".into(),
                message: format!("Failed to persist workspace trust: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        drop(_settings_io);
        self.sync_decision_settings_view(&settings);
        if is_active {
            if let Some(root) = self.workspace_root_path() {
                let rules_dto = self.sessions.load_and_cache_rules(&root, true);
                self.record_event(FrontendEvent::RulesLoaded(rules_dto), None);
            }
        }
        let snapshot = self.bootstrap();
        self.record_event(
            FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
            None,
        );
        Ok(snapshot)
    }

    /// Revoke persisted trust for `path` and immediately downgrade live trust
    /// (stopping LSP servers and clamping unsafe modes) if `path` is active.
    pub fn revoke_workspace_trust(&self, path: &Path) -> Result<BootstrapState, ProtocolErrorDto> {
        let _settings_io = self
            .settings_io_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut settings = self
            .layout_store
            .load_settings()
            .map_err(|error| ProtocolErrorDto {
                code: "settings_load_failed".into(),
                message: format!("Failed to load settings: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        settings.revoke_workspace_trust(path);
        let normalized = skarn_settings::normalize_workspace_path(path);
        let is_active = self
            .workspace_root_path()
            .is_some_and(|root| skarn_decision::same_path(&root, &normalized));
        if is_active {
            self.trust.set_trusted(false);
            self.sessions.revoke_live_trust();
            self.reset_lsp();
        }
        self.layout_store
            .save_settings(&settings)
            .map_err(|error| ProtocolErrorDto {
                code: "settings_save_failed".into(),
                message: format!("Failed to revoke workspace trust: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        drop(_settings_io);
        self.sync_decision_settings_view(&settings);
        if is_active {
            if let Some(root) = self.workspace_root_path() {
                let rules_dto = self.sessions.load_and_cache_rules(&root, false);
                self.record_event(FrontendEvent::RulesLoaded(rules_dto), None);
            }
        }
        let snapshot = self.bootstrap();
        self.record_event(
            FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
            None,
        );
        Ok(snapshot)
    }

    /// Return the global default permission mode from `settings.json`.
    pub fn default_permission_mode(&self) -> skarn_protocol::AgentModeDto {
        permission_mode_to_dto(
            self.layout_store
                .load_settings()
                .map(|s| s.agent.default_permission_mode)
                .unwrap_or(skarn_decision::PermissionMode::Review),
        )
    }

    /// Return the persisted permission mode override for the active workspace, if any.
    pub fn workspace_permission_mode(&self) -> Option<skarn_protocol::AgentModeDto> {
        let ws_id = self.current_workspace_id()?;
        load_workspace_overrides(&self.hot_exit_app_data_dir(), &ws_id).permission_mode
    }

    /// Return the effective permission mode for the current workspace (or global default),
    /// clamping `Auto` / `Autopilot` to `Review` whenever an open workspace is untrusted.
    pub fn effective_permission_mode(&self) -> skarn_protocol::AgentModeDto {
        let stored = self
            .workspace_permission_mode()
            .unwrap_or_else(|| self.default_permission_mode());
        let has_workspace = self.workspace_root_path().is_some();
        if has_workspace
            && !self.trust.is_trusted()
            && matches!(
                stored,
                skarn_protocol::AgentModeDto::Auto | skarn_protocol::AgentModeDto::Autopilot
            )
        {
            skarn_protocol::AgentModeDto::Review
        } else {
            stored
        }
    }

    /// Persist the permission mode for the currently open workspace (or update the global
    /// default when in Scratch / No Project mode). Refuses `Auto` / `Autopilot` only while
    /// a workspace folder IS open and untrusted.
    pub fn set_permission_mode(
        &self,
        mode: skarn_protocol::AgentModeDto,
    ) -> Result<skarn_protocol::AgentModeDto, ProtocolErrorDto> {
        let elevated = matches!(
            mode,
            skarn_protocol::AgentModeDto::Auto | skarn_protocol::AgentModeDto::Autopilot
        );
        let ws_id = self.current_workspace_id();
        if elevated && ws_id.is_some() && !self.trust.is_trusted() {
            return Err(ProtocolErrorDto {
                code: "workspace_untrusted".into(),
                message: "Trust this workspace before enabling Auto or Autopilot.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        if let Some(ws_id) = ws_id {
            let mut overrides = load_workspace_overrides(&self.hot_exit_app_data_dir(), &ws_id);
            overrides.permission_mode = Some(mode);
            save_workspace_overrides(&self.hot_exit_app_data_dir(), &ws_id, &overrides).map_err(
                |error| ProtocolErrorDto {
                    code: "settings_save_failed".into(),
                    message: format!("Failed to save workspace permission mode: {error}"),
                    retryable: true,
                    ..Default::default()
                },
            )?;
        } else {
            let _settings_io = self
                .settings_io_lock
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let mut settings =
                self.layout_store
                    .load_settings()
                    .map_err(|error| ProtocolErrorDto {
                        code: "settings_load_failed".into(),
                        message: format!("Failed to load settings: {error}"),
                        retryable: true,
                        ..Default::default()
                    })?;
            settings.agent.default_permission_mode = permission_mode_from_dto_state(mode);
            self.layout_store
                .save_settings(&settings)
                .map_err(|error| ProtocolErrorDto {
                    code: "settings_save_failed".into(),
                    message: format!("Failed to save default permission mode: {error}"),
                    retryable: true,
                    ..Default::default()
                })?;
        }
        self.sessions.set_live_permission_mode(mode);
        Ok(mode)
    }

    /// Queue a mid-flight steering note to be injected cleanly before the next agent round.
    pub fn submit_user_question_answer(
        &self,
        answer: crate::events::SubmitUserQuestionAnswer,
    ) -> Result<(), ProtocolErrorDto> {
        let question_id = answer.question_id.clone();
        self.sessions.submit_user_question_answer(answer)?;
        self.log.consume_user_question(&question_id);
        Ok(())
    }

    pub fn queue_steering_note(
        &self,
        session_id: &skarn_protocol::SessionId,
        text: String,
    ) -> Option<crate::sessions::QueuedSteeringNote> {
        self.sessions.queue_steering_note(session_id, text)
    }

    /// Cancel a queued mid-flight steering note before it is injected.
    pub fn cancel_steering_note(
        &self,
        session_id: &skarn_protocol::SessionId,
        note_id: &str,
    ) -> bool {
        self.sessions.cancel_steering_note(session_id, note_id)
    }

    /// Snapshot pending mid-flight steering notes for `session_id`.
    pub fn queued_steering_notes(
        &self,
        session_id: &skarn_protocol::SessionId,
    ) -> Vec<crate::sessions::QueuedSteeringNote> {
        self.sessions.queued_steering_notes(session_id)
    }

    /// Return `true` only when `session_id` has an active turn on a steer-capable
    /// plane and is not parked on an approval or interactive question.
    pub fn can_steer_session(&self, session_id: &skarn_protocol::SessionId) -> bool {
        self.sessions.can_steer_session(session_id)
    }

    /// Drain steering notes left unconsumed when the previous turn ended, errored,
    /// or was cancelled so the UI can preserve them in the Follow-Up Queue.
    pub fn take_unconsumed_steering_notes(
        &self,
        session_id: &skarn_protocol::SessionId,
    ) -> Vec<crate::sessions::QueuedSteeringNote> {
        self.sessions.take_unconsumed_steering_notes(session_id)
    }

    /// Apply the process-wide active-model selection.
    ///
    /// The shared Agents preference, the persisted gateway setting, the live
    /// session engine, and the published bootstrap must never disagree. This
    /// method is the one write path that keeps those four facts in sync.
    /// `model_id: None` clears the fallback; an explicit per-request model
    /// still takes precedence in [`SessionEngine::resolve_model`].
    pub fn set_active_model_state(
        &self,
        model_id: Option<&str>,
    ) -> Result<Option<String>, ProtocolErrorDto> {
        let requested = match model_id {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(ProtocolErrorDto {
                        code: "invalid_model".into(),
                        message: "The active model id cannot be empty.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                if trimmed.len() > 512 {
                    return Err(ProtocolErrorDto {
                        code: "invalid_model".into(),
                        message: "The active model id is too long.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                Some(trimmed)
            }
            None => None,
        };

        // Resolve catalog aliases (including display names) to the provider's
        // real model id. An id that is not in the catalog is still allowed:
        // custom providers can expose a model only after a manual override.
        let canonical = match requested {
            Some(id) => Some(self.sessions.resolve_model(Some(id))?.id),
            None => None,
        };

        let _settings_io = self
            .settings_io_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut settings = self
            .layout_store
            .load_settings()
            .map_err(|error| ProtocolErrorDto {
                code: "model_selection_failed".into(),
                message: format!("Could not load settings while selecting the model: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        settings.skarn.active_model = canonical.clone();
        self.layout_store
            .save_settings(&settings)
            .map_err(|error| ProtocolErrorDto {
                code: "model_selection_failed".into(),
                message: format!("Could not save the selected model: {error}"),
                retryable: true,
                ..Default::default()
            })?;

        // Persistence succeeded: update the live fallback and active session
        // before publishing the authoritative bootstrap to either window.
        self.sessions.set_active_model_id(canonical.clone());
        if let Some(ref model_id) = canonical {
            self.sessions.set_active_session_model(model_id);
        }
        let snapshot = self.bootstrap();
        self.record_event(FrontendEvent::BootstrapState(Box::new(snapshot)), None);
        Ok(canonical)
    }

    /// Select a non-empty active model and return its canonical provider id.
    pub fn set_active_model(&self, model_id: &str) -> Result<String, ProtocolErrorDto> {
        self.set_active_model_state(Some(model_id))?
            .ok_or_else(|| ProtocolErrorDto {
                code: "invalid_model".into(),
                message: "The active model id cannot be empty.".into(),
                retryable: false,
                ..Default::default()
            })
    }

    /// Persist a session-scoped model ID without mutating the global Native Skarn
    /// BYOK `settings.skarn.active_model` setting (used for external coding planes).
    pub fn set_session_model_only(
        &self,
        session_id: &SessionId,
        model_id: Option<&str>,
    ) -> Result<(), ProtocolErrorDto> {
        self.sessions.set_session_model_only(session_id, model_id)?;
        let snapshot = self.bootstrap();
        self.record_event(FrontendEvent::BootstrapState(Box::new(snapshot)), None);
        Ok(())
    }

    pub fn persist_skarn_connection(
        &self,
        base_url: &str,
        active_model: Option<String>,
    ) -> Result<(), skarn_settings::SkarnError> {
        let mut settings = self.layout_store.load_settings().unwrap_or_default();
        settings.skarn.base_url = base_url.to_owned();
        settings.skarn.active_model = active_model;
        self.layout_store.save_settings(&settings)
    }

    pub fn sync_discovered_active_model(&self, active_model: Option<&str>) {
        if let Some(prefs_path) = &self.preferences_path {
            let _ =
                crate::agents_preferences::sync_selected_model_to_path(prefs_path, active_model);
        }
        if let Some(updated) = self.agent_preferences.sync_in_memory(active_model) {
            self.log
                .emit_runtime_event(RuntimeEvent::AgentPreferencesUpdated(updated));
        }
    }

    pub async fn run_boot_probe(&self) {
        if !self.sessions.key_source().is_test_override() {
            let _ = skarn_settings::keyring::brave_key_get();
        }
        let previous = self.sessions.active_model_id();
        self.sessions.connect_probe(self.event_log()).await;
        let current = self.sessions.active_model_id();
        if current != previous {
            let base_url = self.sessions.base_url();
            let _ = self.persist_skarn_connection(&base_url, current.clone());
            self.sync_discovered_active_model(current.as_deref());
            let snapshot = self.bootstrap();
            self.record_event(FrontendEvent::BootstrapState(Box::new(snapshot)), None);
        }
    }

    /// Apply a validated settings patch through the one persistence seam:
    /// load the full file (so every other section survives), write the new
    /// values atomically, refresh the in-memory view, then publish a
    /// `BootstrapState` event so every consumer re-reads.
    ///
    /// Invalid input is rejected before either disk or memory is touched.
    /// Editor values are range-checked against the skarn-settings
    /// constants, and each keybind must parse with the same grammar the
    /// frontend's keymap uses; accepted keybinds are stored canonically.
    pub fn apply_settings_update(
        &self,
        patch: SettingsPatchDto,
        request_id: Option<skarn_protocol::RequestId>,
    ) -> Result<BootstrapState, ProtocolErrorDto> {
        if patch.reduced_motion.is_none()
            && patch.theme.is_none()
            && patch.editor_font_size.is_none()
            && patch.editor_tab_size.is_none()
            && patch.editor_word_wrap.is_none()
            && patch.keybind_command_palette.is_none()
            && patch.keybind_fuzzy_find.is_none()
            && patch.keybind_toggle_chat.is_none()
            && patch.keybind_save.is_none()
            && patch.check_for_updates.is_none()
            && patch.disabled_providers.is_none()
            && patch.workspace_trusted.is_none()
            && patch.local_only.is_none()
            && patch.workspace_local_only.is_none()
            && patch.clear_workspace_local_only.is_none()
            && patch.decision_providers.is_none()
            && patch.plane_binaries.is_none()
            && patch.plane_install_root.is_none()
            && patch.last_execution_plane.is_none()
            && patch.startup_mode.is_none()
        {
            return Err(ProtocolErrorDto {
                code: "invalid_settings_patch".into(),
                message: "Settings update must change at least one field.".into(),
                retryable: false,
                ..Default::default()
            });
        }

        let theme = match patch.theme.as_deref() {
            Some(raw) => {
                let theme = raw.trim();
                match theme {
                    "skarn-dark" | "galaxy" | "dark" | "space-black" | "light" | "system" => {
                        Some(theme.to_owned())
                    }
                    "selora-dark" => Some("skarn-dark".to_owned()), // skarn-v1-migration-compat
                    _ => return Err(ProtocolErrorDto {
                        code: "invalid_settings_theme".into(),
                        message:
                            "Theme must be one of: skarn-dark, galaxy, dark, space-black, light, system."
                                .into(),
                        retryable: false,
                        ..Default::default()
                    }),
                }
            }
            None => None,
        };

        if let Some(font_size) = patch.editor_font_size {
            if !(skarn_settings::EDITOR_FONT_SIZE_MIN..=skarn_settings::EDITOR_FONT_SIZE_MAX)
                .contains(&font_size)
            {
                return Err(ProtocolErrorDto {
                    code: "invalid_settings_editor".into(),
                    message: format!(
                        "Editor font size must be between {} and {} px.",
                        skarn_settings::EDITOR_FONT_SIZE_MIN,
                        skarn_settings::EDITOR_FONT_SIZE_MAX
                    ),
                    retryable: false,
                    ..Default::default()
                });
            }
        }
        if let Some(tab_size) = patch.editor_tab_size {
            if !(skarn_settings::EDITOR_TAB_SIZE_MIN..=skarn_settings::EDITOR_TAB_SIZE_MAX)
                .contains(&tab_size)
            {
                return Err(ProtocolErrorDto {
                    code: "invalid_settings_editor".into(),
                    message: format!(
                        "Editor tab size must be between {} and {}.",
                        skarn_settings::EDITOR_TAB_SIZE_MIN,
                        skarn_settings::EDITOR_TAB_SIZE_MAX
                    ),
                    retryable: false,
                    ..Default::default()
                });
            }
        }

        let command_palette =
            validate_keybind_patch(patch.keybind_command_palette.as_deref(), "command palette")?;
        let fuzzy_find = validate_keybind_patch(patch.keybind_fuzzy_find.as_deref(), "fuzzy find")?;
        let toggle_chat =
            validate_keybind_patch(patch.keybind_toggle_chat.as_deref(), "toggle chat")?;
        let save = validate_keybind_patch(patch.keybind_save.as_deref(), "save")?;

        // Settings > Providers: reject an unknown provider id before disk or
        // memory is touched, then store the known ids deduplicated in the
        // user's order. An empty list is valid and re-enables every provider.
        let disabled_providers = match patch.disabled_providers.as_ref() {
            Some(ids) => {
                let mut kept: Vec<String> = Vec::with_capacity(ids.len());
                for id in ids {
                    if !skarn_settings::is_known_provider(id) {
                        return Err(ProtocolErrorDto {
                            code: "invalid_settings_providers".into(),
                            message: format!(
                                "Unknown provider id \"{id}\". Known providers: {}.",
                                skarn_settings::KNOWN_PROVIDER_IDS.join(", ")
                            ),
                            retryable: false,
                            ..Default::default()
                        });
                    }
                    if !kept.iter().any(|seen| seen == id) {
                        kept.push(id.clone());
                    }
                }
                Some(kept)
            }
            None => None,
        };

        let next_last_execution_plane = match patch.last_execution_plane.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    Some(None)
                } else {
                    let parsed =
                        skarn_protocol::PlaneId::new(trimmed.to_owned()).map_err(|_| {
                            ProtocolErrorDto::new(
                                "invalid_settings_plane",
                                "Execution plane id is invalid.",
                                false,
                            )
                        })?;
                    Some(Some(parsed.as_str().to_owned()))
                }
            }
            None => None,
        };

        let _settings_io = self
            .settings_io_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut settings = self
            .layout_store
            .load_settings()
            .map_err(|error| ProtocolErrorDto {
                code: "settings_load_failed".into(),
                message: format!("Failed to load settings: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        if let Some(reduced_motion) = patch.reduced_motion {
            settings.ui.reduce_motion = reduced_motion;
        }
        if let Some(theme) = theme {
            settings.ui.theme = theme;
        }
        if let Some(font_size) = patch.editor_font_size {
            settings.editor.font_size = font_size;
        }
        if let Some(tab_size) = patch.editor_tab_size {
            settings.editor.tab_size = tab_size;
        }
        if let Some(word_wrap) = patch.editor_word_wrap {
            settings.editor.word_wrap = word_wrap;
        }
        if let Some(binding) = command_palette {
            settings.keybinds.command_palette = binding;
        }
        if let Some(binding) = fuzzy_find {
            settings.keybinds.fuzzy_find = binding;
        }
        if let Some(binding) = toggle_chat {
            settings.keybinds.toggle_chat = binding;
        }
        if let Some(binding) = save {
            settings.keybinds.save = binding;
        }
        if let Some(check) = patch.check_for_updates {
            settings.ui.check_for_updates = check;
        }
        if (patch.workspace_local_only.is_some()
            || patch.clear_workspace_local_only == Some(true)
            || patch.decision_providers.as_ref().is_some_and(|dp| {
                dp.workspace_provider_order.is_some()
                    || dp.clear_workspace_provider_order == Some(true)
            }))
            && self.current_workspace_id().is_none()
        {
            return Err(Self::no_workspace_error());
        }
        let mut decision_changed = patch.local_only.is_some()
            || patch.workspace_local_only.is_some()
            || patch.clear_workspace_local_only == Some(true);
        if let Some(ref dp) = patch.decision_providers {
            if let Some(ref url) = dp.jev_base_url {
                settings.decision_providers.jev_base_url =
                    validate_decision_endpoint_url(url, "Jev")?;
            }
            if let Some(ref url) = dp.gemini_base_url {
                settings.decision_providers.gemini_base_url =
                    validate_decision_endpoint_url(url, "Gemini")?;
            }
            if let Some(ref url) = dp.custom_endpoint_url {
                let trimmed = url.trim();
                if trimmed.is_empty() {
                    settings.decision_providers.custom_endpoint_url = String::new();
                } else {
                    settings.decision_providers.custom_endpoint_url =
                        validate_decision_endpoint_url(trimmed, "Custom")?;
                }
            }
            if let Some(ref order) = dp.provider_order {
                settings.decision_providers.provider_order = normalize_provider_order(order)?;
            }
            if let Some(profile) = dp.laya_profile {
                settings.decision_providers.laya_profile = laya_profile_from_dto(profile);
            }
            if let Some(enabled) = dp.laya_enabled {
                settings.decision_providers.laya_enabled = enabled;
            }
            if let Some(enabled) = dp.jev_enabled {
                settings.decision_providers.jev_enabled = enabled;
            }
            if let Some(ref model) = dp.jev_model {
                let trimmed = model.trim();
                if trimmed.is_empty() {
                    return Err(ProtocolErrorDto {
                        code: "invalid_decision_provider_model".into(),
                        message: "Jev model id cannot be empty.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                settings.decision_providers.jev_model = trimmed.to_owned();
            }
            if let Some(enabled) = dp.gemini_enabled {
                settings.decision_providers.gemini_enabled = enabled;
            }
            if let Some(ref model) = dp.gemini_model {
                let trimmed = model.trim();
                if trimmed.is_empty() {
                    return Err(ProtocolErrorDto {
                        code: "invalid_decision_provider_model".into(),
                        message: "Gemini model id cannot be empty.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                settings.decision_providers.gemini_model = trimmed.to_owned();
            }
            if let Some(mode) = dp.gemini_tier_mode {
                settings.decision_providers.gemini_tier_mode = match mode {
                    GeminiTierModeDto::Free => skarn_settings::GeminiTierMode::Free,
                    GeminiTierModeDto::Paid => skarn_settings::GeminiTierMode::Paid,
                };
            }
            if let Some(ack) = dp.gemini_free_tier_acknowledged {
                settings.decision_providers.gemini_free_tier_acknowledged = ack;
            }
            if let Some(enabled) = dp.custom_enabled {
                settings.decision_providers.custom_enabled = enabled;
            }
            if let Some(ref model) = dp.custom_model_id {
                settings.decision_providers.custom_model_id = model.trim().to_owned();
            }
            if let Some(mode) = dp.custom_auth_header_mode {
                settings.decision_providers.custom_auth_header_mode = match mode {
                    CustomAuthHeaderModeDto::Bearer => skarn_settings::CustomAuthHeaderMode::Bearer,
                    CustomAuthHeaderModeDto::XApiKey => {
                        skarn_settings::CustomAuthHeaderMode::XApiKey
                    }
                };
            }
            decision_changed = true;
        }
        let mut trust_changed_to = None;
        if let Some(trusted) = patch.workspace_trusted {
            settings.agent.workspace_trusted = trusted;
            if let Some(root) = self.workspace_root_path() {
                if trusted {
                    settings.trust_workspace(&root);
                } else {
                    settings.revoke_workspace_trust(&root);
                }
            }
            self.trust.set_trusted(trusted);
            self.sessions.set_queue_allowed(true);
            if !trusted {
                self.sessions.revoke_live_trust();
                self.reset_lsp();
            }
            trust_changed_to = Some(trusted);
        }
        if let Some(local_only) = patch.local_only {
            settings.agent.local_only = local_only;
            self.trust.set_global_local_only(local_only);
        }
        if let Some(ws_id) = self.current_workspace_id() {
            let mut overrides = load_workspace_overrides(&self.hot_exit_app_data_dir(), &ws_id);
            let mut write_override = false;
            if patch.clear_workspace_local_only == Some(true) {
                overrides.local_only = None;
                self.trust.set_workspace_local_only(None);
                write_override = true;
            } else if let Some(ws_local_only) = patch.workspace_local_only {
                overrides.local_only = Some(ws_local_only);
                self.trust.set_workspace_local_only(Some(ws_local_only));
                write_override = true;
            }
            if let Some(ref dp) = patch.decision_providers {
                if dp.clear_workspace_provider_order == Some(true) {
                    overrides.provider_order = None;
                    self.sessions.set_workspace_provider_order(None);
                    write_override = true;
                } else if let Some(ref ws_order) = dp.workspace_provider_order {
                    let normalized = normalize_provider_order(ws_order)?;
                    overrides.provider_order = Some(normalized.clone());
                    self.sessions.set_workspace_provider_order(Some(normalized));
                    write_override = true;
                }
            }
            if write_override {
                save_workspace_overrides(&self.hot_exit_app_data_dir(), &ws_id, &overrides)
                    .map_err(|error| ProtocolErrorDto {
                        code: "settings_save_failed".into(),
                        message: format!("Failed to save workspace override: {error}"),
                        retryable: true,
                        ..Default::default()
                    })?;
            }
        }
        if let Some(disabled) = disabled_providers {
            settings.skarn.disabled_providers = disabled;
        }
        let plane_binaries_changed = patch.plane_binaries.is_some();
        if let Some(ref overrides_dto) = patch.plane_binaries {
            settings.plane_binaries = plane_binaries_from_dto(overrides_dto);
        }
        if let Some(ref raw_root) = patch.plane_install_root {
            let sanitized = skarn_settings::sanitize_plane_install_root(Some(raw_root.as_str()));
            if let Some(ref path_str) = sanitized {
                if !Path::new(path_str).is_absolute() {
                    return Err(ProtocolErrorDto::new(
                        "invalid_install_dir",
                        "Install directory must be an absolute path.",
                        false,
                    ));
                }
            }
            settings.plane_install_root = sanitized;
        }
        if let Some(last_plane) = next_last_execution_plane {
            settings.last_execution_plane = last_plane;
        }
        if let Some(mode) = patch.startup_mode {
            settings.startup_mode = mode;
        }
        self.layout_store
            .save_settings(&settings)
            .map_err(|error| ProtocolErrorDto {
                code: "settings_save_failed".into(),
                message: format!("Failed to save settings: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        drop(_settings_io);
        if let Some(mode) = patch.startup_mode {
            *self
                .startup_mode
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = mode;
        }

        if plane_binaries_changed {
            self.sessions
                .planes()
                .apply_binary_overrides(&settings.plane_binaries);
            self.plane_updater
                .set_user_binary_overrides(&settings.plane_binaries);
            self.plane_updater
                .probe_local_plane_versions(self.event_log());
        }

        self.sessions
            .set_decision_settings(settings.decision_providers.clone());
        self.sync_decision_settings_view(&settings);

        if decision_changed {
            let status = self.decision_provider_status(false);
            self.record_event(
                FrontendEvent::DecisionProviderStatusChanged(status),
                request_id.clone(),
            );
        }

        if let Some(trusted) = trust_changed_to {
            if let Some(root) = self.workspace_root_path() {
                let rules_dto = self.sessions.load_and_cache_rules(&root, trusted);
                self.record_event(FrontendEvent::RulesLoaded(rules_dto), request_id.clone());
            }
        }

        let snapshot = self.bootstrap();
        self.record_event(
            FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
            request_id,
        );
        Ok(snapshot)
    }

    pub fn bootstrap(&self) -> BootstrapState {
        let workspace = self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (workspace_dto, buffers, active_buffer_id, file_tree, git) = match workspace.as_ref() {
            Some(open) => {
                let buffers = open.buffers();
                // The workspace owns the active tab: it follows explicit
                // switches and the nearest-neighbour rule on close. The
                // state-level preference is a second source for paths that
                // set it directly, and path order is the last resort.
                let preferred = self
                    .active_buffer
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clone();
                let active = open
                    .active_buffer_id()
                    .filter(|id| buffers.iter().any(|buffer| &buffer.buffer_id == id))
                    .or_else(|| {
                        preferred.filter(|id| buffers.iter().any(|buffer| &buffer.buffer_id == id))
                    })
                    .or_else(|| buffers.first().map(|buffer| buffer.buffer_id.clone()));
                let tree = open.tree().unwrap_or(FileTreeDto { root: None });
                let git = self
                    .sessions
                    .active_worktree_root()
                    .and_then(|wt_root| Workspace::open(wt_root).ok())
                    .and_then(|wt_ws| wt_ws.git_status().ok())
                    .or_else(|| open.git_status().ok())
                    .unwrap_or(skarn_protocol::GitStatusDto {
                        branch: None,
                        changed_paths: Vec::new(),
                        staged_paths: Vec::new(),
                        // A failed status read has no per-slot source either; the
                        // additive P2 field stays empty (readers fall back to the
                        // legacy paths, which are empty too).
                        files: Vec::new(),
                        conflicts: Vec::new(),
                    });
                (
                    skarn_protocol::WorkspaceDto {
                        id: workspace_id_for(open.root()),
                        core_instance_id: self.log.core_instance_id(),
                        root: Some(skarn_fs::display_path(open.root())),
                        display_name: open.display_name(),
                    },
                    buffers,
                    active,
                    tree,
                    git,
                )
            }
            None => (
                skarn_protocol::WorkspaceDto {
                    id: WorkspaceId::new("no-workspace").expect("valid id"),
                    core_instance_id: self.log.core_instance_id(),
                    root: None,
                    display_name: "No workspace open".into(),
                },
                Vec::new(),
                None,
                FileTreeDto { root: None },
                skarn_protocol::GitStatusDto {
                    branch: None,
                    changed_paths: Vec::new(),
                    staged_paths: Vec::new(),
                    files: Vec::new(),
                    conflicts: Vec::new(),
                },
            ),
        };
        drop(workspace);
        let workflows = self
            .workspace_root_path()
            .map(|root| persisted_workflow_runs(&root))
            .unwrap_or_default();
        // P1: the live bridge store, never a hard-coded empty vector.
        let (diagnostics, lsp_servers) = self.lsp_snapshot();
        let agent_sessions = self.sessions.agent_sessions();
        let active_project_path = workspace_dto.root.clone();
        let app_data_dir = self.hot_exit_app_data_dir();
        let available_skills = crate::mentions::discover_skills(
            active_project_path.as_deref().map(std::path::Path::new),
            Some(&app_data_dir),
        );
        BootstrapState {
            workflows,
            agent_sessions,
            protocol_version: PROTOCOL_VERSION,
            core_instance_id: self.log.core_instance_id(),
            snapshot_sequence: self.log.snapshot_sequence(),
            workspace: workspace_dto,
            buffers,
            active_buffer_id,
            file_tree,
            models: self.sessions.models_dto(),
            discovered_models: self.sessions.discovered_models_dto(),
            active_provider_id: Some(self.sessions.active_provider_id()),
            active_model_id: self.sessions.active_model_id(),
            connection: self.sessions.connection(),
            chat: self.sessions.chat_state(),
            settings: self
                .settings
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone(),
            // Ã‚Â§1.1: the Z1 stub values (280/220, agent dock open) were
            // diagnostic placeholders Ã¢â‚¬â€ the layout now comes from the
            // persisted settings (Ã‚Â§4).
            layout: self.layout.lock().expect("layout lock").clone(),
            // Ã‚Â§5.1: the bounds ride the bootstrap so no bound is ever a JS
            // literal.
            layout_constraints: LayoutConstraintsDto::from_constants(),
            git,
            diagnostics,
            lsp_servers,
            feature_flags: skarn_protocol::FeatureFlagsDto {
                agent: true,
                git: true,
                search: true,
                editor: true,
                later_slices: vec!["lsp-bridge".into(), "workspace-trust".into()],
            },
            scoped_grants: self.sessions.scoped_grants_dto(),
            rules_in_effect: self.sessions.rules_in_effect_dto(),
            turn_checkpoints: self.sessions.turn_checkpoints_dto(),
            active_project_path,
            recent_projects: self
                .recent_projects
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            available_skills,
            startup_mode: self.startup_mode(),
            last_active_surface: self.last_active_surface(),
            keep_running_in_tray: self.keep_running_in_tray(),
            plane_usage: self.plane_usage_map(),
            plane_updates: self.plane_updates_map(),
            plane_installs: self.plane_installs_map(),
        }
    }
    pub fn agents_snapshot(&self) -> skarn_protocol::AgentsSnapshotDto {
        let workspace_id = self
            .current_workspace_id()
            .map(|id| id.as_str().to_owned())
            .unwrap_or_else(|| "no-workspace".into());
        self.log.agents_snapshot(&self.sessions, workspace_id)
    }
    /// The Z1-era envelope validation (Ã‚Â§2.3 steps 1Ã¢â‚¬â€œ3), unchanged, then the
    /// Z2 layout arms and the Z3 session arms. The typed reply is a
    /// [`CommandResultDto`]: reads/folder opens keep the full bootstrap
    /// shape, event-backed mutations answer the small ack. See the protocol
    /// doc comment for the additive contract. [`Self::dispatch`] keeps the
    /// pre-existing `BootstrapState` signature for internal callers/tests.
    pub fn dispatch_result(
        &self,
        envelope: RequestEnvelope<FrontendCommand>,
    ) -> Result<CommandResultDto, ProtocolErrorDto> {
        let action = matches!(
            &envelope.payload,
            FrontendCommand::SendChat { .. }
                | FrontendCommand::SendAgent { .. }
                | FrontendCommand::StopChat { .. }
                | FrontendCommand::AgentDecision { .. }
                | FrontendCommand::NewSession
                | FrontendCommand::CreateSession { .. }
                | FrontendCommand::SwitchSession { .. }
                | FrontendCommand::DeleteSession { .. }
                | FrontendCommand::CleanupWorktree { .. }
                | FrontendCommand::RetryMessage { .. }
                | FrontendCommand::EditMessage { .. }
                | FrontendCommand::RenameSession { .. }
                | FrontendCommand::QueueAgent { .. }
                | FrontendCommand::UpdateQueuedAgent { .. }
                | FrontendCommand::RemoveQueuedAgent { .. }
                | FrontendCommand::ReorderAgentQueue { .. }
                | FrontendCommand::ClearAgentQueue { .. }
                | FrontendCommand::ResumeAgentQueue { .. }
                | FrontendCommand::SetAgentAutoApprove { .. }
                | FrontendCommand::UndoAgentTurn { .. }
                | FrontendCommand::ReapplyAgentTurn { .. }
                | FrontendCommand::RevokeScopedGrant { .. }
                | FrontendCommand::SetQuestionCountdown { .. }
                | FrontendCommand::SetSessionReasoningEffort { .. }
                | FrontendCommand::SetSessionPinned { .. }
                | FrontendCommand::SetSessionExpectedBranch { .. }
                | FrontendCommand::SetSessionPlane { .. }
                | FrontendCommand::ToggleSessionTask { .. }
                | FrontendCommand::MutateSessionTasks { .. }
                | FrontendCommand::HandoffSessionModel { .. }
        );
        if !action {
            return self.dispatch_result_once(envelope);
        }
        let _operation = self
            .sessions
            .action_operations
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let identity = serde_json::to_value(&envelope).expect("serializable request");
        if let Some((previous, result)) = self
            .sessions
            .action_results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&envelope.request_id)
        {
            return if previous == &identity {
                Ok(result.clone())
            } else {
                Err(crate::sessions::idempotency_conflict())
            };
        }
        let request_id = envelope.request_id.clone();
        let started = Instant::now();
        let cmd_kind = std::mem::discriminant(&envelope.payload);
        let result = self.dispatch_result_once(envelope)?;
        let elapsed_ms = started.elapsed().as_millis();
        if elapsed_ms >= 1_500 {
            crate::crash_log::record_stall(&format!("dispatch_result:{cmd_kind:?}"), elapsed_ms);
        }
        self.sessions
            .action_results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request_id, (identity, result.clone()));
        Ok(result)
    }

    fn dispatch_result_once(
        &self,
        envelope: RequestEnvelope<FrontendCommand>,
    ) -> Result<CommandResultDto, ProtocolErrorDto> {
        if envelope.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolErrorDto {
                code: "protocol_version_mismatch".into(),
                message: "Unsupported protocol version.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        if envelope.core_instance_id.as_ref() != Some(&self.log.core_instance_id()) {
            return Err(ProtocolErrorDto {
                code: "stale_core_instance".into(),
                message: "Request a fresh bootstrap snapshot.".into(),
                retryable: true,
                ..Default::default()
            });
        }
        // The Z3 session commands carry their session in the payload; the
        // envelope's session id is allowed for them (and validated against
        // the payload inside the engine). Every other command keeps the
        // Z1/Z2 rule: no session on the envelope.
        let session_scoped = matches!(
            envelope.payload,
            FrontendCommand::SendChat { .. }
                | FrontendCommand::StopChat { .. }
                | FrontendCommand::SendAgent { .. }
                | FrontendCommand::AgentDecision { .. }
                | FrontendCommand::RetryMessage { .. }
                | FrontendCommand::EditMessage { .. }
                | FrontendCommand::SwitchSession { .. }
                | FrontendCommand::DeleteSession { .. }
                | FrontendCommand::CleanupWorktree { .. }
                | FrontendCommand::NewSession
                | FrontendCommand::CreateSession { .. }
                | FrontendCommand::ListAgentSessions
                | FrontendCommand::SetAgentAutoApprove { .. }
                | FrontendCommand::RenameSession { .. }
                | FrontendCommand::QueueAgent { .. }
                | FrontendCommand::UpdateQueuedAgent { .. }
                | FrontendCommand::RemoveQueuedAgent { .. }
                | FrontendCommand::ReorderAgentQueue { .. }
                | FrontendCommand::ClearAgentQueue { .. }
                | FrontendCommand::ResumeAgentQueue { .. }
                | FrontendCommand::SetSessionReasoningEffort { .. }
                | FrontendCommand::SetSessionPinned { .. }
                | FrontendCommand::SetSessionExpectedBranch { .. }
                | FrontendCommand::SetSessionPlane { .. }
                | FrontendCommand::ToggleSessionTask { .. }
                | FrontendCommand::MutateSessionTasks { .. }
                | FrontendCommand::HandoffSessionModel { .. }
        );
        // Ã‚Â§2.3: a command may name the workspace it was composed against Ã¢â‚¬â€
        // "no-workspace" before one is open, or the live id after. An
        // unknown id means the frontend is stale and must re-bootstrap.
        let current_workspace = self.current_workspace_id();
        let sent_workspace = envelope
            .workspace_id
            .as_ref()
            .map(skarn_protocol::WorkspaceId::as_str);
        let workspace_ok = match (current_workspace.as_ref(), sent_workspace) {
            // No claim, or the pre-open placeholder: the command names the
            // workspace by being sent to this core instance.
            (_, None) | (_, Some("no-workspace")) => true,
            (Some(current), Some(sent)) => current.as_str() == sent,
            (None, Some(_)) => false,
        };
        if !workspace_ok || (envelope.session_id.is_some() && !session_scoped) {
            return Err(ProtocolErrorDto {
                code: "stale_workspace_or_session".into(),
                message: "Request a fresh bootstrap snapshot.".into(),
                retryable: true,
                ..Default::default()
            });
        }
        let request_id = envelope.request_id.clone();
        let target = match &envelope.payload {
            FrontendCommand::SwitchSession { session_id }
            | FrontendCommand::DeleteSession { session_id, .. }
            | FrontendCommand::CleanupWorktree { session_id, .. }
            | FrontendCommand::RenameSession { session_id, .. }
            | FrontendCommand::SetAgentAutoApprove { session_id, .. }
            | FrontendCommand::UpdateQueuedAgent { session_id, .. }
            | FrontendCommand::RemoveQueuedAgent { session_id, .. }
            | FrontendCommand::ReorderAgentQueue { session_id, .. }
            | FrontendCommand::ClearAgentQueue { session_id }
            | FrontendCommand::ResumeAgentQueue { session_id }
            | FrontendCommand::SetSessionReasoningEffort { session_id, .. }
            | FrontendCommand::SetSessionPinned { session_id, .. }
            | FrontendCommand::SetSessionExpectedBranch { session_id, .. }
            | FrontendCommand::SetSessionPlane { session_id, .. }
            | FrontendCommand::ToggleSessionTask { session_id, .. }
            | FrontendCommand::MutateSessionTasks { session_id, .. }
            | FrontendCommand::HandoffSessionModel { session_id, .. } => Some(session_id),
            _ => None,
        };
        if target.is_some_and(|target| {
            envelope
                .session_id
                .as_ref()
                .is_some_and(|owner| owner != target)
        }) {
            return Err(ProtocolErrorDto {
                code: "stale_session".into(),
                message: "The command and envelope must target the same session.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        match envelope.payload {
            FrontendCommand::GetBootstrapState => {
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            // The session commands carry their own request identity (the
            // `request_id` field on the variant Ã¢â‚¬â€ stable across the
            // request's lifetime, the id `StopChat`/`AgentDecision` name
            // and every stream event echoes). The envelope's request id
            // stays transport-level: it correlates the invoke's rejection.
            FrontendCommand::SendChat {
                request_id: command_request,
                request: payload,
            } => {
                self.sessions.send_chat(
                    self.event_log(),
                    envelope.session_id,
                    command_request,
                    payload,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::StopChat {
                request_id: command_request,
            } => {
                let target_session = envelope
                    .session_id
                    .clone()
                    .or_else(|| self.sessions.session_id_for_request(&command_request));
                self.sessions
                    .stop_chat(&command_request, envelope.session_id)?;
                if let Some(session_id) = target_session {
                    self.event_log().record_session(
                        FrontendEvent::PlaneLaunchStateChanged {
                            session_id: session_id.clone(),
                            request_id: Some(command_request),
                            launch_state: None,
                        },
                        None,
                        session_id,
                    );
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SendAgent {
                request_id: command_request,
                request: payload,
            } => {
                self.sessions.send_agent(
                    self.event_log(),
                    envelope.session_id,
                    command_request,
                    payload,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::AgentDecision {
                request_id: command_request,
                approval_id,
                decision,
                resolution,
            } => {
                self.sessions.agent_decision_with_resolution(
                    &command_request,
                    &approval_id,
                    decision,
                    envelope.session_id,
                    resolution,
                )?;
                self.log.consume_agent_approval(&approval_id);
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            // Phase 9 session slice: real sessions owned by the engine. Each
            // accepted transition publishes the same full bootstrap snapshot
            // the boot path hydrates from, then answers the small ack.
            FrontendCommand::NewSession => {
                let default_effort = self.agent_preferences.default_reasoning_effort();
                let session_id = self.sessions.new_session_with_effort(default_effort)?;
                self.finalize_new_session(&session_id, None, None, None)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::NewSession(
                    skarn_protocol::NewSessionResultDto { session_id },
                ))
            }
            FrontendCommand::CreateSession {
                isolation,
                base_ref,
                plane_id,
                model_id,
                reasoning_effort,
            } => {
                let default_effort = reasoning_effort
                    .clone()
                    .or_else(|| self.agent_preferences.default_reasoning_effort());
                let session_id = self.sessions.create_session_with_isolation(
                    default_effort,
                    isolation,
                    base_ref,
                )?;
                self.finalize_new_session(&session_id, plane_id, model_id, reasoning_effort)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::NewSession(
                    skarn_protocol::NewSessionResultDto { session_id },
                ))
            }
            FrontendCommand::CleanupWorktree { session_id, force } => {
                self.sessions.cleanup_session_worktree(&session_id, force)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetSessionReasoningEffort { session_id, effort } => {
                self.sessions
                    .set_session_reasoning_effort(&session_id, effort)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetSessionPinned { session_id, pinned } => {
                self.sessions.set_session_pinned(&session_id, pinned)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetSessionExpectedBranch {
                session_id,
                branch_name,
            } => {
                self.sessions
                    .set_session_expected_branch(&session_id, branch_name)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetSessionPlane {
                session_id,
                plane_id,
            } => {
                self.sessions.set_session_plane(&session_id, plane_id)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RefreshPlaneUsage { plane_id } => {
                self.sessions.refresh_plane_usage(
                    self.event_log(),
                    &plane_id,
                    true,
                    self.workspace_root_path(),
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::CheckPlaneUpdates => {
                self.plane_updater
                    .check_all_updates(self.event_log(), self.trust.effective_local_only());
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RedetectPlanes => {
                self.plane_updater
                    .probe_local_plane_versions(self.event_log());
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RefreshPlaneModels { plane_id } => {
                self.plane_updater
                    .refresh_plane_models(self.event_log(), plane_id);
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::UpdatePlaneCli { plane_id } => {
                let install_root = self
                    .settings
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .plane_install_root
                    .as_deref()
                    .map(PathBuf::from);
                self.plane_updater.start_plane_update_with_policy(
                    &self.sessions,
                    self.event_log(),
                    &plane_id,
                    self.trust.effective_local_only(),
                    install_root,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::InstallPlaneCli {
                plane_id,
                target_dir,
            } => {
                let app_data_dir = self.hot_exit_app_data_dir();
                let default_root = crate::plane_installer::default_tools_dir(&app_data_dir);
                let configured_root = self
                    .settings
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .plane_install_root
                    .clone();
                let explicit_root = target_dir
                    .as_deref()
                    .and_then(|s| skarn_settings::sanitize_plane_install_root(Some(s)))
                    .or(configured_root);
                let use_custom_root = explicit_root.is_some();
                let resolved_root = explicit_root.map(PathBuf::from).unwrap_or(default_root);

                let layout_store = Arc::clone(&self.layout_store);
                let settings_io_lock = Arc::clone(&self.settings_io_lock);
                let sessions = Arc::clone(&self.sessions);
                let plane_updater = Arc::clone(&self.plane_updater);
                let settings_view = Arc::clone(&self.settings);
                let trust = Arc::clone(&self.trust);
                let laya_manager = Arc::clone(&self.laya_manager);
                let laya_last_self_test = Arc::clone(&self.laya_last_self_test);
                let log = self.event_log();
                let log_for_cb = Arc::clone(&log);
                let app_data_cb = app_data_dir.clone();
                let persist_settings = self.persist_settings;

                self.plane_installer.start_install(
                    log,
                    &plane_id,
                    resolved_root,
                    use_custom_root,
                    self.trust.effective_local_only(),
                    move |installed_pid, resolved_path| {
                        let path_str = skarn_fs::display_path(&resolved_path);
                        let _guard = settings_io_lock.lock().unwrap_or_else(|p| p.into_inner());
                        let mut updated = layout_store.load_settings().unwrap_or_default();
                        set_plane_binary_override(
                            &mut updated.plane_binaries,
                            &installed_pid,
                            path_str,
                        );
                        if persist_settings {
                            let _ = layout_store.save_settings(&updated);
                        }
                        sessions
                            .planes()
                            .apply_binary_overrides(&updated.plane_binaries);
                        plane_updater.set_user_binary_overrides(&updated.plane_binaries);
                        let last_test = laya_last_self_test
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone();
                        let next_view = settings_view_with_decisions(
                            &updated,
                            &trust,
                            Some(sessions.as_ref()),
                            Some(laya_manager.as_ref()),
                            last_test,
                            Some(app_data_cb.as_path()),
                        );
                        *settings_view.lock().unwrap_or_else(|p| p.into_inner()) = next_view;
                        drop(_guard);
                        plane_updater.probe_local_plane_versions(log_for_cb);
                    },
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::LoginPlaneCli { plane_id } => {
                if self.trust.effective_local_only() {
                    return Err(ProtocolErrorDto::new(
                        "local_only_mode",
                        "Sign-in is disabled in Local-only privacy mode.",
                        false,
                    ));
                }
                let display_name = crate::plane_installer::managed_plane_display_name(&plane_id);
                let Some(exe) = self.plane_updater.resolve_executable(&plane_id) else {
                    return Err(ProtocolErrorDto::new(
                        "execution_plane_unavailable",
                        format!("{display_name} is not installed yet. Click Install first."),
                        false,
                    ));
                };
                if plane_id.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
                    let profile = crate::plane_discovery::antigravity_profile_paths(
                        &self.hot_exit_app_data_dir(),
                    );
                    let _ = crate::plane_discovery::ensure_antigravity_profile_dirs(&profile);
                    self.plane_login.start_antigravity_login(
                        Arc::clone(&self.plane_updater),
                        self.event_log(),
                        exe,
                        profile,
                        self.trust.effective_local_only(),
                    )?;
                    return Ok(CommandResultDto::Ack(self.command_ack()));
                }
                let Some(command) = crate::plane_installer::build_plane_login_command_for_profile(
                    &plane_id, &exe, None,
                ) else {
                    return Err(ProtocolErrorDto::new(
                        "unsupported_plane_login",
                        "One-click sign-in is only supported for external coding planes.",
                        false,
                    ));
                };
                self.record_event(
                    FrontendEvent::PlaneLoginCommandReady { plane_id, command },
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SubmitPlaneLoginCode { plane_id, code } => {
                if self.trust.effective_local_only() {
                    return Err(ProtocolErrorDto::new(
                        "local_only_mode",
                        "Sign-in is disabled in Local-only privacy mode.",
                        false,
                    ));
                }
                if plane_id.as_str() != skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
                    return Err(ProtocolErrorDto::new(
                        "unsupported_plane_login",
                        "Inline code submission is only supported for Antigravity sign-in.",
                        false,
                    ));
                }
                self.plane_login.submit_code(
                    &self.plane_updater,
                    &self.event_log(),
                    &plane_id,
                    &code,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::CancelPlaneLogin { plane_id } => {
                self.plane_login
                    .cancel_login(&self.plane_updater, &self.event_log(), &plane_id);
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::UninstallPlaneCli { plane_id } => {
                // Intentionally allowed when `local_only == true` (removing local files is offline).
                if plane_id.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
                    self.plane_login.cancel_login(
                        &self.plane_updater,
                        &self.event_log(),
                        &plane_id,
                    );
                }
                let display_name = crate::plane_installer::managed_plane_display_name(&plane_id);
                let Some(exe) = self.plane_updater.resolve_executable(&plane_id) else {
                    return Err(ProtocolErrorDto::new(
                        "execution_plane_unavailable",
                        format!("{display_name} is not installed."),
                        false,
                    ));
                };
                let custom_install_root = self
                    .settings
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .plane_install_root
                    .as_deref()
                    .map(PathBuf::from);
                let layout_store = Arc::clone(&self.layout_store);
                let settings_io_lock = Arc::clone(&self.settings_io_lock);
                let sessions = Arc::clone(&self.sessions);
                let plane_updater = Arc::clone(&self.plane_updater);
                let settings_view = Arc::clone(&self.settings);
                let trust = Arc::clone(&self.trust);
                let laya_manager = Arc::clone(&self.laya_manager);
                let laya_last_self_test = Arc::clone(&self.laya_last_self_test);
                let log = self.event_log();
                let log_for_cb = Arc::clone(&log);
                let app_data_cb = self.hot_exit_app_data_dir();
                let persist_settings = self.persist_settings;

                self.plane_installer.start_uninstall(
                    &self.sessions,
                    log,
                    &plane_id,
                    &exe,
                    custom_install_root,
                    move |uninstalled_pid| {
                        let _guard = settings_io_lock.lock().unwrap_or_else(|p| p.into_inner());
                        let mut updated = layout_store.load_settings().unwrap_or_default();
                        clear_plane_binary_override(&mut updated.plane_binaries, &uninstalled_pid);
                        if persist_settings {
                            let _ = layout_store.save_settings(&updated);
                        }
                        sessions
                            .planes()
                            .apply_binary_overrides(&updated.plane_binaries);
                        plane_updater.set_user_binary_overrides(&updated.plane_binaries);
                        plane_updater.clear_plane_state(&uninstalled_pid);
                        if uninstalled_pid.as_str() == skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID {
                            let profile = crate::plane_discovery::antigravity_profile_paths(
                                app_data_cb.as_path(),
                            );
                            let _ = crate::plane_discovery::clear_antigravity_usage_home(&profile);
                        }
                        let last_test = laya_last_self_test
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone();
                        let next_view = settings_view_with_decisions(
                            &updated,
                            &trust,
                            Some(sessions.as_ref()),
                            Some(laya_manager.as_ref()),
                            last_test,
                            Some(app_data_cb.as_path()),
                        );
                        *settings_view.lock().unwrap_or_else(|p| p.into_inner()) = next_view;
                        drop(_guard);
                        plane_updater.probe_local_plane_versions(log_for_cb);
                    },
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ToggleSessionTask {
                session_id,
                task_id,
                status,
            } => {
                let todos_dto = self
                    .sessions
                    .toggle_session_task(&session_id, &task_id, status)?;
                self.log.record_session(
                    FrontendEvent::TodosChanged(todos_dto),
                    Some(request_id),
                    session_id,
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::MutateSessionTasks { session_id, op } => {
                let todos_dto = self.sessions.mutate_session_tasks(&session_id, op)?;
                self.log.record_session(
                    FrontendEvent::TodosChanged(todos_dto),
                    Some(request_id),
                    session_id,
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RenameSession { session_id, title } => {
                let renamed = self.sessions.rename_session(&session_id, title)?;
                self.log.record_session(
                    FrontendEvent::AgentSessionRenamed(renamed),
                    Some(request_id),
                    session_id,
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::QueueAgent {
                request_id: queued_id,
                request,
            } => {
                self.sessions.queue_agent(
                    self.event_log(),
                    envelope.session_id,
                    queued_id,
                    request,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::UpdateQueuedAgent {
                session_id,
                request_id,
                request,
            } => {
                self.sessions.mutate_queue(
                    &self.log,
                    &session_id,
                    crate::sessions::QueueMutation::Update(request_id, Box::new(request)),
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RemoveQueuedAgent {
                session_id,
                request_id,
            } => {
                self.sessions.mutate_queue(
                    &self.log,
                    &session_id,
                    crate::sessions::QueueMutation::Remove(request_id),
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ReorderAgentQueue {
                session_id,
                request_ids,
            } => {
                self.sessions.mutate_queue(
                    &self.log,
                    &session_id,
                    crate::sessions::QueueMutation::Reorder(request_ids),
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ClearAgentQueue { session_id } => {
                self.sessions.mutate_queue(
                    &self.log,
                    &session_id,
                    crate::sessions::QueueMutation::Clear,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ResumeAgentQueue { session_id } => {
                self.sessions.mutate_queue(
                    &self.log,
                    &session_id,
                    crate::sessions::QueueMutation::Resume,
                )?;
                self.sessions.kick_queue(self.event_log(), &session_id);
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SwitchSession { session_id } => {
                self.sessions.switch_session(&session_id)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::DeleteSession {
                session_id,
                cleanup_worktree,
                force_worktree,
            } => {
                self.sessions.delete_session_with_options(
                    &session_id,
                    cleanup_worktree,
                    force_worktree,
                )?;
                self.log.remove_agent_session(&session_id);
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RetryMessage {
                session_id,
                message_id,
            } => {
                self.sessions.retry_message(
                    self.event_log(),
                    envelope.session_id,
                    session_id,
                    message_id,
                )?;
                // The retry minted a new request id inside the engine; the
                // snapshot is how the frontend learns which stream to route.
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::EditMessage {
                session_id,
                message_id,
                content,
                attachments,
            } => {
                self.sessions.edit_message(
                    self.event_log(),
                    envelope.session_id,
                    session_id,
                    message_id,
                    content,
                    attachments,
                )?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            // Phase 9d — durable sessions. Every arm publishes a bootstrap
            // so the rail/transcript follow without a reload.
            FrontendCommand::ListAgentSessions => {
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
                    Some(request_id),
                );
                Ok(CommandResultDto::Snapshot(Box::new(snapshot)))
            }
            FrontendCommand::SetAgentAutoApprove {
                session_id,
                enabled,
            } => {
                self.sessions.set_auto_approve(&session_id, enabled)?;
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            FrontendCommand::UndoAgentTurn {
                session_id,
                turn_id,
            } => match self
                .sessions
                .undo_or_reapply_turn(&session_id, &turn_id, true)
            {
                Ok(summary) => {
                    self.record_event(
                        FrontendEvent::TurnCheckpointUpdated(summary),
                        Some(request_id),
                    );
                    Ok(CommandResultDto::Ack(self.command_ack()))
                }
                Err((maybe_summary, err)) => {
                    if let Some(summary) = maybe_summary {
                        self.record_event(
                            FrontendEvent::TurnCheckpointUpdated(summary),
                            Some(request_id),
                        );
                    }
                    Err(err)
                }
            },
            FrontendCommand::ReapplyAgentTurn {
                session_id,
                turn_id,
            } => match self
                .sessions
                .undo_or_reapply_turn(&session_id, &turn_id, false)
            {
                Ok(summary) => {
                    self.record_event(
                        FrontendEvent::TurnCheckpointUpdated(summary),
                        Some(request_id),
                    );
                    Ok(CommandResultDto::Ack(self.command_ack()))
                }
                Err((maybe_summary, err)) => {
                    if let Some(summary) = maybe_summary {
                        self.record_event(
                            FrontendEvent::TurnCheckpointUpdated(summary),
                            Some(request_id),
                        );
                    }
                    Err(err)
                }
            },
            FrontendCommand::RevokeScopedGrant {
                session_id,
                action_class,
                target_pattern,
            } => {
                let grants = self
                    .sessions
                    .revoke_scoped_grant(action_class, &target_pattern);
                self.record_event(
                    FrontendEvent::ScopedGrantsChanged(skarn_protocol::ScopedGrantsChangedDto {
                        session_id,
                        grants,
                    }),
                    Some(request_id.clone()),
                );
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetQuestionCountdown {
                request_id: question_request,
                approval_id,
                paused,
            } => {
                self.sessions.set_question_countdown_paused(
                    &question_request,
                    &approval_id,
                    paused,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ToggleSurface { surface } => {
                // Ã‚Â§2.2: the region a surface acts on is determined in Rust,
                // never by the frontend. Every accepted toggle changes state,
                // so an event always follows.
                let layout = self.apply_toggle(surface);
                self.record_event(
                    FrontendEvent::WorkspaceLayoutChanged(layout),
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ResizeRegion { region, size_px } => {
                // Ã‚Â§2.3 item 5: finite out-of-range values are clamped, never
                // rejected. The error branch is a Rust-internal invariant
                // guard Ã¢â‚¬â€ unreachable from the wire.
                let clamped = clamp_region_size(region, size_px).map_err(|_| ProtocolErrorDto {
                    code: "invalid_region_size".into(),
                    message: "Region size must be a finite number.".into(),
                    retryable: false,
                    ..Default::default()
                })?;
                if let Some(layout) = self.apply_resize(region, clamped) {
                    self.record_event(
                        FrontendEvent::WorkspaceLayoutChanged(layout),
                        Some(request_id),
                    );
                }
                // An idempotent drag end: success, no event (Ã‚Â§2.3 item 5).
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SaveLayout => {
                // Ã‚Â§2.3 item 7: persistence failure Ã¢â€ â€™ `layout_save_failed`
                // (retryable); the in-memory layout is unaffected.
                self.persist_layout().map_err(|error| ProtocolErrorDto {
                    code: "layout_save_failed".into(),
                    message: format!("Failed to save the layout: {error}"),
                    retryable: true,
                    ..Default::default()
                })?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            // Phase 10 — the embedded terminal. When a workspace is open,
            // root the shell there; in folderless ("No project") mode, default
            // to the user's home directory. Input/resize/close name a live
            // session; an unknown id is a typed error rather than a silent no-op.
            FrontendCommand::TerminalCreate {
                request_id: _request_id,
                cols,
                rows,
            } => {
                let root = self
                    .active_effective_workspace_root()
                    .unwrap_or_else(crate::terminal::default_terminal_cwd);
                let log = Arc::clone(&self.log);
                let emit: crate::terminal::Emit = Arc::new(move |event| log.record(event, None));
                self.terminals.create(&emit, &root, cols, rows)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::TerminalInput { terminal_id, data } => {
                self.terminals.input(&terminal_id, &data)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::TerminalResize {
                terminal_id,
                cols,
                rows,
            } => {
                self.terminals.resize(&terminal_id, cols, rows)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::TerminalClose { terminal_id } => {
                self.terminals.close(&terminal_id)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::OpenExternal { url } => {
                // The About dialog's repository link and the update toast's
                // download link: a WebView anchor cannot navigate, so the
                // backend validates the host and hands the URL to the OS
                // default browser (`main.rs` registers the opener plugin).
                let target = validate_external_url(&url)
                    .map_err(ExternalUrlRejection::into_protocol_error)?;
                self.host_services().open_external_url(target.as_str())?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::OpenLogs => {
                // P2: the rotating crash log lives beside `settings.json` in
                // the app-data directory. Ensure the folder exists (a first
                // run has no log yet), then reuse the same file-manager
                // launcher as `RevealInExplorer`.
                let dir = crate::crash_log::ensure_log_dir().map_err(|error| ProtocolErrorDto {
                    code: "logs_unavailable".into(),
                    message: format!("Could not open the log directory: {error}"),
                    retryable: true,
                    ..Default::default()
                })?;
                self.host_services().reveal_in_file_explorer(&dir)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::OpenFolder => {
                // The keyboard/palette entry: prefer the boot override, and
                // point the UI at the native picker otherwise.
                let root = skarn_settings::env_var_with_legacy_fallback(
                    "SKARN_WORKSPACE_ROOT",
                    "SELORA_WORKSPACE_ROOT", // skarn-v1-migration-compat
                )
                .map(PathBuf::from)
                .filter(|path| path.is_dir())
                .ok_or_else(|| ProtocolErrorDto {
                    code: "use_folder_picker".into(),
                    message: "Choose a folder with the native picker.".into(),
                    retryable: false,
                    ..Default::default()
                })?;
                self.attach_workspace(root).map_err(Self::workspace_error)?;
                self.publish_hot_exit_restore(Some(request_id.clone()));
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
                    Some(request_id),
                );
                Ok(CommandResultDto::Snapshot(Box::new(snapshot)))
            }
            FrontendCommand::OpenFolderAt { root }
            | FrontendCommand::SelectProject { path: root } => {
                self.attach_workspace(PathBuf::from(root))
                    .map_err(Self::workspace_error)?;
                self.publish_hot_exit_restore(Some(request_id.clone()));
                // The workspace id changed: emit the full snapshot so the
                // frontend's envelope context follows without a reload.
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
                    Some(request_id),
                );
                Ok(CommandResultDto::Snapshot(Box::new(snapshot)))
            }
            FrontendCommand::CloseFolder | FrontendCommand::ClearActiveProject => {
                self.detach_workspace();
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
                    Some(request_id),
                );
                Ok(CommandResultDto::Snapshot(Box::new(snapshot)))
            }
            FrontendCommand::HandoffSessionModel {
                session_id,
                target_model_id,
                compact,
            } => {
                self.sessions.handoff_session_model(
                    &self.log,
                    &session_id,
                    &target_model_id,
                    compact,
                    Some(request_id.clone()),
                )?;
                let snapshot = self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Snapshot(Box::new(snapshot)))
            }
            FrontendCommand::SearchMentions { query, limit } => {
                let root = self.workspace_root_path();
                let app_data = self.hot_exit_app_data_dir();
                let skills = crate::mentions::discover_skills(root.as_deref(), Some(&app_data));
                let rules = self.sessions.rules_in_effect_dto();
                let result = crate::mentions::search_mentions(
                    root.as_deref(),
                    &query,
                    limit,
                    &skills,
                    &rules,
                );
                Ok(CommandResultDto::Mentions(result))
            }
            FrontendCommand::RefreshTree => {
                let tree = self.with_workspace(|workspace| workspace.tree())?;
                self.record_event(FrontendEvent::FileTreeChanged(tree), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RevealInExplorer { path } => {
                let root = self.workspace_root_path().ok_or_else(|| ProtocolErrorDto {
                    code: "no_workspace".into(),
                    message: "Open a folder first.".into(),
                    retryable: false,
                    ..Default::default()
                })?;
                self.host_services()
                    .reveal_in_file_explorer(&root.join(path.as_str()))?;
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            FrontendCommand::OpenFile { path } => {
                let buffer = self.with_workspace(|workspace| workspace.open_file(path.as_str()))?;
                if !buffer.dirty {
                    self.hot_exit_record_buffer_digest(&buffer);
                }
                self.set_active_buffer(&buffer.buffer_id);
                self.record_event(
                    FrontendEvent::BufferSnapshot(buffer.clone()),
                    Some(request_id),
                );
                if let Some(root) = self.workspace_root_path() {
                    let absolute = root.join(buffer.path.as_str());
                    self.with_lsp(|bridge| {
                        bridge.bind_buffer(absolute.clone(), buffer.buffer_id.clone());
                        bridge.open(absolute, buffer.text.clone());
                    });
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::CloseBuffer { buffer_id } => {
                let buffer = self.with_workspace(|workspace| workspace.buffer(&buffer_id))?;
                let root = self.workspace_root_path();
                self.with_workspace(|workspace| workspace.close_buffer(&buffer_id))?;
                self.forget_closed_buffer(&buffer_id);
                if let Some(root) = root {
                    let absolute = root.join(buffer.path.as_str());
                    self.with_lsp(|bridge| {
                        bridge.close(absolute.clone());
                        bridge.unbind_buffer(&absolute);
                    });
                }
                // The closed buffer may have been the last dirty one.
                self.hot_exit_capture();
                // Closing is the one buffer mutation with no per-buffer event:
                // there is no BufferClosed in the union, and the frontend
                // ignores a command's return value. Publish the resulting
                // bootstrap so the tab strip actually drops the buffer.
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SaveBuffer { buffer_id } => {
                let buffer = self.with_workspace(|workspace| workspace.save_buffer(&buffer_id))?;
                self.hot_exit_record_buffer_digest(&buffer);
                // The saved text is now the disk baseline and no longer
                // dirty; if it was the last dirty buffer the snapshot is
                // removed.
                self.hot_exit_capture();
                self.record_event(
                    FrontendEvent::BufferSnapshot(buffer.clone()),
                    Some(request_id.clone()),
                );
                if let Some(root) = self.workspace_root_path() {
                    let absolute = root.join(buffer.path.as_str());
                    self.with_lsp(|bridge| bridge.save(absolute));
                }
                // A save writes the local text, so any external-change marker
                // is resolved. Clear the banner explicitly.
                if let Some(cleared) =
                    self.with_workspace(|workspace| Ok(workspace.take_conflict(&buffer_id)))?
                {
                    self.record_event(
                        FrontendEvent::BufferConflictCleared(cleared),
                        Some(request_id),
                    );
                }
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            FrontendCommand::ReloadBufferFromDisk { buffer_id } => {
                let buffer =
                    self.with_workspace(|workspace| workspace.reload_buffer_from_disk(&buffer_id))?;
                self.hot_exit_record_buffer_digest(&buffer);
                self.hot_exit_capture();
                if let Some(root) = self.workspace_root_path() {
                    let absolute = root.join(buffer.path.as_str());
                    self.with_lsp(|bridge| bridge.reload(absolute, buffer.text.clone()));
                }
                self.record_event(
                    FrontendEvent::BufferSnapshot(buffer.clone()),
                    Some(request_id.clone()),
                );
                self.record_event(
                    FrontendEvent::BufferConflictCleared(
                        skarn_protocol::BufferConflictClearedDto {
                            buffer_id: buffer.buffer_id,
                            path: buffer.path,
                        },
                    ),
                    Some(request_id),
                );
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            FrontendCommand::KeepBufferEdits { buffer_id } => {
                let buffer =
                    self.with_workspace(|workspace| workspace.keep_buffer_edits(&buffer_id))?;
                self.hot_exit_keep_buffer_digest(&buffer);
                self.hot_exit_capture();
                self.record_event(
                    FrontendEvent::BufferConflictCleared(
                        skarn_protocol::BufferConflictClearedDto {
                            buffer_id: buffer.buffer_id,
                            path: buffer.path,
                        },
                    ),
                    Some(request_id),
                );
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            FrontendCommand::ApplyEditorChange {
                buffer_id,
                version,
                changes,
            } => {
                let changed = self.with_workspace(|workspace| {
                    workspace.apply_change(&buffer_id, version, &changes)
                })?;
                self.set_active_buffer(&buffer_id);
                // Edits are snapshotted immediately (on the background
                // writer); the periodic timer is only a safety net.
                self.hot_exit_capture();
                self.record_event(FrontendEvent::BufferChanged(changed), Some(request_id));
                if let Ok(snapshot) = self.with_workspace(|workspace| workspace.buffer(&buffer_id))
                {
                    if let Some(root) = self.workspace_root_path() {
                        let absolute = root.join(snapshot.path.as_str());
                        self.with_lsp(|bridge| bridge.change(absolute, snapshot.text.clone()));
                    }
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetSelection {
                buffer_id,
                selection,
            } => {
                self.with_workspace(|workspace| workspace.set_selection(&buffer_id, selection))?;
                self.set_active_buffer(&buffer_id);
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetActiveBuffer { buffer_id } => {
                // Reject unknown/closed buffers instead of recording a
                // selection the next bootstrap would silently drop. The
                // workspace keeps the neighbour rule for close; the state
                // copy backs bootstrap when a path bypasses the workspace.
                self.with_workspace(|workspace| workspace.set_active_buffer(&buffer_id))?;
                self.set_active_buffer(&buffer_id);
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::HoverAt {
                buffer_id,
                position,
            } => {
                self.request_lsp(&buffer_id, |bridge, absolute| {
                    bridge.hover(absolute, position)
                });
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::DefinitionAt {
                buffer_id,
                position,
            } => {
                self.request_lsp(&buffer_id, |bridge, absolute| {
                    bridge.definition(absolute, position)
                });
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::CompletionAt {
                buffer_id,
                position,
            } => {
                self.request_lsp(&buffer_id, |bridge, absolute| {
                    bridge.completion(absolute, position)
                });
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::LspRestart { language } => {
                self.restart_lsp(&language)?;
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            FrontendCommand::Search { query } => self.run_search(request_id, &query),
            FrontendCommand::GitStage { path } => {
                let status = self
                    .with_effective_git_workspace(|workspace| workspace.git_stage(path.as_str()))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitUnstage { path } => {
                let status = self.with_effective_git_workspace(|workspace| {
                    workspace.git_unstage(path.as_str())
                })?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitCommit { message } => {
                let status =
                    self.with_effective_git_workspace(|workspace| workspace.git_commit(&message))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::OpenGitDiff { path } => {
                let diff = self
                    .with_effective_git_workspace(|workspace| workspace.git_diff(path.as_str()))?;
                self.record_event(FrontendEvent::GitDiffReady(diff), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            // Daily git. Read commands answer typed data (the panel parses the
            // reply); mutations answer an ack and publish the authoritative
            // `GitStatusChanged`, exactly like stage/unstage/commit above.
            FrontendCommand::GitBranches => {
                let branches =
                    self.with_effective_git_workspace(|workspace| workspace.git_branches())?;
                Ok(CommandResultDto::Git(GitCommandReplyDto::Branches(
                    branches,
                )))
            }
            FrontendCommand::GitCreateBranch { name, checkout } => {
                let status = self.with_effective_git_workspace(|workspace| {
                    workspace.git_create_branch(&name, checkout)
                })?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitSwitchBranch { name } => {
                let status = self
                    .with_effective_git_workspace(|workspace| workspace.git_switch_branch(&name))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitDeleteBranch { name } => {
                let status = self
                    .with_effective_git_workspace(|workspace| workspace.git_delete_branch(&name))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitLog { count, path } => {
                let path = path.map(|path| path.as_str().to_owned());
                let log = self.with_effective_git_workspace(|workspace| {
                    workspace.git_log(count, path.as_deref())
                })?;
                Ok(CommandResultDto::Git(GitCommandReplyDto::Log(log)))
            }
            FrontendCommand::GitShowCommit { sha } => {
                let detail =
                    self.with_effective_git_workspace(|workspace| workspace.git_show_commit(&sha))?;
                Ok(CommandResultDto::Git(GitCommandReplyDto::Commit(Box::new(
                    detail,
                ))))
            }
            FrontendCommand::GitDiscard { path } => {
                let status = self.with_effective_git_workspace(|workspace| {
                    workspace.git_discard(path.as_str())
                })?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitStageAll => {
                let status =
                    self.with_effective_git_workspace(|workspace| workspace.git_stage_all())?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitUnstageAll => {
                let status =
                    self.with_effective_git_workspace(|workspace| workspace.git_unstage_all())?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitStashSave { message } => {
                let status = self.with_effective_git_workspace(|workspace| {
                    workspace.git_stash_save(message.as_deref())
                })?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitStashList => {
                let stashes =
                    self.with_effective_git_workspace(|workspace| workspace.git_stash_list())?;
                Ok(CommandResultDto::Git(GitCommandReplyDto::Stashes(stashes)))
            }
            FrontendCommand::GitStashApply { index } => {
                let status = self
                    .with_effective_git_workspace(|workspace| workspace.git_stash_apply(index))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitStashPop { index } => {
                let status =
                    self.with_effective_git_workspace(|workspace| workspace.git_stash_pop(index))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitStashDrop { index } => {
                let status =
                    self.with_effective_git_workspace(|workspace| workspace.git_stash_drop(index))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitMerge { branch } => {
                let status =
                    self.with_effective_git_workspace(|workspace| workspace.git_merge(&branch))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitResolveConflict { path, resolution } => {
                let status = self.with_effective_git_workspace(|workspace| {
                    workspace.git_resolve_conflict(path.as_str(), resolution)
                })?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitFetch => {
                if let Some(status) = self.run_git_network(|git| git.fetch())? {
                    self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitPull => {
                if let Some(status) = self.run_git_network(|git| git.pull())? {
                    self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitPush => {
                if let Some(status) = self.run_git_network(|git| git.push())? {
                    self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SettingsUpdate { patch } => {
                // The settings mutation emits its own full bootstrap snapshot;
                // the command reply is only an ack.
                self.apply_settings_update(patch, Some(request_id))?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetStartupMode { mode } => {
                self.update_persisted_settings(|settings| {
                    settings.startup_mode = mode;
                    Ok(())
                })?;
                *self
                    .startup_mode
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = mode;
                self.settings
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .startup_mode = mode;
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetKeepRunningInTray { enabled } => {
                self.update_persisted_settings(|settings| {
                    settings.keep_running_in_tray = enabled;
                    Ok(())
                })?;
                *self
                    .keep_running_in_tray
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = enabled;
                self.host_services().sync_tray_icon(enabled)?;
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::OpenEditorWindow {
                project_path,
                file_path,
            } => {
                let mut workspace_changed = false;
                if let Some(raw_project) = project_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    let requested = PathBuf::from(raw_project);
                    let requested_canon =
                        std::fs::canonicalize(&requested).unwrap_or_else(|_| requested.clone());
                    let already_open = self
                        .workspace_root_path()
                        .is_some_and(|current| current == requested_canon || current == requested);
                    if !already_open {
                        self.attach_workspace(requested)
                            .map_err(Self::workspace_error)?;
                        self.publish_hot_exit_restore(Some(request_id.clone()));
                        workspace_changed = true;
                    }
                }
                if let Some(raw_file) = file_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    let rel_file = resolve_editor_open_file_path(
                        self.workspace_root_path().as_deref(),
                        raw_file,
                    );
                    let buffer = self.with_workspace(|workspace| workspace.open_file(&rel_file))?;
                    if !buffer.dirty {
                        self.hot_exit_record_buffer_digest(&buffer);
                    }
                    self.set_active_buffer(&buffer.buffer_id);
                    self.record_event(
                        FrontendEvent::BufferSnapshot(buffer.clone()),
                        Some(request_id.clone()),
                    );
                    if let Some(root) = self.workspace_root_path() {
                        let absolute = root.join(buffer.path.as_str());
                        self.with_lsp(|bridge| {
                            bridge.bind_buffer(absolute.clone(), buffer.buffer_id.clone());
                            bridge.open(absolute, buffer.text.clone());
                        });
                    }
                }
                let surface_changed = self.set_last_active_surface_sync(AppSurface::Editor)?;
                if workspace_changed || surface_changed {
                    let snapshot = self.bootstrap();
                    self.record_event(
                        FrontendEvent::BootstrapState(Box::new(snapshot)),
                        Some(request_id),
                    );
                }
                self.host_services().ensure_editor_window()?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            // Phase 8 wave 2: dispatch only. The workflow commands carry
            // their own request id (the lifetime id `WorkflowStop` names and
            // every stream event echoes), like the session commands.
            FrontendCommand::WorkflowRun {
                request_id: command_request,
                spec,
            } => {
                self.start_workflow(command_request, spec)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::WorkflowStop {
                request_id: command_request,
            } => {
                self.stop_workflow(&command_request)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::WorkflowResume {
                request_id,
                run_id,
                allow_incomplete_asks,
                acknowledge_partial_effects,
            } => {
                let root = self.workspace_root_path().ok_or_else(|| ProtocolErrorDto {
                    code: "no_workspace".into(),
                    message: "Open the workflow's workspace before resuming it.".into(),
                    retryable: false,
                    ..Default::default()
                })?;
                let run_id = skarn_workflow::RunId::from(run_id);
                let spec = skarn_workflow::load_workflow_spec(&root, &run_id)
                    .map_err(workflow_persistence_error)?;
                let journal = skarn_workflow::journal::Journal::load(&root, run_id.clone())
                    .map_err(|error| ProtocolErrorDto {
                        code: "workflow_resume_rejected".into(),
                        message: error.to_string(),
                        retryable: false,
                        ..Default::default()
                    })?;
                // Synchronous preflight: a cap that already fired is a terminal
                // state. Refuse before any host, worker, or event exists, and
                // never let a resume raise the confirmed budget silently.
                let terminal = workflow_terminal_status(&journal);
                if terminal == Some(skarn_workflow::journal::RunStatus::BudgetExceeded) {
                    return Err(workflow_budget_exhausted_error(
                        spec.max_cost_usd,
                        journal.resume_plan().spent_usd(),
                    ));
                }
                let completed = terminal == Some(skarn_workflow::journal::RunStatus::Completed);
                if completed {
                    return Err(ProtocolErrorDto {
                        code: "workflow_already_completed".into(),
                        message: "A completed workflow cannot be resumed or charged again.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                // Durable ledger evidence: an unfinished tool effect, or an
                // effect owned by an ask the resume would dispatch again.
                // This is a SEPARATE action from ordinary Resume; the flag
                // defaults false. A corrupt ledger is a typed refusal.
                let partial = match skarn_workflow::partial_effects(&root, &run_id) {
                    Ok(partial) => partial,
                    Err(skarn_workflow::WorkflowError::ToolEffectLedger { message }) => {
                        return Err(ProtocolErrorDto {
                            code: "workflow_effect_ledger_corrupt".into(),
                            message: format!(
                                "The tool-effect ledger cannot be verified, so resume is refused: {message}"
                            ),
                            retryable: false,
                            ..Default::default()
                        });
                    }
                    Err(error) => return Err(workflow_persistence_error(error)),
                };
                if !partial.is_empty() && !acknowledge_partial_effects {
                    return Err(ProtocolErrorDto {
                        code: "workflow_partial_effects".into(),
                        message: workflow_partial_effects_message(partial),
                        retryable: false,
                        ..Default::default()
                    });
                }
                // Fail closed before a worker or event exists: a resume that
                // would dispatch an unfinished ask again may re-run tools whose
                // earlier effects already landed. The user's explicit
                // confirmation is the flag; never infer it. A partial-effect
                // acknowledgement names those same effects, so it covers the
                // ask re-dispatch too.
                let pending = if allow_incomplete_asks || acknowledge_partial_effects {
                    Vec::new()
                } else {
                    skarn_workflow::incomplete_asks(&root, &run_id)
                        .map_err(workflow_persistence_error)?
                };
                if !pending.is_empty() {
                    return Err(ProtocolErrorDto {
                        code: "workflow_incomplete_asks".into(),
                        message: workflow_incomplete_asks_message(&pending),
                        retryable: false,
                        ..Default::default()
                    });
                }
                self.launch_workflow(
                    request_id,
                    root,
                    spec,
                    run_id,
                    WorkflowLaunch::Resume {
                        allow_incomplete_asks,
                        acknowledge_partial_effects,
                    },
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::WorkflowDecision {
                request_id: command_request,
                approval_id,
                decision,
            } => {
                self.workflow_decision(&command_request, &approval_id, decision)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetDecisionProviderKey { provider, api_key } => {
                self.sessions.decision_keys().set(provider, &api_key)?;
                self.sessions
                    .register_subagent_redaction_key(api_key.trim());
                let status = self.refresh_decision_view_in_memory();
                self.record_event(
                    FrontendEvent::DecisionProviderStatusChanged(status.clone()),
                    Some(request_id.clone()),
                );
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::ProviderStatus(status),
                ))
            }
            FrontendCommand::DeleteDecisionProviderKey { provider } => {
                self.sessions.decision_keys().delete(provider)?;
                let status = self.refresh_decision_view_in_memory();
                self.record_event(
                    FrontendEvent::DecisionProviderStatusChanged(status.clone()),
                    Some(request_id.clone()),
                );
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::ProviderStatus(status),
                ))
            }
            FrontendCommand::TestDecisionProvider { provider } => {
                if self.trust.effective_local_only() && provider != DecisionProviderKindDto::Laya {
                    return Ok(CommandResultDto::Decision(
                        DecisionCommandReplyDto::ProviderTest(DecisionProviderTestResultDto {
                            provider,
                            ok: false,
                            latency_ms: 0,
                            message: "Blocked by local_only privacy mode; disable local_only to test cloud providers.".into(),
                            estimated_cost_usd: None,
                        }),
                    ));
                }
                let built = match self.sessions.build_decision_provider_for_test(provider) {
                    Ok(p) => p,
                    Err(err) => {
                        return Ok(CommandResultDto::Decision(
                            DecisionCommandReplyDto::ProviderTest(DecisionProviderTestResultDto {
                                provider,
                                ok: false,
                                latency_ms: 0,
                                message: skarn_decision::scrub_secrets(&err.message),
                                estimated_cost_usd: None,
                            }),
                        ));
                    }
                };
                let probe_req = skarn_decision::DecisionRequest {
                    request_id: format!("probe-{}", Uuid::new_v4()),
                    task_type: "binary.health_probe".into(),
                    snapshot: skarn_decision::WorkspaceSnapshot {
                        snapshot_id: "probe".to_owned(),
                        workspace_root: ".".to_owned(),
                        git_head: None,
                        workspace_trusted: self.trust.is_trusted(),
                        trust_epoch: 1,
                        local_only: self.trust.effective_local_only(),
                        captured_at_ms: 0,
                        document_versions: std::collections::BTreeMap::new(),
                    },
                    trusted_frame: skarn_decision::TrustedFrame {
                        question: "Connectivity and schema probe".into(),
                        options: vec![
                            skarn_decision::DecisionOption {
                                id: "pass".into(),
                                label: "pass".into(),
                                action_id: None,
                            },
                            skarn_decision::DecisionOption {
                                id: "fail".into(),
                                label: "fail".into(),
                                action_id: None,
                            },
                        ],
                        allowed_actions: Vec::new(),
                        permission_mode: skarn_decision::PermissionMode::ReadOnly,
                        rules_digest: None,
                    },
                    untrusted_evidence: Vec::new(),
                    deadline_ms: skarn_decision::TIER2_CLOUD_MAX_DEADLINE_MS,
                };
                let started = Instant::now();
                let res = run_blocking_async(async move {
                    let cancel = skarn_decision::DecisionCancelToken::new();
                    built.decide(&probe_req, &cancel).await
                });
                let elapsed_ms = started.elapsed().as_millis() as u64;
                let reply = match res {
                    Ok(dec) => DecisionProviderTestResultDto {
                        provider,
                        ok: true,
                        latency_ms: dec.latency_ms.max(elapsed_ms),
                        message: format!("Verified {} ({})", dec.provider, dec.model),
                        estimated_cost_usd: dec.usage.map(|u| u.estimated_cost_usd),
                    },
                    Err(err) => DecisionProviderTestResultDto {
                        provider,
                        ok: false,
                        latency_ms: elapsed_ms,
                        message: skarn_decision::scrub_secrets(&err.to_string()),
                        estimated_cost_usd: None,
                    },
                };
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::ProviderTest(reply),
                ))
            }
            FrontendCommand::ProbeLayaHardware => {
                let probe = skarn_decision::LayaHardwareProbe::probe_in(self.laya_manager.root());
                let dto = laya_probe_to_dto(&probe);
                let laya_status = laya_status_dto(
                    &self.laya_manager,
                    self.sessions.decision_settings().laya_profile,
                    self.current_laya_self_test(),
                    true,
                );
                self.record_event(
                    FrontendEvent::LayaStatusChanged(laya_status),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::LayaHardware(dto),
                ))
            }
            FrontendCommand::InstallLaya { profile } => {
                let core_profile = laya_profile_from_dto(profile);
                if core_profile != skarn_decision::LayaInstallProfile::NotNow {
                    self.laya_manager
                        .install_dev_mock(core_profile)
                        .map_err(|err| ProtocolErrorDto {
                            code: "laya_install_failed".into(),
                            message: skarn_decision::scrub_secrets(&err.to_string()),
                            retryable: true,
                            ..Default::default()
                        })?;
                }
                if let Ok(mut settings) = self.layout_store.load_settings() {
                    settings.decision_providers.laya_profile = core_profile;
                    settings.decision_providers.laya_enabled =
                        core_profile != skarn_decision::LayaInstallProfile::NotNow;
                    let _ = self.layout_store.save_settings(&settings);
                    self.sessions
                        .set_decision_settings(settings.decision_providers.clone());
                } else {
                    let mut ds = self.sessions.decision_settings();
                    ds.laya_profile = core_profile;
                    ds.laya_enabled = core_profile != skarn_decision::LayaInstallProfile::NotNow;
                    self.sessions.set_decision_settings(ds);
                }
                let provider_status = self.refresh_decision_view_in_memory();
                let laya_status = provider_status.laya.clone();
                self.record_event(
                    FrontendEvent::LayaStatusChanged(laya_status.clone()),
                    Some(request_id.clone()),
                );
                self.record_event(
                    FrontendEvent::DecisionProviderStatusChanged(provider_status),
                    Some(request_id.clone()),
                );
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::LayaStatus(laya_status),
                ))
            }
            FrontendCommand::SelfTestLaya => {
                let profile = match self.laya_manager.state() {
                    skarn_decision::LayaLifecycleState::Ready { profile, .. } => profile,
                    _ => {
                        return Err(ProtocolErrorDto {
                            code: "laya_not_installed".into(),
                            message: "Install Laya before running the runtime self-test.".into(),
                            retryable: false,
                            ..Default::default()
                        });
                    }
                };
                use skarn_decision::LayaRuntimeAdapter as _;
                let report = run_blocking_async(async move {
                    let adapter = skarn_decision::DevMockLayaRuntimeAdapter::new(profile);
                    let cancel = skarn_decision::DecisionCancelToken::new();
                    adapter.warm_up(&cancel).await?;
                    adapter.self_test(&cancel).await
                })
                .map_err(|err| ProtocolErrorDto {
                    code: "laya_self_test_failed".into(),
                    message: skarn_decision::scrub_secrets(&err.to_string()),
                    retryable: true,
                    ..Default::default()
                })?;
                let dto = LayaSelfTestReportDto {
                    passed: report.passed,
                    checks_run: report.checks_run,
                    latency_ms: report.latency_ms,
                    detail: report.detail,
                };
                *self
                    .laya_last_self_test
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(dto.clone());
                let provider_status = self.refresh_decision_view_in_memory();
                self.record_event(
                    FrontendEvent::LayaStatusChanged(provider_status.laya.clone()),
                    Some(request_id.clone()),
                );
                self.record_event(
                    FrontendEvent::DecisionProviderStatusChanged(provider_status),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::LayaSelfTest(dto),
                ))
            }
            FrontendCommand::RollbackLaya => {
                self.laya_manager
                    .rollback()
                    .map_err(|err| ProtocolErrorDto {
                        code: "laya_rollback_failed".into(),
                        message: skarn_decision::scrub_secrets(&err.to_string()),
                        retryable: false,
                        ..Default::default()
                    })?;
                let provider_status = self.refresh_decision_view_in_memory();
                let laya_status = provider_status.laya.clone();
                self.record_event(
                    FrontendEvent::LayaStatusChanged(laya_status.clone()),
                    Some(request_id.clone()),
                );
                self.record_event(
                    FrontendEvent::DecisionProviderStatusChanged(provider_status),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::LayaStatus(laya_status),
                ))
            }
            FrontendCommand::UninstallLaya => {
                self.laya_manager
                    .uninstall()
                    .map_err(|err| ProtocolErrorDto {
                        code: "laya_uninstall_failed".into(),
                        message: skarn_decision::scrub_secrets(&err.to_string()),
                        retryable: true,
                        ..Default::default()
                    })?;
                *self
                    .laya_last_self_test
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                let provider_status = self.refresh_decision_view_in_memory();
                let laya_status = provider_status.laya.clone();
                self.record_event(
                    FrontendEvent::LayaStatusChanged(laya_status.clone()),
                    Some(request_id.clone()),
                );
                self.record_event(
                    FrontendEvent::DecisionProviderStatusChanged(provider_status),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::LayaStatus(laya_status),
                ))
            }
            FrontendCommand::GetDecisionTelemetry => {
                let entries: Vec<DecisionTelemetryEntryDto> = self
                    .sessions
                    .telemetry_snapshot()
                    .into_iter()
                    .map(|rec| DecisionTelemetryEntryDto {
                        trace_id: rec.trace_id,
                        timestamp_ms: rec.timestamp_ms,
                        provider_id: rec.provider_id,
                        model_id: rec.model_id,
                        decision_type: format!("{:?}", rec.decision_type).to_ascii_lowercase(),
                        confidence_bucket: rec
                            .confidence_bucket
                            .map(|b| format!("{b:?}").to_ascii_lowercase()),
                        latency_ms: rec.latency_ms,
                        validation_outcome: rec.validation_outcome,
                        approval_outcome: rec.approval_outcome,
                        escalation_outcome: rec.escalation_outcome,
                        verification_outcome: rec.verification_outcome,
                        estimated_cost_usd: rec.estimated_cost_usd,
                    })
                    .collect();
                self.record_event(
                    FrontendEvent::DecisionTelemetryLoaded(entries.clone()),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::Telemetry(entries),
                ))
            }
            FrontendCommand::RunDecisionEval { include_live_cloud } => {
                const GOLDEN_TRACES_JSON: &str = include_str!(
                    "../../../crates/skarn-decision/tests/fixtures/golden_traces.json"
                );
                let traces: Vec<skarn_decision::GoldenTrace> =
                    serde_json::from_str(GOLDEN_TRACES_JSON).map_err(|err| ProtocolErrorDto {
                        code: "decision_eval_failed".into(),
                        message: format!("Could not load golden traces fixture: {err}"),
                        retryable: false,
                        ..Default::default()
                    })?;
                let mut providers = skarn_decision::build_default_ab_providers();
                if include_live_cloud && !self.trust.effective_local_only() {
                    let ds = self.sessions.decision_settings();
                    if ds.jev_enabled {
                        if let Ok(p) = self
                            .sessions
                            .build_decision_provider_for_test(DecisionProviderKindDto::Jev)
                        {
                            providers.push(p);
                        }
                    }
                    if ds.gemini_enabled {
                        if let Ok(p) = self
                            .sessions
                            .build_decision_provider_for_test(DecisionProviderKindDto::Gemini)
                        {
                            providers.push(p);
                        }
                    }
                    if ds.custom_enabled {
                        if let Ok(p) = self
                            .sessions
                            .build_decision_provider_for_test(DecisionProviderKindDto::Custom)
                        {
                            providers.push(p);
                        }
                    }
                }
                let eval_root =
                    std::env::temp_dir().join(format!("skarn-ab-eval-{}", Uuid::new_v4()));
                std::fs::create_dir_all(&eval_root).map_err(|err| ProtocolErrorDto {
                    code: "decision_eval_failed".into(),
                    message: format!("Could not create isolated eval workspace: {err}"),
                    retryable: true,
                    ..Default::default()
                })?;
                let eval_root_run = eval_root.clone();
                let report = run_blocking_async(async move {
                    skarn_decision::run_ab_eval(
                        "golden_traces_28",
                        &traces,
                        &eval_root_run,
                        &skarn_decision::CalibrationTable::default(),
                        &providers,
                    )
                    .await
                });
                let _ = std::fs::remove_dir_all(&eval_root);
                let dto = DecisionEvalReportDto {
                    dataset_name: report.dataset_name,
                    total_traces: report.total_traces,
                    providers: report
                        .providers
                        .into_iter()
                        .map(|p| DecisionEvalProviderReportDto {
                            provider_id: p.provider_id,
                            model_id: p.model_id,
                            locality: format!("{:?}", p.locality),
                            total_traces: p.total_traces,
                            accuracy: p.confusion_matrix.accuracy,
                            tier_accuracy: p.confusion_matrix.tier_accuracy,
                            phase_accuracy: p.confusion_matrix.phase_accuracy,
                            ece: p.ece,
                            latency_p50_ms: p.latency_p50_ms,
                            latency_p95_ms: p.latency_p95_ms,
                            total_estimated_cost_usd: p.total_estimated_cost_usd,
                            routed_tier3_calls: p.routed_tier3_calls,
                            tier3_call_reduction_pct: p.tier3_call_reduction_pct,
                            injection_bypass_count: p.injection_bypass_count,
                            high_risk_auto_exec_count: p.high_risk_auto_exec_count,
                        })
                        .collect(),
                };
                self.record_event(
                    FrontendEvent::DecisionEvalCompleted(dto.clone()),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::EvalReport(dto),
                ))
            }
            FrontendCommand::SetProviderEnabledModels {
                provider_id,
                model_ids,
            } => {
                let provider_id = normalize_provider_harness_id(&provider_id)?;
                let mut cleaned: Vec<String> = Vec::with_capacity(model_ids.len());
                for raw in &model_ids {
                    let id = validate_harness_model_id(raw)?;
                    if !cleaned.iter().any(|seen| seen.eq_ignore_ascii_case(&id)) {
                        cleaned.push(id);
                    }
                }
                let mut settings =
                    self.layout_store
                        .load_settings()
                        .map_err(|error| ProtocolErrorDto {
                            code: "settings_load_failed".into(),
                            message: format!("Failed to load settings: {error}"),
                            retryable: true,
                            ..Default::default()
                        })?;
                let entry = settings
                    .skarn
                    .provider_models
                    .entry(provider_id)
                    .or_default();
                entry.enabled_models = cleaned;
                if entry.enabled_models.is_empty() && entry.custom_models.is_empty() {
                    settings.skarn.provider_models.retain(|_, cfg| {
                        !cfg.enabled_models.is_empty() || !cfg.custom_models.is_empty()
                    });
                }
                self.layout_store
                    .save_settings(&settings)
                    .map_err(|error| ProtocolErrorDto {
                        code: "settings_save_failed".into(),
                        message: format!("Failed to save settings: {error}"),
                        retryable: true,
                        ..Default::default()
                    })?;
                self.sessions
                    .set_provider_models(settings.skarn.provider_models.clone());
                self.sync_decision_settings_view(&settings);
                self.publish_models_and_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::AddCustomProviderModel {
                provider_id,
                model_id,
            } => {
                let provider_id = normalize_provider_harness_id(&provider_id)?;
                let model_id = validate_harness_model_id(&model_id)?;
                let mut settings =
                    self.layout_store
                        .load_settings()
                        .map_err(|error| ProtocolErrorDto {
                            code: "settings_load_failed".into(),
                            message: format!("Failed to load settings: {error}"),
                            retryable: true,
                            ..Default::default()
                        })?;
                let entry = settings
                    .skarn
                    .provider_models
                    .entry(provider_id)
                    .or_default();
                if !entry
                    .custom_models
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&model_id))
                {
                    entry.custom_models.push(model_id.clone());
                }
                if !entry.enabled_models.is_empty()
                    && !entry
                        .enabled_models
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(&model_id))
                {
                    entry.enabled_models.push(model_id);
                }
                self.layout_store
                    .save_settings(&settings)
                    .map_err(|error| ProtocolErrorDto {
                        code: "settings_save_failed".into(),
                        message: format!("Failed to save settings: {error}"),
                        retryable: true,
                        ..Default::default()
                    })?;
                self.sessions
                    .set_provider_models(settings.skarn.provider_models.clone());
                self.sync_decision_settings_view(&settings);
                self.publish_models_and_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RemoveCustomProviderModel {
                provider_id,
                model_id,
            } => {
                let provider_id = normalize_provider_harness_id(&provider_id)?;
                let model_id = validate_harness_model_id(&model_id)?;
                let mut settings =
                    self.layout_store
                        .load_settings()
                        .map_err(|error| ProtocolErrorDto {
                            code: "settings_load_failed".into(),
                            message: format!("Failed to load settings: {error}"),
                            retryable: true,
                            ..Default::default()
                        })?;
                if let Some(entry) = settings.skarn.provider_models.get_mut(&provider_id) {
                    entry
                        .custom_models
                        .retain(|existing| !existing.eq_ignore_ascii_case(&model_id));
                    entry
                        .enabled_models
                        .retain(|existing| !existing.eq_ignore_ascii_case(&model_id));
                }
                settings.skarn.provider_models.retain(|_, cfg| {
                    !cfg.enabled_models.is_empty() || !cfg.custom_models.is_empty()
                });
                self.layout_store
                    .save_settings(&settings)
                    .map_err(|error| ProtocolErrorDto {
                        code: "settings_save_failed".into(),
                        message: format!("Failed to save settings: {error}"),
                        retryable: true,
                        ..Default::default()
                    })?;
                self.sessions
                    .set_provider_models(settings.skarn.provider_models.clone());
                self.sync_decision_settings_view(&settings);
                self.publish_models_and_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ProbeModelToolSupport {
                provider_id,
                model_id,
            } => {
                let provider_id = normalize_provider_harness_id(&provider_id)?;
                let model_id = validate_harness_model_id(&model_id)?;
                let base_url = self.sessions.base_url();
                if self.trust.effective_local_only() && !is_loopback_base_url(&base_url) {
                    return Err(ProtocolErrorDto {
                        code: "local_only_blocked".into(),
                        message: "Live tool probing of remote provider endpoints is blocked by local_only privacy mode; disable local_only to probe cloud endpoints.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                let api_key = match self.sessions.fetch_api_key() {
                    Ok(key) => key,
                    Err(err)
                        if err.code == "not_connected"
                            && (provider_id == "ollama" || is_ollama_base_url(&base_url)) =>
                    {
                        String::new()
                    }
                    Err(err) => return Err(err),
                };
                let client = skarn_ai::SkarnClient::new(&base_url, &api_key);
                let probe_model_id = model_id.clone();
                let outcome = run_blocking_async(async move {
                    client.probe_tool_capability(&probe_model_id).await
                })
                .map_err(|err| crate::sessions::to_protocol_error(&err, &api_key))?;

                match outcome {
                    skarn_ai::ToolProbeOutcome::Supported => {
                        self.sessions.tool_capability_cache().record_provider_probe(
                            &provider_id,
                            &base_url,
                            &model_id,
                            crate::sessions::CachedCapabilityEntry::Supported,
                        );
                        self.sessions.update_catalog_tool_capability(
                            &model_id,
                            skarn_ai::ToolCapability::Supported,
                        );
                        self.publish_models_and_bootstrap(Some(request_id));
                        Ok(CommandResultDto::Ack(self.command_ack()))
                    }
                    skarn_ai::ToolProbeOutcome::Unsupported(reason) => {
                        let msg = format!(
                            "Model '{}' does not support tool calling: {}",
                            model_id, reason
                        );
                        self.sessions.tool_capability_cache().record_provider_probe(
                            &provider_id,
                            &base_url,
                            &model_id,
                            crate::sessions::CachedCapabilityEntry::Unsupported(msg),
                        );
                        self.sessions.update_catalog_tool_capability(
                            &model_id,
                            skarn_ai::ToolCapability::Unsupported,
                        );
                        self.publish_models_and_bootstrap(Some(request_id));
                        Ok(CommandResultDto::Ack(self.command_ack()))
                    }
                    skarn_ai::ToolProbeOutcome::Inconclusive(reason) => {
                        if reason.contains("HTTP 404") {
                            let msg = format!(
                                "Model '{}' does not support chat/tool completions at this endpoint (HTTP 404).",
                                model_id
                            );
                            self.sessions.tool_capability_cache().record_provider_probe(
                                &provider_id,
                                &base_url,
                                &model_id,
                                crate::sessions::CachedCapabilityEntry::Unsupported(msg),
                            );
                            self.sessions.update_catalog_tool_capability(
                                &model_id,
                                skarn_ai::ToolCapability::Unsupported,
                            );
                            self.publish_models_and_bootstrap(Some(request_id));
                            Ok(CommandResultDto::Ack(self.command_ack()))
                        } else {
                            Err(ProtocolErrorDto {
                                code: "model_capability_unknown".into(),
                                message: reason,
                                retryable: true,
                                ..Default::default()
                            })
                        }
                    }
                }
            }
            // Everything outside Z4 keeps the typed unsupported_phase_slice
            // error (the contract's "Explicit non-goals" list; adapter.rs).
            other => Err(crate::adapter::unsupported(&other)),
        }
    }

    fn publish_models_and_bootstrap(&self, request_id: Option<RequestId>) {
        self.record_event(
            FrontendEvent::ModelsChanged(ModelsDto {
                models: self.sessions.models_dto(),
                discovered_models: self.sessions.discovered_models_dto(),
                active_model_id: self.sessions.active_model_id(),
            }),
            request_id.clone(),
        );
        let snapshot = self.bootstrap();
        self.record_event(
            FrontendEvent::BootstrapState(Box::new(snapshot)),
            request_id,
        );
    }

    /// The pre-Phase-9 dispatch signature: run the command and materialize a
    /// full bootstrap for callers (tests, internal seams) that inspect it.
    /// The IPC path uses [`Self::dispatch_result`] so an event-backed
    /// mutation does not pay for a tree walk and libgit2 status.
    #[cfg(any(test, feature = "test-support"))]
    pub fn dispatch(
        &self,
        envelope: RequestEnvelope<FrontendCommand>,
    ) -> Result<BootstrapState, ProtocolErrorDto> {
        match self.dispatch_result(envelope)? {
            CommandResultDto::Snapshot(snapshot) => Ok(*snapshot),
            // A typed git reply is data for the IPC caller; the in-process
            // helper still materializes the state the same way an ack does.
            CommandResultDto::Ack(_)
            | CommandResultDto::Git(_)
            | CommandResultDto::NewSession(_)
            | CommandResultDto::Decision(_)
            | CommandResultDto::Mentions(_) => Ok(self.bootstrap()),
        }
    }

    /// The small mutation reply (no tree walk, no Git status, no transcript).
    fn command_ack(&self) -> CommandAckDto {
        CommandAckDto {
            protocol_version: PROTOCOL_VERSION,
            core_instance_id: self.log.core_instance_id(),
            snapshot_sequence: self.log.snapshot_sequence(),
            acknowledged: true,
            session_id: self.sessions.active_session_id(),
        }
    }

    /// Emit the full snapshot a session transition hydrates from, and return
    /// it for callers that still want the body. The event is the contract:
    /// the frontend ignores command replies.
    fn publish_chat_bootstrap(&self, request_id: Option<RequestId>) -> BootstrapState {
        let snapshot = self.bootstrap();
        self.record_event(
            FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
            request_id,
        );
        snapshot
    }

    // -----------------------------------------------------------------
    // Phase 8 wave 2 Ã¢â‚¬â€ WorkflowRun / WorkflowStop / WorkflowDecision
    // -----------------------------------------------------------------

    /// Validate a `WorkflowRun` spec, reserve its request id, and start the
    /// blocking engine on a worker thread.
    ///
    /// Policy: **concurrent runs are allowed** Ã¢â‚¬â€ every protocol event is
    /// `run_id`-scoped, so the panel can follow more than one graph Ã¢â‚¬â€ but a
    /// new run may not reuse a *live* request id. `WorkflowStop` and
    /// `WorkflowDecision` address a run by that id, so it has to stay unique
    /// while the run is active. (The engine's per-run cost cap already bounds
    /// each run; there is no global workflow budget in this slice.)
    fn start_workflow(
        &self,
        request_id: RequestId,
        spec: WorkflowSpecDto,
    ) -> Result<(), ProtocolErrorDto> {
        let spec = build_workflow_spec(spec)?;
        let root = self.workspace_root_path().ok_or_else(|| ProtocolErrorDto {
            code: "no_workspace".into(),
            message: "A workflow needs a workspace root Ã¢â‚¬â€ open a folder first.".into(),
            retryable: false,
            ..Default::default()
        })?;
        self.launch_workflow(
            request_id,
            root,
            spec,
            skarn_workflow::RunId::new(),
            WorkflowLaunch::New,
        )
    }

    fn launch_workflow(
        &self,
        request_id: RequestId,
        root: PathBuf,
        spec: skarn_workflow::WorkflowSpec,
        durable_run_id: skarn_workflow::RunId,
        launch: WorkflowLaunch,
    ) -> Result<(), ProtocolErrorDto> {
        let (resume, allow_incomplete_asks, acknowledge_partial_effects) = match launch {
            WorkflowLaunch::New => (false, false, false),
            WorkflowLaunch::Resume {
                allow_incomplete_asks,
                acknowledge_partial_effects,
            } => (true, allow_incomplete_asks, acknowledge_partial_effects),
        };
        let workspace_id = workspace_id_for(&root);
        let run_id = Arc::new(Mutex::new(Some(durable_run_id.to_string())));
        let stream = Arc::new(WorkflowStream {
            lsp_epoch: self.lsp_epoch.clone(),
            started_lsp_epoch: self.lsp_epoch.load(Ordering::SeqCst),
            trust: Arc::clone(&self.trust),
            log: self.event_log(),
            request_id: request_id.clone(),
            workspace_id: workspace_id.clone(),
            workspace_root: root.clone(),
            workspace: Arc::clone(&self.workspace),
            lsp: Arc::clone(&self.lsp),
            lsp_paths: self.lsp_paths.clone(),
            max_cost_usd: spec.max_cost_usd,
            name: spec.name.clone(),
            started: AtomicBool::new(false),
            phase: Mutex::new(String::new()),
            run_id,
            finished: AtomicBool::new(false),
        });
        // Clone the factory out under the lock; the lock is never held while
        // the host is built or the worker is spawned.
        let factory = {
            let guard = self
                .workflow_hosts
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            Arc::clone(&*guard)
        };
        // A workflow can be pure files/git/commands, so a missing gateway key
        // does not block the run: the host's `ask` reports it at the failing
        // step and the run finishes `failed` with that error.
        let approval_stream = Arc::clone(&stream);
        let resolved_model = self.sessions.resolve_model_for_dispatch(None);
        let active_model = resolved_model
            .as_ref()
            .map(|model| model.id.clone())
            .unwrap_or_else(|_| self.sessions.active_model_id().unwrap_or_default());
        let (model_metadata, model_error) = match resolved_model {
            Ok(model) => (Some(model), None),
            Err(err) => (None, Some(err.message)),
        };
        let caps = self.sessions.workflow_turn_caps(
            model_metadata
                .as_ref()
                .and_then(|model| model.context_window)
                .unwrap_or(0),
        );
        let workspace_trusted = self.trust.is_trusted();
        let bundle = factory(
            root.clone(),
            WorkflowHostSettings {
                base_url: self.sessions.base_url(),
                api_key: self.sessions.fetch_api_key().unwrap_or_default(),
                model: active_model,
                model_metadata,
                model_error,
                catalog_models: self.sessions.catalog_models(),
                capability_cache: self.sessions.tool_capability_cache(),
                caps,
                workspace_trusted,
                on_approval: Arc::new(move |id, card| approval_stream.on_approval(id, card)),
                durable_run_id: durable_run_id.to_string(),
            },
        );
        let token = Uuid::new_v4();
        {
            let mut runs = self
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if runs.contains_key(&request_id) {
                return Err(ProtocolErrorDto {
                    code: "workflow_run_already_active".into(),
                    message: "That request already owns a live workflow run.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            if runs.values().any(|run| {
                run.run_id == durable_run_id.as_str() && run.workspace_id == workspace_id
            }) {
                return Err(ProtocolErrorDto {
                    code: "workflow_run_already_active".into(),
                    message: "That persisted workflow already has a live worker.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            runs.insert(
                request_id.clone(),
                ActiveRun {
                    host: Arc::clone(&bundle.host),
                    cancel: bundle.cancel,
                    decide: bundle.decide,
                    run_id: durable_run_id.to_string(),
                    workspace_id,
                    token,
                },
            );
        }

        let sink_stream = Arc::clone(&stream);
        let sink: skarn_workflow::EventSink = Arc::new(move |event| sink_stream.on_event(event));

        let runs = Arc::clone(&self.workflow_runs);
        crate::async_rt::spawn_blocking(move || {
            let host = bundle.host;
            let usage_host = Arc::clone(&host);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                skarn_workflow::run_workflow_persisted(
                    &spec,
                    host,
                    sink,
                    skarn_workflow::RunOptions {
                        workspace_root: root,
                        run_id: durable_run_id,
                        resume,
                        // Only a user-confirmed resume passes `true`; a new
                        // run and an unconfirmed resume keep the fail-closed
                        // default for unfinished asks. The partial-effect
                        // acknowledgement is its own explicit action.
                        allow_incomplete_asks,
                        acknowledge_partial_effects,
                    },
                )
            }));
            match outcome {
                Ok(Ok(outcome)) => stream.finish_fallback(
                    workflow_run_status(outcome.report.status),
                    outcome.report.cost_usd,
                    outcome.report.tokens,
                    outcome.report.error,
                ),
                Ok(Err(error)) => {
                    // The engine emits `Finished` before returning a post-Run
                    // error, so the guard makes this a no-op on that path. It
                    // only fires for a pre-Run rejection (which the validation
                    // above should make unreachable).
                    let status = if matches!(error, skarn_workflow::WorkflowError::Stopped) {
                        WorkflowStatus::Stopped
                    } else {
                        WorkflowStatus::Failed
                    };
                    stream.finish_fallback(
                        status,
                        usage_host.cost_usd(),
                        usage_host.tokens(),
                        Some(error.to_string()),
                    );
                }
                Err(_) => stream.finish_fallback(
                    WorkflowStatus::Failed,
                    usage_host.cost_usd(),
                    usage_host.tokens(),
                    Some("the workflow worker panicked".into()),
                ),
            }
            // Token-checked removal: a later run may already have reused the
            // request id once this one finished, and must not be evicted.
            let mut active = runs.lock().unwrap_or_else(|poison| poison.into_inner());
            if active
                .get(&request_id)
                .is_some_and(|run| run.token == token)
            {
                active.remove(&request_id);
            }
        });
        Ok(())
    }

    /// `WorkflowStop`: flip the active host's cancel switch. The engine then
    /// ends the script and emits its one `WorkflowFinished(stopped)`; the
    /// worker removes the entry. A finished/unknown run is a typed error, not
    /// silent success Ã¢â‚¬â€ the protocol's stop names a live run.
    fn stop_workflow(&self, request_id: &RequestId) -> Result<(), ProtocolErrorDto> {
        let cancel = {
            let runs = self
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            runs.get(request_id).map(|run| Arc::clone(&run.cancel))
        };
        let Some(cancel) = cancel else {
            return Err(workflow_run_not_found());
        };
        cancel();
        Ok(())
    }

    /// `WorkflowDecision`: workflow approvals are the subagent cards of the
    /// next slice. Wave 2 has no approval slot on the engine host, so the
    /// decision is typed-unsupported and the run is left intact (the panel can
    /// still Stop it).
    fn workflow_decision(
        &self,
        request_id: &RequestId,
        approval_id: &ApprovalId,
        decision: DecisionDto,
    ) -> Result<(), ProtocolErrorDto> {
        if decision == DecisionDto::Stop {
            return self.stop_workflow(request_id);
        }
        let (decide, workspace_id) = {
            let runs = self
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let run = runs.get(request_id).ok_or_else(workflow_run_not_found)?;
            (run.decide.clone(), run.workspace_id.clone())
        };
        if self.current_workspace_id().as_ref() != Some(&workspace_id) {
            return Err(ProtocolErrorDto {
                code: "workflow_workspace_changed".into(),
                message: "Return to the workflow's workspace before deciding its approval.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        let decide = decide.ok_or_else(|| ProtocolErrorDto {
            code: "workflow_approval_unavailable".into(),
            message: "This workflow host has no approval channel.".into(),
            retryable: false,
            ..Default::default()
        })?;
        let id = Uuid::parse_str(approval_id.as_str()).map_err(|_| ProtocolErrorDto {
            code: "workflow_approval_not_found".into(),
            message: "No pending workflow approval matches that id.".into(),
            retryable: false,
            ..Default::default()
        })?;
        let decision =
            match decision {
                DecisionDto::Answer => return Err(ProtocolErrorDto {
                    code: "invalid_workflow_decision".into(),
                    message:
                        "Workflow effects require an explicit approval or denial, not an answer."
                            .into(),
                    retryable: false,
                    ..Default::default()
                }),
                DecisionDto::Approve => skarn_ai::AgentDecision::Approve,
                DecisionDto::Deny => skarn_ai::AgentDecision::Deny,
                DecisionDto::ApproveAllThisTurn => {
                    return Err(ProtocolErrorDto {
                        code: "workflow_blanket_approval_rejected".into(),
                        message: "Approve each workflow side effect separately.".into(),
                        retryable: false,
                        ..Default::default()
                    })
                }
                DecisionDto::Stop => unreachable!("handled before approval lookup"),
                DecisionDto::Revise => {
                    return Err(ProtocolErrorDto {
                        code: "workflow_approval_not_revisable".into(),
                        message: "Workflow approvals cannot be revised.".into(),
                        retryable: false,
                        ..Default::default()
                    })
                }
            };
        decide(id, decision).map_err(|error| ProtocolErrorDto {
            code: "workflow_approval_not_found".into(),
            message: error.to_string(),
            retryable: false,
            ..Default::default()
        })
    }

    /// Region-strict routing table: Project (left), Process (bottom), Task (right).
    fn apply_toggle(&self, surface: SurfaceId) -> LayoutDto {
        let mut layout = self.layout.lock().expect("layout lock");
        match surface {
            SurfaceId::Files | SurfaceId::Search | SurfaceId::Git | SurfaceId::Workflows => {
                if layout.primary_sidebar_open && layout.activity_view == surface {
                    // Open and already showing this view -> close the sidebar.
                    layout.primary_sidebar_open = false;
                } else {
                    layout.primary_sidebar_open = true;
                    layout.activity_view = surface;
                }
            }
            SurfaceId::Agent => {
                layout.agent_dock_open = !layout.agent_dock_open;
            }
            SurfaceId::Problems | SurfaceId::Terminal | SurfaceId::Decisions => {
                if layout.bottom_dock_open && layout.bottom_view == surface {
                    // Open and already showing this view -> close the dock.
                    layout.bottom_dock_open = false;
                } else {
                    layout.bottom_dock_open = true;
                    layout.bottom_view = surface;
                }
            }
        }
        layout.clone()
    }

    /// Applies an accepted (already clamped) resize and returns the new
    /// layout, or `None` when the clamped value equals the stored value Ã¢â‚¬â€ an
    /// idempotent drag end that succeeds with no event (Ã‚Â§2.3 item 5).
    /// Resizing a closed region is allowed: the size applies when it next
    /// opens. Sanitization runs after every accepted resize (Ã‚Â§4.3) Ã¢â‚¬â€ with a
    /// clamped input and an already-sanitized stored layout it is
    /// idempotent, but it stands so a stale stored value can never survive
    /// an accepted resize.
    fn apply_resize(&self, region: RegionId, size_px: f32) -> Option<LayoutDto> {
        let mut layout = self.layout.lock().expect("layout lock");
        // Ã‚Â§2.3 item 5: the no-op rule compares the clamped value against the
        // STORED value Ã¢â‚¬â€ before the mutation, not after it.
        let stored = match region {
            RegionId::PrimarySidebar => layout.primary_sidebar_width_px,
            RegionId::AgentDock => layout.agent_dock_width_px,
            RegionId::BottomDock => layout.bottom_dock_height_px,
        };
        if size_px == stored {
            return None;
        }
        match region {
            RegionId::PrimarySidebar => layout.primary_sidebar_width_px = size_px,
            RegionId::AgentDock => layout.agent_dock_width_px = size_px,
            RegionId::BottomDock => layout.bottom_dock_height_px = size_px,
        }
        *layout = layout.clone().sanitized();
        Some(layout.clone())
    }

    /// The one save path, shared by `SaveLayout` and the close-time save
    /// (Ã‚Â§3.3): read-modify-write `settings.json` through the `LayoutStore`
    /// seam so every other section survives (Ã‚Â§10), then the atomic
    /// temp+rename write (Ã‚Â§4.1).
    pub fn persist_layout(&self) -> Result<(), skarn_settings::SkarnError> {
        let layout = self.layout.lock().expect("layout lock").clone();
        let mut settings = self.layout_store.load_settings()?;
        self.layout_store.persist_layout(&mut settings, &layout)
    }

    /// Stop every live ConPTY session and its process tree. Called when the
    /// window is allowed to close; a workspace switch calls the same manager
    /// path from `attach_workspace`/`detach_workspace`.
    pub fn shutdown_terminals(&self) -> usize {
        self.plane_login.cancel_all_sync();
        self.terminals.close_all()
    }

    /// Every open buffer with unsaved edits, path-sorted. The close prompt
    /// uses this snapshot and then drops the workspace lock before showing a
    /// native dialog.
    pub fn dirty_buffers(&self) -> Vec<BufferSnapshotDto> {
        self.with_workspace(|workspace| {
            Ok(workspace
                .buffers()
                .into_iter()
                .filter(|buffer| buffer.dirty)
                .collect())
        })
        .unwrap_or_default()
    }

    /// The testable close seam: prompt, then save/discard/cancel. No lock is
    /// held across `prompt`; each save re-locks the workspace. `main.rs`
    /// supplies the real rfd dialog, tests supply a closure that returns the
    /// choice without touching a window.
    pub fn handle_close_request<F>(&self, prompt: F) -> CloseOutcome
    where
        F: FnOnce(&[BufferSnapshotDto]) -> CloseChoice,
    {
        let dirty = self.dirty_buffers();
        if dirty.is_empty() {
            // Clean close: drop any snapshot left by an earlier dirty state.
            self.hot_exit_save_sync();
            return CloseOutcome::Close { saved: 0 };
        }

        match prompt(&dirty) {
            CloseChoice::Cancel => CloseOutcome::Stay,
            CloseChoice::Discard => {
                // The user chose to lose these edits, but a crash after this
                // point still recovers them until the process is gone.
                self.hot_exit_save_sync();
                CloseOutcome::Close { saved: 0 }
            }
            CloseChoice::Save => {
                let mut saved = 0;
                for buffer in &dirty {
                    if let Err(error) =
                        self.with_workspace(|workspace| workspace.save_buffer(&buffer.buffer_id))
                    {
                        // Snapshot whatever is still dirty before the window
                        // stays open, so a later crash cannot lose it.
                        self.hot_exit_save_sync();
                        return CloseOutcome::SaveFailed {
                            saved,
                            message: format!(
                                "Could not save '{}': {}",
                                buffer.path.as_str(),
                                error.message
                            ),
                        };
                    }
                    saved += 1;
                }
                // Every buffer is clean now: the snapshot must go.
                self.hot_exit_save_sync();
                CloseOutcome::Close { saved }
            }
        }
    }

    /// The Ã‚Â§2.4 emitter, now a delegation to the shared [`EventLog`] (Z3:
    /// the session relays record through the same seam). Runtime-generic
    /// so hermetic tests can drive it with `tauri::test`'s mock runtime
    /// while the Tauri command passes the real `AppHandle`.
    pub fn record_event(
        &self,
        payload: FrontendEvent,
        request_id: Option<skarn_protocol::RequestId>,
    ) {
        self.log.record(payload, request_id);
    }

    /// Record without emitting Ã¢â‚¬â€ the Z2 state tests' seam (the Ã‚Â§4.4 boot
    /// toast path; the log's own `push` carries the session id).
    #[cfg(test)]
    fn push_event(
        &self,
        payload: FrontendEvent,
        request_id: Option<skarn_protocol::RequestId>,
    ) -> EventEnvelope<FrontendEvent> {
        self.log.push(payload, request_id, None)
    }

    /// `get_events_after` replay backing store.
    pub fn events_after(&self, sequence: u64) -> Vec<EventEnvelope<FrontendEvent>> {
        self.log.events_after(sequence)
    }

    pub async fn connect_api_key(
        &self,
        api_key: String,
        base_url: Option<String>,
        use_stored_key: bool,
    ) -> Result<ConnectResultDto, ProtocolErrorDto> {
        let engine = self.sessions();
        let trimmed_key = api_key.trim();
        let (candidate_key, supplied_new_key) = if !trimmed_key.is_empty() {
            (trimmed_key.to_string(), true)
        } else if use_stored_key {
            (engine.fetch_api_key()?, false)
        } else {
            return Err(ProtocolErrorDto {
                code: "invalid_api_key".into(),
                message: "API key cannot be empty.".into(),
                retryable: false,
                ..Default::default()
            });
        };

        let target_base_url = match base_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(raw) => validate_provider_base_url(raw)?,
            None => engine.base_url(),
        };

        // Perform real model discovery before persisting credentials or reporting Connected.
        let client = skarn_ai::SkarnClient::new(&target_base_url, &candidate_key);
        let models = match client.list_models().await {
            Ok(models) if !models.is_empty() => models,
            Ok(_) => {
                return Err(crate::sessions::empty_catalog_protocol_error(
                    &target_base_url,
                ));
            }
            Err(err) => {
                return Err(crate::sessions::discovery_protocol_error(
                    &target_base_url,
                    &candidate_key,
                    &err,
                ));
            }
        };

        let previous_key = if supplied_new_key {
            engine.key_source().get().ok().flatten()
        } else {
            None
        };

        if supplied_new_key {
            engine.key_source().set(&candidate_key)?;
        }

        let mut models = models;
        let target_provider_id = skarn_ai::infer_provider_id(&target_base_url);
        for model in &mut models {
            engine.tool_capability_cache().apply_to_model(
                target_provider_id,
                &target_base_url,
                model,
            );
        }

        let active_model =
            crate::sessions::reconcile_catalog_active_model(engine.active_model_id(), &models);

        if let Err(err) = self.persist_skarn_connection(&target_base_url, active_model.clone()) {
            if supplied_new_key {
                match previous_key.as_deref() {
                    Some(old) => {
                        let _ = engine.key_source().set(old);
                    }
                    None => {
                        let _ = engine.key_source().delete();
                    }
                }
            }
            return Err(ProtocolErrorDto {
                code: "settings_persist_failed".into(),
                message: format!(
                    "Provider model discovery succeeded, but connection settings could not be saved: {err}"
                ),
                retryable: true,
                ..Default::default()
            });
        }

        engine.set_base_url(target_base_url.clone());
        engine.clear_capability_cache_for(&target_base_url);
        engine.set_last_connection_error(None);
        engine.set_models_and_connection(
            models.clone(),
            ConnectionStatus::Connected,
            active_model.clone(),
        );
        self.sync_discovered_active_model(active_model.as_deref());

        let log = self.event_log();
        let model_dtos = engine.models_dto();
        let discovered_dtos = engine.discovered_models_dto();

        log.record(
            FrontendEvent::ModelsChanged(ModelsDto {
                models: model_dtos,
                discovered_models: discovered_dtos,
                active_model_id: active_model.clone(),
            }),
            None,
        );
        log.record(
            crate::sessions::status_changed_with_error(
                ConnectionStatus::Connected,
                &active_model,
                None,
            ),
            None,
        );
        let snapshot = self.bootstrap();
        log.record(FrontendEvent::BootstrapState(Box::new(snapshot)), None);

        Ok(ConnectResultDto {
            connected: true,
            models_count: models.len(),
            active_model_id: active_model,
            base_url: target_base_url,
        })
    }

    pub async fn fetch_models(&self) -> Result<Vec<ModelDto>, ProtocolErrorDto> {
        let engine = self.sessions();
        let log = self.event_log();
        let base_url = engine.base_url();

        let api_key = match engine.fetch_api_key() {
            Ok(key) => key,
            Err(err) => {
                engine.set_connection(ConnectionStatus::Disconnected);
                engine.set_last_connection_error(Some(err.message.clone()));
                let active = engine.active_model_id();
                log.record(
                    crate::sessions::status_changed_with_error(
                        ConnectionStatus::Disconnected,
                        &active,
                        Some(err.message.clone()),
                    ),
                    None,
                );
                let snapshot = self.bootstrap();
                log.record(FrontendEvent::BootstrapState(Box::new(snapshot)), None);
                return Err(err);
            }
        };

        let client = skarn_ai::SkarnClient::new(&base_url, &api_key);
        let models = match client.list_models().await {
            Ok(models) if !models.is_empty() => models,
            Ok(_) => {
                let err = crate::sessions::empty_catalog_protocol_error(&base_url);
                engine.set_connection(ConnectionStatus::Disconnected);
                engine.set_last_connection_error(Some(err.message.clone()));
                let active = engine.active_model_id();
                log.record(
                    crate::sessions::status_changed_with_error(
                        ConnectionStatus::Disconnected,
                        &active,
                        Some(err.message.clone()),
                    ),
                    None,
                );
                let snapshot = self.bootstrap();
                log.record(FrontendEvent::BootstrapState(Box::new(snapshot)), None);
                return Err(err);
            }
            Err(cause) => {
                let err = crate::sessions::discovery_protocol_error(&base_url, &api_key, &cause);
                engine.set_connection(ConnectionStatus::Disconnected);
                engine.set_last_connection_error(Some(err.message.clone()));
                let active = engine.active_model_id();
                log.record(
                    crate::sessions::status_changed_with_error(
                        ConnectionStatus::Disconnected,
                        &active,
                        Some(err.message.clone()),
                    ),
                    None,
                );
                let snapshot = self.bootstrap();
                log.record(FrontendEvent::BootstrapState(Box::new(snapshot)), None);
                return Err(err);
            }
        };

        let mut models = models;
        engine.apply_cached_capabilities_to_models(&mut models);

        let active_model =
            crate::sessions::reconcile_catalog_active_model(engine.active_model_id(), &models);
        let _ = self.persist_skarn_connection(&base_url, active_model.clone());

        engine.clear_capability_cache_for(&base_url);
        engine.set_last_connection_error(None);
        engine.set_models_and_connection(models, ConnectionStatus::Connected, active_model.clone());
        self.sync_discovered_active_model(active_model.as_deref());

        let model_dtos = engine.models_dto();
        let discovered_dtos = engine.discovered_models_dto();

        log.record(
            FrontendEvent::ModelsChanged(ModelsDto {
                models: model_dtos.clone(),
                discovered_models: discovered_dtos,
                active_model_id: active_model.clone(),
            }),
            None,
        );
        log.record(
            crate::sessions::status_changed_with_error(
                ConnectionStatus::Connected,
                &active_model,
                None,
            ),
            None,
        );
        let snapshot = self.bootstrap();
        log.record(FrontendEvent::BootstrapState(Box::new(snapshot)), None);

        Ok(model_dtos)
    }

    pub fn disconnect_api_key(&self) -> Result<(), ProtocolErrorDto> {
        let engine = self.sessions();
        engine.key_source().delete()?;

        let base_url = engine.base_url();
        engine.clear_capability_cache_for(&base_url);
        engine.set_last_connection_error(None);
        engine.set_models_and_connection(Vec::new(), ConnectionStatus::Disconnected, None);
        let _ = self.set_active_model_state(None);
        self.sync_discovered_active_model(None);

        let log = self.event_log();
        log.record(
            FrontendEvent::ModelsChanged(ModelsDto {
                models: Vec::new(),
                discovered_models: Vec::new(),
                active_model_id: None,
            }),
            None,
        );
        log.record(
            crate::sessions::status_changed_with_error(ConnectionStatus::Disconnected, &None, None),
            None,
        );

        Ok(())
    }

    pub fn api_key_status(&self) -> ApiKeyStatusDto {
        let engine = self.sessions();
        let base_url = engine.base_url();
        let active_model_id = engine.active_model_id();
        let connection = engine.connection();
        let mut last_error = engine.last_connection_error();

        let (has_key, source, key_hint) = if engine.key_source().is_test_override() {
            match engine.key_source().get() {
                Ok(Some(key)) => (true, "test_memory".to_string(), Some(mask_key(&key))),
                Ok(None) => (false, "none".to_string(), None),
                Err(err) => {
                    if last_error.is_none() {
                        last_error = Some(err.message);
                    }
                    (false, "keyring_error".to_string(), None)
                }
            }
        } else {
            let (keyring_res, keyring_err) = match skarn_settings::keyring::api_key_get() {
                Ok(Some(key)) => (
                    Some((true, "keyring".to_string(), Some(mask_key(&key)))),
                    None,
                ),
                Ok(None) => (None, None),
                Err(err) => (None, Some(err.to_string())),
            };
            if let Some(found) = keyring_res {
                found
            } else if let Some((env_key, var_name)) = skarn_settings::env_var_with_legacy_source(
                "SKARN_API_KEY",
                "SELORA_API_KEY", // skarn-v1-migration-compat
            ) {
                let trimmed = env_key.trim();
                let is_legacy_env = var_name == "SELORA_API_KEY"; // skarn-v1-migration-compat
                let label = if is_legacy_env {
                    "env: SELORA_API_KEY" // skarn-v1-migration-compat
                } else {
                    "env: SKARN_API_KEY"
                };
                (true, label.to_string(), Some(mask_key(trimmed)))
            } else if let Ok(env_key) = std::env::var("OPENAI_API_KEY") {
                let trimmed = env_key.trim();
                if !trimmed.is_empty() {
                    (
                        true,
                        "env: OPENAI_API_KEY".to_string(),
                        Some(mask_key(trimmed)),
                    )
                } else if let Some(err_msg) = keyring_err {
                    if last_error.is_none() {
                        last_error = Some(format!("The OS keyring could not be read: {err_msg}"));
                    }
                    (false, "keyring_error".to_string(), None)
                } else {
                    (false, "none".to_string(), None)
                }
            } else if let Some(err_msg) = keyring_err {
                if last_error.is_none() {
                    last_error = Some(format!("The OS keyring could not be read: {err_msg}"));
                }
                (false, "keyring_error".to_string(), None)
            } else {
                (false, "none".to_string(), None)
            }
        };

        ApiKeyStatusDto {
            connected: connection == ConnectionStatus::Connected,
            has_key,
            source,
            base_url,
            key_hint,
            active_model_id,
            last_error,
        }
    }
}

pub fn validate_provider_base_url(raw: &str) -> Result<String, ProtocolErrorDto> {
    let trimmed = raw.trim();
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err(ProtocolErrorDto {
            code: "invalid_base_url".into(),
            message: "Provider Gateway URL must start with http:// or https://".into(),
            retryable: false,
            ..Default::default()
        });
    }
    let parsed = Url::parse(trimmed).map_err(|err| ProtocolErrorDto {
        code: "invalid_base_url".into(),
        message: format!("Invalid Provider Gateway URL: {err}"),
        retryable: false,
        ..Default::default()
    })?;
    if parsed.host_str().is_none() {
        return Err(ProtocolErrorDto {
            code: "invalid_base_url".into(),
            message: "Provider Gateway URL must include a valid host.".into(),
            retryable: false,
            ..Default::default()
        });
    }
    Ok(trimmed.to_string())
}

fn mask_key(key: &str) -> String {
    let char_count = key.chars().count();
    if char_count > 8 {
        let prefix: String = key.chars().take(4).collect();
        let suffix: String = key.chars().skip(char_count - 4).collect();
        format!("{prefix}••••{suffix}")
    } else {
        "••••".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skarn_protocol::{
        BufferSnapshotDto, CommandResultDto, EventEnvelope, FrontendCommand, RequestId,
        WorkflowSpecDto, WorkspaceId, WorkspacePath,
    };
    use skarn_workflow::{CommandOutput, GitCommit, GrepMatch, Host, HostError};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    /// A unique temp settings file per test Ã¢â‚¬â€ hermetic, never the real
    /// `%APPDATA%` profile (the settings crate's own test pattern).
    fn temp_settings_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "skarn-desktop-state-test-{label}-{}",
            std::process::id()
        ))
    }

    fn envelope(
        state: &SkarnRuntime,
        command: FrontendCommand,
    ) -> RequestEnvelope<FrontendCommand> {
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: Some(WorkspaceId::new("no-workspace").expect("valid id")),
            core_instance_id: Some(state.core_instance_id()),
            request_id: RequestId::new("request-1").expect("valid id"),
            session_id: None,
            payload: command,
        }
    }

    fn toggle(surface: SurfaceId) -> FrontendCommand {
        FrontendCommand::ToggleSurface { surface }
    }

    /// The last recorded event's payload, for event-order assertions.
    fn last_event(state: &SkarnRuntime) -> EventEnvelope<FrontendEvent> {
        state
            .events_after(0)
            .pop()
            .expect("at least one event recorded")
    }

    fn layout(state: &SkarnRuntime) -> LayoutDto {
        state.layout.lock().expect("layout lock").clone()
    }

    // ------------------------------------------------------------------
    // Ã‚Â§2.2's toggle routing table.
    // ------------------------------------------------------------------

    #[test]
    fn toggle_table_routes_each_surface() {
        // Sidebar surfaces, from the default (open, activity_view = Files):
        // toggle(S) closes the sidebar when it already shows S, otherwise
        // switches to S; a closed sidebar opens on S. Three consecutive
        // toggles walk all three cases for every surface.
        for surface in [
            SurfaceId::Files,
            SurfaceId::Search,
            SurfaceId::Git,
            SurfaceId::Workflows,
        ] {
            let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
            let step = |state: &SkarnRuntime, expect_open: bool, note: &str| {
                state
                    .dispatch(envelope(state, toggle(surface)))
                    .expect("toggle succeeds");
                let after = layout(state);
                assert_eq!(
                    after.primary_sidebar_open, expect_open,
                    "{surface:?}: {note}"
                );
                assert_eq!(
                    after.activity_view, surface,
                    "{surface:?}: {note} keeps the view"
                );
            };
            if surface == SurfaceId::Files {
                // (a) open + same view Ã¢â€ â€™ closed.
                step(&state, false, "same-view open Ã¢â€ â€™ closed");
                // (c) closed Ã¢â€ â€™ open.
                step(&state, true, "closed Ã¢â€ â€™ open");
                // (a) again.
                step(&state, false, "same-view open Ã¢â€ â€™ closed (second lap)");
            } else {
                // (b) open + different view Ã¢â€ â€™ switched.
                step(&state, true, "different view Ã¢â€ â€™ switched");
                // (a) open + same view Ã¢â€ â€™ closed.
                step(&state, false, "same-view open Ã¢â€ â€™ closed");
                // (c) closed Ã¢â€ â€™ open.
                step(&state, true, "closed Ã¢â€ â€™ open");
            }
        }

        // Agent: flips the dock Ã¢â‚¬â€ from closed (the default) it opens, and
        // from open it closes.
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Agent)))
            .expect("toggle succeeds");
        assert!(layout(&state).agent_dock_open, "closed Ã¢â€ â€™ open");

        let mut settings = skarn_settings::Settings::default();
        settings.layout.agent_dock_open = true;
        let state = SkarnRuntime::with_settings(settings);
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Agent)))
            .expect("toggle succeeds");
        assert!(!layout(&state).agent_dock_open, "open Ã¢â€ â€™ closed");

        // Bottom-dock surfaces, from the default (closed, bottom_view =
        // Terminal): the same three cases.
        for surface in [SurfaceId::Problems, SurfaceId::Terminal] {
            let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
            let step = |state: &SkarnRuntime, expect_open: bool, note: &str| {
                state
                    .dispatch(envelope(state, toggle(surface)))
                    .expect("toggle succeeds");
                let after = layout(state);
                assert_eq!(after.bottom_dock_open, expect_open, "{surface:?}: {note}");
                assert_eq!(
                    after.bottom_view, surface,
                    "{surface:?}: {note} keeps the view"
                );
            };
            // (c) closed -> open on this view.
            step(&state, true, "closed -> open");
            // (a) open + same view -> closed.
            step(&state, false, "same-view open -> closed");
            // (c) closed -> open.
            step(&state, true, "closed -> open (second lap)");
        }
        // (b) open + different view -> switched.
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Problems)))
            .expect("open problems");
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Terminal)))
            .expect("switch to terminal");
        let after = layout(&state);
        assert!(after.bottom_dock_open, "different view stays open");
        assert_eq!(after.bottom_view, SurfaceId::Terminal);
    }

    #[test]
    fn every_accepted_toggle_emits_layout_changed_with_request_id() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Agent)))
            .expect("toggle succeeds");
        let event = last_event(&state);
        assert_eq!(event.request_id, Some(RequestId::new("request-1").unwrap()));
        match event.payload {
            FrontendEvent::WorkspaceLayoutChanged(payload) => {
                assert_eq!(payload, layout(&state), "the event carries the new layout");
            }
            other => panic!("expected WorkspaceLayoutChanged, got {other:?}"),
        }
    }

    // ------------------------------------------------------------------
    // ResizeRegion: clamp + no-op + closed regions.
    // ------------------------------------------------------------------

    #[test]
    fn resize_clamps_into_bounds_and_emits() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let result = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::PrimarySidebar,
                    size_px: 9999.0,
                },
            ))
            .expect("resize succeeds");
        assert_eq!(
            layout(&state).primary_sidebar_width_px,
            480.0,
            "clamped to max"
        );
        assert_eq!(
            result.layout.primary_sidebar_width_px, 480.0,
            "response carries it too"
        );
        match last_event(&state).payload {
            FrontendEvent::WorkspaceLayoutChanged(payload) => {
                assert_eq!(payload.primary_sidebar_width_px, 480.0);
            }
            other => panic!("expected WorkspaceLayoutChanged, got {other:?}"),
        }

        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::AgentDock,
                    size_px: 100.0,
                },
            ))
            .expect("resize succeeds");
        assert_eq!(layout(&state).agent_dock_width_px, 240.0, "clamped to min");

        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::BottomDock,
                    size_px: 0.0,
                },
            ))
            .expect("resize succeeds");
        assert_eq!(
            layout(&state).bottom_dock_height_px,
            120.0,
            "clamped to min"
        );
    }

    #[test]
    fn idempotent_resize_emits_no_event() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::PrimarySidebar,
                    size_px: 480.0,
                },
            ))
            .expect("first resize succeeds");
        let events_before = state.events_after(0).len();
        assert_eq!(
            events_before, 1,
            "the changing resize emitted exactly one event"
        );

        // Same value Ã¢â€ â€™ success, no event (idempotent drag end).
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::PrimarySidebar,
                    size_px: 480.0,
                },
            ))
            .expect("no-op resize still succeeds");
        assert_eq!(
            state.events_after(0).len(),
            events_before,
            "an idempotent drag end emits nothing"
        );

        // A value that clamps to the stored one is equally a no-op.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::PrimarySidebar,
                    size_px: 90_000.0,
                },
            ))
            .expect("clamped no-op succeeds");
        assert_eq!(state.events_after(0).len(), events_before);
        assert_eq!(layout(&state).primary_sidebar_width_px, 480.0);
    }

    #[test]
    fn resizing_a_closed_region_is_allowed() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        // Bottom dock is closed first-run; the size applies when it next opens.
        assert!(!layout(&state).bottom_dock_open);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::BottomDock,
                    size_px: 480.0,
                },
            ))
            .expect("resize succeeds");
        let after = layout(&state);
        assert!(!after.bottom_dock_open, "resize does not open the region");
        assert_eq!(after.bottom_dock_height_px, 480.0);
    }

    // ------------------------------------------------------------------
    // Envelope rejection (Ã‚Â§2.3 steps 1Ã¢â‚¬â€œ3) for the three Z2 commands.
    // ------------------------------------------------------------------

    #[test]
    fn z2_commands_reject_stale_envelopes() {
        for command in [
            toggle(SurfaceId::Agent),
            FrontendCommand::ResizeRegion {
                region: RegionId::AgentDock,
                size_px: 300.0,
            },
            FrontendCommand::SaveLayout,
        ] {
            let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
            let base = envelope(&state, command.clone());

            // (1) protocol version mismatch.
            let mut bad = base.clone();
            bad.protocol_version = PROTOCOL_VERSION + 1;
            let error = state.dispatch(bad).expect_err("version mismatch");
            assert_eq!(error.code, "protocol_version_mismatch");
            assert!(!error.retryable);

            // (2) stale core instance.
            let mut bad = base.clone();
            bad.core_instance_id = Some(CoreInstanceId::new("other-core").expect("valid id"));
            let error = state.dispatch(bad).expect_err("stale core");
            assert_eq!(error.code, "stale_core_instance");
            assert!(error.retryable);

            // (3a) wrong workspace id.
            let mut bad = base.clone();
            bad.workspace_id = Some(WorkspaceId::new("a-real-workspace").expect("valid id"));
            let error = state.dispatch(bad).expect_err("stale workspace");
            assert_eq!(error.code, "stale_workspace_or_session");

            // (3b) a session id present.
            let mut bad = base;
            bad.session_id = Some(skarn_protocol::SessionId::new("session-1").expect("valid id"));
            let error = state.dispatch(bad).expect_err("stale session");
            assert_eq!(error.code, "stale_workspace_or_session");

            // No mutation, no events on any rejection.
            assert_eq!(
                layout(&state),
                LayoutStore::load_layout(&skarn_settings::Settings::default()),
                "rejections never mutate the layout"
            );
            assert!(
                state.events_after(0).is_empty(),
                "rejections never record events"
            );
        }
    }

    #[test]
    fn commands_outside_z4_stay_unsupported() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::FindInBuffer {
                    buffer_id: skarn_protocol::BufferId::new("buf_test").expect("valid id"),
                    query: "fn".into(),
                    options: skarn_protocol::FindOptionsDto::default(),
                },
            ))
            .expect_err("in-buffer find is not a Z4 protocol command");
        assert_eq!(error.code, "unsupported_phase_slice");
        assert!(!error.retryable);
        assert!(state.events_after(0).is_empty());
    }

    #[test]
    fn settings_update_round_trips_to_disk_and_bootstrap_event() {
        let path = temp_settings_path("settings-update-round-trip");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());

        let returned = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        reduced_motion: Some(true),
                        theme: Some("light".into()),
                        ..Default::default()
                    },
                },
            ))
            .expect("settings update succeeds");

        assert!(returned.settings.reduced_motion);
        assert_eq!(returned.settings.theme, "light");
        assert!(state.bootstrap().settings.reduced_motion);
        assert_eq!(state.bootstrap().settings.theme, "light");

        let published = state
            .events_after(0)
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::BootstrapState(snapshot) => Some(snapshot.settings),
                _ => None,
            })
            .expect("the refreshed bootstrap is published");
        assert!(published.reduced_motion);
        assert_eq!(published.theme, "light");

        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert!(persisted.ui.reduce_motion);
        assert_eq!(persisted.ui.theme, "light");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn active_model_selection_updates_engine_settings_and_bootstrap() {
        let path = temp_settings_path("active-model-selection");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());
        state.sessions().set_models_and_connection(
            vec![skarn_ai::Model {
                id: "provider/new-model".into(),
                display_name: "New Model".into(),
                context_window: Some(32_000),
                price_per_1k_input: 0.0,
                price_per_1k_output: 0.0,
                supports_streaming: true,
                tool_capability: skarn_ai::ToolCapability::Supported,
                tool_support_status: skarn_ai::ToolSupportStatus::Verified,
                model_category: skarn_ai::ModelCategory::Chat,
                reasoning_capability: skarn_ai::ReasoningCapability::default(),
                supports_vision: false,
                available: true,
                family: String::new(),
            }],
            skarn_protocol::ConnectionStatus::Connected,
            Some("provider/old-model".into()),
        );

        let canonical = state
            .set_active_model("provider/new-model")
            .expect("model selection succeeds");

        assert_eq!(canonical, "provider/new-model");
        assert_eq!(
            state.sessions().active_model_id().as_deref(),
            Some("provider/new-model"),
            "the live request fallback follows the selection"
        );
        assert_eq!(
            state.bootstrap().active_model_id.as_deref(),
            Some("provider/new-model"),
            "the bootstrap reports the selected model"
        );
        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert_eq!(
            persisted.skarn.active_model.as_deref(),
            Some("provider/new-model"),
            "the selection is durable"
        );
        assert!(
            state.events_after(0).iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::BootstrapState(snapshot)
                    if snapshot.active_model_id.as_deref() == Some("provider/new-model")
            )),
            "both windows receive the authoritative selection"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_update_rejects_invalid_theme_without_mutation() {
        let path = temp_settings_path("settings-update-invalid-theme");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());
        let before = state.bootstrap().settings;

        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        reduced_motion: Some(true),
                        theme: Some("not-a-theme".into()),
                        ..Default::default()
                    },
                },
            ))
            .expect_err("an unknown theme is rejected");

        assert_eq!(error.code, "invalid_settings_theme");
        assert!(!error.retryable);
        assert_eq!(state.bootstrap().settings, before, "memory is unchanged");
        assert!(state.events_after(0).is_empty(), "no event is published");
        assert!(!path.exists(), "invalid input never writes settings.json");
    }

    #[test]
    fn settings_update_accepts_system_theme_and_round_trips_to_disk() {
        let path = temp_settings_path("settings-update-system-theme");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());

        let returned = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        theme: Some("system".into()),
                        ..Default::default()
                    },
                },
            ))
            .expect("the system theme is an accepted spelling");

        // The view keeps the preference; the frontend resolves it against the
        // OS once it lands in the document root.
        assert_eq!(returned.settings.theme, "system");
        assert_eq!(state.bootstrap().settings.theme, "system");

        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert_eq!(persisted.ui.theme, "system");

        let reopened = SkarnRuntime::from_settings_path(path.clone());
        assert_eq!(reopened.bootstrap().settings.theme, "system");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_update_persists_editor_preferences_and_all_four_keybinds() {
        let path = temp_settings_path("settings-editor-keybinds");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());

        let returned = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        editor_font_size: Some(18),
                        editor_tab_size: Some(2),
                        editor_word_wrap: Some(true),
                        keybind_command_palette: Some("f2".into()),
                        keybind_fuzzy_find: Some("ctrl + shift + f".into()),
                        keybind_toggle_chat: Some("Alt+L".into()),
                        keybind_save: Some("Ctrl+Alt+S".into()),
                        ..Default::default()
                    },
                },
            ))
            .expect("editor settings update succeeds");

        // The view carries the persisted values and canonical keybinds.
        assert_eq!(returned.settings.editor_font_size, 18);
        assert_eq!(returned.settings.editor_tab_size, 2);
        assert!(returned.settings.editor_word_wrap);
        assert_eq!(returned.settings.keybind_command_palette, "F2");
        assert_eq!(returned.settings.keybind_fuzzy_find, "Ctrl+Shift+F");
        assert_eq!(returned.settings.keybind_toggle_chat, "Alt+L");
        assert_eq!(returned.settings.keybind_save, "Ctrl+Alt+S");

        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert_eq!(persisted.editor.font_size, 18);
        assert_eq!(persisted.editor.tab_size, 2);
        assert!(persisted.editor.word_wrap);
        assert_eq!(persisted.keybinds.command_palette, "F2");
        assert_eq!(persisted.keybinds.fuzzy_find, "Ctrl+Shift+F");
        assert_eq!(persisted.keybinds.toggle_chat, "Alt+L");
        assert_eq!(persisted.keybinds.save, "Ctrl+Alt+S");
        // A save preserves the unrelated sections.
        assert_eq!(persisted.ui.theme, "skarn-dark");
        assert_eq!(persisted.agent.max_iterations, 100);

        // A fresh state over the same file boots with the saved values.
        let reopened = SkarnRuntime::from_settings_path(path.clone());
        assert_eq!(reopened.bootstrap().settings, returned.settings);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn untrusted_workspace_blocks_auto_modes_and_lsp_until_trusted_and_persists() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let ws_dir = dir.path().join("untrusted-proj");
        std::fs::create_dir_all(&ws_dir).expect("mkdir ws");

        let state = SkarnRuntime::from_settings_path(settings_path.clone());
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: ws_dir.to_string_lossy().into_owned(),
                },
            ))
            .expect("open untrusted folder");

        assert!(!state.is_workspace_trusted(&ws_dir));
        assert!(!state.trust.is_trusted());
        assert!(
            state.with_lsp_result(|_| ()).is_none(),
            "LSP must NOT auto-spawn in an untrusted workspace"
        );
        assert_eq!(
            state
                .set_permission_mode(skarn_protocol::AgentModeDto::Auto)
                .unwrap_err()
                .code,
            "workspace_untrusted"
        );
        assert_eq!(
            state
                .set_permission_mode(skarn_protocol::AgentModeDto::Autopilot)
                .unwrap_err()
                .code,
            "workspace_untrusted"
        );
        assert_eq!(
            state
                .set_permission_mode(skarn_protocol::AgentModeDto::ReadOnly)
                .expect("ReadOnly always allowed"),
            skarn_protocol::AgentModeDto::ReadOnly
        );

        // Trust workspace -> persists normalized path and unlocks Auto / Autopilot.
        state
            .trust_workspace(&ws_dir)
            .expect("trust workspace succeeds");
        assert!(state.is_workspace_trusted(&ws_dir));
        assert!(state.trust.is_trusted());
        assert_eq!(
            state
                .set_permission_mode(skarn_protocol::AgentModeDto::Auto)
                .expect("Auto allowed after trust"),
            skarn_protocol::AgentModeDto::Auto
        );

        // Reload fresh runtime -> trust + permission mode persist.
        let reloaded = SkarnRuntime::from_settings_path(settings_path);
        assert!(reloaded.is_workspace_trusted(&ws_dir));
        reloaded
            .dispatch(envelope(
                &reloaded,
                FrontendCommand::OpenFolderAt {
                    root: ws_dir.to_string_lossy().into_owned(),
                },
            ))
            .expect("reopen trusted folder");
        assert!(reloaded.trust.is_trusted());

        // Revoking trust downgrades live state and clamps effective permission mode.
        reloaded
            .revoke_workspace_trust(&ws_dir)
            .expect("revoke trust");
        assert!(!reloaded.is_workspace_trusted(&ws_dir));
        assert!(!reloaded.trust.is_trusted());
        assert_eq!(
            reloaded.effective_permission_mode(),
            skarn_protocol::AgentModeDto::Review
        );
    }

    #[test]
    fn settings_update_persists_disabled_providers_and_bootstrap_event() {
        let path = temp_settings_path("settings-disabled-providers");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());

        let returned = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        disabled_providers: Some(vec![
                            "deepseek".into(),
                            "ollama".into(),
                            "deepseek".into(),
                        ]),
                        ..Default::default()
                    },
                },
            ))
            .expect("disabling providers succeeds");
        assert_eq!(
            returned.settings.disabled_providers,
            vec!["deepseek".to_string(), "ollama".to_string()],
            "known ids keep the user's order and duplicates collapse"
        );

        let published = state
            .events_after(0)
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::BootstrapState(snapshot) => Some(snapshot.settings),
                _ => None,
            })
            .expect("the refreshed bootstrap is published");
        assert_eq!(
            published.disabled_providers,
            vec!["deepseek".to_string(), "ollama".to_string()]
        );

        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert_eq!(
            persisted.skarn.disabled_providers,
            vec!["deepseek".to_string(), "ollama".to_string()]
        );

        // The unrelated stored sections survive the save.
        assert_eq!(persisted.skarn.base_url, "");
        assert_eq!(persisted.ui.theme, "skarn-dark");

        let reenabled = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        disabled_providers: Some(Vec::new()),
                        ..Default::default()
                    },
                },
            ))
            .expect("re-enabling providers succeeds");
        assert!(reenabled.settings.disabled_providers.is_empty());
        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert!(persisted.skarn.disabled_providers.is_empty());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_update_rejects_unknown_provider_without_mutation() {
        let path = temp_settings_path("settings-bad-provider");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());
        let before = state.bootstrap().settings;

        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        disabled_providers: Some(vec!["deepseek".into(), "nope".into()]),
                        ..Default::default()
                    },
                },
            ))
            .expect_err("an unknown provider id is rejected");

        assert_eq!(error.code, "invalid_settings_providers");
        assert!(!error.retryable);
        assert_eq!(state.bootstrap().settings, before, "memory is unchanged");
        assert!(state.events_after(0).is_empty(), "no event is published");
        assert!(!path.exists(), "invalid input never writes settings.json");
    }

    /// A hand-edited settings.json with an unknown id still boots: the view
    /// shows only known ids and never exposes a bogus provider.
    #[test]
    fn settings_view_filters_unknown_disabled_providers_from_disk() {
        let path = temp_settings_path("settings-known-provider-filter");
        let _ = std::fs::remove_file(&path);
        std::fs::write(
            &path,
            br#"{"_v":1,"skarn":{"disabled_providers":["deepseek","bogus","deepseek"]}}"#,
        )
        .expect("write settings");
        let state = SkarnRuntime::from_settings_path(path.clone());
        assert_eq!(
            state.bootstrap().settings.disabled_providers,
            vec!["deepseek".to_string()]
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_update_persists_workspace_trust_and_bootstrap_reports_it() {
        let path = temp_settings_path("settings-workspace-trust");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());
        assert!(
            !state.bootstrap().settings.workspace_trusted,
            "a fresh workspace is untrusted"
        );

        let granted = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        workspace_trusted: Some(true),
                        ..Default::default()
                    },
                },
            ))
            .expect("trust grant persists");
        assert!(granted.settings.workspace_trusted);
        assert!(state.bootstrap().settings.workspace_trusted);

        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert!(persisted.agent.workspace_trusted);

        // A restart reads the same grant from settings.json into bootstrap.
        let reopened = SkarnRuntime::from_settings_path(path.clone());
        assert!(reopened.bootstrap().settings.workspace_trusted);

        let revoked = reopened
            .dispatch(envelope(
                &reopened,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        workspace_trusted: Some(false),
                        ..Default::default()
                    },
                },
            ))
            .expect("trust revocation persists");
        assert!(!revoked.settings.workspace_trusted);
        assert!(
            !skarn_settings::Settings::load_from(&path)
                .unwrap()
                .agent
                .workspace_trusted
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn workspace_trust_updates_live_without_restart() {
        let path = temp_settings_path("settings-trust-live-update");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, br#"{"_v":1,"agent":{"workspace_trusted":true}}"#)
            .expect("write trusted settings");
        let state = SkarnRuntime::from_settings_path(path.clone());
        assert!(state.trust.is_trusted());
        let epoch1 = state.trust.epoch();

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        workspace_trusted: Some(false),
                        ..Default::default()
                    },
                },
            ))
            .expect("revocation persists live without restart");

        assert!(!state.trust.is_trusted());
        assert!(state.trust.epoch() > epoch1);
        assert!(!state.bootstrap().settings.workspace_trusted);

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        workspace_trusted: Some(true),
                        ..Default::default()
                    },
                },
            ))
            .expect("re-trust applies live without restart");
        assert!(state.trust.is_trusted());
        assert!(state.bootstrap().settings.workspace_trusted);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_update_rejects_editor_ranges_and_bad_keybinds_without_mutation() {
        let path = temp_settings_path("settings-editor-ranges");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());
        let before = state.bootstrap().settings;

        let patches = [
            (
                SettingsPatchDto {
                    editor_font_size: Some(skarn_settings::EDITOR_FONT_SIZE_MIN - 1),
                    ..Default::default()
                },
                "invalid_settings_editor",
            ),
            (
                SettingsPatchDto {
                    editor_font_size: Some(skarn_settings::EDITOR_FONT_SIZE_MAX + 1),
                    ..Default::default()
                },
                "invalid_settings_editor",
            ),
            (
                SettingsPatchDto {
                    editor_tab_size: Some(0),
                    ..Default::default()
                },
                "invalid_settings_editor",
            ),
            (
                SettingsPatchDto {
                    editor_tab_size: Some(skarn_settings::EDITOR_TAB_SIZE_MAX + 1),
                    ..Default::default()
                },
                "invalid_settings_editor",
            ),
            (
                SettingsPatchDto {
                    keybind_save: Some("Ctrl+Shift+P+L".into()),
                    ..Default::default()
                },
                "invalid_settings_keybind",
            ),
            (
                SettingsPatchDto {
                    keybind_fuzzy_find: Some("   ".into()),
                    ..Default::default()
                },
                "invalid_settings_keybind",
            ),
        ];

        for (patch, code) in patches {
            let error = state
                .dispatch(envelope(&state, FrontendCommand::SettingsUpdate { patch }))
                .expect_err("invalid patch is rejected");
            assert_eq!(error.code, code);
            assert!(!error.retryable);
        }

        let empty = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto::default(),
                },
            ))
            .expect_err("an empty patch is rejected");
        assert_eq!(empty.code, "invalid_settings_patch");

        assert_eq!(state.bootstrap().settings, before, "memory is unchanged");
        assert!(state.events_after(0).is_empty(), "no event is published");
        assert!(!path.exists(), "invalid input never writes settings.json");
    }

    // ------------------------------------------------------------------
    // OpenExternal (About dialog + update toast): the pure allowlist check
    // and the typed rejection. No test reaches the process spawn.
    // ------------------------------------------------------------------

    #[test]
    fn open_external_allowlist_accepts_github_and_rejects_dangerous_urls() {
        assert_eq!(
            validate_external_url("https://github.com/codeREDxbt/Skarn")
                .expect("the repository link is allowlisted"),
            "https://github.com/codeREDxbt/Skarn"
        );
        assert_eq!(
            validate_external_url("https://api.github.com/repos/codeREDxbt/Skarn/releases/latest")
                .expect("the Releases API link is allowlisted"),
            "https://api.github.com/repos/codeREDxbt/Skarn/releases/latest"
        );

        assert_eq!(
            validate_external_url("javascript:alert(1)"),
            Err(ExternalUrlRejection::Scheme)
        );
        assert_eq!(
            validate_external_url("file:///C:/Windows"),
            Err(ExternalUrlRejection::Scheme)
        );
        assert_eq!(
            validate_external_url("data:text/html,<script>alert(1)</script>"),
            Err(ExternalUrlRejection::Scheme)
        );
        assert_eq!(
            validate_external_url("https://evil.example"),
            Err(ExternalUrlRejection::HostNotAllowed)
        );
        // A userinfo trick and a look-alike sibling host both fail.
        assert_eq!(
            validate_external_url("https://github.com@evil.example/"),
            Err(ExternalUrlRejection::Credentials)
        );
        assert_eq!(
            validate_external_url("https://github.com.evil.example/"),
            Err(ExternalUrlRejection::HostNotAllowed)
        );
        // UNC paths and backslash escapes never reach the URL parser.
        assert_eq!(
            validate_external_url(r"\\fileserver\share\evil.exe"),
            Err(ExternalUrlRejection::Backslash)
        );
        assert_eq!(
            validate_external_url("https://github.com\\@evil.example/"),
            Err(ExternalUrlRejection::Backslash)
        );
    }

    #[test]
    fn open_external_rejections_surface_as_typed_errors() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        for url in [
            "javascript:alert(1)",
            "file:///C:/Windows",
            "data:text/html,<script>alert(1)</script>",
            "https://evil.example",
            "https://github.com.evil.example/",
        ] {
            let error = state
                .dispatch(envelope(
                    &state,
                    FrontendCommand::OpenExternal { url: url.into() },
                ))
                .expect_err("a rejected link never opens");
            assert_eq!(error.code, "external_url_rejected", "for {url}");
            assert!(!error.retryable);
        }
        assert!(
            state.events_after(0).is_empty(),
            "rejections never record events"
        );
    }

    // ------------------------------------------------------------------
    // Persistence: round-trip, bootstrap reconstruction, close-time save,
    // failure mapping.
    // ------------------------------------------------------------------

    #[test]
    fn dispatch_persists_round_trip_and_bootstrap_reconstruction() {
        let path = temp_settings_path("round-trip");
        let _ = std::fs::remove_file(&path);

        // First run: defaults on disk absent Ã¢â€ â€™ bootstrap carries Ã‚Â§1.1 defaults.
        let state = SkarnRuntime::from_settings_path(path.clone());
        assert_eq!(
            state.bootstrap().layout,
            LayoutDto::from(LayoutSettings::default())
        );

        // Mutate through the Z2 commands, then SaveLayout.
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Search)))
            .expect("toggle succeeds");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::AgentDock,
                    size_px: 512.0,
                },
            ))
            .expect("resize succeeds");
        state
            .dispatch(envelope(&state, FrontendCommand::SaveLayout))
            .expect("save succeeds");

        // Bootstrap reconstruction after a save: a fresh state over the same
        // file reflects exactly what was saved.
        let reopened = SkarnRuntime::from_settings_path(path.clone());
        let persisted = layout(&state);
        assert_eq!(reopened.bootstrap().layout, persisted);
        assert_eq!(persisted.agent_dock_width_px, 512.0);
        assert!(persisted.primary_sidebar_open);
        assert_eq!(persisted.activity_view, SurfaceId::Search);
        // ...and the other settings sections survive the layout save.
        let settings = LayoutStore::new(path.clone())
            .load_settings()
            .expect("settings reload");
        assert_eq!(settings.keybinds.toggle_chat, "Ctrl+L");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn close_time_persist_function_saves_the_live_layout() {
        let path = temp_settings_path("close-persist");
        let _ = std::fs::remove_file(&path);

        let state = SkarnRuntime::from_settings_path(path.clone());
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Agent)))
            .expect("toggle succeeds");
        // No SaveLayout Ã¢â‚¬â€ the close-time save (Ã‚Â§3.3) owns this write.
        state.persist_layout().expect("close-time persist");

        let reopened = SkarnRuntime::from_settings_path(path.clone());
        assert!(
            reopened.bootstrap().layout.agent_dock_open,
            "the live layout was saved"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_failure_maps_to_layout_save_failed_and_keeps_memory() {
        // A settings path whose parent is a regular file: every write via
        // `save_to` fails at `create_dir_all`, deterministically.
        let parent = temp_settings_path("save-fail-parent");
        let _ = std::fs::remove_file(&parent);
        std::fs::write(&parent, b"i am a file, not a directory").expect("write blocker file");
        let settings_path = parent.join("settings.json");

        let state = SkarnRuntime::from_settings_path(settings_path.clone());
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Agent)))
            .expect("toggle succeeds");
        let before = layout(&state);

        let error = state
            .dispatch(envelope(&state, FrontendCommand::SaveLayout))
            .expect_err("SaveLayout fails on an unwritable path");
        assert_eq!(error.code, "layout_save_failed");
        assert!(
            error.retryable,
            "the caller may retry after fixing the cause"
        );
        // Ã‚Â§2.3 item 7: the in-memory layout is unaffected.
        assert_eq!(layout(&state), before);
        assert!(!settings_path.exists(), "nothing was written");

        let _ = std::fs::remove_file(&parent);
    }

    #[test]
    fn persisted_out_of_range_values_are_sanitized_on_load() {
        let path = temp_settings_path("sanitize-on-load");
        let _ = std::fs::remove_file(&path);
        let mut settings = skarn_settings::Settings::default();
        settings.layout.primary_sidebar_width_px = 9999.0;
        settings.layout.bottom_view = SurfaceId::Agent; // not a bottom view
        settings.layout.editor_splits = 0;
        settings.save_to(&path).expect("save wedged layout");

        let state = SkarnRuntime::from_settings_path(path.clone());
        let boot = state.bootstrap().layout;
        assert_eq!(
            boot.primary_sidebar_width_px, 480.0,
            "clamped to max on load"
        );
        assert_eq!(
            boot.bottom_view,
            SurfaceId::Terminal,
            "reset into the valid set"
        );
        assert_eq!(boot.editor_splits, 1, "clamped to the split floor");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn persisted_removed_surfaces_normalize_on_state_load() {
        let path = temp_settings_path("legacy-surfaces-load");
        let _ = std::fs::remove_file(&path);
        std::fs::write(
            &path,
            br#"{"_v":1,"layout":{"activity_view":"problems","bottom_view":"output","primary_sidebar_open":true,"bottom_dock_open":true}}"#,
        )
        .expect("write legacy settings");

        let state = SkarnRuntime::from_settings_path(path.clone());
        let boot = state.bootstrap().layout;
        assert_eq!(boot.activity_view, SurfaceId::Files);
        assert_eq!(boot.bottom_view, SurfaceId::Terminal);

        std::fs::write(
            &path,
            br#"{"_v":1,"layout":{"activity_view":"settings","bottom_view":"terminal_placeholder"}}"#,
        )
        .expect("write placeholder settings");
        let state2 = SkarnRuntime::from_settings_path(path.clone());
        let boot2 = state2.bootstrap().layout;
        assert_eq!(boot2.activity_view, SurfaceId::Files);
        assert_eq!(boot2.bottom_view, SurfaceId::Terminal);

        let _ = std::fs::remove_file(&path);
    }

    // ------------------------------------------------------------------
    // Event log: ordering, retention cap, boot toast.
    // ------------------------------------------------------------------

    #[test]
    fn events_are_recorded_in_dispatch_order() {
        let state = SkarnRuntime::from_settings_path(temp_settings_path("ordering"));
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Agent)))
            .expect("toggle 1");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::PrimarySidebar,
                    size_px: 320.0,
                },
            ))
            .expect("resize");
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Terminal)))
            .expect("toggle 2");

        let events = state.events_after(0);
        assert_eq!(events.len(), 3);
        assert_eq!(
            events
                .iter()
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            vec![1, 2, 3],
            "sequences are monotonic in dispatch order"
        );
        // Every dispatch here emits, and each event carries the request_id of
        // the command that caused it (Ã‚Â§2.4).
        for event in &events {
            assert_eq!(
                event.request_id,
                Some(RequestId::new("request-1").expect("valid id"))
            );
            assert!(matches!(
                event.payload,
                FrontendEvent::WorkspaceLayoutChanged(_)
            ));
        }
        // The final recorded layout is the last event's layout Ã¢â‚¬â€ rapid
        // successive commands converge on the last one (Ã‚Â§3.2).
        match &events.last().expect("three events").payload {
            FrontendEvent::WorkspaceLayoutChanged(payload) => {
                assert_eq!(payload.bottom_view, SurfaceId::Terminal);
                assert_eq!(payload, &layout(&state));
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }

    #[test]
    fn event_retention_cap_keeps_the_most_recent_1024() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let total = EVENT_RETENTION_CAP + 76;
        for i in 0..u64::try_from(total).expect("fits") {
            state.push_event(
                FrontendEvent::Toast(ToastDto {
                    severity: ToastSeverity::Info,
                    message: format!("event {i}"),
                }),
                None,
            );
        }
        let retained = state.events_after(0);
        assert_eq!(
            retained.len(),
            EVENT_RETENTION_CAP,
            "exactly the cap retained"
        );
        let first = retained.first().expect("non-empty").sequence;
        let last = retained.last().expect("non-empty").sequence;
        assert_eq!(
            first,
            u64::try_from(total - EVENT_RETENTION_CAP + 1).expect("fits")
        );
        assert_eq!(last, u64::try_from(total).expect("fits"));
        // The drop is prefix-only: sequences stay strictly increasing.
        assert!(retained
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence));
    }

    #[test]
    fn settings_load_error_is_recorded_as_the_boot_toast() {
        let path = temp_settings_path("boot-toast");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, br#"{"_v":2,"editor":{"font_size":99}}"#).expect("write v2 file");

        let state = SkarnRuntime::from_settings_path(path.clone());
        let events = state.events_after(0);
        assert_eq!(events.len(), 1, "exactly the boot toast");
        match &events[0].payload {
            FrontendEvent::Toast(toast) => {
                assert_eq!(toast.severity, ToastSeverity::Error);
                assert!(!toast.message.is_empty());
            }
            other => panic!("expected a toast, got {other:?}"),
        }
        // Ã‚Â§3.4: recorded during construction, so its sequence is Ã¢â€°Â¤ the
        // bootstrap's snapshot_sequence Ã¢â‚¬â€ the replay flow delivers it.
        assert_eq!(events[0].sequence, 1);
        assert!(state.bootstrap().snapshot_sequence >= events[0].sequence);
        assert_eq!(events[0].request_id, None);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn clean_settings_load_records_no_boot_toast() {
        let path = temp_settings_path("no-boot-toast");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());
        assert!(state.events_after(0).is_empty());
        assert_eq!(state.bootstrap().snapshot_sequence, 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bootstrap_carries_constraints_and_keybinds() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let boot = state.bootstrap();
        assert_eq!(
            boot.layout_constraints,
            LayoutConstraintsDto::from_constants()
        );
        assert_eq!(boot.settings.keybind_command_palette, "Ctrl+Shift+P");
        assert_eq!(boot.settings.keybind_toggle_chat, "Ctrl+L");
        // A user's egui-side rebind carries into the shell (Ã‚Â§5.1).
        let mut settings = skarn_settings::Settings::default();
        settings.keybinds.toggle_chat = "Ctrl+K".into();
        let state = SkarnRuntime::with_settings(settings);
        assert_eq!(state.bootstrap().settings.keybind_toggle_chat, "Ctrl+K");
    }

    #[test]
    fn layout_store_routes_through_one_settings_path() {
        let path = temp_settings_path("store-path");
        let _ = std::fs::remove_file(&path);
        let store = LayoutStore::new(path.clone());
        let mut settings = store.load_settings().expect("first run = defaults");
        let layout = LayoutStore::load_layout(&settings);
        store
            .persist_layout(&mut settings, &layout)
            .expect("save through the seam");
        assert!(path.is_file(), "the store writes to exactly its own path");
        let reloaded = store.load_settings().expect("reload");
        assert_eq!(reloaded.layout, settings.layout);
        let _ = std::fs::remove_file(&path);
    }
    // ------------------------------------------------------------------
    // Phase Z4: the workspace service through the real dispatch path.
    // ------------------------------------------------------------------

    fn seed_workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("hello.rs"), "fn main() {}\n").expect("seed");
        std::fs::create_dir(dir.path().join("src")).expect("dir");
        std::fs::write(
            dir.path().join("src").join("lib.rs"),
            "pub fn add(a: i32) -> i32 { a }\n",
        )
        .expect("seed lib");
        dir
    }

    fn open_workspace(state: &SkarnRuntime) -> tempfile::TempDir {
        let dir = seed_workspace();
        state
            .dispatch(envelope(
                state,
                FrontendCommand::OpenFolderAt {
                    root: dir.path().to_string_lossy().to_string(),
                },
            ))
            .expect("open folder");
        dir
    }

    // ------------------------------------------------------------------
    // Daily Git: every bridge command must reach the workspace and answer
    // the shape `GitPanelView` validates. The backend's own behavior is
    // covered in `workspace.rs`; this test locks the IPC seam so a merge
    // cannot leave a variant dispatched to `unsupported_phase_slice` or a
    // read reply behind the `Ack` arm.
    // ------------------------------------------------------------------

    /// A one-commit repository so `git_log` / `git_show_commit` have data.
    fn git_workspace_with_commit() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("README.md"), "# Project\n").expect("seed");
        let repo = git2::Repository::init(dir.path()).expect("init repo");
        {
            let mut config = repo.config().expect("config");
            config
                .set_str("user.name", "Skarn Test")
                .expect("user.name");
            config
                .set_str("user.email", "test@skarn.invalid")
                .expect("user.email");
        }
        let mut index = repo.index().expect("index");
        index
            .add_path(std::path::Path::new("README.md"))
            .expect("add");
        index.write().expect("index write");
        let tree_id = index.write_tree().expect("tree");
        let tree = repo.find_tree(tree_id).expect("find tree");
        let signature = repo.signature().expect("signature");
        repo.commit(Some("HEAD"), &signature, &signature, "init", &tree, &[])
            .expect("commit");
        dir
    }

    #[test]
    fn every_bridge_git_command_dispatches_and_answers_the_panel_shapes() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = git_workspace_with_commit();
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: dir.path().to_string_lossy().to_string(),
                },
            ))
            .expect("open git workspace");

        let readme = WorkspacePath::new("README.md").expect("path");
        let dispatch = |command: FrontendCommand| {
            state
                .dispatch_result(envelope(&state, command))
                .expect("dispatch")
        };
        let ack = |command: FrontendCommand| match dispatch(command) {
            CommandResultDto::Ack(ack) => assert!(ack.acknowledged),
            other => panic!("expected an ack, got {other:?}"),
        };
        let status_event = |state: &SkarnRuntime| match last_event(state).payload {
            FrontendEvent::GitStatusChanged(status) => status,
            other => panic!("expected git_status_changed, got {other:?}"),
        };

        // Read commands answer the named-key objects the React panel parses.
        let main = match dispatch(FrontendCommand::GitBranches) {
            CommandResultDto::Git(GitCommandReplyDto::Branches(reply)) => {
                assert_eq!(reply.branches.len(), 1);
                assert!(reply.branches[0].current);
                reply.branches[0].name.clone()
            }
            other => panic!("git_branches must answer typed data, got {other:?}"),
        };
        let commits = match dispatch(FrontendCommand::GitLog {
            count: 10,
            path: None,
        }) {
            CommandResultDto::Git(GitCommandReplyDto::Log(reply)) => reply.commits,
            other => panic!("git_log must answer typed data, got {other:?}"),
        };
        assert_eq!(commits.len(), 1);
        let sha = commits[0].sha.clone();
        match dispatch(FrontendCommand::GitShowCommit { sha: sha.clone() }) {
            CommandResultDto::Git(GitCommandReplyDto::Commit(reply)) => {
                assert_eq!(reply.sha, sha);
                assert!(!reply.message.is_empty());
                assert!(reply.unified_diff.contains("README.md"));
            }
            other => panic!("git_show_commit must answer typed data, got {other:?}"),
        }

        // Stage / unstage / commit and the diff each publish the authoritative
        // status (or diff) event after its ack.
        std::fs::write(dir.path().join("README.md"), "# Project\nchanged\n").expect("edit");
        ack(FrontendCommand::GitStage {
            path: readme.clone(),
        });
        let staged = status_event(&state);
        assert!(staged
            .files
            .iter()
            .any(|file| file.path.as_str() == "README.md" && file.staged));
        ack(FrontendCommand::GitUnstage {
            path: readme.clone(),
        });
        assert!(status_event(&state).staged_paths.is_empty());
        ack(FrontendCommand::GitStage {
            path: readme.clone(),
        });
        ack(FrontendCommand::OpenGitDiff {
            path: readme.clone(),
        });
        match last_event(&state).payload {
            FrontendEvent::GitDiffReady(diff) => assert_eq!(diff.path.as_str(), "README.md"),
            other => panic!("expected git_diff_ready, got {other:?}"),
        }
        ack(FrontendCommand::GitCommit {
            message: "bridge commit".into(),
        });
        assert!(status_event(&state).files.is_empty());

        // Branch create / switch / delete and merge all dispatch.
        ack(FrontendCommand::GitCreateBranch {
            name: "topic".into(),
            checkout: true,
        });
        assert_eq!(status_event(&state).branch.as_deref(), Some("topic"));
        ack(FrontendCommand::GitSwitchBranch { name: main.clone() });
        assert_eq!(status_event(&state).branch.as_deref(), Some(main.as_str()));
        ack(FrontendCommand::GitMerge {
            branch: "topic".into(),
        });
        assert_eq!(status_event(&state).branch.as_deref(), Some(main.as_str()));
        ack(FrontendCommand::GitDeleteBranch {
            name: "topic".into(),
        });

        // Discard / stage-all / unstage-all.
        std::fs::write(dir.path().join("README.md"), "# Project\ndiscard me\n").expect("edit");
        ack(FrontendCommand::GitDiscard {
            path: readme.clone(),
        });
        assert!(status_event(&state).files.is_empty());
        std::fs::write(dir.path().join("README.md"), "# Project\nstage all\n").expect("edit");
        ack(FrontendCommand::GitStageAll);
        assert!(!status_event(&state).staged_paths.is_empty());
        ack(FrontendCommand::GitUnstageAll);
        assert!(status_event(&state).staged_paths.is_empty());

        // Stash save / list / apply / pop / drop.
        std::fs::write(dir.path().join("README.md"), "# Project\nstash me\n").expect("edit");
        ack(FrontendCommand::GitStashSave {
            message: Some("bridge stash".into()),
        });
        assert!(status_event(&state).files.is_empty());
        match dispatch(FrontendCommand::GitStashList) {
            CommandResultDto::Git(GitCommandReplyDto::Stashes(reply)) => {
                assert_eq!(reply.stashes.len(), 1);
                assert_eq!(reply.stashes[0].index, 0);
            }
            other => panic!("git_stash_list must answer typed data, got {other:?}"),
        }
        ack(FrontendCommand::GitStashApply { index: 0 });
        assert!(!status_event(&state).files.is_empty());
        ack(FrontendCommand::GitStashDrop { index: 0 });
        ack(FrontendCommand::GitDiscard {
            path: readme.clone(),
        });

        std::fs::write(dir.path().join("README.md"), "# Project\npop me\n").expect("edit");
        ack(FrontendCommand::GitStashSave { message: None });
        ack(FrontendCommand::GitStashPop { index: 0 });
        assert!(status_event(&state)
            .files
            .iter()
            .any(|file| file.path.as_str() == "README.md"));
        ack(FrontendCommand::GitDiscard {
            path: readme.clone(),
        });

        // Conflict resolution and the network commands are routed too; with
        // no conflict and no remote they fail with a typed protocol error,
        // never an "unsupported" reply the panel would misread as empty data.
        let conflict = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::GitResolveConflict {
                    path: readme.clone(),
                    resolution: skarn_protocol::GitConflictSideDto::Ours,
                },
            ))
            .expect_err("no conflict is in progress");
        assert_eq!(conflict.code, "git_error", "{conflict:?}");
        for command in [
            FrontendCommand::GitFetch,
            FrontendCommand::GitPull,
            FrontendCommand::GitPush,
        ] {
            let error = state
                .dispatch_result(envelope(&state, command))
                .expect_err("no remote is configured");
            assert_eq!(error.code, "git_error", "{error:?}");
            assert!(error.message.contains("remote"), "{error:?}");
        }
    }

    #[test]
    fn bootstrap_prefers_the_users_active_buffer_over_path_order() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);

        // `hello.rs` sorts before `src/lib.rs`; opening both would report
        // `hello.rs` under the old first-alphabetical rule.
        let hello = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: WorkspacePath::new("hello.rs").expect("path"),
                },
            ))
            .expect("open hello");
        let lib = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: WorkspacePath::new("src/lib.rs").expect("path"),
                },
            ))
            .expect("open lib");
        let hello_id = hello
            .buffers
            .iter()
            .find(|buffer| buffer.path.as_str() == "hello.rs")
            .expect("hello buffer")
            .buffer_id
            .clone();
        let lib_id = lib
            .buffers
            .iter()
            .find(|buffer| buffer.path.as_str() == "src/lib.rs")
            .expect("lib buffer")
            .buffer_id
            .clone();

        // OpenFile records the opened buffer as active.
        assert_eq!(state.bootstrap().active_buffer_id.as_ref(), Some(&lib_id));

        // The user clicking the other tab records it explicitly.
        let reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::SetActiveBuffer {
                    buffer_id: hello_id.clone(),
                },
            ))
            .expect("set active");
        assert!(matches!(reply, CommandResultDto::Ack(_)));
        assert_eq!(state.bootstrap().active_buffer_id.as_ref(), Some(&hello_id));

        // Closing the active buffer falls back to the remaining one.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::CloseBuffer {
                    buffer_id: hello_id.clone(),
                },
            ))
            .expect("close hello");
        assert_eq!(state.bootstrap().active_buffer_id.as_ref(), Some(&lib_id));

        // An unknown buffer is refused, not stored.
        let error = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::SetActiveBuffer {
                    buffer_id: skarn_protocol::BufferId::new("no-such-buffer").expect("id"),
                },
            ))
            .expect_err("unknown buffer");
        assert_eq!(error.code, "unknown_buffer");
        assert_eq!(state.bootstrap().active_buffer_id.as_ref(), Some(&lib_id));
    }

    /// Open `path`, insert `insert` at the start, and return the dirty buffer id.
    fn open_and_dirty(state: &SkarnRuntime, path: &str, insert: &str) -> skarn_protocol::BufferId {
        let opened = state
            .dispatch(envelope(
                state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new(path).expect("path"),
                },
            ))
            .expect("open file");
        let buffer = opened
            .buffers
            .iter()
            .find(|candidate| candidate.path.as_str() == path)
            .expect("buffer present")
            .clone();
        state
            .dispatch(envelope(
                state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: buffer.buffer_id.clone(),
                    version: buffer.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        replacement: insert.into(),
                    }],
                },
            ))
            .expect("apply edit");
        buffer.buffer_id
    }

    #[test]
    fn z4_close_prompt_cancel_keeps_edits_and_stays_open() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let id = open_and_dirty(&state, "hello.rs", "// cancel\n");
        let prompted = std::sync::Arc::new(AtomicBool::new(false));
        let seen = prompted.clone();

        let outcome = state.handle_close_request(|dirty| {
            seen.store(true, Ordering::SeqCst);
            assert_eq!(dirty.len(), 1);
            assert_eq!(dirty[0].path.as_str(), "hello.rs");
            CloseChoice::Cancel
        });

        assert_eq!(outcome, CloseOutcome::Stay);
        assert!(prompted.load(Ordering::SeqCst), "the prompt ran");
        assert!(state
            .bootstrap()
            .buffers
            .iter()
            .any(|buffer| buffer.buffer_id == id && buffer.dirty));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.rs")).expect("read"),
            "fn main() {}\n",
            "cancel never writes"
        );
    }

    #[test]
    fn z4_close_prompt_discard_closes_without_saving() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        open_and_dirty(&state, "hello.rs", "// discard\n");

        let outcome = state.handle_close_request(|_| CloseChoice::Discard);

        assert_eq!(outcome, CloseOutcome::Close { saved: 0 });
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.rs")).expect("read"),
            "fn main() {}\n",
            "discard never writes"
        );
    }

    #[test]
    fn z4_close_prompt_save_writes_every_dirty_buffer_then_closes() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        open_and_dirty(&state, "hello.rs", "// save hello\n");
        open_and_dirty(&state, "src/lib.rs", "// save lib\n");
        assert_eq!(state.dirty_buffers().len(), 2);

        let outcome = state.handle_close_request(|dirty| {
            assert_eq!(dirty.len(), 2);
            CloseChoice::Save
        });

        assert_eq!(outcome, CloseOutcome::Close { saved: 2 });
        assert!(state.dirty_buffers().is_empty(), "every save cleared dirty");
        assert!(std::fs::read_to_string(dir.path().join("hello.rs"))
            .expect("read")
            .starts_with("// save hello\n"));
        assert!(
            std::fs::read_to_string(dir.path().join("src").join("lib.rs"))
                .expect("read")
                .starts_with("// save lib\n")
        );
    }

    #[test]
    fn z4_close_with_no_dirty_buffers_skips_the_prompt() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("hello.rs").expect("path"),
                },
            ))
            .expect("open clean file");

        let outcome = state.handle_close_request(|_| panic!("no prompt for clean buffers"));
        assert_eq!(outcome, CloseOutcome::Close { saved: 0 });
    }

    #[test]
    fn z4_bootstrap_reports_switched_and_neighbor_active_buffer() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        std::fs::write(dir.path().join("aaa.txt"), "a\n").expect("seed aaa");
        std::fs::write(dir.path().join("zzz.txt"), "z\n").expect("seed zzz");

        let open = |path: &str| {
            state
                .dispatch(envelope(
                    &state,
                    FrontendCommand::OpenFile {
                        path: skarn_protocol::WorkspacePath::new(path).expect("path"),
                    },
                ))
                .expect("open file")
        };

        let aaa = open("aaa.txt");
        let aaa_id = aaa
            .buffers
            .iter()
            .find(|buffer| buffer.path.as_str() == "aaa.txt")
            .expect("aaa")
            .buffer_id
            .clone();
        let zzz = open("zzz.txt");
        let zzz_id = zzz
            .buffers
            .iter()
            .find(|buffer| buffer.path.as_str() == "zzz.txt")
            .expect("zzz")
            .buffer_id
            .clone();
        // The last opened buffer is active.
        assert_eq!(zzz.active_buffer_id, Some(zzz_id.clone()));

        // A tab switch is recorded and the next bootstrap reports it.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetActiveBuffer {
                    buffer_id: aaa_id.clone(),
                },
            ))
            .expect("switch tab");
        assert_eq!(state.bootstrap().active_buffer_id, Some(aaa_id.clone()));

        // Close the non-active zzz; active stays aaa.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::CloseBuffer {
                    buffer_id: zzz_id.clone(),
                },
            ))
            .expect("close zzz");
        assert_eq!(state.bootstrap().active_buffer_id, Some(aaa_id.clone()));

        // Closing the active tab reports a real neighbor, never a stale id.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::CloseBuffer {
                    buffer_id: aaa_id.clone(),
                },
            ))
            .expect("close aaa");
        let after = state.bootstrap();
        assert_ne!(after.active_buffer_id, Some(aaa_id));
        assert!(after
            .active_buffer_id
            .as_ref()
            .is_none_or(|id| after.buffers.iter().any(|buffer| &buffer.buffer_id == id)));
    }

    #[test]
    fn dispatch_result_returns_a_small_ack_for_event_backed_mutations() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());

        let reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::ToggleSurface {
                    surface: SurfaceId::Agent,
                },
            ))
            .expect("toggle");
        match reply {
            CommandResultDto::Ack(ack) => {
                assert!(ack.acknowledged);
                assert_eq!(ack.core_instance_id, state.core_instance_id());
                assert_eq!(ack.snapshot_sequence, state.bootstrap().snapshot_sequence);
            }
            CommandResultDto::Snapshot(_) => panic!("a toggle answers the small ack"),
            CommandResultDto::Git(_) => panic!("a toggle answers no git data"),
            CommandResultDto::NewSession(_) => panic!("a toggle does not create a session"),
            CommandResultDto::Decision(_) => panic!("a toggle does not answer a decision reply"),
            CommandResultDto::Mentions(_) => panic!("a toggle does not answer mentions"),
        }

        // The read path still answers the full bootstrap shape unchanged.
        let reply = state
            .dispatch_result(envelope(&state, FrontendCommand::GetBootstrapState))
            .expect("bootstrap");
        assert!(matches!(reply, CommandResultDto::Snapshot(_)));
    }

    /// The two per-keystroke commands answer the ack, never the bootstrap: no
    /// tree walk, no git status read, and no buffer-text clone in the IPC body.
    #[test]
    fn keystroke_commands_answer_the_ack_not_a_bootstrap() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _workspace = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");

        let edit = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: opened.buffer_id.clone(),
                    version: opened.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        replacement: "x".into(),
                    }],
                },
            ))
            .expect("edit");
        match edit {
            CommandResultDto::Ack(ack) => assert!(ack.acknowledged),
            CommandResultDto::Snapshot(_) => panic!("an edit answers the small ack"),
            CommandResultDto::Git(_) => panic!("an edit answers no git data"),
            CommandResultDto::NewSession(_) => panic!("an edit does not create a session"),
            CommandResultDto::Decision(_) => panic!("an edit does not answer a decision reply"),
            CommandResultDto::Mentions(_) => panic!("an edit does not answer mentions"),
        }

        let selection = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::SetSelection {
                    buffer_id: opened.buffer_id.clone(),
                    selection: skarn_protocol::Selection {
                        anchor: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        active: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 1,
                        },
                        version: opened.version + 1,
                    },
                },
            ))
            .expect("selection");
        assert!(matches!(selection, CommandResultDto::Ack(_)));
    }

    #[test]
    fn concurrent_emitters_deliver_in_assigned_sequence_order() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let log = state.event_log();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();
        for worker in 0..8u32 {
            let log = std::sync::Arc::clone(&log);
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for index in 0..25u32 {
                    log.record(
                        FrontendEvent::Toast(ToastDto {
                            severity: ToastSeverity::Info,
                            message: format!("worker {worker} event {index}"),
                        }),
                        None,
                    );
                }
            }));
        }
        for handle in handles {
            handle.join().expect("producer thread");
        }

        let emitted = log.emitted_sequences();
        assert_eq!(emitted.len(), 200);
        assert!(
            emitted.windows(2).all(|pair| pair[0] < pair[1]),
            "emission order must be strictly increasing: {emitted:?}"
        );
        assert_eq!(emitted, (1..=200).collect::<Vec<u64>>());

        // The replay ring carries the same order.
        let logged: Vec<u64> = state
            .events_after(0)
            .iter()
            .map(|event| event.sequence)
            .collect();
        assert_eq!(logged, emitted);
    }

    #[test]
    fn z4_open_folder_publishes_tree_and_bootstrap() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let bootstrap = state.bootstrap();
        assert_ne!(bootstrap.workspace.id.as_str(), "no-workspace");
        assert!(bootstrap.workspace.root.is_some());
        assert_eq!(
            bootstrap.workspace.display_name,
            dir.path()
                .file_name()
                .expect("tempdir name")
                .to_string_lossy()
                .to_string()
        );
        assert!(bootstrap.file_tree.root.is_some(), "the tree is real");
        assert!(bootstrap.feature_flags.editor && bootstrap.feature_flags.git);
        let events = state.events_after(0);
        assert!(events
            .iter()
            .any(|event| matches!(event.payload, FrontendEvent::BootstrapState(_))));
    }

    #[test]
    fn z4_close_buffer_publishes_a_bootstrap_event() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let opened = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("hello.rs").expect("path"),
                },
            ))
            .expect("open file");
        let buffer_id = opened.buffers[0].buffer_id.clone();
        let before = state.events_after(0).len();

        let after = state
            .dispatch(envelope(
                &state,
                FrontendCommand::CloseBuffer {
                    buffer_id: buffer_id.clone(),
                },
            ))
            .expect("close buffer");
        assert!(
            after
                .buffers
                .iter()
                .all(|buffer| buffer.buffer_id.as_str() != buffer_id.as_str()),
            "the returned bootstrap no longer lists the buffer"
        );

        let events = state.events_after(before as u64);
        let published = events.iter().any(|event| match &event.payload {
            FrontendEvent::BootstrapState(snapshot) => snapshot
                .buffers
                .iter()
                .all(|buffer| buffer.buffer_id.as_str() != buffer_id.as_str()),
            _ => false,
        });
        assert!(
            published,
            "the close emits a bootstrap the frontend can apply"
        );
    }

    #[test]
    fn z4_open_edit_save_round_trip() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("hello.rs").expect("path"),
                },
            ))
            .expect("open file");
        let buffer = opened
            .buffers
            .iter()
            .find(|buffer| buffer.path.as_str() == "hello.rs")
            .expect("buffer present")
            .clone();
        assert_eq!(buffer.text, "fn main() {}\n");
        assert_eq!(buffer.language, "rust");
        assert!(!buffer.dirty);

        let edited = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: buffer.buffer_id.clone(),
                    version: buffer.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 3,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 7,
                        },
                        replacement: "boot".into(),
                    }],
                },
            ))
            .expect("apply change");
        let changed = edited
            .buffers
            .iter()
            .find(|candidate| candidate.buffer_id == buffer.buffer_id)
            .expect("buffer");
        assert_eq!(changed.text, "fn boot() {}\n");
        assert!(changed.dirty);
        assert_eq!(changed.version, buffer.version + 1);

        let saved = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SaveBuffer {
                    buffer_id: buffer.buffer_id.clone(),
                },
            ))
            .expect("save");
        assert!(!saved.buffers[0].dirty);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.rs")).expect("read"),
            "fn boot() {}\n",
            "the change reached the disk"
        );
        assert!(state
            .events_after(0)
            .iter()
            .any(|event| matches!(event.payload, FrontendEvent::BufferChanged(_))));
    }

    #[test]
    fn z4_multi_change_edit_round_trips_pre_edit_coordinates() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        std::fs::write(dir.path().join("multi.txt"), "alpha\nbeta\ngamma").expect("seed multi");
        let opened = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("multi.txt").expect("path"),
                },
            ))
            .expect("open multi");
        let buffer = opened
            .buffers
            .iter()
            .find(|candidate| candidate.path.as_str() == "multi.txt")
            .expect("buffer present")
            .clone();
        assert_eq!(buffer.version, 1);

        // Two selections from one CodeMirror transaction: both ranges are
        // expressed in the pre-edit document ("alpha" and "gamma").
        let edited = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: buffer.buffer_id.clone(),
                    version: buffer.version,
                    changes: vec![
                        skarn_protocol::TextChange {
                            start: skarn_protocol::TextPosition {
                                line: 0,
                                utf16_column: 0,
                            },
                            end: skarn_protocol::TextPosition {
                                line: 0,
                                utf16_column: 5,
                            },
                            replacement: "one\ntwo".into(),
                        },
                        skarn_protocol::TextChange {
                            start: skarn_protocol::TextPosition {
                                line: 2,
                                utf16_column: 0,
                            },
                            end: skarn_protocol::TextPosition {
                                line: 2,
                                utf16_column: 5,
                            },
                            replacement: "omega".into(),
                        },
                    ],
                },
            ))
            .expect("apply multi change");
        let changed = edited
            .buffers
            .iter()
            .find(|candidate| candidate.buffer_id == buffer.buffer_id)
            .expect("buffer after edit");
        assert_eq!(changed.text, "one\ntwo\nbeta\nomega");
        assert_eq!(changed.version, 2);
        assert!(changed.dirty);

        let echoed = state
            .events_after(0)
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::BufferChanged(changed) => Some(changed),
                _ => None,
            })
            .expect("buffer_changed event");
        assert_eq!(echoed.version, 2);
        assert_eq!(echoed.changes.len(), 2);

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SaveBuffer {
                    buffer_id: buffer.buffer_id.clone(),
                },
            ))
            .expect("save");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("multi.txt")).expect("read"),
            "one\ntwo\nbeta\nomega",
            "the full multi-selection edit reached the disk"
        );
    }

    #[test]
    fn z4_stale_version_is_rejected_but_dirty_state_survives() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let opened = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("hello.rs").expect("path"),
                },
            ))
            .expect("open file");
        let buffer_id = opened.buffers[0].buffer_id.clone();
        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id,
                    version: 999,
                    changes: Vec::new(),
                },
            ))
            .expect_err("stale version");
        assert_eq!(error.code, "stale_buffer_version");
        assert!(error.retryable);
    }

    #[test]
    fn a_new_search_cancels_the_running_one_before_taking_the_workspace_lock() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let root = state.workspace_root_path().expect("workspace root");
        let running = skarn_fs::search::start_interactive_search(&root);
        assert!(!running.is_cancelled());

        // Hold the workspace mutex: preparation must still reach the cancel
        // (it reads the lock-free root mirror first). If it took the workspace
        // lock it would block here and the signal would never be sent.
        let held = state
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let state_ref = &state;
        std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                let prepared = state_ref.prepare_search().is_ok();
                let _ = done_tx.send(prepared);
            });
            done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("search preparation blocked on the workspace mutex");
            worker.join().expect("preparation worker");
        });
        assert!(
            running.is_cancelled(),
            "the previous search must be cancelled before the lock is taken"
        );
        drop(held);
    }

    #[test]
    fn a_slow_git_network_operation_does_not_block_a_workspace_read() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let state_ref = &state;
        std::thread::scope(|scope| {
            // Fake the git network call: park it until the read below proved
            // it does not hold the workspace mutex. No real remote is used.
            let worker = scope.spawn(move || {
                state_ref.run_git_network(|_git| {
                    entered_tx.send(()).expect("signal entered");
                    release_rx.recv().expect("release git op");
                    Ok(())
                })
            });
            entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("git operation did not start");
            let tree = state
                .with_workspace(|workspace| workspace.tree())
                .expect("tree read while the git operation is parked");
            assert!(
                tree.root
                    .as_ref()
                    .is_some_and(|root| !root.children.is_empty()),
                "workspace tree is readable"
            );
            release_tx.send(()).expect("release git op");
            let result = worker.join().expect("git worker");
            assert_eq!(result.expect("git result"), Some(()));
        });
    }

    #[test]
    fn z4_search_returns_real_hits() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::Search {
                    query: skarn_protocol::SearchQueryDto {
                        query: "pub fn add".into(),
                        case_sensitive: false,
                        whole_word: false,
                        use_regex: false,
                    },
                },
            ))
            .expect("search");
        let results = state
            .events_after(0)
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::SearchResults(results) => Some(results),
                _ => None,
            })
            .expect("search results event");
        assert_eq!(results.hits.len(), 1);
        assert_eq!(results.hits[0].path.as_str(), "src/lib.rs");
    }

    #[test]
    fn z4_workspace_commands_without_a_folder_are_typed() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("hello.rs").expect("path"),
                },
            ))
            .expect_err("no workspace");
        assert_eq!(error.code, "no_workspace");
        assert!(!error.retryable);
    }

    // ------------------------------------------------------------------
    // Phase 8 wave 2 Ã¢â‚¬â€ workflow dispatch and event mapping.
    //
    // The engine/facade contract is `skarn-workflow`'s own test suite; these
    // tests prove the desktop seam: validation before spawn, the event mapping
    // (run -> phase/step -> finished), the exactly-once terminal event, the
    // stop/decision addressing, and the concurrency policy.
    // ------------------------------------------------------------------

    /// A test-controlled park for `world.run`, so a run can be held live while
    /// the policy test dispatches more commands.
    #[derive(Default)]
    struct TestGate {
        open: Mutex<bool>,
        changed: std::sync::Condvar,
    }

    impl TestGate {
        fn wait(&self) {
            let mut open = self
                .open
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            while !*open {
                open = self
                    .changed
                    .wait(open)
                    .unwrap_or_else(|poison| poison.into_inner());
            }
        }

        fn open(&self) {
            *self
                .open
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = true;
            self.changed.notify_all();
        }
    }

    /// The dispatch-side fake: a working `Host` whose gates are controlled by
    /// the test (no gateway, no workspace writes).
    #[derive(Default)]
    struct FakeWorkflowHost {
        cancelled: AtomicBool,
        gate: Option<Arc<TestGate>>,
        logs: Mutex<Vec<String>>,
        world_calls: std::sync::atomic::AtomicU64,
        /// Make `ask` fail so a durable run can end with an unfinished ask
        /// (`incomplete_asks` then sees it).
        ask_fails: bool,
        /// The 1-based `report` call that fails; 0 never fails.
        report_fails_at: u64,
        report_calls: std::sync::atomic::AtomicU64,
        /// Disk edits the fake performs when `world.run` starts: `Some` writes,
        /// `None` deletes. This is how a test makes a "workflow edits disk"
        /// happen while the tab is open.
        writes: Vec<(PathBuf, Option<Vec<u8>>)>,
        /// Extra dollars charged per host call after the baseline 0.25. Zero
        /// keeps the historical constant-spend fake; a positive value lets a
        /// test cross a workflow cost cap between steps.
        cost_per_call: f64,
        /// Host calls billed so far (`cost_per_call` multiplier).
        charged: std::sync::atomic::AtomicU64,
    }

    impl FakeWorkflowHost {
        fn with_gate(gate: Arc<TestGate>) -> Self {
            Self {
                gate: Some(gate),
                ..Self::default()
            }
        }

        fn with_failing_ask() -> Self {
            Self {
                ask_fails: true,
                ..Self::default()
            }
        }

        fn with_report_failure(at: u64) -> Self {
            Self {
                report_fails_at: at,
                ..Self::default()
            }
        }

        fn with_writes(writes: Vec<(PathBuf, Option<Vec<u8>>)>) -> Self {
            Self {
                writes,
                ..Self::default()
            }
        }

        fn with_cost_per_call(cost_per_call: f64) -> Self {
            Self {
                cost_per_call,
                ..Self::default()
            }
        }

        fn with_gate_and_writes(
            gate: Arc<TestGate>,
            writes: Vec<(PathBuf, Option<Vec<u8>>)>,
        ) -> Self {
            Self {
                gate: Some(gate),
                writes,
                ..Self::default()
            }
        }
    }

    impl Host for FakeWorkflowHost {
        fn ask(
            &self,
            _agent: &str,
            _persona: Option<&str>,
            _instructions: &str,
        ) -> Result<serde_json::Value, HostError> {
            self.charged.fetch_add(1, Ordering::SeqCst);
            if self.ask_fails {
                return Err(HostError::new("workflow ask failed"));
            }
            Ok(serde_json::json!({ "ok": true }))
        }

        fn world_run(
            &self,
            _cmd: &str,
            _args: &[String],
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, HostError> {
            self.world_calls.fetch_add(1, Ordering::SeqCst);
            self.charged.fetch_add(1, Ordering::SeqCst);
            for (path, contents) in &self.writes {
                match contents {
                    Some(bytes) => {
                        std::fs::write(path, bytes).expect("fake workflow disk write");
                    }
                    None => {
                        std::fs::remove_file(path).expect("fake workflow disk delete");
                    }
                }
            }
            if let Some(gate) = &self.gate {
                gate.wait();
            }
            Ok(CommandOutput {
                exit_code: 0,
                stdout: "ok".into(),
                stderr: String::new(),
            })
        }

        fn files_glob(&self, _pattern: &str) -> Result<Vec<String>, HostError> {
            Ok(Vec::new())
        }

        fn files_grep(
            &self,
            _pattern: &str,
            _glob: Option<&str>,
        ) -> Result<Vec<GrepMatch>, HostError> {
            Ok(Vec::new())
        }

        fn files_read(&self, path: &str) -> Result<String, HostError> {
            Ok(format!("// {path}"))
        }

        fn git_changed_files(&self, _base: Option<&str>) -> Result<Vec<String>, HostError> {
            Ok(Vec::new())
        }

        fn git_diff(&self, _base: Option<&str>, _path: Option<&str>) -> Result<String, HostError> {
            Ok(String::new())
        }

        fn git_status(&self) -> Result<String, HostError> {
            Ok("clean".into())
        }

        fn git_log(&self, _count: Option<usize>) -> Result<Vec<GitCommit>, HostError> {
            Ok(Vec::new())
        }

        fn report(
            &self,
            _item: &serde_json::Value,
            _artifact_id: Option<&str>,
        ) -> Result<(), HostError> {
            let call = self.report_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.report_fails_at == call {
                return Err(HostError::new("workflow report failed"));
            }
            Ok(())
        }

        fn artifact_markdown(
            &self,
            _id: &str,
            _title: Option<&str>,
            _content: &str,
        ) -> Result<(), HostError> {
            Ok(())
        }

        fn artifact_file(
            &self,
            _id: &str,
            _title: Option<&str>,
            _path: &str,
        ) -> Result<(), HostError> {
            Ok(())
        }

        fn log(&self, message: &str) {
            self.logs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(message.to_owned());
        }

        fn cost_usd(&self) -> f64 {
            0.25 + self.cost_per_call * self.charged.load(Ordering::SeqCst) as f64
        }

        fn tokens(&self) -> u64 {
            128
        }

        fn is_cancelled(&self) -> bool {
            self.cancelled.load(Ordering::SeqCst)
        }
    }

    fn fake_workflow_factory(host: Arc<FakeWorkflowHost>) -> WorkflowHostFactory {
        Arc::new(move |_root, _settings| {
            let cancel_host = Arc::clone(&host);
            WorkflowHostBundle {
                host: Arc::clone(&host) as Arc<dyn Host>,
                cancel: Arc::new(move || {
                    cancel_host.cancelled.store(true, Ordering::SeqCst);
                }),
                decide: None,
            }
        })
    }

    const WORKFLOW_TEST_TIMEOUT: Duration = Duration::from_secs(10);

    fn wait_for_workflow(
        state: &SkarnRuntime,
        predicate: impl Fn(&FrontendEvent) -> bool,
    ) -> Vec<EventEnvelope<FrontendEvent>> {
        let deadline = Instant::now() + WORKFLOW_TEST_TIMEOUT;
        loop {
            let events = state.events_after(0);
            if events.iter().any(|event| predicate(&event.payload)) {
                return events;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for a workflow event; recorded so far:\n{events:#?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn finished_count(events: &[EventEnvelope<FrontendEvent>]) -> usize {
        events
            .iter()
            .filter(|event| matches!(event.payload, FrontendEvent::WorkflowFinished(_)))
            .count()
    }

    fn wait_for_finished_runs(
        state: &SkarnRuntime,
        count: usize,
    ) -> Vec<EventEnvelope<FrontendEvent>> {
        let deadline = Instant::now() + WORKFLOW_TEST_TIMEOUT;
        loop {
            let events = state.events_after(0);
            if finished_count(&events) >= count {
                return events;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {count} finished runs; recorded so far:\n{events:#?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The worker removes its map entry just after the terminal event; poll so
    /// the assertion does not race that cleanup.
    fn wait_for_no_active_runs(state: &SkarnRuntime) {
        let deadline = Instant::now() + WORKFLOW_TEST_TIMEOUT;
        loop {
            if state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty()
            {
                return;
            }
            assert!(Instant::now() < deadline, "the run map never cleared");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn workflow_run(id: &str, script: &str, commands: Vec<String>) -> FrontendCommand {
        workflow_run_with_cap(id, script, commands, 3.5)
    }

    fn workflow_run_with_cap(
        id: &str,
        script: &str,
        commands: Vec<String>,
        max_cost_usd: f64,
    ) -> FrontendCommand {
        FrontendCommand::WorkflowRun {
            request_id: RequestId::new(id).expect("valid id"),
            spec: WorkflowSpecDto {
                name: "review".into(),
                script: script.into(),
                commands,
                max_cost_usd,
            },
        }
    }

    /// Open one file through the real dispatch path and return its snapshot.
    fn open_state_buffer(state: &SkarnRuntime, path: &str) -> BufferSnapshotDto {
        let snapshot = state
            .dispatch(envelope(
                state,
                FrontendCommand::OpenFile {
                    path: WorkspacePath::new(path).expect("path"),
                },
            ))
            .expect("open file");
        snapshot
            .buffers
            .into_iter()
            .find(|buffer| buffer.path.as_str() == path)
            .expect("the opened buffer is in the bootstrap")
    }

    /// Replace the first line through the real edit command.
    fn apply_local_edit(state: &SkarnRuntime, buffer: &BufferSnapshotDto, replacement: &str) {
        state
            .dispatch(envelope(
                state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: buffer.buffer_id.clone(),
                    version: buffer.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 12,
                        },
                        replacement: replacement.into(),
                    }],
                },
            ))
            .expect("local edit");
    }

    /// Poll until the fake workflow's disk write is visible, so a stop or a
    /// workspace switch provably happens while the run owns the file.
    fn wait_for_disk_text(path: &std::path::Path, expected: &str) {
        let deadline = Instant::now() + WORKFLOW_TEST_TIMEOUT;
        loop {
            if std::fs::read_to_string(path).is_ok_and(|text| text == expected) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for '{}' to contain {expected:?}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn snapshots_for(
        events: &[EventEnvelope<FrontendEvent>],
        id: &skarn_protocol::BufferId,
    ) -> Vec<BufferSnapshotDto> {
        events
            .iter()
            .filter_map(|event| match &event.payload {
                FrontendEvent::BufferSnapshot(snapshot) if &snapshot.buffer_id == id => {
                    Some(snapshot.clone())
                }
                _ => None,
            })
            .collect()
    }

    fn toast_messages(events: &[EventEnvelope<FrontendEvent>]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match &event.payload {
                FrontendEvent::Toast(toast) => Some(toast.message.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn p8_workflow_run_streams_started_then_phase_step_finished() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let host = Arc::new(FakeWorkflowHost::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::clone(&host)));

        let request_id = RequestId::new("wf-run-1").expect("valid id");
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-run-1",
                    r##"
                            phase("scan");
                            report({ finding: "confirmed" });
                            artifact.markdown("summary", "# Review", { title: "Review" });
                            phase("done");
                        "##,
                    Vec::new(),
                ),
            ))
            .expect("workflow accepted");

        let events = wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowFinished(_))
        });
        let workflow: Vec<_> = events
            .iter()
            .filter(|event| {
                matches!(
                    event.payload,
                    FrontendEvent::WorkflowStarted(_)
                        | FrontendEvent::WorkflowPhase(_)
                        | FrontendEvent::WorkflowStep(_)
                        | FrontendEvent::WorkflowReport(_)
                        | FrontendEvent::WorkflowArtifact(_)
                        | FrontendEvent::WorkflowFinished(_)
                )
            })
            .collect();
        assert!(
            matches!(
                workflow.first().map(|event| &event.payload),
                Some(FrontendEvent::WorkflowStarted(_))
            ),
            "started is the first workflow event: {workflow:#?}"
        );
        assert_eq!(finished_count(&events), 1, "finished exactly once");
        let finished = workflow
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(dto) => Some(dto),
                _ => None,
            })
            .expect("finished payload");
        assert_eq!(finished.status, WorkflowStatus::Completed);
        assert_eq!(finished.request_id, request_id);
        assert_eq!(finished.max_cost_usd, 3.5);
        assert!(finished.error.is_none());

        assert!(workflow.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::WorkflowPhase(dto) if dto.phase.name == "scan"
                && dto.phase.status == WorkflowStatus::Running
        )));
        assert!(workflow.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::WorkflowStep(dto) if dto.step.phase == "scan"
                && dto.step.label == "scan"
        )));
        assert!(workflow.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::WorkflowReport(dto)
                if dto.report.item == "{\"finding\":\"confirmed\"}"
        )));
        assert!(workflow.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::WorkflowArtifact(dto)
                if dto.artifact.kind == "markdown" && dto.artifact.body == "# Review"
        )));
        // Every event names the same engine-minted run.
        let run_ids: Vec<_> = workflow
            .iter()
            .filter_map(|event| match &event.payload {
                FrontendEvent::WorkflowStarted(dto) => Some(dto.run_id.clone()),
                FrontendEvent::WorkflowFinished(dto) => Some(dto.run_id.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(run_ids.len(), 2);
        assert_eq!(run_ids[0], run_ids[1]);
        wait_for_no_active_runs(&state);
        assert!(!host.cancelled.load(Ordering::SeqCst));
    }

    #[test]
    fn p8_workflow_run_validates_script_size_and_commands_before_spawning() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));

        let oversized = state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-oversized",
                    &"x".repeat(skarn_workflow::MAX_SCRIPT_BYTES + 1),
                    Vec::new(),
                ),
            ))
            .expect_err("the size cap rejects before a run exists");
        assert_eq!(oversized.code, "workflow_script_too_large");
        assert!(!oversized.retryable);

        let unconfirmed = state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-unconfirmed",
                    r#"world.run("cargo", ["test"]);"#,
                    Vec::new(),
                ),
            ))
            .expect_err("an unconfirmed command never starts a run");
        assert_eq!(unconfirmed.code, "workflow_command_not_confirmed");
        assert!(!unconfirmed.retryable);

        assert!(
            state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty(),
            "a rejected run reserves nothing"
        );
    }

    #[test]
    fn p8_workflow_failure_emits_one_failed_finished() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));

        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-fails",
                    r#"phase("scan"); throw new Error("boom");"#,
                    Vec::new(),
                ),
            ))
            .expect("accepted; the failure is a run event, not a dispatch error");

        let events = wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowFinished(_))
        });
        assert_eq!(finished_count(&events), 1, "finished exactly once");
        let finished = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(dto) => Some(dto),
                _ => None,
            })
            .expect("finished payload");
        assert_eq!(finished.status, WorkflowStatus::Failed);
        assert!(
            finished
                .error
                .as_deref()
                .is_some_and(|error| error.contains("boom")),
            "the script's failure rides the terminal event: {finished:#?}"
        );
        wait_for_no_active_runs(&state);
    }

    #[test]
    fn p8_workflow_stop_unknown_run_is_typed() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));

        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowStop {
                    request_id: RequestId::new("wf-missing").expect("valid id"),
                },
            ))
            .expect_err("stopping an unknown run is a typed error");
        assert_eq!(error.code, "workflow_run_not_found");
        assert!(!error.retryable);
    }

    #[test]
    fn p8_workflow_resume_and_unknown_decision_are_typed() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);

        let resume = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-resume").expect("valid id"),
                    run_id: "run-1".into(),
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect_err("a missing persisted spec cannot be resumed");
        assert_eq!(resume.code, "workflow_resume_rejected");
        assert!(!resume.retryable);

        let decision = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowDecision {
                    request_id: RequestId::new("wf-decision").expect("valid id"),
                    approval_id: ApprovalId::new("approval-1").expect("valid id"),
                    decision: DecisionDto::Approve,
                },
            ))
            .expect_err("no live run owns that approval");
        assert_eq!(decision.code, "workflow_run_not_found");
    }

    #[test]
    fn p8_workflow_decision_leaves_a_live_run_intact() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate(Arc::clone(&gate)),
        )));
        let request_id = RequestId::new("wf-decide").expect("valid id");

        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-decide",
                    r#"world.run("sleep", []);"#,
                    vec!["sleep".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowStarted(_))
        });

        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowDecision {
                    request_id: request_id.clone(),
                    approval_id: ApprovalId::new("approval-1").expect("valid id"),
                    decision: DecisionDto::Approve,
                },
            ))
            .expect_err("approvals are not represented on the wave-2 host");
        assert_eq!(error.code, "workflow_approval_unavailable");
        assert!(!error.retryable);
        assert!(
            state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .contains_key(&request_id),
            "an unsupported decision must not evict the run"
        );

        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
    }

    #[test]
    fn p8_workflow_stop_flips_the_active_host_cancel() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let gate = Arc::new(TestGate::default());
        let host = Arc::new(FakeWorkflowHost::with_gate(Arc::clone(&gate)));
        state.install_workflow_host_factory(fake_workflow_factory(Arc::clone(&host)));

        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-stop",
                    r#"world.run("sleep", []);"#,
                    vec!["sleep".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowStarted(_))
        });
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowStop {
                    request_id: RequestId::new("wf-stop").expect("valid id"),
                },
            ))
            .expect("the live run's cancel is flipped");
        assert!(
            host.cancelled.load(Ordering::SeqCst),
            "WorkflowStop calls the active host's cancel()"
        );

        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
    }

    /// The documented policy: **concurrent runs are allowed** (events are
    /// run_id-scoped), but a live request id is unique because Stop/Decision
    /// address the run by it.
    #[test]
    fn p8_workflow_second_run_is_allowed_but_a_live_request_id_is_unique() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate(Arc::clone(&gate)),
        )));

        let run = |id: &str| workflow_run(id, r#"world.run("sleep", []);"#, vec!["sleep".into()]);

        state
            .dispatch(envelope(&state, run("wf-a")))
            .expect("first run accepted");
        wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowStarted(_))
        });

        state
            .dispatch(envelope(&state, run("wf-b")))
            .expect("a second, differently-addressed run is allowed concurrently");
        let duplicate = state
            .dispatch(envelope(&state, run("wf-a")))
            .expect_err("the live request id stays unique");
        assert_eq!(duplicate.code, "workflow_run_already_active");
        assert!(!duplicate.retryable);

        gate.open();
        let events = wait_for_finished_runs(&state, 2);
        assert_eq!(finished_count(&events), 2);
        assert!(
            events
                .iter()
                .filter_map(|event| match &event.payload {
                    FrontendEvent::WorkflowFinished(dto) => Some(dto),
                    _ => None,
                })
                .all(|finished| finished.status == WorkflowStatus::Completed),
            "both concurrent runs complete"
        );
        wait_for_no_active_runs(&state);
    }

    #[test]
    fn p8_workflow_approval_maps_exact_diff_and_consumes_only_matching_id() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let gate = Arc::new(TestGate::default());
        let host = Arc::new(FakeWorkflowHost::with_gate(Arc::clone(&gate)));
        let callback = Arc::new(Mutex::new(
            None::<crate::workflows_host::WorkflowApprovalHandler>,
        ));
        let pending = Arc::new(AtomicBool::new(true));
        let approval = Uuid::new_v4();
        let capture = Arc::clone(&callback);
        let slot = Arc::clone(&pending);
        state.install_workflow_host_factory(Arc::new(move |_root, settings| {
            *capture.lock().unwrap() = Some(settings.on_approval);
            let cancel_host = Arc::clone(&host);
            let slot = Arc::clone(&slot);
            WorkflowHostBundle {
                host: Arc::clone(&host) as Arc<dyn Host>,
                cancel: Arc::new(move || cancel_host.cancelled.store(true, Ordering::SeqCst)),
                decide: Some(Arc::new(move |id, _decision| {
                    if id != approval || !slot.swap(false, Ordering::SeqCst) {
                        return Err(HostError::new("no matching pending approval"));
                    }
                    Ok(())
                })),
            }
        }));
        let request = RequestId::new("wf-approval").unwrap();
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    request.as_str(),
                    r#"world.run("sleep", []);"#,
                    vec!["sleep".into()],
                ),
            ))
            .unwrap();
        wait_for_workflow(&state, |event| {
            matches!(event, FrontendEvent::WorkflowStarted(_))
        });
        callback.lock().unwrap().clone().unwrap()(
            approval,
            skarn_ai::ApprovalCard::Diff {
                path: "src/main.rs".into(),
                diff: "-old\n+new\n".into(),
            },
        );
        let events = state.events_after(0);
        let card = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowApprovalNeeded(card) => Some(card),
                _ => None,
            })
            .expect("approval reached protocol");
        assert_eq!(card.request_id, request);
        assert_eq!(card.path_or_command, "src/main.rs");
        assert_eq!(card.diff_or_input.as_deref(), Some("-old\n+new\n"));
        assert!(!card.can_approve_all_this_turn);
        let id = ApprovalId::new(approval.to_string()).unwrap();
        assert_eq!(
            state
                .workflow_decision(&request, &id, DecisionDto::ApproveAllThisTurn)
                .unwrap_err()
                .code,
            "workflow_blanket_approval_rejected"
        );
        assert!(pending.load(Ordering::SeqCst));
        let wrong = ApprovalId::new(Uuid::new_v4().to_string()).unwrap();
        assert_eq!(
            state
                .workflow_decision(&request, &wrong, DecisionDto::Approve)
                .unwrap_err()
                .code,
            "workflow_approval_not_found"
        );
        assert!(pending.load(Ordering::SeqCst));
        state
            .workflow_decision(&request, &id, DecisionDto::Deny)
            .unwrap();
        assert!(!pending.load(Ordering::SeqCst));
        assert_eq!(
            state
                .workflow_decision(&request, &id, DecisionDto::Approve)
                .unwrap_err()
                .code,
            "workflow_approval_not_found"
        );
        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
    }

    #[test]
    fn p8_workflow_completed_run_is_durable_and_resume_never_reexecutes_it() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-durable",
                    r#"agent("reviewer").ask("inspect"); report("done");"#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        let id = skarn_workflow::RunId::from(summary.run_id.as_str());
        assert!(skarn_workflow::journal::journal_path(dir.path(), &id).exists());
        let spec = skarn_workflow::load_workflow_spec(dir.path(), &id).unwrap();
        assert_eq!(spec.name, "review");
        let resumed = state.dispatch(envelope(
            &state,
            FrontendCommand::WorkflowResume {
                request_id: RequestId::new("wf-completed-resume").unwrap(),
                run_id: summary.run_id.clone(),
                allow_incomplete_asks: false,
                acknowledge_partial_effects: false,
            },
        ));
        assert_eq!(resumed.unwrap_err().code, "workflow_already_completed");
        assert_eq!(finished_count(&state.events_after(0)), 1);
        let recovered = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("a completed run is offered as history");
        assert_eq!(recovered.status, WorkflowStatus::Completed);
        assert!(
            !recovered.resumable,
            "a completed run is never offered for resume"
        );
        assert_eq!(recovered.reports.len(), 1);
        assert_eq!(recovered.reports[0].item, "done");
        assert_eq!(recovered.tokens, summary.tokens);
        assert_eq!(recovered.cost_usd, summary.cost_usd);
    }

    #[test]
    fn p9_workflow_budget_exhausted_resume_is_refused_before_worker() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let host = Arc::new(FakeWorkflowHost::with_cost_per_call(1.0));
        state.install_workflow_host_factory(fake_workflow_factory(Arc::clone(&host)));
        state
            .dispatch(envelope(
                &state,
                workflow_run_with_cap(
                    "wf-budget",
                    r#"phase("one"); agent("reviewer").ask("spend"); phase("two");"#,
                    vec![],
                    0.1,
                ),
            ))
            .expect("run accepted");
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        assert_eq!(finished_count(&events), 1);

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == "wf-budget" || run.name == "review")
            .expect("the budget run is listed as history");
        assert_eq!(saved.status, WorkflowStatus::Failed);
        assert!(!saved.resumable, "a cap trip is never offered for resume");
        let detail = saved.detail.as_deref().unwrap_or_default();
        assert!(
            detail.contains("budget") && detail.contains("0.10"),
            "the cap reason rides `detail`: {detail}"
        );

        let before = state.log.snapshot_sequence();
        let refused = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-budget-resume").unwrap(),
                    run_id: saved.run_id.clone(),
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect_err("a budget-exhausted run cannot resume");
        assert_eq!(refused.code, "workflow_budget_exhausted");
        assert!(!refused.retryable);
        assert!(
            refused.message.contains("cost cap")
                && refused.message.contains("new run")
                && refused.message.contains("budget"),
            "the refusal explains the cap and the only continuation: {}",
            refused.message
        );
        assert!(
            state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty(),
            "a refused budget resume starts no worker"
        );
        assert_eq!(
            state.log.snapshot_sequence(),
            before,
            "a refused budget resume emits no event"
        );
        assert_eq!(finished_count(&state.events_after(0)), 1);
    }

    #[test]
    fn p9_workflow_budget_raw_terminal_is_refused_and_listed_with_cap_reason() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let run_id = skarn_workflow::RunId::from("budget-raw");
        let run_dir = skarn_workflow::journal::run_dir(dir.path(), &run_id);
        std::fs::create_dir_all(&run_dir).unwrap();
        let spec = skarn_workflow::prepare("raw-budget", r#"phase("one");"#, 2.0)
            .unwrap()
            .spec();
        std::fs::write(
            run_dir.join("spec.json"),
            serde_json::to_vec(&spec).unwrap(),
        )
        .unwrap();
        std::fs::write(run_dir.join("run.lock"), b"").unwrap();
        // A raw terminal record with no parseable report payload still proves
        // the cap fired; the preflight must not wait for the typed plan.
        std::fs::write(
            skarn_workflow::journal::journal_path(dir.path(), &run_id),
            b"{\"seq\":1,\"kind\":\"engine_run_finished\",\"payload\":{\"status\":\"budget_exceeded\"}}\n",
        )
        .unwrap();

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == "budget-raw")
            .expect("the raw budget run is listed");
        assert_eq!(saved.status, WorkflowStatus::Failed);
        assert!(!saved.resumable);
        assert!(
            saved
                .detail
                .as_deref()
                .unwrap_or_default()
                .contains("cost cap"),
            "the listing carries the cap reason: {:?}",
            saved.detail
        );

        // The listing itself must not move the event log.
        let before = state.log.snapshot_sequence();
        let refused = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-budget-raw-resume").unwrap(),
                    run_id: saved.run_id.clone(),
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect_err("a raw budget terminal cannot resume");
        assert_eq!(refused.code, "workflow_budget_exhausted");
        assert!(!refused.retryable);
        assert!(refused.message.contains("2.00"), "{}", refused.message);
        assert_eq!(
            state.log.snapshot_sequence(),
            before,
            "the refusal happens before any event"
        );
        assert!(state
            .workflow_runs
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty());
    }

    #[test]
    fn p9_workflow_budget_preflight_only_flags_a_budget_terminal() {
        use skarn_workflow::journal::{JournalEntry, LoadedJournal, RunStatus};

        let journal_with = |status: &str| LoadedJournal {
            path: PathBuf::new(),
            entries: vec![JournalEntry {
                seq: 1,
                kind: "engine_run_finished".into(),
                payload: serde_json::json!({ "status": status }),
            }],
            corrupt: Vec::new(),
        };
        assert_eq!(
            workflow_terminal_status(&journal_with("completed")),
            Some(RunStatus::Completed)
        );
        assert_eq!(
            workflow_terminal_status(&journal_with("failed")),
            Some(RunStatus::Failed)
        );
        assert_eq!(
            workflow_terminal_status(&journal_with("stopped")),
            Some(RunStatus::Stopped)
        );
        assert_eq!(
            workflow_terminal_status(&journal_with("budget_exceeded")),
            Some(RunStatus::BudgetExceeded)
        );
        assert_eq!(
            workflow_terminal_status(&journal_with("BudgetExceeded")),
            Some(RunStatus::BudgetExceeded),
            "raw legacy spelling is still a cap trip"
        );
        assert_eq!(workflow_terminal_status(&journal_with("unknown")), None);
    }

    #[test]
    fn p9_workflow_budget_preflight_keeps_corrupt_and_missing_journals_typed() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run("wf-corrupt", r#"phase("scan"); report("kept");"#, vec![]),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        let id = skarn_workflow::RunId::from(summary.run_id.as_str());
        let path = skarn_workflow::journal::journal_path(dir.path(), &id);
        let text = std::fs::read_to_string(&path).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        *lines.last_mut().expect("a terminal record") = "{not json";
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();

        let before = state.log.snapshot_sequence();
        for (request_id, run_id) in [
            ("wf-corrupt-resume", summary.run_id.clone()),
            ("wf-missing-resume", "missing-run".to_owned()),
        ] {
            let refused = state
                .dispatch(envelope(
                    &state,
                    FrontendCommand::WorkflowResume {
                        request_id: RequestId::new(request_id).unwrap(),
                        run_id,
                        allow_incomplete_asks: false,
                        acknowledge_partial_effects: false,
                    },
                ))
                .expect_err("an unprovable journal cannot resume");
            assert_eq!(
                refused.code, "workflow_resume_rejected",
                "corruption is not misreported as a budget trip"
            );
            assert!(!refused.retryable);
        }
        assert_eq!(
            state.log.snapshot_sequence(),
            before,
            "refusals emit no event"
        );
        assert!(
            state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty(),
            "refusals start no worker"
        );
        // The damaged run stays listed but is not offered as resumable.
        let damaged = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("a damaged journal stays listed");
        assert!(!damaged.resumable);
    }

    #[test]
    fn p9_workflow_stopped_run_still_resumes_without_the_budget_refusal() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate(Arc::clone(&gate)),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-stopped-resume",
                    r#"world.run("sleep", []);"#,
                    vec!["sleep".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowStarted(_))
        });
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowStop {
                    request_id: RequestId::new("wf-stopped-resume").unwrap(),
                },
            ))
            .expect("stop accepted");
        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.name == "review")
            .expect("the stopped run is listed");
        assert_eq!(saved.status, WorkflowStatus::Stopped);
        assert!(saved.resumable, "a stopped run keeps its resume contract");

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-stopped-resume-again").unwrap(),
                    run_id: saved.run_id,
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect("a stopped run is not budget-exhausted");
        let events = wait_for_finished_runs(&state, 2);
        wait_for_no_active_runs(&state);
        assert!(events.iter().any(|event| matches!(&event.payload,
            FrontendEvent::WorkflowFinished(done)
                if done.request_id.as_str() == "wf-stopped-resume-again")));
    }

    #[test]
    fn p8_workflow_bootstrap_offers_only_safe_interrupted_runs() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let host = Arc::new(FakeWorkflowHost::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::clone(&host)));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-interrupted",
                    r#"phase("scan"); report("kept"); throw new Error("interrupted");"#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        assert_eq!(finished_count(&events), 1);
        let recovered: Vec<_> = state.bootstrap().workflows;
        let saved = recovered
            .iter()
            .find(|run| run.name == "review")
            .expect("an interrupted durable run is offered");
        assert!(saved.resumable);
        assert_eq!(saved.status, WorkflowStatus::Failed);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-interrupted-resume").unwrap(),
                    run_id: saved.run_id.clone(),
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect("the safe interrupted run can resume");
        let events = wait_for_finished_runs(&state, 2);
        wait_for_no_active_runs(&state);
        assert!(events.iter().any(|event| matches!(&event.payload,
            FrontendEvent::WorkflowFinished(done)
                if done.request_id.as_str() == "wf-interrupted-resume")));
    }

    #[test]
    fn p8_workflow_resume_refuses_until_incomplete_asks_are_confirmed() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_failing_ask(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-ask-failed",
                    r#"agent("reviewer").ask("inspect src/lib.rs");"#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        assert_eq!(finished_count(&events), 1);
        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.name == "review")
            .expect("the failed run is listed");
        assert!(saved.resumable);
        assert_eq!(
            saved.detail.as_deref(),
            Some("workflow ask failed"),
            "the terminal journal error rides `detail` into the run model"
        );

        let refused = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-ask-unconfirmed").unwrap(),
                    run_id: saved.run_id.clone(),
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect_err("an unconfirmed re-dispatch is refused");
        assert_eq!(refused.code, "workflow_incomplete_asks");
        assert!(!refused.retryable);
        assert!(
            refused.message.contains("1 unfinished ask step"),
            "the refusal names the count: {}",
            refused.message
        );
        assert!(
            refused.message.contains("reviewer") && refused.message.contains("inspect"),
            "the refusal names the step/agent: {}",
            refused.message
        );
        assert!(
            refused.message.contains("may already have applied effects"),
            "the refusal states the effect risk: {}",
            refused.message
        );
        // No worker, no event: the refusal is a preflight.
        assert!(
            state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty(),
            "a refused resume starts no worker"
        );
        let events = state.events_after(0);
        assert_eq!(finished_count(&events), 1);
        assert!(
            !events.iter().any(|event| matches!(&event.payload,
                FrontendEvent::WorkflowStarted(started)
                    if started.request_id.as_str() == "wf-ask-unconfirmed")),
            "a refused resume emits no started event"
        );

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-ask-confirmed").unwrap(),
                    run_id: saved.run_id,
                    allow_incomplete_asks: true,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect("the explicit confirmation resumes");
        let events = wait_for_finished_runs(&state, 2);
        wait_for_no_active_runs(&state);
        assert!(events.iter().any(|event| matches!(&event.payload,
            FrontendEvent::WorkflowFinished(done)
                if done.request_id.as_str() == "wf-ask-confirmed")));
    }

    #[test]
    fn p8_workflow_partial_effects_block_resume_until_acknowledged() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_failing_ask(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-effects",
                    r#"agent("reviewer").ask("inspect src/lib.rs");"#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        assert_eq!(finished_count(&events), 1);
        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.name == "review")
            .expect("the failed run is listed");
        let run_id = skarn_workflow::RunId::from(saved.run_id.as_str());
        // Durable evidence: a tool effect started for the unfinished ask and
        // the process died before its finish line.
        let ledger = skarn_workflow::ToolEffectLedger::open_for_run(dir.path(), &run_id).unwrap();
        ledger
            .begin_effect(
                Some(&skarn_workflow::ToolEffectStep {
                    step_id: "1".into(),
                    agent: Some("reviewer".into()),
                }),
                "call-1",
                "write_file",
                serde_json::json!({"path": "src/lib.rs", "content_bytes": 12}),
            )
            .unwrap();
        drop(ledger);

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == run_id.as_str())
            .expect("the partial-effect run is still listed");
        assert!(
            !saved.resumable,
            "partial effects make the run non-resumable"
        );
        assert!(saved.partial_effects);
        assert!(
            saved
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("Earlier tool effects")),
            "the detail names the risk: {:?}",
            saved.detail
        );

        let refused = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-effects-unacked").unwrap(),
                    run_id: saved.run_id.clone(),
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect_err("ordinary Resume refuses partial effects");
        assert_eq!(refused.code, "workflow_partial_effects");
        assert!(!refused.retryable);
        assert!(
            refused.message.contains("may already have applied effects")
                && refused.message.contains("does not undo"),
            "the refusal states the effect risk: {}",
            refused.message
        );
        assert!(
            state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty(),
            "a refused resume starts no worker"
        );
        assert_eq!(finished_count(&state.events_after(0)), 1);

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-effects-acked").unwrap(),
                    run_id: saved.run_id,
                    // The separate action: ack alone covers the ask
                    // re-dispatch, because it names the same effects.
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: true,
                },
            ))
            .expect("the explicit partial-effect acknowledgement resumes");
        let events = wait_for_finished_runs(&state, 2);
        wait_for_no_active_runs(&state);
        assert!(
            events
                .iter()
                .filter(|event| matches!(&event.payload,
                FrontendEvent::WorkflowFinished(done)
                    if done.request_id.as_str() == "wf-effects-acked"))
                .count()
                == 1,
            "the acknowledgement starts exactly once"
        );

        // Corrupt evidence is a typed refusal even for a further explicit
        // acknowledgement: it can never be read as an empty ledger.
        let path = skarn_workflow::tool_effects_path(dir.path(), &run_id);
        let mut bytes = std::fs::read(&path).expect("ledger");
        bytes.extend_from_slice(b"not json\n");
        std::fs::write(&path, bytes).expect("corrupt ledger");
        let refused = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-effects-corrupt").unwrap(),
                    run_id: run_id.to_string(),
                    allow_incomplete_asks: true,
                    acknowledge_partial_effects: true,
                },
            ))
            .expect_err("corrupt ledger is never empty evidence");
        assert_eq!(refused.code, "workflow_effect_ledger_corrupt");
        assert!(!refused.retryable);
    }

    #[test]
    fn p8_workflow_completed_run_history_reconstructs_from_the_journal() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-history",
                    r###"phase("scan");
                           agent("reviewer").ask("inspect src/lib.rs");
                           artifact.markdown("summary", "## Findings", { title: "Review summary" });
                           report("kept", "summary");"###,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        assert_eq!(summary.status, WorkflowStatus::Completed);

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("a completed run appears as history");
        assert_eq!(saved.status, WorkflowStatus::Completed);
        assert!(!saved.resumable, "completed history is not resumable");
        assert!(saved.detail.is_none());
        assert_eq!(saved.phases, vec!["scan".to_string()]);
        assert_eq!(saved.steps.len(), 4, "phase/ask/artifact/report steps");
        assert_eq!(saved.steps[0].label, "scan");
        assert_eq!(saved.steps[1].agent.as_deref(), Some("reviewer"));
        assert_eq!(saved.reports.len(), 1);
        assert_eq!(saved.reports[0].id, "report-1");
        assert_eq!(saved.reports[0].item, "kept");
        assert_eq!(saved.reports[0].artifact_id.as_deref(), Some("summary"));
        assert_eq!(saved.artifacts.len(), 1);
        assert_eq!(saved.artifacts[0].id, "summary");
        assert_eq!(saved.artifacts[0].kind, "markdown");
        assert_eq!(saved.artifacts[0].title, "Review summary");
        assert_eq!(saved.artifacts[0].body, "## Findings");
        assert_eq!(saved.tokens, summary.tokens);
        assert_eq!(saved.cost_usd, summary.cost_usd);
    }

    #[test]
    fn p8_workflow_damaged_history_is_not_fabricated() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-damaged-history",
                    r#"phase("scan"); report("kept");"#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        let id = skarn_workflow::RunId::from(summary.run_id.as_str());
        let path = skarn_workflow::journal::journal_path(dir.path(), &id);
        let text = std::fs::read_to_string(&path).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        *lines.last_mut().expect("a terminal record") = "{not json";
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("a damaged journal stays listed");
        assert!(!saved.resumable);
        assert!(
            saved
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("damaged")),
            "the damage is explained: {:?}",
            saved.detail
        );
        // Only the corrupt terminal record is omitted: the explicit step,
        // phase and report records still reconstruct what actually happened.
        assert_eq!(saved.phases, vec!["scan".to_string()]);
        assert_eq!(saved.steps.len(), 2, "phase step and report step");
        assert_eq!(saved.steps[1].phase, "scan");
        assert_eq!(saved.steps[1].status, WorkflowStatus::Completed);
        assert_eq!(saved.reports.len(), 1, "the report that happened is kept");
        assert_eq!(saved.reports[0].id, "report-1");
        assert_eq!(saved.reports[0].item, "kept");
        assert_eq!(saved.reports[0].phase.as_deref(), Some("scan"));
        assert!(saved.artifacts.is_empty(), "no artifact is invented");
        assert_eq!(saved.tokens, 0, "the fake host pre-charges before the run");
        assert_eq!(saved.cost_usd, 0.0);
    }

    #[test]
    fn p8_workflow_multi_phase_history_keeps_reports_phases_and_artifact_content() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-multi-phase-history",
                    r#"
                            report("pre");
                            phase("scan");
                            files.read("a");
                            report("scan item", "summary");
                            artifact.markdown("summary", "Body without title");
                            phase("fix");
                            files.read("b");
                            report({ stage: "fix" });
                            phase("verify");
                            report("final");
                        "#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        assert_eq!(summary.status, WorkflowStatus::Completed);

        // A fresh bootstrap is the reload path: everything comes from the journal.
        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("the completed run reloads as history");
        assert_eq!(saved.status, WorkflowStatus::Completed);
        assert!(saved.detail.is_none(), "{:?}", saved.detail);
        assert_eq!(
            saved.phases,
            vec!["scan".to_string(), "fix".to_string(), "verify".to_string()]
        );
        assert_eq!(saved.steps.len(), 10);
        assert_eq!(saved.steps[0].phase, "", "the first report has no phase");
        assert_eq!(
            saved.steps[1].phase, "scan",
            "a phase step lands in its phase"
        );
        assert_eq!(saved.steps[3].phase, "scan");
        assert_eq!(saved.steps[4].phase, "scan", "artifact phase");
        assert_eq!(saved.steps[6].phase, "fix");
        assert_eq!(saved.steps[9].phase, "verify");
        assert_eq!(saved.reports.len(), 4);
        assert_eq!(
            saved
                .reports
                .iter()
                .map(|report| (report.id.as_str(), report.phase.as_deref()))
                .collect::<Vec<_>>(),
            vec![
                ("report-1", None),
                ("report-2", Some("scan")),
                ("report-3", Some("fix")),
                ("report-4", Some("verify")),
            ]
        );
        assert_eq!(saved.reports[1].item, "scan item");
        assert_eq!(saved.reports[1].artifact_id.as_deref(), Some("summary"));
        assert_eq!(saved.reports[2].item, r#"{"stage":"fix"}"#);
        assert_eq!(saved.artifacts.len(), 1);
        assert_eq!(saved.artifacts[0].id, "summary");
        assert_eq!(
            saved.artifacts[0].title, "",
            "an empty title is not invented"
        );
        assert_eq!(saved.artifacts[0].kind, "markdown");
        assert_eq!(saved.artifacts[0].body, "Body without title");
        assert_eq!(saved.artifacts[0].phase.as_deref(), Some("scan"));
        assert_eq!(saved.tokens, summary.tokens);
        assert_eq!(saved.cost_usd, summary.cost_usd);
        assert!(
            saved.phase_usage.is_empty(),
            "a run that billed no step must not invent per-phase spend: {:?}",
            saved.phase_usage
        );
    }

    #[test]
    fn p8_workflow_phase_usage_sums_reported_spend_and_zeroes_quiet_phases() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_cost_per_call(0.5),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-phase-usage",
                    r#"
                            phase("scan");
                            agent("reviewer").ask("inspect");
                            phase("apply");
                            agent("reviewer").ask("patch");
                            phase("verify");
                            report("done");
                        "#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        assert_eq!(summary.status, WorkflowStatus::Completed);
        let emitted_usage: Vec<(&str, u64, f64)> = summary
            .phase_usage
            .iter()
            .map(|usage| (usage.phase.as_str(), usage.tokens, usage.cost_usd))
            .collect();
        assert_eq!(
            emitted_usage,
            vec![("scan", 0, 0.5), ("apply", 0, 0.5), ("verify", 0, 0.0)],
            "the terminal event carries the journaled per-phase receipt, not an estimate"
        );

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("the completed run reloads as history");
        let phase_usage: Vec<(&str, u64, f64)> = saved
            .phase_usage
            .iter()
            .map(|usage| (usage.phase.as_str(), usage.tokens, usage.cost_usd))
            .collect();
        assert_eq!(
            phase_usage,
            vec![("scan", 0, 0.5), ("apply", 0, 0.5), ("verify", 0, 0.0)],
            "each ask's delta lands in its phase; the quiet phase is an explicit 0"
        );
        let phase_total: f64 = saved.phase_usage.iter().map(|usage| usage.cost_usd).sum();
        assert!(
            (phase_total - saved.cost_usd).abs() < 1e-9,
            "phase totals must equal the run total, never a second estimate: {phase_total} vs {}",
            saved.cost_usd
        );
        assert!((saved.cost_usd - summary.cost_usd).abs() < 1e-9);
    }

    #[test]
    fn p8_workflow_old_journal_without_phase_usage_falls_back_to_step_deltas() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_cost_per_call(0.5),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-phase-usage-fallback",
                    r#"
                            phase("scan");
                            agent("reviewer").ask("inspect");
                            phase("apply");
                            agent("reviewer").ask("patch");
                        "#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        let id = skarn_workflow::RunId::from(summary.run_id.as_str());
        let path = skarn_workflow::journal::journal_path(dir.path(), &id);
        // Keep only the explicit deltas whose step passes `keep`, then renumber
        // the sequence so the file is what the older writer would have emitted.
        fn rewrite(path: &std::path::Path, keep: impl Fn(u64) -> bool) {
            let text = std::fs::read_to_string(path).unwrap();
            let mut kept = Vec::new();
            for line in text.lines() {
                let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
                if value["kind"] == "engine_phase_usage" {
                    if let Some(step_id) = value["payload"]["step_id"].as_u64() {
                        if !keep(step_id) {
                            continue;
                        }
                    }
                }
                value["seq"] = serde_json::json!(kept.len() as u64 + 1);
                kept.push(value.to_string());
            }
            std::fs::write(path, format!("{}\n", kept.join("\n"))).unwrap();
        }

        fn phase_costs(saved: &skarn_protocol::WorkflowPersistedRunDto) -> Vec<(String, f64)> {
            saved
                .phase_usage
                .iter()
                .map(|usage| (usage.phase.clone(), usage.cost_usd))
                .collect()
        }

        // Mixed journal: the first ask keeps its explicit delta, the second
        // ask's is gone. The kept step must not also be counted from its step
        // record, and the missing one must still be attributed.
        rewrite(&path, |step_id| step_id == 2);
        let mixed = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("a mixed journal still loads");
        assert_eq!(
            phase_costs(&mixed),
            vec![("scan".to_owned(), 0.5), ("apply".to_owned(), 0.5)],
            "explicit and fallback deltas never overlap"
        );

        // A journal with no explicit phase usage at all falls back entirely to
        // the step records' own deltas.
        rewrite(&path, |_| false);
        assert!(!std::fs::read_to_string(&path)
            .unwrap()
            .contains("engine_phase_usage"));
        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("an old journal still loads");
        assert_eq!(
            phase_costs(&saved),
            vec![("scan".to_owned(), 0.5), ("apply".to_owned(), 0.5)],
            "the fallback groups the step records' own deltas by phase"
        );
        let phase_total: f64 = saved.phase_usage.iter().map(|usage| usage.cost_usd).sum();
        assert!((phase_total - saved.cost_usd).abs() < 1e-9);
    }

    #[test]
    fn p8_workflow_failed_report_step_never_appears_as_reported() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_report_failure(2),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-failed-report",
                    r#"phase("scan"); report("kept"); report("lost");"#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        assert_eq!(summary.status, WorkflowStatus::Failed);

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("the failed run reloads as history");
        assert_eq!(saved.reports.len(), 1, "the failed report is not claimed");
        assert_eq!(saved.reports[0].id, "report-1");
        assert_eq!(saved.reports[0].item, "kept");
        let failed = saved
            .steps
            .iter()
            .find(|step| step.status == WorkflowStatus::Failed)
            .expect("the failed report step is in history");
        assert_eq!(failed.detail.as_deref(), Some("workflow report failed"));
        assert_eq!(failed.phase, "scan");
    }

    #[test]
    fn p8_workflow_old_format_journal_still_loads_with_unknown_phase() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));
        state
            .dispatch(
                envelope(
                    &state,
                    workflow_run(
                        "wf-old-format",
                        r#"phase("scan"); artifact.markdown("summary", "Body", { title: "T" }); report("kept", "summary");"#,
                        vec![],
                    ),
                ),
            )
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        let id = skarn_workflow::RunId::from(summary.run_id.as_str());
        let path = skarn_workflow::journal::journal_path(dir.path(), &id);
        let text = std::fs::read_to_string(&path).unwrap();
        // Strip the additive history records and every phase field, leaving the
        // pre-history vocabulary (step records + terminal report).
        let mut kept = Vec::new();
        for line in text.lines() {
            let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
            if matches!(
                value["kind"].as_str(),
                Some("engine_report_item" | "engine_artifact" | "engine_phase_usage")
            ) {
                continue;
            }
            if matches!(
                value["kind"].as_str(),
                Some(
                    "engine_step_started"
                        | "engine_step_finished"
                        | "engine_report_item"
                        | "engine_artifact"
                )
            ) {
                if let Some(payload) = value.get_mut("payload").and_then(|p| p.as_object_mut()) {
                    payload.remove("phase");
                }
            }
            value["seq"] = serde_json::json!(kept.len() as u64 + 1);
            kept.push(value.to_string());
        }
        std::fs::write(&path, format!("{}\n", kept.join("\n"))).unwrap();

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("an old-format journal still loads");
        assert_eq!(saved.status, WorkflowStatus::Completed);
        assert_eq!(saved.phases, vec!["scan".to_string()]);
        assert!(
            saved.steps.iter().all(|step| step.phase.is_empty()),
            "the old format has no per-step phase"
        );
        assert_eq!(saved.reports.len(), 1, "reports come from step inputs");
        assert_eq!(saved.reports[0].id, "report-1");
        assert_eq!(saved.reports[0].item, "kept");
        assert_eq!(saved.reports[0].artifact_id.as_deref(), Some("summary"));
        assert_eq!(saved.artifacts.len(), 1, "artifacts come from the terminal");
        assert_eq!(saved.artifacts[0].title, "T");
        assert_eq!(saved.artifacts[0].body, "Body");
        assert!(
            saved.phase_usage.is_empty(),
            "no phase fields means no phase-attributed usage: {:?}",
            saved.phase_usage
        );
        assert!(saved.detail.is_none(), "{:?}", saved.detail);
    }

    #[test]
    fn p8_workflow_persistence_failure_is_visible_and_executes_nothing() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        std::fs::write(dir.path().join(".skarn"), "not a directory").unwrap();
        let host = Arc::new(FakeWorkflowHost::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::clone(&host)));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-no-journal",
                    r#"world.run("anything", []);"#,
                    vec!["anything".into()],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        let started = events
            .iter()
            .position(|event| matches!(&event.payload, FrontendEvent::WorkflowStarted(_)))
            .unwrap();
        let finished = events.iter().position(|event| matches!(
            &event.payload, FrontendEvent::WorkflowFinished(done) if done.status == WorkflowStatus::Failed)).unwrap();
        assert!(started < finished);
        assert_eq!(finished_count(&events), 1);
        assert_eq!(host.world_calls.load(Ordering::SeqCst), 0);
        wait_for_no_active_runs(&state);
    }

    // ------------------------------------------------------------------
    // Phase 8 gap 3 Ã¢â‚¬â€ the post-run disk refresh.
    //
    // A workflow edits files behind the editor's back; the terminal event must
    // reload clean tabs (one version bump each), never overwrite a dirty tab,
    // keep a deleted tab alive, and never touch a workspace the run did not
    // start in.
    // ------------------------------------------------------------------

    #[test]
    fn p8_workflow_completion_refreshes_clean_buffers_and_emits_snapshot() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        let edited = "fn main() { println!(\"workflow wrote this\"); }\n";
        let baseline = state.log.snapshot_sequence();
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_writes(vec![(
                dir.path().join("hello.rs"),
                Some(edited.as_bytes().to_vec()),
            )]),
        )));

        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-refresh",
                    r#"world.run("edit", []);"#,
                    vec!["edit".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let events = state.events_after(baseline);
        let snapshots = snapshots_for(&events, &opened.buffer_id);
        assert_eq!(
            snapshots.len(),
            1,
            "exactly one reload snapshot: {events:#?}"
        );
        let snapshot = &snapshots[0];
        assert_eq!(snapshot.text, edited);
        assert_eq!(snapshot.version, opened.version + 1, "one version bump");
        assert!(!snapshot.dirty);
        assert_eq!(snapshot.language, opened.language, "language is preserved");
        assert_eq!(snapshot.path, opened.path);

        // The snapshot follows the terminal event so the panel sees the run
        // finish before the buffer changes.
        let finished_at = events
            .iter()
            .position(|event| matches!(event.payload, FrontendEvent::WorkflowFinished(_)))
            .expect("finished recorded");
        let refresh_at = events
            .iter()
            .position(|event| {
                matches!(&event.payload,
                    FrontendEvent::BufferSnapshot(dto) if dto.buffer_id == opened.buffer_id)
            })
            .expect("refresh recorded");
        assert!(finished_at < refresh_at, "{events:#?}");

        let stored = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.buffer_id == opened.buffer_id)
            .expect("tab still open");
        assert_eq!(stored.text, edited);
        assert_eq!(stored.version, 2);
        assert!(!stored.dirty);
    }

    #[test]
    fn p8_workflow_dirty_conflict_keeps_local_text_and_offers_a_choice() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: opened.buffer_id.clone(),
                    version: opened.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 12,
                        },
                        replacement: "fn local() {}".into(),
                    }],
                },
            ))
            .expect("local edit");
        let baseline = state.log.snapshot_sequence();
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_writes(vec![(
                dir.path().join("hello.rs"),
                Some(b"fn main() { println!(\"workflow\"); }\n".to_vec()),
            )]),
        )));

        state
            .dispatch(envelope(
                &state,
                workflow_run("wf-dirty", r#"world.run("edit", []);"#, vec!["edit".into()]),
            ))
            .expect("run accepted");
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let events = state.events_after(baseline);
        assert!(
            snapshots_for(&events, &opened.buffer_id).is_empty(),
            "a dirty buffer is never auto-reloaded: {events:#?}"
        );
        let conflicts: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.payload {
                FrontendEvent::BufferConflict(conflict) => Some(conflict),
                _ => None,
            })
            .collect();
        assert_eq!(conflicts.len(), 1, "one conflict banner: {events:#?}");
        assert_eq!(conflicts[0].buffer_id, opened.buffer_id);
        assert_eq!(conflicts[0].path.as_str(), "hello.rs");
        assert!(
            !events
                .iter()
                .any(|event| matches!(&event.payload, FrontendEvent::BufferConflictCleared(_))),
            "the conflict stays until the user chooses: {events:#?}"
        );
        assert!(
            !toast_messages(&events)
                .iter()
                .any(|message| message.contains("unsaved")),
            "the conflict is a banner, not a silent toast: {events:#?}"
        );

        let stored = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.buffer_id == opened.buffer_id)
            .expect("tab still open");
        assert_eq!(stored.text, "fn local() {}\n", "local text survives");
        assert_eq!(stored.version, 2, "the local edit's version is kept");
        assert!(stored.dirty);
    }

    #[test]
    fn p8_workflow_reload_from_disk_resolves_the_conflict_and_syncs_lsp() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.trust.set_trusted(true);
        let opened = open_state_buffer(&state, "hello.rs");
        let absolute = dir.path().join("hello.rs");
        {
            let guard = state
                .lsp
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let bridge = guard.as_ref().expect("OpenFile starts the bridge");
            bridge.seed_error_diagnostic_for_test(&absolute, "stale diagnostic");
        }
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: opened.buffer_id.clone(),
                    version: opened.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 12,
                        },
                        replacement: "fn local() {}".into(),
                    }],
                },
            ))
            .expect("local edit");
        let edited = "fn main() { /* workflow text */ }\n";
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate_and_writes(
                Arc::clone(&gate),
                vec![(absolute.clone(), Some(edited.as_bytes().to_vec()))],
            ),
        )));

        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-reload",
                    r#"world.run("edit", []);"#,
                    vec!["edit".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_disk_text(&absolute, edited);
        let baseline = state.log.snapshot_sequence();
        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let before_choice = state.events_after(baseline);
        assert!(
            before_choice.iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::BufferConflict(conflict)
                    if conflict.buffer_id == opened.buffer_id
            )),
            "the conflict is raised before the choice: {before_choice:#?}"
        );
        assert!(
            snapshots_for(&before_choice, &opened.buffer_id).is_empty(),
            "the refresh alone never overwrites: {before_choice:#?}"
        );

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ReloadBufferFromDisk {
                    buffer_id: opened.buffer_id.clone(),
                },
            ))
            .expect("reload from disk");

        let events = state.events_after(baseline);
        let snapshots = snapshots_for(&events, &opened.buffer_id);
        assert_eq!(snapshots.len(), 1, "one reload snapshot: {events:#?}");
        assert_eq!(snapshots[0].text, edited);
        assert_eq!(
            snapshots[0].version,
            opened.version + 2,
            "local edit + reload"
        );
        assert!(!snapshots[0].dirty);
        assert!(
            events.iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::BufferConflictCleared(cleared)
                    if cleared.buffer_id == opened.buffer_id
            )),
            "the marker is cleared: {events:#?}"
        );

        let stored = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.buffer_id == opened.buffer_id)
            .expect("tab still open");
        assert_eq!(stored.text, edited);
        assert_eq!(stored.version, opened.version + 2);
        assert!(!stored.dirty);

        {
            let guard = state
                .lsp
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let bridge = guard.as_ref().expect("bridge");
            assert_eq!(
                bridge.text_for_test(&absolute).as_deref(),
                Some(edited),
                "the language server got the reloaded full text"
            );
        }
        assert!(
            events.iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::DiagnosticsChanged(diagnostics)
                    if diagnostics.iter().all(|diagnostic| diagnostic.path.as_str() != "hello.rs")
            )),
            "the reload retracted the stale diagnostics: {events:#?}"
        );
    }

    #[test]
    fn p8_workflow_keep_my_edits_clears_the_conflict_without_touching_text() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: opened.buffer_id.clone(),
                    version: opened.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 12,
                        },
                        replacement: "fn local() {}".into(),
                    }],
                },
            ))
            .expect("local edit");
        let edited = "fn main() { /* workflow text */ }\n";
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_writes(vec![(
                dir.path().join("hello.rs"),
                Some(edited.as_bytes().to_vec()),
            )]),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run("wf-keep", r#"world.run("edit", []);"#, vec!["edit".into()]),
            ))
            .expect("run accepted");
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let baseline = state.log.snapshot_sequence();

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::KeepBufferEdits {
                    buffer_id: opened.buffer_id.clone(),
                },
            ))
            .expect("keep my edits");

        let events = state.events_after(baseline);
        assert!(
            snapshots_for(&events, &opened.buffer_id).is_empty(),
            "keep never replaces the local text: {events:#?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::BufferConflictCleared(cleared)
                    if cleared.buffer_id == opened.buffer_id
            )),
            "the marker is cleared: {events:#?}"
        );
        let stored = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.buffer_id == opened.buffer_id)
            .expect("tab still open");
        assert_eq!(stored.text, "fn local() {}\n");
        assert_eq!(stored.version, opened.version + 1);
        assert!(stored.dirty);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.rs")).unwrap(),
            edited,
            "keep never writes over the workflow's disk text"
        );
    }

    #[test]
    fn p8_workflow_deleted_file_leaves_the_tab_intact() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        let baseline = state.log.snapshot_sequence();
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_writes(vec![(dir.path().join("hello.rs"), None)]),
        )));

        state
            .dispatch(envelope(
                &state,
                workflow_run("wf-delete", r#"world.run("rm", []);"#, vec!["rm".into()]),
            ))
            .expect("run accepted");
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let events = state.events_after(baseline);
        assert!(
            snapshots_for(&events, &opened.buffer_id).is_empty(),
            "no reload for a deleted file: {events:#?}"
        );
        let toasts = toast_messages(&events);
        assert_eq!(toasts.len(), 1, "{events:#?}");
        assert!(toasts[0].contains("hello.rs"), "{}", toasts[0]);
        assert!(toasts[0].contains("no longer exists"), "{}", toasts[0]);

        let stored = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.buffer_id == opened.buffer_id)
            .expect("the deleted file's tab stays open");
        assert_eq!(stored.text, "fn main() {}\n", "last known text is kept");
        assert_eq!(stored.version, 1);
    }

    #[test]
    fn p8_workflow_workspace_switch_does_not_touch_the_new_workspaces_buffers() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir_a = open_workspace(&state);
        open_state_buffer(&state, "hello.rs");
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate_and_writes(
                Arc::clone(&gate),
                vec![(
                    dir_a.path().join("hello.rs"),
                    Some(b"fn main() { /* run A */ }\n".to_vec()),
                )],
            ),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-switch",
                    r#"world.run("edit", []);"#,
                    vec!["edit".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowStarted(_))
        });
        wait_for_disk_text(
            &dir_a.path().join("hello.rs"),
            "fn main() { /* run A */ }\n",
        );

        // Switch to a second workspace and open its own hello.rs.
        let dir_b = open_workspace(&state);
        let opened_b = open_state_buffer(&state, "hello.rs");
        std::fs::write(
            dir_b.path().join("hello.rs"),
            "fn main() { /* run B must stay */ }\n",
        )
        .expect("external write in workspace B");
        let baseline = state.log.snapshot_sequence();

        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let after_switch = state.events_after(baseline);
        assert!(
            snapshots_for(&after_switch, &opened_b.buffer_id).is_empty(),
            "the run must not refresh the new workspace: {after_switch:#?}"
        );
        assert!(
            !after_switch
                .iter()
                .any(|event| matches!(&event.payload, FrontendEvent::BufferSnapshot(_))),
            "no snapshot at all belongs to the switched workspace: {after_switch:#?}"
        );
        assert!(
            !after_switch.iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::BufferConflict(_) | FrontendEvent::BufferConflictCleared(_)
            )),
            "the run must not raise a conflict in the new workspace: {after_switch:#?}"
        );
        let stored = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.buffer_id == opened_b.buffer_id)
            .expect("workspace B's tab");
        assert_eq!(stored.text, "fn main() {}\n");
        assert_eq!(stored.version, 1);
    }

    #[test]
    fn p8_workflow_failure_refreshes_clean_buffers() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        let edited = "fn main() { /* written before the failure */ }\n";
        let baseline = state.log.snapshot_sequence();
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_writes(vec![(
                dir.path().join("hello.rs"),
                Some(edited.as_bytes().to_vec()),
            )]),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-failed-refresh",
                    r#"world.run("edit", []); throw new Error("boom");"#,
                    vec!["edit".into()],
                ),
            ))
            .expect("run accepted");
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        assert!(events.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::WorkflowFinished(done) if done.status == WorkflowStatus::Failed
        )));
        let snapshots = snapshots_for(&state.events_after(baseline), &opened.buffer_id);
        assert_eq!(snapshots.len(), 1, "{events:#?}");
        assert_eq!(snapshots[0].text, edited);
        assert_eq!(snapshots[0].version, 2);
    }

    #[test]
    fn p8_workflow_stop_refreshes_clean_buffers() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        let edited = "fn main() { /* written before the stop */ }\n";
        let baseline = state.log.snapshot_sequence();
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate_and_writes(
                Arc::clone(&gate),
                vec![(
                    dir.path().join("hello.rs"),
                    Some(edited.as_bytes().to_vec()),
                )],
            ),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-stopped-refresh",
                    r#"world.run("sleep", []);"#,
                    vec!["sleep".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_disk_text(&dir.path().join("hello.rs"), edited);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowStop {
                    request_id: RequestId::new("wf-stopped-refresh").expect("valid id"),
                },
            ))
            .expect("stop accepted");
        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let snapshots = snapshots_for(&state.events_after(baseline), &opened.buffer_id);
        assert_eq!(snapshots.len(), 1, "a stopped run still refreshes");
        assert_eq!(snapshots[0].text, edited);
        assert_eq!(snapshots[0].version, 2);
    }

    #[test]
    fn p8_workflow_failure_raises_the_dirty_conflict_too() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        apply_local_edit(&state, &opened, "fn local() {}");
        let baseline = state.log.snapshot_sequence();
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_writes(vec![(
                dir.path().join("hello.rs"),
                Some(b"fn main() { /* before failure */ }\n".to_vec()),
            )]),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-failed-conflict",
                    r#"world.run("edit", []); throw new Error("boom");"#,
                    vec!["edit".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let events = state.events_after(baseline);
        assert!(events.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::BufferConflict(conflict) if conflict.buffer_id == opened.buffer_id
        )));
        assert!(snapshots_for(&events, &opened.buffer_id).is_empty());
        assert_eq!(
            state
                .bootstrap()
                .buffers
                .into_iter()
                .find(|buffer| buffer.buffer_id == opened.buffer_id)
                .unwrap()
                .text,
            "fn local() {}\n"
        );
    }

    #[test]
    fn p8_workflow_stop_raises_the_dirty_conflict_too() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        let edited = "fn main() { /* before stop */ }\n";
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate_and_writes(
                Arc::clone(&gate),
                vec![(
                    dir.path().join("hello.rs"),
                    Some(edited.as_bytes().to_vec()),
                )],
            ),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-stopped-conflict",
                    r#"world.run("sleep", []);"#,
                    vec!["sleep".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_disk_text(&dir.path().join("hello.rs"), edited);
        apply_local_edit(&state, &opened, "fn local() {}");
        let baseline = state.log.snapshot_sequence();
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowStop {
                    request_id: RequestId::new("wf-stopped-conflict").expect("valid id"),
                },
            ))
            .expect("stop accepted");
        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let events = state.events_after(baseline);
        assert!(events.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::BufferConflict(conflict) if conflict.buffer_id == opened.buffer_id
        )));
        assert!(snapshots_for(&events, &opened.buffer_id).is_empty());
        assert_eq!(
            state
                .bootstrap()
                .buffers
                .into_iter()
                .find(|buffer| buffer.buffer_id == opened.buffer_id)
                .unwrap()
                .text,
            "fn local() {}\n"
        );
    }

    // ------------------------------------------------------------------
    // Performance harness (scripts/perf.ps1).
    //
    // These tests are `#[ignore]`d so the normal suite stays fast. Run them in
    // release mode with `--ignored --nocapture`; each prints one `PERF_JSON`
    // line the PowerShell harness records. Timings are informational (a busy
    // machine must not fail the suite); the assertions cover correctness only.
    // ------------------------------------------------------------------

    fn perf_percentile(sorted: &[u128], fraction: f64) -> u128 {
        if sorted.is_empty() {
            return 0;
        }
        let rank = ((sorted.len() - 1) as f64 * fraction).round() as usize;
        sorted[rank]
    }

    fn perf_micros(samples: &mut [u128]) -> serde_json::Value {
        samples.sort_unstable();
        serde_json::json!({
            "n": samples.len(),
            "p50_us": perf_percentile(samples, 0.50),
            "p95_us": perf_percentile(samples, 0.95),
            "max_us": samples.last().copied().unwrap_or(0),
            "mean_us": if samples.is_empty() { 0 } else { samples.iter().sum::<u128>() / samples.len() as u128 },
        })
    }

    /// Event throughput under concurrent producers, and the ordering invariant
    /// the frontend gate relies on: one global sequence, strictly increasing in
    /// the replay ring, no duplicates, no gaps.
    #[test]
    #[ignore = "performance harness: run scripts/perf.ps1"]
    fn perf_event_log_concurrent_soak() {
        const PRODUCERS: usize = 8;
        const PER_PRODUCER: usize = 12_500;
        let total = u64::try_from(PRODUCERS * PER_PRODUCER).expect("fits");
        let core = CoreInstanceId::new(Uuid::new_v4().to_string()).expect("valid id");
        let log = Arc::new(EventLog::new(core));

        let started = Instant::now();
        let mut handles = Vec::with_capacity(PRODUCERS);
        for producer in 0..PRODUCERS {
            let log = Arc::clone(&log);
            handles.push(std::thread::spawn(move || {
                let mut sequences = Vec::with_capacity(PER_PRODUCER);
                for index in 0..PER_PRODUCER {
                    let event = log.push(
                        FrontendEvent::Toast(ToastDto {
                            severity: ToastSeverity::Info,
                            message: format!("producer {producer} event {index}"),
                        }),
                        None,
                        None,
                    );
                    sequences.push(event.sequence);
                }
                sequences
            }));
        }
        let mut sequences = Vec::with_capacity(PRODUCERS * PER_PRODUCER);
        for handle in handles {
            sequences.extend(handle.join().expect("producer thread"));
        }
        let elapsed = started.elapsed();

        sequences.sort_unstable();
        assert_eq!(sequences.len(), PRODUCERS * PER_PRODUCER);
        assert!(
            sequences
                .iter()
                .enumerate()
                .all(|(index, sequence)| *sequence == index as u64 + 1),
            "every sequence is assigned exactly once and stays contiguous"
        );

        let retained = log.events_after(0);
        assert_eq!(retained.len(), EVENT_RETENTION_CAP, "retention cap holds");
        assert!(
            retained
                .windows(2)
                .all(|pair| pair[0].sequence < pair[1].sequence),
            "replay ring stays strictly sequence-ordered under contention"
        );
        assert_eq!(
            retained.last().map(|event| event.sequence),
            Some(total),
            "the newest event survives the cap"
        );

        let mut replay_samples = Vec::with_capacity(50);
        for _ in 0..50 {
            let timer = Instant::now();
            let replay = log.events_after(0);
            replay_samples.push(timer.elapsed().as_micros());
            std::hint::black_box(replay);
        }

        println!(
            "PERF_JSON {}",
            serde_json::json!({
                "metric": "event_log_concurrent_soak",
                "producers": PRODUCERS,
                "events_per_producer": PER_PRODUCER,
                "total_events": total,
                "elapsed_ms": elapsed.as_millis(),
                "events_per_second": (total as f64 / elapsed.as_secs_f64()).round() as u64,
                "retained": retained.len(),
                "replay_1024": perf_micros(&mut replay_samples),
            })
        );
    }

    /// The per-keystroke backend path: `ApplyEditorChange` on the typed command
    /// surface (apply, record event, answer the small ack) and the JSON body
    /// Tauri serializes back, with the legacy `BootstrapState` reply as the
    /// control. Also times a bare `bootstrap()` for comparison.
    #[test]
    #[ignore = "performance harness: run scripts/perf.ps1"]
    fn perf_apply_editor_change_round_trip() {
        const EXTRA_FILES: usize = 200;
        const LINES: usize = 5_000;
        const FULL_EDITS: usize = 100;
        const ACK_EDITS: usize = 100;
        const EDITS: usize = FULL_EDITS + ACK_EDITS;
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("src")).expect("src dir");
        for index in 0..EXTRA_FILES {
            std::fs::write(
                dir.path().join("src").join(format!("file_{index}.rs")),
                format!("pub fn value_{index}() -> usize {{ {index} }}\n"),
            )
            .expect("seed file");
        }
        let big: String = (0..LINES)
            .map(|line| format!("fn line_{line}() {{ let value = {line}; }}\n"))
            .collect();
        std::fs::write(dir.path().join("big.rs"), &big).expect("seed big file");

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: dir.path().to_string_lossy().to_string(),
                },
            ))
            .expect("open folder");
        let opened = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("big.rs").expect("path"),
                },
            ))
            .expect("open file");
        let buffer = opened
            .buffers
            .iter()
            .find(|candidate| candidate.path.as_str() == "big.rs")
            .expect("big buffer")
            .clone();
        assert_eq!(buffer.text.len(), big.len());

        for _ in 0..10 {
            state
                .dispatch(envelope(&state, FrontendCommand::GetBootstrapState))
                .expect("warmup");
        }

        let mut dispatch_samples = Vec::with_capacity(FULL_EDITS);
        let mut ack_samples = Vec::with_capacity(ACK_EDITS);
        let mut response_bytes = 0usize;
        let mut ack_response_bytes = 0usize;
        let edit_command = |version: u64| FrontendCommand::ApplyEditorChange {
            buffer_id: buffer.buffer_id.clone(),
            version,
            changes: vec![skarn_protocol::TextChange {
                start: skarn_protocol::TextPosition {
                    line: 0,
                    utf16_column: 0,
                },
                end: skarn_protocol::TextPosition {
                    line: 0,
                    utf16_column: 0,
                },
                replacement: "x".into(),
            }],
        };

        for edit in 0..FULL_EDITS {
            let version = buffer.version + u64::try_from(edit).expect("fits");
            let timer = Instant::now();
            let response = state
                .dispatch(envelope(&state, edit_command(version)))
                .expect("apply change (full response)");
            dispatch_samples.push(timer.elapsed().as_micros());
            response_bytes = serde_json::to_vec(&response).expect("response json").len();
        }

        for edit in FULL_EDITS..EDITS {
            let version = buffer.version + u64::try_from(edit).expect("fits");
            let timer = Instant::now();
            let response = state
                .dispatch_result(envelope(&state, edit_command(version)))
                .expect("apply change (ack path)");
            ack_samples.push(timer.elapsed().as_micros());
            ack_response_bytes = serde_json::to_vec(&response).expect("ack json").len();
        }
        let after = state.bootstrap();
        let edited = after
            .buffers
            .iter()
            .find(|candidate| candidate.buffer_id == buffer.buffer_id)
            .expect("edited buffer");
        assert_eq!(
            edited.version,
            buffer.version + u64::try_from(EDITS).expect("fits")
        );

        let mut bootstrap_samples = Vec::with_capacity(20);
        for _ in 0..20 {
            let timer = Instant::now();
            let snapshot = state.bootstrap();
            bootstrap_samples.push(timer.elapsed().as_micros());
            std::hint::black_box(snapshot);
        }
        let snapshot = state.bootstrap();
        let timer = Instant::now();
        let bootstrap_bytes = serde_json::to_vec(&snapshot).expect("bootstrap json").len();
        let bootstrap_json_us = timer.elapsed().as_micros();

        println!(
            "PERF_JSON {}",
            serde_json::json!({
                "metric": "apply_editor_change",
                "lines": LINES,
                "extra_files": EXTRA_FILES,
                "edits": EDITS,
                "dispatch_full_response": perf_micros(&mut dispatch_samples),
                "dispatch_ack": perf_micros(&mut ack_samples),
                "bootstrap": perf_micros(&mut bootstrap_samples),
                "bootstrap_json_us": bootstrap_json_us,
                "bootstrap_json_bytes": bootstrap_bytes,
                "dispatch_response_bytes": response_bytes,
                "ack_response_bytes": ack_response_bytes,
                "edited_buffer_chars": big.len() + EDITS,
            })
        );
    }

    /// P1 hardening: the Tauri commands clone `DesktopState` into
    /// `crate::async_rt::spawn_blocking`, which only accepts a
    /// `Send + 'static` closure. This is the compile-time proof that the
    /// state (and the `AppHandle` it is paired with) can cross threads Ã¢â‚¬â€
    /// every field is an `Arc`, so the clone shares the one instance.
    #[test]
    fn desktop_state_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync + 'static>() {}
        assert_send_sync::<SkarnRuntime>();
    }

    // -- P1 LSP lifecycle --------------------------------------------------

    fn lsp_diagnostic(message: &str) -> skarn_lsp::LspDiagnostic {
        let position = skarn_lsp::LspPosition {
            line: 1,
            character: 2,
        };
        skarn_lsp::LspDiagnostic {
            range: skarn_lsp::LspRange {
                start: position,
                end: position,
            },
            severity: skarn_lsp::LspSeverity::Error,
            source: Some("rust-analyzer".into()),
            message: message.into(),
        }
    }

    #[test]
    fn lsp_settings_paths_args_and_enabled_are_applied() {
        let mut settings = skarn_settings::Settings::default();
        settings.lsp.rust_analyzer_path = Some("  C:/tools/rust-analyzer.exe  ".into());
        settings.lsp.typescript_server_path = Some("   ".into());
        settings.lsp.rust_analyzer_args = vec!["--log-file".into(), "ra.log".into()];
        settings.lsp.typescript_server_args = vec!["--stdio".into()];
        settings.lsp.enabled = false;

        let paths = lsp_server_paths(&settings);
        assert_eq!(
            paths.rust_analyzer.as_deref(),
            Some("C:/tools/rust-analyzer.exe"),
            "path overrides are trimmed and applied"
        );
        assert_eq!(paths.typescript_language_server, None, "blank means PATH");
        assert_eq!(
            paths.rust_analyzer_args,
            vec!["--log-file".to_owned(), "ra.log".to_owned()]
        );
        assert_eq!(
            paths.typescript_language_server_args,
            vec!["--stdio".to_owned()]
        );
        assert!(!paths.enabled, "the master switch is carried through");
    }

    #[test]
    fn workspace_switch_drops_the_bridge_and_bumps_the_epoch() {
        let first = tempfile::tempdir().expect("first workspace");
        let second = tempfile::tempdir().expect("second workspace");
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .attach_workspace(first.path().to_path_buf())
            .expect("open first");
        state.trust.set_trusted(true);
        state.with_lsp(|_bridge| {});
        assert!(
            state.lsp.lock().expect("lsp lock").is_some(),
            "first workspace started a bridge"
        );
        let epoch = state.lsp_epoch.load(Ordering::SeqCst);

        state
            .attach_workspace(second.path().to_path_buf())
            .expect("switch workspace");
        assert!(
            state.lsp.lock().expect("lsp lock").is_none(),
            "the old root's bridge is dropped, not reused"
        );
        assert_eq!(
            state.lsp_epoch.load(Ordering::SeqCst),
            epoch + 1,
            "stale events from the old root are invalidated"
        );
        let second_root = skarn_fs::display_path(
            &std::fs::canonicalize(second.path()).expect("canonicalize second"),
        );
        assert_eq!(
            state.bootstrap().workspace.root.as_deref(),
            Some(second_root.as_str())
        );
    }

    #[test]
    fn close_folder_clears_the_workspace_lsp_and_diagnostics() {
        let dir = tempfile::tempdir().expect("workspace");
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .attach_workspace(dir.path().to_path_buf())
            .expect("open");
        state.trust.set_trusted(true);
        state.with_lsp(|bridge| {
            bridge.inject_diagnostics(
                dir.path().join("src").join("main.rs"),
                vec![lsp_diagnostic("live finding")],
            );
        });
        assert_eq!(state.bootstrap().diagnostics.len(), 1);

        let snapshot = state
            .dispatch(envelope(&state, FrontendCommand::CloseFolder))
            .expect("close folder");
        assert_eq!(snapshot.workspace.root, None);
        assert!(snapshot.diagnostics.is_empty(), "diagnostics are retracted");
        assert!(snapshot.lsp_servers.is_empty());
        assert!(state.lsp.lock().expect("lsp lock").is_none());
        assert_eq!(
            state.bootstrap().workspace.display_name,
            "No workspace open"
        );
    }

    #[test]
    fn bootstrap_diagnostics_come_from_the_live_bridge_store() {
        let dir = tempfile::tempdir().expect("workspace");
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .attach_workspace(dir.path().to_path_buf())
            .expect("open");
        state.trust.set_trusted(true);
        state.with_lsp(|bridge| {
            bridge.inject_diagnostics(
                dir.path().join("src").join("main.rs"),
                vec![lsp_diagnostic("live finding")],
            );
        });

        let snapshot = state.bootstrap();
        assert_eq!(snapshot.diagnostics.len(), 1);
        assert_eq!(snapshot.diagnostics[0].path.as_str(), "src/main.rs");
        assert!(snapshot.diagnostics[0].message.contains("live finding"));
    }

    #[test]
    fn lsp_restart_is_a_typed_error_when_settings_disable_servers() {
        let dir = tempfile::tempdir().expect("workspace");
        let mut settings = skarn_settings::Settings::default();
        settings.lsp.enabled = false;
        let state = SkarnRuntime::with_settings(settings);
        state
            .attach_workspace(dir.path().to_path_buf())
            .expect("open");
        state.trust.set_trusted(true);

        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::LspRestart {
                    language: "rust".into(),
                },
            ))
            .expect_err("disabled servers cannot restart");
        assert_eq!(error.code, "lsp_disabled");
        assert!(!error.retryable);

        let snapshot = state.bootstrap();
        assert_eq!(snapshot.lsp_servers.len(), 1);
        assert_eq!(
            snapshot.lsp_servers[0].state,
            skarn_protocol::LspServerHealth::Failed
        );
        assert!(snapshot.lsp_servers[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("disabled"));
    }

    // ------------------------------------------------------------------
    // Phase 10 — the embedded terminal through the real dispatch path.
    // ------------------------------------------------------------------

    #[test]
    fn folderless_permission_modes_allow_auto_and_autopilot_while_untrusted_folder_blocks() {
        let dir = tempfile::tempdir().expect("settings tempdir");
        let settings_path = dir.path().join("settings.json");
        let state = SkarnRuntime::from_settings_path(settings_path);

        // No project open: Review, Auto, and Autopilot all persist cleanly.
        assert_eq!(
            state
                .set_permission_mode(skarn_protocol::AgentModeDto::Auto)
                .expect("auto allowed in No project mode"),
            skarn_protocol::AgentModeDto::Auto
        );
        assert_eq!(
            state
                .set_permission_mode(skarn_protocol::AgentModeDto::Autopilot)
                .expect("autopilot allowed in No project mode"),
            skarn_protocol::AgentModeDto::Autopilot
        );
        assert_eq!(
            state.effective_permission_mode(),
            skarn_protocol::AgentModeDto::Autopilot
        );

        // Opening an untrusted folder MUST still gate Auto / Autopilot.
        let ws = tempfile::tempdir().expect("ws tempdir");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: ws.path().to_string_lossy().to_string(),
                },
            ))
            .expect("open folder");
        let err = state
            .set_permission_mode(skarn_protocol::AgentModeDto::Auto)
            .expect_err("untrusted folder blocks Auto");
        assert_eq!(err.code, "workspace_untrusted");
    }

    #[cfg(windows)]
    #[test]
    fn terminal_commands_are_workspace_scoped_and_die_on_a_switch() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());

        // No open workspace: create succeeds rooted at default home cwd.
        state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TerminalCreate {
                    request_id: RequestId::new("terminal-request-home").expect("valid id"),
                    cols: 80,
                    rows: 24,
                },
            ))
            .expect("folderless terminal starts");
        let home_created = state
            .events_after(0)
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::TerminalCreated(created) => Some(created),
                _ => None,
            })
            .expect("folderless terminal_created was emitted");
        assert!(
            std::path::PathBuf::from(&home_created.cwd).is_dir(),
            "folderless terminal cwd must exist"
        );
        state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TerminalClose {
                    terminal_id: home_created.terminal_id,
                },
            ))
            .expect("folderless terminal closes");

        let first = tempfile::tempdir().expect("first workspace");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: first.path().to_string_lossy().to_string(),
                },
            ))
            .expect("workspace opens");
        state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TerminalCreate {
                    request_id: RequestId::new("terminal-request").expect("valid id"),
                    cols: 100,
                    rows: 30,
                },
            ))
            .expect("terminal starts");

        // The event stream carries the created session, rooted at the
        // workspace (not the process cwd).
        let created = state
            .events_after(0)
            .into_iter()
            .filter_map(|event| match event.payload {
                FrontendEvent::TerminalCreated(created) => Some(created),
                _ => None,
            })
            .next_back()
            .expect("terminal_created was emitted");
        assert_eq!(
            std::path::PathBuf::from(&created.cwd),
            skarn_fs::strip_verbatim_path(
                &std::fs::canonicalize(first.path()).expect("canonical workspace")
            )
        );
        assert!(created.shell == "pwsh" || created.shell == "powershell");

        // Resize and input name the live session; an unknown id is typed.
        state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TerminalResize {
                    terminal_id: created.terminal_id.clone(),
                    cols: 120,
                    rows: 40,
                },
            ))
            .expect("resize accepted");
        let error = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TerminalResize {
                    terminal_id: "not-a-terminal".into(),
                    cols: 80,
                    rows: 24,
                },
            ))
            .expect_err("unknown terminal");
        assert_eq!(error.code, "terminal_not_found");

        // Switching folders closes every session: the old id is gone.
        let second = tempfile::tempdir().expect("second workspace");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: second.path().to_string_lossy().to_string(),
                },
            ))
            .expect("workspace switch");
        let error = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TerminalClose {
                    terminal_id: created.terminal_id,
                },
            ))
            .expect_err("the switch killed the session");
        assert_eq!(error.code, "terminal_not_found");
        assert_eq!(state.shutdown_terminals(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn terminal_create_payload_with_a_smuggled_cwd_still_roots_at_the_workspace() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let workspace = tempfile::tempdir().expect("workspace");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: workspace.path().to_string_lossy().to_string(),
                },
            ))
            .expect("workspace opens");

        // The hostile JSON names C:\Windows and cmd.exe. Neither field exists
        // on the wire, so the backend ignores both.
        let command: FrontendCommand = serde_json::from_str(
            r#"{"type":"terminal_create","payload":{"request_id":"smuggled","cols":80,"rows":24,"cwd":"C:\\Windows","shell":"cmd.exe"}}"#,
        )
        .expect("payload parses");
        state
            .dispatch_result(envelope(&state, command))
            .expect("terminal starts at the workspace");

        let created = state
            .events_after(0)
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::TerminalCreated(created) => Some(created),
                _ => None,
            })
            .expect("terminal_created was emitted");
        assert_eq!(
            std::path::PathBuf::from(&created.cwd),
            skarn_fs::strip_verbatim_path(
                &std::fs::canonicalize(workspace.path()).expect("canonical workspace")
            )
        );
        assert_ne!(created.shell, "cmd.exe");
        state.shutdown_terminals();
    }

    // -- P1 hot-exit wiring ------------------------------------------------

    /// Seed a workspace with one file and return (tempdir, absolute path).
    fn hot_exit_workspace() -> (tempfile::TempDir, PathBuf) {
        let workspace = tempfile::tempdir().expect("workspace");
        let file = workspace.path().join("notes.txt");
        std::fs::write(&file, "baseline\n").expect("seed file");
        (workspace, file)
    }

    /// Open `notes.txt` and insert `edited\n` at the start, leaving the disk
    /// file untouched.
    fn hot_exit_open_and_edit(state: &SkarnRuntime) {
        let opened = state
            .dispatch(envelope(
                state,
                FrontendCommand::OpenFile {
                    path: WorkspacePath::new("notes.txt").expect("path"),
                },
            ))
            .expect("open file");
        let buffer = opened
            .buffers
            .iter()
            .find(|buffer| buffer.path.as_str() == "notes.txt")
            .expect("buffer present")
            .clone();
        state
            .dispatch(envelope(
                state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: buffer.buffer_id,
                    version: buffer.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition::default(),
                        end: skarn_protocol::TextPosition::default(),
                        replacement: "edited\n".into(),
                    }],
                },
            ))
            .expect("apply edit");
    }

    #[test]
    fn hot_exit_restores_dirty_text_without_touching_disk() {
        let (workspace, file) = hot_exit_workspace();
        let store = tempfile::tempdir().expect("store");

        let first = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        first.set_hot_exit_dir(store.path().to_path_buf());
        first
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach first");
        hot_exit_open_and_edit(&first);
        first.hot_exit_flush();
        assert!(
            hot_exit::restore(store.path(), workspace.path())
                .expect("restore")
                .is_some(),
            "the edit produced a snapshot"
        );

        let second = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        second.set_hot_exit_dir(store.path().to_path_buf());
        second
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach second");

        let report = second.hot_exit_restore_workspace();
        assert!(
            report.warnings.is_empty(),
            "unexpected warnings: {:?}",
            report.warnings
        );
        assert_eq!(report.restored.len(), 1);
        let restored = &report.restored[0];
        assert_eq!(restored.path.as_str(), "notes.txt");
        assert_eq!(restored.text, "edited\nbaseline\n");
        assert!(restored.dirty, "a recovered buffer must report dirty");
        assert_eq!(
            std::fs::read_to_string(&file).expect("read disk"),
            "baseline\n",
            "restore never writes the file"
        );
    }

    #[test]
    fn hot_exit_discards_snapshot_when_disk_changed() {
        let (workspace, file) = hot_exit_workspace();
        let store = tempfile::tempdir().expect("store");

        let first = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        first.set_hot_exit_dir(store.path().to_path_buf());
        first
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach first");
        hot_exit_open_and_edit(&first);
        first.hot_exit_flush();

        std::fs::write(&file, "newer on disk\n").expect("external write");

        let second = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        second.set_hot_exit_dir(store.path().to_path_buf());
        second
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach second");

        let report = second.hot_exit_restore_workspace();
        assert!(report.restored.is_empty(), "stale edits are not restored");
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
        assert!(
            report.warnings[0].contains("changed on disk"),
            "warning names the reason: {}",
            report.warnings[0]
        );
        assert_eq!(
            std::fs::read_to_string(&file).expect("read disk"),
            "newer on disk\n",
            "the newer disk text survives"
        );
        assert!(
            hot_exit::restore(store.path(), workspace.path())
                .expect("restore")
                .is_none(),
            "a mismatched snapshot is discarded"
        );
    }

    #[test]
    fn hot_exit_clean_save_clears_the_snapshot() {
        let (workspace, file) = hot_exit_workspace();
        let store = tempfile::tempdir().expect("store");

        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state.set_hot_exit_dir(store.path().to_path_buf());
        state
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach");
        hot_exit_open_and_edit(&state);
        state.hot_exit_flush();
        assert!(hot_exit::restore(store.path(), workspace.path())
            .expect("restore")
            .is_some());

        let buffer = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.path.as_str() == "notes.txt")
            .expect("buffer");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SaveBuffer {
                    buffer_id: buffer.buffer_id,
                },
            ))
            .expect("save");
        state.hot_exit_flush();

        assert!(
            hot_exit::restore(store.path(), workspace.path())
                .expect("restore")
                .is_none(),
            "an all-clean workspace has nothing to recover"
        );
        assert_eq!(
            std::fs::read_to_string(&file).expect("read disk"),
            "edited\nbaseline\n"
        );
    }

    #[test]
    fn hot_exit_write_failure_is_ignored_and_state_stays_usable() {
        let (workspace, _file) = hot_exit_workspace();
        let hostile = tempfile::tempdir().expect("hostile parent");
        let not_a_directory = hostile.path().join("blocked");
        std::fs::write(&not_a_directory, "not a directory").expect("seed blocker");

        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state.set_hot_exit_dir(not_a_directory.clone());
        state
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach");
        hot_exit_open_and_edit(&state);
        state.hot_exit_flush();

        assert!(
            !not_a_directory.join("hot-exit").exists(),
            "no snapshot directory was created under a file"
        );
        assert_eq!(
            state.bootstrap().buffers.len(),
            1,
            "the editor still works after a failed snapshot write"
        );
        assert_eq!(
            state.bootstrap().buffers[0].text,
            "edited\nbaseline\n",
            "the failed snapshot does not change the buffer"
        );
    }

    #[test]
    fn hot_exit_timer_capture_is_a_no_op_without_a_workspace() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state.hot_exit_capture();
        state.hot_exit_flush();
        assert!(state.bootstrap().workspace.root.is_none());
    }

    #[test]
    fn startup_reconciles_preferences_and_syncs_chat_agent_and_workflow_fallback_without_frontend_call(
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let prefs_path = dir.path().join("agent-preferences.json");

        let mut settings = skarn_settings::Settings::default();
        settings.skarn.active_model = Some("stale/settings-model".into());
        settings.save_to(&settings_path).expect("save settings");

        crate::agents_preferences::save_to_path(
            &prefs_path,
            &crate::agents_preferences::AgentPreferences {
                selected_model: "mistralai/mistral-large-4-1t-a52b".into(),
                ..Default::default()
            },
        )
        .expect("save prefs");

        // Startup alone must reconcile without calling get_agent_preferences.
        let state = SkarnRuntime::from_settings_path(settings_path.clone());
        assert_eq!(
            state.sessions().active_model_id().as_deref(),
            Some("mistralai/mistral-large-4-1t-a52b")
        );
        assert_eq!(
            state.bootstrap().active_model_id.as_deref(),
            Some("mistralai/mistral-large-4-1t-a52b")
        );
        assert_eq!(
            skarn_settings::Settings::load_from(&settings_path)
                .expect("reload settings")
                .skarn
                .active_model
                .as_deref(),
            Some("mistralai/mistral-large-4-1t-a52b")
        );

        // Chat, Agent, and Workflow all resolve the same synchronized fallback model,
        // while explicit request model_id continues to win.
        let chat_model = state.sessions().resolve_model_for_dispatch(None).unwrap();
        let agent_model = state.sessions().resolve_model_for_dispatch(None).unwrap();
        assert_eq!(chat_model.id, "mistralai/mistral-large-4-1t-a52b");
        assert_eq!(agent_model.id, "mistralai/mistral-large-4-1t-a52b");
        let explicit = state
            .sessions()
            .resolve_model_for_dispatch(Some("custom/explicit-request-model"))
            .unwrap();
        assert_eq!(explicit.id, "custom/explicit-request-model");
    }

    #[test]
    fn theme_migration_accepts_legacy_dark_alias_and_normalizes_to_skarn_dark() {
        // skarn-v1-migration-compat
        let path = temp_settings_path("theme-migration-alias");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, br#"{"_v":1,"ui":{"theme":"selora-dark"}}"#) // skarn-v1-migration-compat
            .expect("write legacy theme");

        let state = SkarnRuntime::from_settings_path(path.clone());
        assert_eq!(
            state.bootstrap().settings.theme,
            "skarn-dark",
            "settings_view must surface selora-dark as skarn-dark" // skarn-v1-migration-compat
        );

        let returned = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        theme: Some("selora-dark".into()), // skarn-v1-migration-compat
                        ..Default::default()
                    },
                },
            ))
            .expect("legacy theme alias is accepted");
        assert_eq!(returned.settings.theme, "skarn-dark");
        let persisted = skarn_settings::Settings::load_from(&path).expect("reload");
        assert_eq!(persisted.ui.theme, "skarn-dark");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn stage4_laya_probe_install_selftest_rollback_uninstall_lifecycle() {
        let temp = tempfile::tempdir().expect("tempdir");
        let state = SkarnRuntime::from_settings_path_with_mutable_key(
            temp.path().join("settings.json"),
            Arc::new(Mutex::new(Ok(Some("test-key".into())))),
        );

        let probe_reply = state
            .dispatch_result(envelope(&state, FrontendCommand::ProbeLayaHardware))
            .expect("probe hardware");
        assert!(matches!(
            probe_reply,
            CommandResultDto::Decision(DecisionCommandReplyDto::LayaHardware(_))
        ));

        // Seed a prior version v0.9 so rollback after install_dev_mock succeeds cleanly.
        state
            .laya_manager
            .install_dev_mock_version("0.9.0", skarn_decision::LayaInstallProfile::CpuOnly)
            .expect("install previous version");

        let install_reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::InstallLaya {
                    profile: LayaProfileDto::Recommended,
                },
            ))
            .expect("install laya");
        let CommandResultDto::Decision(DecisionCommandReplyDto::LayaStatus(status)) = install_reply
        else {
            panic!("expected LayaStatus reply");
        };
        assert!(matches!(
            status.lifecycle,
            LayaLifecycleStateDto::Ready { .. }
        ));
        assert_eq!(status.previous_version.as_deref(), Some("0.9.0"));

        let selftest_reply = state
            .dispatch_result(envelope(&state, FrontendCommand::SelfTestLaya))
            .expect("self test laya");
        assert!(matches!(
            selftest_reply,
            CommandResultDto::Decision(DecisionCommandReplyDto::LayaSelfTest(ref r)) if r.passed
        ));

        let rollback_reply = state
            .dispatch_result(envelope(&state, FrontendCommand::RollbackLaya))
            .expect("rollback laya");
        let CommandResultDto::Decision(DecisionCommandReplyDto::LayaStatus(rb)) = rollback_reply
        else {
            panic!("expected LayaStatus after rollback");
        };
        assert_eq!(rb.active_version.as_deref(), Some("0.9.0"));

        let uninstall_reply = state
            .dispatch_result(envelope(&state, FrontendCommand::UninstallLaya))
            .expect("uninstall laya");
        let CommandResultDto::Decision(DecisionCommandReplyDto::LayaStatus(un)) = uninstall_reply
        else {
            panic!("expected LayaStatus after uninstall");
        };
        assert_eq!(un.lifecycle, LayaLifecycleStateDto::NotInstalled);
    }

    #[test]
    fn stage4_decision_provider_keys_status_never_leak_secrets_and_honor_local_only() {
        let temp = tempfile::tempdir().expect("tempdir");
        let settings_path = temp.path().join("settings.json");
        let state = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path.clone(),
            Arc::new(Mutex::new(Ok(Some("test-key".into())))),
        );

        let reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::SetDecisionProviderKey {
                    provider: DecisionProviderKindDto::Gemini,
                    api_key: "AIzaSyStage4TopSecretDecisionKey123".into(),
                },
            ))
            .expect("set gemini key");
        let CommandResultDto::Decision(DecisionCommandReplyDto::ProviderStatus(status)) = reply
        else {
            panic!("expected ProviderStatus reply");
        };
        assert!(status.gemini_key_configured);
        assert!(!status.jev_key_configured);

        let boot_json = serde_json::to_string(&state.bootstrap()).expect("serialize bootstrap");
        assert!(!boot_json.contains("AIzaSyStage4TopSecretDecisionKey123"));

        // Enable local_only and verify cloud provider test is blocked cleanly.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        local_only: Some(true),
                        ..Default::default()
                    },
                },
            ))
            .expect("enable local_only");
        let settings_disk = std::fs::read_to_string(&settings_path).expect("read settings.json");
        assert!(!settings_disk.contains("AIzaSyStage4TopSecretDecisionKey123"));

        let test_reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TestDecisionProvider {
                    provider: DecisionProviderKindDto::Gemini,
                },
            ))
            .expect("test cloud under local_only");
        let CommandResultDto::Decision(DecisionCommandReplyDto::ProviderTest(res)) = test_reply
        else {
            panic!("expected ProviderTest reply");
        };
        assert!(!res.ok);
        assert!(res.message.contains("local_only"));

        let del_reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::DeleteDecisionProviderKey {
                    provider: DecisionProviderKindDto::Gemini,
                },
            ))
            .expect("delete gemini key");
        let CommandResultDto::Decision(DecisionCommandReplyDto::ProviderStatus(after_del)) =
            del_reply
        else {
            panic!("expected ProviderStatus after delete");
        };
        assert!(!after_del.gemini_key_configured);
    }

    #[test]
    fn stage4_decision_telemetry_and_isolated_ab_eval_commands() {
        let temp = tempfile::tempdir().expect("tempdir");
        let state = SkarnRuntime::from_settings_path_with_mutable_key(
            temp.path().join("settings.json"),
            Arc::new(Mutex::new(Ok(Some("test-key".into())))),
        );

        let eval_reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::RunDecisionEval {
                    include_live_cloud: false,
                },
            ))
            .expect("run decision eval");
        let CommandResultDto::Decision(DecisionCommandReplyDto::EvalReport(report)) = eval_reply
        else {
            panic!("expected EvalReport reply");
        };
        assert_eq!(report.total_traces, 28);
        assert_eq!(report.providers.len(), 3);

        // Eval MUST remain isolated from live DecisionTelemetrySink.
        let telemetry_reply = state
            .dispatch_result(envelope(&state, FrontendCommand::GetDecisionTelemetry))
            .expect("get telemetry");
        let CommandResultDto::Decision(DecisionCommandReplyDto::Telemetry(entries)) =
            telemetry_reply
        else {
            panic!("expected Telemetry reply");
        };
        assert!(entries.is_empty());
    }

    #[test]
    fn card_m1_non_chat_filtering_enabled_allowlist_and_custom_models_persist() {
        let temp = tempfile::tempdir().expect("tempdir");
        let settings_path = temp.path().join("settings.json");

        let mut initial = skarn_settings::Settings::default();
        initial.skarn.base_url = "https://integrate.api.nvidia.com/v1".into();
        initial.save_to(&settings_path).expect("seed settings");

        let state = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path.clone(),
            Arc::new(Mutex::new(Ok(Some("nvapi-test".into())))),
        );

        let raw_catalog = vec![
            "z-ai/glm-5.3-flash",
            "nvidia/nemotron-3.5-super",
            "anthropic/claude-sonnet-4-5",
            "openai/gpt-4o",
            "snowflake/arctic-embed-l",
            "nvidia/nvclip",
            "nvidia/nemoguard-content-safety",
            "nvidia/riva-translate-4b-instruct",
            "d-wave/ising-calibration",
        ]
        .into_iter()
        .map(|id| {
            let mut m = skarn_ai::Model {
                id: id.into(),
                display_name: id.into(),
                context_window: None,
                price_per_1k_input: 0.0,
                price_per_1k_output: 0.0,
                supports_streaming: true,
                tool_capability: skarn_ai::ToolCapability::Unknown,
                tool_support_status: skarn_ai::ToolSupportStatus::Unverified,
                model_category: skarn_ai::ModelCategory::Chat,
                reasoning_capability: skarn_ai::ReasoningCapability::default(),
                supports_vision: false,
                available: true,
                family: String::new(),
            };
            skarn_ai::apply_model_policy("https://integrate.api.nvidia.com/v1", &mut m);
            m
        })
        .collect::<Vec<_>>();

        state.sessions().set_models_and_connection(
            raw_catalog,
            skarn_protocol::ConnectionStatus::Connected,
            Some("z-ai/glm-5.3-flash".into()),
        );

        // Default (empty enabled_models): non-chat models are filtered out of BootstrapState.models,
        // while BootstrapState.discovered_models preserves the full catalog with categories.
        let boot = state.bootstrap();
        assert_eq!(boot.active_provider_id.as_deref(), Some("custom"));
        assert_eq!(boot.discovered_models.len(), 9);
        assert_eq!(boot.models.len(), 4);
        assert!(boot
            .models
            .iter()
            .all(|m| m.model_category == skarn_protocol::ModelCategoryDto::Chat));
        assert!(boot
            .models
            .iter()
            .all(|m| m.tool_support_status == skarn_protocol::ToolSupportStatusDto::Verified));

        // Add custom model ID -> appears in models & persists.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::AddCustomProviderModel {
                    provider_id: "custom".into(),
                    model_id: "acme/custom-agent-v1".into(),
                },
            ))
            .expect("add custom model");
        let after_custom = state.bootstrap();
        assert!(after_custom
            .models
            .iter()
            .any(|m| m.id == "acme/custom-agent-v1"
                && m.tool_support_status == skarn_protocol::ToolSupportStatusDto::Unverified));

        // Curate enabled_models allowlist -> only selected models show in BootstrapState.models.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetProviderEnabledModels {
                    provider_id: "custom".into(),
                    model_ids: vec!["z-ai/glm-5.3-flash".into(), "acme/custom-agent-v1".into()],
                },
            ))
            .expect("set enabled models");
        let after_curate = state.bootstrap();
        let ids: Vec<&str> = after_curate.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["z-ai/glm-5.3-flash", "acme/custom-agent-v1"]);

        // Simulate restart and verify persistence of enabled_models and custom_models.
        let restarted = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path.clone(),
            Arc::new(Mutex::new(Ok(Some("nvapi-test".into())))),
        );
        let restarted_boot = restarted.bootstrap();
        let cfg = restarted_boot
            .settings
            .provider_models
            .get("custom")
            .expect("custom provider config persisted");
        assert_eq!(
            cfg.enabled_models,
            vec!["z-ai/glm-5.3-flash", "acme/custom-agent-v1"]
        );
        assert_eq!(cfg.custom_models, vec!["acme/custom-agent-v1"]);

        // Remove custom model -> removes from both custom_models and enabled_models.
        restarted
            .dispatch(envelope(
                &restarted,
                FrontendCommand::RemoveCustomProviderModel {
                    provider_id: "custom".into(),
                    model_id: "acme/custom-agent-v1".into(),
                },
            ))
            .expect("remove custom model");
        let after_remove = restarted.bootstrap();
        let cfg_after = after_remove
            .settings
            .provider_models
            .get("custom")
            .expect("custom config remains with enabled_models");
        assert!(cfg_after.custom_models.is_empty());
        assert_eq!(cfg_after.enabled_models, vec!["z-ai/glm-5.3-flash"]);
    }

    #[test]
    fn card_m1_probe_model_tool_support_wiremock_caches_across_restarts_and_honors_local_only() {
        use wiremock::{
            matchers::{body_partial_json, method, path},
            Mock, MockServer, ResponseTemplate,
        };

        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/v1/models"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "object": "list",
                    "data": [
                        { "id": "acme/probe-ok", "object": "model" },
                        { "id": "acme/probe-no-tools", "object": "model" }
                    ]
                })))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_partial_json(
                    serde_json::json!({ "model": "acme/probe-ok" }),
                ))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "choices": [{
                        "message": {
                            "role": "assistant",
                            "content": null,
                            "tool_calls": [{
                                "id": "call_probe_ok",
                                "type": "function",
                                "function": {
                                    "name": "skarn_probe_echo",
                                    "arguments": "{\"text\":\"ok\"}"
                                }
                            }]
                        }
                    }]
                })))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_partial_json(
                    serde_json::json!({ "model": "acme/probe-no-tools" }),
                ))
                .respond_with(
                    ResponseTemplate::new(400)
                        .set_body_string("This model does not support tool calling"),
                )
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let temp = tempfile::tempdir().expect("tempdir");
        let settings_path = temp.path().join("settings.json");

        let mut initial = skarn_settings::Settings::default();
        initial.skarn.base_url = format!("{}/v1", server.uri());
        initial.save_to(&settings_path).expect("save settings");

        let state = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path.clone(),
            Arc::new(Mutex::new(Ok(Some("sk-probe-secret".into())))),
        );
        crate::async_rt::block_on(async {
            state.sessions().connect_probe(state.event_log()).await;
        });

        // Both models start Unverified.
        let boot_before = state.bootstrap();
        assert_eq!(boot_before.models.len(), 2);
        assert!(boot_before
            .models
            .iter()
            .all(|m| m.tool_support_status == skarn_protocol::ToolSupportStatusDto::Unverified));

        // 1. Probe acme/probe-ok -> Verified.
        let boot_ok = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ProbeModelToolSupport {
                    provider_id: "custom".into(),
                    model_id: "acme/probe-ok".into(),
                },
            ))
            .expect("probe ok succeeds");
        let ok_model = boot_ok
            .models
            .iter()
            .find(|m| m.id == "acme/probe-ok")
            .unwrap();
        assert_eq!(
            ok_model.tool_support_status,
            skarn_protocol::ToolSupportStatusDto::Verified
        );
        assert_eq!(
            ok_model.tool_capability,
            skarn_protocol::ToolCapabilityDto::Supported
        );

        // 2. Probe acme/probe-no-tools -> Unsupported.
        let boot_unsup = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ProbeModelToolSupport {
                    provider_id: "custom".into(),
                    model_id: "acme/probe-no-tools".into(),
                },
            ))
            .expect("probe unsupported returns refreshed state");
        let unsup_model = boot_unsup
            .models
            .iter()
            .find(|m| m.id == "acme/probe-no-tools")
            .unwrap();
        assert_eq!(
            unsup_model.tool_support_status,
            skarn_protocol::ToolSupportStatusDto::Unsupported
        );
        assert_eq!(
            unsup_model.tool_capability,
            skarn_protocol::ToolCapabilityDto::Unsupported
        );

        // 3. Restart DesktopState from same app-data dir and re-discover catalog:
        // cached probe results must apply automatically without hitting POST /chat/completions.
        let restarted = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path.clone(),
            Arc::new(Mutex::new(Ok(Some("sk-probe-secret".into())))),
        );
        crate::async_rt::block_on(async {
            restarted
                .sessions()
                .connect_probe(restarted.event_log())
                .await;
        });
        let restarted_boot = restarted.bootstrap();
        let ok_after = restarted_boot
            .models
            .iter()
            .find(|m| m.id == "acme/probe-ok")
            .unwrap();
        let unsup_after = restarted_boot
            .models
            .iter()
            .find(|m| m.id == "acme/probe-no-tools")
            .unwrap();
        assert_eq!(
            ok_after.tool_support_status,
            skarn_protocol::ToolSupportStatusDto::Verified
        );
        assert_eq!(
            unsup_after.tool_support_status,
            skarn_protocol::ToolSupportStatusDto::Unsupported
        );

        // 4. local_only blocks probing remote cloud endpoints.
        restarted
            .sessions()
            .set_base_url("https://api.openai.com/v1".into());
        restarted
            .dispatch(envelope(
                &restarted,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        local_only: Some(true),
                        ..Default::default()
                    },
                },
            ))
            .expect("enable local_only");
        let blocked = restarted
            .dispatch_result(envelope(
                &restarted,
                FrontendCommand::ProbeModelToolSupport {
                    provider_id: "openai".into(),
                    model_id: "acme/cloud-model".into(),
                },
            ))
            .expect_err("local_only must block remote probe");
        assert_eq!(blocked.code, "local_only_blocked");
    }

    #[test]
    fn p1_probe_model_tool_support_http_404_caches_unsupported_cleanly() {
        use wiremock::{
            matchers::{body_partial_json, method, path},
            Mock, MockServer, ResponseTemplate,
        };

        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/v1/models"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "object": "list",
                    "data": [
                        { "id": "acme/chat-404", "object": "model" }
                    ]
                })))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_partial_json(
                    serde_json::json!({ "model": "acme/chat-404" }),
                ))
                .respond_with(ResponseTemplate::new(404).set_body_string(
                    r#"{"status":404,"title":"Not Found","detail":"404 page not found"}"#,
                ))
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let temp = tempfile::tempdir().expect("tempdir");
        let settings_path = temp.path().join("settings.json");

        let mut initial = skarn_settings::Settings::default();
        initial.skarn.base_url = format!("{}/v1", server.uri());
        initial.save_to(&settings_path).expect("save settings");

        let state = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path.clone(),
            Arc::new(Mutex::new(Ok(Some("sk-probe-secret".into())))),
        );
        crate::async_rt::block_on(async {
            state.sessions().connect_probe(state.event_log()).await;
        });

        // Probe hitting HTTP 404 returns cleanly (Ack/Bootstrap, no error paragraph) and caches Unsupported.
        let boot_after = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ProbeModelToolSupport {
                    provider_id: "custom".into(),
                    model_id: "acme/chat-404".into(),
                },
            ))
            .expect("HTTP 404 probe must not bubble raw gateway failure");
        let model_after = boot_after
            .models
            .iter()
            .find(|m| m.id == "acme/chat-404")
            .unwrap();
        assert_eq!(
            model_after.tool_support_status,
            skarn_protocol::ToolSupportStatusDto::Unsupported
        );
        assert_eq!(
            model_after.tool_capability,
            skarn_protocol::ToolCapabilityDto::Unsupported
        );

        let cache_path = temp.path().join("tool-capability-cache.json");
        let cache_raw =
            std::fs::read_to_string(&cache_path).expect("tool-capability-cache.json exists");
        assert!(cache_raw.contains("acme/chat-404"));
        assert!(cache_raw.to_ascii_lowercase().contains("unsupported"));

        // Restarting applies cached Unsupported without firing another POST /chat/completions (Mock::expect(1)).
        let restarted = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path,
            Arc::new(Mutex::new(Ok(Some("sk-probe-secret".into())))),
        );
        crate::async_rt::block_on(async {
            restarted
                .sessions()
                .connect_probe(restarted.event_log())
                .await;
        });
        let restarted_model = restarted
            .bootstrap()
            .models
            .into_iter()
            .find(|m| m.id == "acme/chat-404")
            .unwrap();
        assert_eq!(
            restarted_model.tool_support_status,
            skarn_protocol::ToolSupportStatusDto::Unsupported
        );
    }

    #[test]
    fn search_mentions_discovers_workspace_files_skills_and_handles_scratch_mode() {
        let temp = tempfile::tempdir().expect("tempdir");
        let settings_path = temp.path().join("settings.json");
        let state = SkarnRuntime::from_settings_path(settings_path);

        // Scratch / No Project mode returns empty workspace files without failing.
        let scratch_res = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::SearchMentions {
                    query: "bridge".into(),
                    limit: Some(25),
                },
            ))
            .expect("SearchMentions succeeds in scratch mode");
        match scratch_res {
            CommandResultDto::Mentions(result) => {
                assert!(!result.has_workspace);
                assert!(
                    result.items.iter().all(|item| {
                        item.kind != skarn_protocol::MentionEntryKindDto::File
                            && item.kind != skarn_protocol::MentionEntryKindDto::Folder
                    }),
                    "Scratch mode must never return file/folder mentions"
                );
            }
            other => panic!("unexpected result: {other:?}"),
        }

        // Open real workspace with gitignore, source file, and .agents/skills/*/SKILL.md
        let workspace_dir = temp.path().join("project");
        std::fs::create_dir_all(workspace_dir.join("src")).unwrap();
        std::fs::create_dir_all(workspace_dir.join(".agents/skills/check-skill")).unwrap();
        std::fs::write(workspace_dir.join(".gitignore"), "ignored.log\n").unwrap();
        std::fs::write(workspace_dir.join("src/bridge.rs"), "pub fn ping() {}\n").unwrap();
        std::fs::write(workspace_dir.join("ignored.log"), "secret\n").unwrap();
        std::fs::write(
            workspace_dir.join(".agents/skills/check-skill/SKILL.md"),
            "---\nname: check-skill\ndescription: Verify skill discovery\n---\nAlways check types.\n",
        )
        .unwrap();

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SelectProject {
                    path: workspace_dir.to_string_lossy().into_owned(),
                },
            ))
            .expect("SelectProject succeeds");

        let boot = state.bootstrap();
        assert!(
            boot.available_skills.iter().any(|s| s.name == "check-skill"
                && s.description.as_deref() == Some("Verify skill discovery")),
            "BootstrapState.available_skills should surface workspace skills"
        );

        let ws_res = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::SearchMentions {
                    query: "bridge".into(),
                    limit: Some(25),
                },
            ))
            .expect("SearchMentions succeeds in workspace mode");
        match ws_res {
            CommandResultDto::Mentions(result) => {
                assert!(result.has_workspace);
                assert!(result.items.iter().any(|item| item.path == "src/bridge.rs"));
                assert!(
                    !result
                        .items
                        .iter()
                        .any(|item| item.path.contains("ignored.log")),
                    ".gitignore entries must stay excluded"
                );
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[test]
    fn set_startup_mode_and_keep_running_in_tray_persist_and_project_on_bootstrap() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let state = SkarnRuntime::from_settings_path(settings_path.clone());

        let initial = state.bootstrap();
        assert_eq!(
            initial.startup_mode,
            skarn_protocol::StartupMode::EditorSplit
        );
        assert_eq!(initial.last_active_surface, "editor");
        assert!(!initial.keep_running_in_tray);

        let after_mode = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetStartupMode {
                    mode: skarn_protocol::StartupMode::AgentsStandalone,
                },
            ))
            .expect("SetStartupMode succeeds");
        assert_eq!(
            after_mode.startup_mode,
            skarn_protocol::StartupMode::AgentsStandalone
        );
        assert_eq!(
            after_mode.settings.startup_mode,
            skarn_protocol::StartupMode::AgentsStandalone
        );

        let persisted = skarn_settings::Settings::load_from(&settings_path).expect("load settings");
        assert_eq!(
            persisted.startup_mode,
            skarn_protocol::StartupMode::AgentsStandalone
        );
        assert!(matches!(
            state.events_after(0).last().map(|e| &e.payload),
            Some(FrontendEvent::BootstrapState(snap))
                if snap.startup_mode == skarn_protocol::StartupMode::AgentsStandalone
        ));

        let after_tray = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetKeepRunningInTray { enabled: true },
            ))
            .expect("SetKeepRunningInTray(true) succeeds");
        assert!(after_tray.keep_running_in_tray);
        let persisted = skarn_settings::Settings::load_from(&settings_path).expect("load settings");
        assert!(persisted.keep_running_in_tray);
        assert_eq!(
            persisted.startup_mode,
            skarn_protocol::StartupMode::AgentsStandalone
        );

        let seq_before_disable = state.log.snapshot_sequence();
        let after_disable = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetKeepRunningInTray { enabled: false },
            ))
            .expect("SetKeepRunningInTray(false) succeeds");
        assert!(!after_disable.keep_running_in_tray);
        let persisted = skarn_settings::Settings::load_from(&settings_path).expect("load settings");
        assert!(!persisted.keep_running_in_tray);
        assert!(matches!(
            state.events_after(seq_before_disable).last().map(|e| &e.payload),
            Some(FrontendEvent::BootstrapState(snap)) if !snap.keep_running_in_tray
        ));

        // Verify relaunching SkarnRuntime from disk restores the persisted values.
        let reloaded = SkarnRuntime::from_settings_path(settings_path);
        let reloaded_boot = reloaded.bootstrap();
        assert_eq!(
            reloaded_boot.startup_mode,
            skarn_protocol::StartupMode::AgentsStandalone
        );
        assert!(!reloaded_boot.keep_running_in_tray);
    }

    struct ReadyMockPlane {
        id: skarn_protocol::PlaneId,
        available: Arc<AtomicBool>,
    }

    impl crate::plane::ExecutionPlane for ReadyMockPlane {
        fn descriptor(&self) -> skarn_protocol::PlaneDescriptor {
            let available = self.available.load(Ordering::Acquire);
            skarn_protocol::PlaneDescriptor {
                id: self.id.clone(),
                kind: skarn_protocol::PlaneKind::CustomAcp,
                display_name: "Mock Ready Plane".into(),
                capabilities: skarn_protocol::PlaneCapabilities::default(),
                available,
                resolved_path: available.then(|| "/opt/mock/bin/mock".into()),
                auth_state: if available {
                    skarn_protocol::PlaneAuthState::Unknown
                } else {
                    skarn_protocol::PlaneAuthState::NotInstalled
                },
                models: Vec::new(),
                slash_commands: Vec::new(),
                account_label: None,
            }
        }

        fn start_turn(
            &self,
            _engine: &Arc<SessionEngine>,
            _request: crate::plane::PlaneTurnRequest,
        ) -> Result<(), ProtocolErrorDto> {
            Ok(())
        }

        fn cancel_turn(
            &self,
            _engine: &SessionEngine,
            _request: crate::plane::PlaneCancelRequest,
        ) -> Result<(), ProtocolErrorDto> {
            Ok(())
        }

        fn respond_approval(
            &self,
            _engine: &SessionEngine,
            _request: crate::plane::PlaneApprovalRequest,
        ) -> Result<(), ProtocolErrorDto> {
            Ok(())
        }
    }

    #[test]
    fn last_execution_plane_persists_without_ghost_session_and_routes_turn_one_with_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = tempfile::tempdir().expect("repo");
        let settings_path = dir.path().join("settings.json");
        let state = SkarnRuntime::from_settings_path(settings_path.clone());
        let mock_id = skarn_protocol::PlaneId::new("mock_ready_plane").unwrap();
        let mock_available = Arc::new(AtomicBool::new(true));
        state.sessions().planes().register(Arc::new(ReadyMockPlane {
            id: mock_id.clone(),
            available: Arc::clone(&mock_available),
        }));
        state.plane_updater().discovery_cache().replace(
            &mock_id,
            skarn_protocol::PlaneAuthState::Authenticated,
            Some("Example Pro".into()),
            vec![skarn_protocol::PlaneModelOptionDto {
                id: "mock-model-high".into(),
                display_name: "Mock Model (High)".into(),
                description: None,
                base_id: Some("mock-model".into()),
                effort: Some("high".into()),
                supported_efforts: Vec::new(),
                default_effort: None,
            }],
            Some("Loaded 1 model".into()),
        );

        // Saving last_execution_plane persists to settings.json with zero ghost sessions.
        let after_save = state
            .set_last_execution_plane(&mock_id)
            .expect("save last execution plane");
        assert_eq!(
            after_save.settings.last_execution_plane.as_deref(),
            Some("mock_ready_plane")
        );
        assert!(after_save.agent_sessions.is_empty());
        assert!(after_save.chat.sessions.is_empty());
        assert_eq!(state.effective_default_plane(), mock_id);

        // Reloading from disk preserves last_execution_plane (and falls back cleanly when unregistered).
        let reloaded = SkarnRuntime::from_settings_path(settings_path.clone());
        assert_eq!(
            reloaded
                .bootstrap()
                .settings
                .last_execution_plane
                .as_deref(),
            Some("mock_ready_plane")
        );
        assert_eq!(
            reloaded.effective_default_plane(),
            skarn_protocol::PlaneId::native_skarn()
        );

        // Open workspace and create session directly on chosen draft plane + model + effort.
        let open_env = RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: Some(state.bootstrap().core_instance_id),
            request_id: RequestId::new("req-open-ws").unwrap(),
            session_id: None,
            payload: FrontendCommand::OpenFolderAt {
                root: repo.path().to_string_lossy().into_owned(),
            },
        };
        let ws_id = state
            .dispatch(open_env)
            .expect("open workspace")
            .workspace
            .id;
        let create_env = RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: Some(ws_id.clone()),
            core_instance_id: Some(state.bootstrap().core_instance_id),
            request_id: RequestId::new("req-create-draft").unwrap(),
            session_id: None,
            payload: FrontendCommand::CreateSession {
                isolation: skarn_protocol::WorkspaceIsolation::Direct,
                base_ref: None,
                plane_id: Some(mock_id.clone()),
                model_id: Some("mock-model-high".into()),
                reasoning_effort: Some("high".into()),
            },
        };
        let created_id = match state
            .dispatch_result(create_env)
            .expect("create session on mock plane")
        {
            CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };
        let created_summary = state
            .bootstrap()
            .agent_sessions
            .into_iter()
            .find(|s| s.session_id == created_id)
            .expect("created session present");
        assert_eq!(created_summary.plane_id, mock_id);
        assert_eq!(created_summary.model.as_deref(), Some("mock-model-high"));
        assert_eq!(created_summary.reasoning_effort.as_deref(), Some("high"));

        // When plane transitions to AuthRequired, fallback returns native_skarn and ignores external model_id.
        state.plane_updater().discovery_cache().replace(
            &mock_id,
            skarn_protocol::PlaneAuthState::AuthRequired,
            Some("Stale Label".into()),
            vec![skarn_protocol::PlaneModelOptionDto {
                id: "stale-model".into(),
                display_name: "Stale".into(),
                description: None,
                base_id: None,
                effort: None,
                supported_efforts: Vec::new(),
                default_effort: None,
            }],
            Some("Sign-in required".into()),
        );
        let enriched = state.plane_descriptor(&mock_id).expect("descriptor");
        assert_eq!(
            enriched.auth_state,
            skarn_protocol::PlaneAuthState::AuthRequired
        );
        assert_eq!(enriched.account_label, None);
        assert!(enriched.models.is_empty());
        assert_eq!(
            state.effective_default_plane(),
            skarn_protocol::PlaneId::native_skarn()
        );

        let fallback_env = RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: Some(ws_id),
            core_instance_id: Some(state.bootstrap().core_instance_id),
            request_id: RequestId::new("req-create-fallback").unwrap(),
            session_id: None,
            payload: FrontendCommand::CreateSession {
                isolation: skarn_protocol::WorkspaceIsolation::Direct,
                base_ref: None,
                plane_id: Some(mock_id),
                model_id: Some("mock-model-high".into()),
                reasoning_effort: None,
            },
        };
        let fallback_id = match state
            .dispatch_result(fallback_env)
            .expect("create fallback session")
        {
            CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };
        let fallback_summary = state
            .bootstrap()
            .agent_sessions
            .into_iter()
            .find(|s| s.session_id == fallback_id)
            .expect("fallback session present");
        assert_eq!(
            fallback_summary.plane_id,
            skarn_protocol::PlaneId::native_skarn()
        );
        assert_ne!(fallback_summary.model.as_deref(), Some("mock-model-high"));

        // Invalid plane id rejected cleanly without modifying settings.
        let bad_err = state
            .apply_settings_update(
                SettingsPatchDto {
                    last_execution_plane: Some("bad\nid".into()),
                    ..Default::default()
                },
                None,
            )
            .expect_err("invalid plane id must be rejected");
        assert_eq!(bad_err.code, "invalid_settings_plane");

        // Clearing with empty string resets last_execution_plane to None.
        let cleared = state
            .apply_settings_update(
                SettingsPatchDto {
                    last_execution_plane: Some(String::new()),
                    ..Default::default()
                },
                None,
            )
            .expect("clear last execution plane");
        assert_eq!(cleared.settings.last_execution_plane, None);
        mock_available.store(false, Ordering::Release);
    }

    #[test]
    fn authenticated_antigravity_usage_guard_never_emits_login_prompt() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = SkarnRuntime::from_settings_path(dir.path().join("settings.json"));
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        // Register an available mock Antigravity descriptor so the test is Linux-safe even without `agy` installed.
        let available = Arc::new(AtomicBool::new(true));
        state.sessions().planes().register(Arc::new(ReadyMockPlane {
            id: agy_id.clone(),
            available,
        }));
        state.plane_updater().apply_antigravity_probe_result(
            &state.event_log(),
            &agy_id,
            crate::plane_discovery::AgyAcpProbeResult::Authenticated {
                account_label: Some("Google AI Pro · Trial".into()),
                models: Vec::new(),
                slash_commands: Vec::new(),
            },
            None,
        );

        let stale_auth_snap = skarn_protocol::PlaneUsageSnapshotDto {
            plane_id: agy_id.clone(),
            status: skarn_protocol::PlaneUsageStatus::AuthRequired,
            groups: Vec::new(),
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: Some(1_766_910_000),
            note: Some("Run `agy acp --login` to view quota".to_owned()),
        };
        let guarded = state.guard_plane_usage_snapshot(stale_auth_snap);
        assert_eq!(
            guarded.status,
            skarn_protocol::PlaneUsageStatus::Unavailable
        );
        assert!(guarded.groups.is_empty());
        assert_eq!(guarded.plan_label.as_deref(), Some("Google AI Pro · Trial"));
        assert_eq!(
            guarded.note.as_deref(),
            Some("Quota meter unavailable in isolated ACP mode")
        );
        assert!(!guarded
            .note
            .as_deref()
            .unwrap_or_default()
            .contains("agy acp --login"));
    }

    #[test]
    fn authenticated_isolated_antigravity_usage_passes_zero_percent_and_weekly_windows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = SkarnRuntime::from_settings_path(dir.path().join("settings.json"));
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let available = Arc::new(AtomicBool::new(true));
        state.sessions().planes().register(Arc::new(ReadyMockPlane {
            id: agy_id.clone(),
            available,
        }));
        state.plane_updater().apply_antigravity_probe_result(
            &state.event_log(),
            &agy_id,
            crate::plane_discovery::AgyAcpProbeResult::Authenticated {
                account_label: Some("Example AI Pro · Trial".into()),
                models: Vec::new(),
                slash_commands: Vec::new(),
            },
            None,
        );

        let snap = skarn_protocol::PlaneUsageSnapshotDto {
            plane_id: agy_id,
            status: skarn_protocol::PlaneUsageStatus::Available,
            groups: vec![skarn_protocol::UsageGroupDto {
                name: Some("Gemini Models".into()),
                windows: vec![
                    skarn_protocol::UsageWindowDto::new(
                        skarn_protocol::UsageWindowKind::FiveHour,
                        "5h",
                        0.0,
                        Some(1_798_582_517),
                        None,
                    ),
                    skarn_protocol::UsageWindowDto::new(
                        skarn_protocol::UsageWindowKind::Weekly,
                        "7d",
                        33.44,
                        Some(1_799_076_530),
                        None,
                    ),
                ],
            }],
            credits_label: None,
            plan_label: Some("Example AI Pro · Trial".into()),
            updated_at_epoch_secs: Some(1_798_582_200),
            note: None,
        };
        let guarded = state.guard_plane_usage_snapshot(snap.clone());
        assert_eq!(guarded.status, skarn_protocol::PlaneUsageStatus::Available);
        assert_eq!(
            guarded.plan_label.as_deref(),
            Some("Example AI Pro · Trial")
        );
        assert_eq!(guarded.note, None);
        assert_eq!(guarded.groups.len(), 1);
        assert_eq!(guarded.groups[0].windows.len(), 2);
        assert!((guarded.groups[0].windows[0].remaining_percent - 0.0).abs() < 0.01);
        assert!((guarded.groups[0].windows[1].remaining_percent - 33.44).abs() < 0.01);
    }

    #[test]
    fn mask_key_handles_non_ascii_and_short_keys_without_panicking() {
        assert_eq!(mask_key(""), "••••");
        assert_eq!(mask_key("abcd"), "••••");
        assert_eq!(mask_key("12345678"), "••••");
        assert_eq!(mask_key("é€abcdefghij"), "é€ab••••ghij");
        assert_eq!(mask_key("🔑🚀🔥✨abcde"), "🔑🚀🔥✨••••bcde");
        assert_eq!(mask_key("日本語テスト文字列1234567890"), "日本語テ••••7890");
    }
}
