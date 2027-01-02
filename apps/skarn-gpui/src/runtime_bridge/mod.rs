//! Shell-agnostic `SkarnRuntime` <-> GPUI bridge.
//!
//! Boots `Arc<SkarnRuntime>` on `skarn_runtime::async_rt`, subscribes to its
//! broadcast `RuntimeEvent` stream, and pushes state updates into GPUI entities
//! via `AsyncApp::update(...)` + `cx.notify()` with zero polling loops.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{AsyncApp, Context, PathPromptOptions, Task, WeakEntity};
use serde::{Deserialize, Serialize};
use skarn_protocol::{
    ActionClassDto, AgentModeDto, AgentPhase, AgentSessionLiveDto, AgentSessionSummaryDto,
    AgentTimelineEventDto, AgentsSnapshotDto, ApiKeyStatusDto, ApprovalId, ApprovalNeededDto,
    AttachmentDto, BootstrapState, BufferId, BufferSnapshotDto, CommandResultDto, DecisionDto,
    DecisionTraceDto, DiagnosticDto, DiagnosticSeverity, FileTreeDto, FrontendCommand,
    FrontendEvent, GitStatusDto, LspServerStateDto, MentionCandidateDto, MessageImageAttachmentDto,
    ModelDto, ProtocolErrorDto, ReasoningCapabilityDto, ReasoningKindDto, RequestEnvelope,
    RequestId, ScopedGrantDto, SessionId, SettingsPatchDto, SkillSourceDto, StartupMode,
    SubagentActivityDto, SubagentPolicyDto, SubagentTerminalStatus, TextChange, TextPosition,
    TurnCheckpointSummaryDto, TurnId, WorkflowApprovalNeededDto, WorkflowRunDto, WorkflowSpecDto,
    WorkflowStatus, WorkspacePath, PROTOCOL_VERSION,
};
pub use skarn_runtime::sessions::{
    derive_session_title, is_placeholder_session_title, should_auto_retitle,
};
use skarn_runtime::{AgentsProjection, AppSurface, RuntimeEvent, SkarnRuntime};
use uuid::Uuid;

use crate::sound::{play_cue, SoundCue};
use crate::theme::{
    StudioTheme, ThemeVariant, EDITOR_AGENT_DOCK_WIDTH_PX, EDITOR_SIDEBAR_WIDTH_PX,
    SIDEBAR_WIDTH_PX,
};
use crate::toasts::{ToastQueue, ToastTone};
use crate::updates::{
    check_for_update, download_and_verify_update, install_verified_update, InstallOutcome,
    UpdateCheckResult, UpdateError, UpdateStatus,
};

mod activity;
mod agent_observers;
mod approvals;
mod bootstrap;
mod composer_actions;
mod context;
mod dock;
mod editor;
mod editor_commands;
mod event_dispatch;
mod file_preview;
mod git;
mod inspector;
mod inspector_commands;
mod model_selection;
mod plane_management;
mod plane_selection;
mod plane_status;
mod prompt_dispatch;
mod prompt_queue;
mod prompts;
mod protocol_events;
mod recovery;
mod session_state;
mod sessions;
mod settings;
mod sidebar;
mod startup;
mod subagent_events;
mod terminal;
mod transcript;
mod turn_events;
mod turn_summary;
mod updates;
mod workspace;
mod workspace_observers;

#[cfg(test)]
mod tests;

pub use context::*;
pub use editor::*;
use git::read_git_repo_entries;
pub use inspector::*;
pub use plane_status::MergedPlaneView;
pub use prompts::*;
pub use sidebar::*;
pub use startup::*;
pub use terminal::*;
pub use transcript::*;
pub use turn_summary::*;

fn default_true() -> bool {
    true
}

/// Coalescing window for high-frequency token streaming deltas (~60 Hz pacing).
pub const STREAM_COALESCE_MS: u64 = 16;

/// Duration a transient `"Loaded N model(s)"` success notice stays visible
/// after explicit manual refresh or fresh sign-in before auto-clearing.
pub const PLANE_REFRESH_SUCCESS_TTL: Duration = Duration::from_millis(3500);

/// Stale threshold (seconds) for cached active quota snapshots; matches
/// `skarn_runtime::plane_usage::USAGE_CACHE_TTL` (60s).
pub const PLANE_USAGE_STALE_AFTER_SECS: i64 =
    skarn_runtime::plane_usage::USAGE_CACHE_TTL.as_secs() as i64;

/// Returns `true` for transient model-load success notices (`"Loaded 1 model"`,
/// `"Loaded 8 models"`, etc.). Errors, warnings, and `"Refreshing…"` return `false`.
pub fn is_transient_model_load_status(status: &str) -> bool {
    let lower = status.trim().to_ascii_lowercase();
    lower.starts_with("loaded ") && lower.contains("model")
}

fn default_inspector_width_px() -> f32 {
    INSPECTOR_DEFAULT_WIDTH_PX
}

/// Persisted GPUI-local UI preferences stored atomically next to `settings.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct GpuiPreferences {
    default_view_mode: String,
    startup_surface: String,
    editor_right_dock_open: bool,
    sound_cues_enabled: bool,
    #[serde(default = "default_true")]
    rich_composer: bool,
    #[serde(default = "default_true")]
    auto_open_task_list: bool,
    #[serde(default = "default_inspector_width_px")]
    inspector_width_px: f32,
    check_updates_on_startup: bool,
    recent_workspaces: Vec<String>,
    last_workspace: Option<PathBuf>,
}

impl Default for GpuiPreferences {
    fn default() -> Self {
        Self {
            default_view_mode: String::new(),
            startup_surface: String::new(),
            editor_right_dock_open: true,
            sound_cues_enabled: true,
            rich_composer: true,
            auto_open_task_list: true,
            inspector_width_px: INSPECTOR_DEFAULT_WIDTH_PX,
            check_updates_on_startup: true,
            recent_workspaces: Vec::new(),
            last_workspace: None,
        }
    }
}

impl GpuiPreferences {
    fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        skarn_settings::write_atomic(path, &bytes).map_err(|e| e.to_string())
    }
}

fn default_gpui_prefs_path(runtime: &SkarnRuntime) -> Option<PathBuf> {
    runtime
        .preferences_path()
        .and_then(|p| p.parent())
        .map(|dir| dir.join("gpui-preferences.json"))
        .or_else(|| {
            skarn_settings::Settings::settings_dir()
                .ok()
                .map(|dir| dir.join("gpui-preferences.json"))
        })
}

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub(crate) enum ProviderOperation {
    Connect,
    Disconnect,
}

/// Live GPUI entity bridging `Arc<SkarnRuntime>` and the Standalone Agents UI.
/// Aggregate working-tree + index diff stats for the composer micro-bar & Workspace HUD.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WorkingTreeDiffStats {
    pub files: usize,
    pub additions: usize,
    pub deletions: usize,
}

impl WorkingTreeDiffStats {
    pub fn is_dirty(self) -> bool {
        self.files > 0 || self.additions > 0 || self.deletions > 0
    }
}

pub struct RuntimeBridge {
    runtime: Arc<SkarnRuntime>,
    gpui_prefs_path: Option<PathBuf>,
    pub bootstrap: BootstrapState,
    pub snapshot: AgentsSnapshotDto,
    projection: AgentsProjection,
    pub active_session_id: Option<SessionId>,
    pub unread_sessions: HashSet<SessionId>,
    pub theme_variant: ThemeVariant,
    pub local_only: bool,
    pub view_mode: TranscriptViewMode,
    pub default_view_mode: TranscriptViewMode,
    pub startup_surface: StartupSurface,
    pub recent_workspaces: Vec<String>,
    pub last_workspace: Option<PathBuf>,
    folder_picker_hook: Option<FolderPickerHook>,
    pub sidebar_open: bool,
    pub sidebar_auto_collapsed_by_inspector: bool,
    pub sidebar_search: String,
    pub settings_open: bool,
    pub settings_tab: SettingsTab,
    /// Optional plane id to expand/focus when opening `SettingsTab::Providers`.
    pub settings_focused_plane: Option<skarn_protocol::PlaneId>,
    pub(crate) provider_operation: Option<ProviderOperation>,
    pub provider_feedback: Option<Result<String, String>>,
    pub selected_model_id: Option<String>,
    /// Draft execution plane selected while `active_session_id == None` (empty welcome screen).
    /// Always validated against live merged plane readiness on read.
    pub draft_plane_id: Option<skarn_protocol::PlaneId>,
    /// Draft model id selected while `active_session_id == None`.
    pub draft_model_id: Option<String>,
    pub last_model_by_plane: HashMap<skarn_protocol::PlaneId, String>,
    /// Last user-selected valid reasoning effort remembered per `(plane_id, model_id)`.
    pub last_effort_by_plane_model: HashMap<(skarn_protocol::PlaneId, String), String>,
    /// Draft reasoning effort selected while `active_session_id == None`.
    pub draft_reasoning_effort: Option<String>,
    pub permission_mode: AgentModeDto,
    pub work_mode: ComposerWorkMode,
    pub approved_plan_ids: HashSet<String>,
    /// Guard set of approval/question IDs already resolved or pruned locally so
    /// racing runtime snapshots or local projection hydrations can never resurrect them.
    pub resolved_approval_ids: HashSet<ApprovalId>,
    pub steering_notes: HashMap<SessionId, Vec<SteeringNote>>,
    pub queued_prompts: HashMap<SessionId, Vec<QueuedPrompt>>,
    pub paused_queue_sessions: HashSet<SessionId>,
    pub user_cancelled_sessions: HashSet<SessionId>,
    pending_composer_draft: Option<ComposerDraftRestore>,
    pub trust_banner_dismissed_for: Option<String>,
    pub pending_untrusted_recovery: Option<PendingUntrustedRecovery>,
    pub dismissed_turn_error_for: Option<(SessionId, String)>,
    pub relinked_missing_folder_sessions: HashMap<SessionId, String>,
    pub answered_questions: HashMap<SessionId, Vec<AnsweredQuestionReceipt>>,
    pub last_error: Option<String>,
    pub plane_usage: BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUsageSnapshotDto>,
    pub plane_usage_refreshing: HashSet<skarn_protocol::PlaneId>,
    pub plane_updates: BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUpdateInfoDto>,
    pub plane_updates_checking: bool,
    pub plane_installs: BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneInstallState>,
    pub plane_login_pending: HashSet<skarn_protocol::PlaneId>,
    /// Tracks the last auto-opened OAuth URL per plane across all windows so
    /// re-renders and dual `SettingsModalView` instances never open duplicate tabs.
    pub opened_plane_login_urls: BTreeMap<skarn_protocol::PlaneId, String>,
    #[cfg(test)]
    pub(crate) login_url_open_history: Vec<String>,
    pub plane_models_refreshing: HashSet<skarn_protocol::PlaneId>,
    pub plane_refresh_status: BTreeMap<skarn_protocol::PlaneId, String>,
    manual_model_refresh_pending: HashSet<skarn_protocol::PlaneId>,
    plane_awaiting_first_auth_notice: HashSet<skarn_protocol::PlaneId>,
    plane_refresh_notice_gen: BTreeMap<skarn_protocol::PlaneId, u64>,
    next_plane_refresh_notice_gen: u64,
    plane_refresh_notice_tasks: BTreeMap<skarn_protocol::PlaneId, Task<()>>,
    pub plane_redetecting: bool,
    pub plane_auth_required: HashSet<skarn_protocol::PlaneId>,
    pub git_op_in_flight: bool,
    pub last_editor_handoff_path: Option<String>,

    // Dual-window IDE workbench state (shared across AgentsWindow & EditorWindow)
    pub file_tree: FileTreeDto,
    pub file_tree_revision: u64,
    pub open_buffers: Vec<BufferSnapshotDto>,
    pub active_buffer_id: Option<BufferId>,
    pub open_tabs: Vec<EditorTabKind>,
    pub active_tab: Option<EditorTabKind>,
    pub git_status: GitStatusDto,
    pub git_entries: Vec<skarn_git::FileStatus>,
    pub git_branch: Option<String>,
    pub git_is_repo: bool,
    pub git_diff_stats: WorkingTreeDiffStats,
    pub git_feedback: Option<Result<String, String>>,
    pub diffs: HashMap<(String, bool), ActiveDiffState>,
    pub diagnostics: Vec<DiagnosticDto>,
    pub lsp_servers: Vec<LspServerStateDto>,
    pub quick_open_visible: bool,
    pub command_palette_open: bool,
    pub agents_changes_open: bool,
    pub overview_popover_open: bool,
    pub inspector_overview_mode: bool,
    pub inspector_open: bool,
    pub inspector_tab: InspectorTab,
    pub inspector_width_px: f32,
    pub inspector_expanded: bool,
    pub inspector_resizing: bool,
    pub inspector_drag_start_x: f32,
    pub inspector_drag_start_width: f32,
    pub inspector_pinned_closed_sessions: HashSet<SessionId>,
    pub auto_surface_inspector_pending: bool,
    pub last_auto_opened_task_turn_key: HashMap<SessionId, String>,
    pub last_seen_task_count: HashMap<SessionId, usize>,
    pub last_seen_task_fingerprint: HashMap<SessionId, u64>,
    pub focused_subagent_id: Option<String>,
    pub subagents: BTreeMap<String, SubagentCardState>,
    pub subagent_order: Vec<String>,
    /// Latest event-driven ACP swarm goal `(title, line)` per parent session.
    pub swarm_goals: HashMap<SessionId, (Option<String>, Option<String>)>,
    pub agents_selected_diff: Option<(String, bool)>,
    pub file_preview: Option<FilePreviewState>,
    pub file_preview_revision: u64,
    pub editor_left_sidebar_open: bool,
    pub editor_left_tab: EditorLeftTab,
    pub editor_right_dock_open: bool,
    pub editor_left_width_px: f32,
    pub editor_right_width_px: f32,

    // Stage G5: Integrated terminal, workflows, decisions, toasts, sound cues, lazy live browser
    pub sound_cues_enabled: bool,
    pub rich_composer_enabled: bool,
    pub auto_open_task_list: bool,
    // Stage G6: Native GPUI auto-updater preferences & state
    pub check_updates_on_startup: bool,
    pub update_status: UpdateStatus,
    pub frame_timing_hud_visible: bool,
    pub frame_telemetry: Arc<crate::ui::motion::FrameTelemetry>,
    pub live_sidebar_width_bits: std::sync::atomic::AtomicU32,
    pub window_focused: bool,
    pub toasts: ToastQueue,
    pub agents_sidebar_tab: AgentsSidebarTab,
    pub pending_terminal_focus: bool,
    pub bottom_dock_open: bool,
    pub bottom_dock_tab: BottomDockTab,
    pub bottom_dock_height_px: f32,
    pub terminals: Vec<TerminalSessionBuffer>,
    pub active_terminal_id: Option<String>,
    pending_terminal_command: Option<String>,
    pub last_terminal_cols: u16,
    pub last_terminal_rows: u16,
    pub workflow_runs: Vec<WorkflowRunDto>,
    pub workflow_request_ids: HashMap<String, RequestId>,
    pub workflow_approvals: Vec<WorkflowApprovalNeededDto>,
    pub workflow_logs: HashMap<String, Vec<String>>,
    pub active_workflow_run_id: Option<String>,
    pub scoped_grants: Vec<ScopedGrantDto>,
    pub turn_checkpoints: Vec<TurnCheckpointSummaryDto>,
    pub decision_traces: Vec<DecisionTraceDto>,
    pub live_browser_open: bool,
    pub pending_composer_context: Option<String>,
    pub reply_target: Option<ComposerReplyTarget>,
    pub edit_target: Option<ComposerEditTarget>,
    pending_edit_load: Option<ComposerEditTarget>,
    pub pending_composer_focus: bool,
    #[cfg(test)]
    pub(crate) dispatched_prompts: Vec<String>,
    pub turn_timings: HashMap<SessionId, HashMap<String, TurnTiming>>,
    active_turn_anchor: HashMap<SessionId, (String, u64)>,
    pending_turn_start_ms: HashMap<SessionId, u64>,
    pub lightbox_image: Option<crate::image_preview_window::PreviewImageData>,

    // Cached runtime snapshots to keep render()/observer hot paths free of CredReadW,
    // %PATH% scans, and Path::is_dir() syscalls.
    cached_api_key_status: ApiKeyStatusDto,
    api_key_status_refresh_gen: u64,
    api_key_status_in_flight: bool,
    api_key_status_needs_recheck: bool,
    cached_planes: Vec<skarn_protocol::PlaneDescriptor>,
    cached_dir_exists: std::cell::RefCell<HashMap<String, bool>>,

    // Frame-paced coalesced streaming counters
    pub transcript_epoch: u64,
    pub streaming_delta_seq: u64,
    pub last_delta_only_session_id: Option<SessionId>,
    last_stream_message_id: Option<String>,
    stream_flush_scheduled: bool,
    has_pending_stream_deltas: bool,
    pending_delta_session: Option<SessionId>,
    turn_timer_running: bool,

    _event_task: Task<()>,
    _boot_probe_task: Task<()>,
    _api_key_status_task: Task<()>,
    _connect_task: Task<()>,
    _toast_task: Task<()>,
    _update_task: Task<()>,
    _turn_timer_task: Task<()>,
    _stream_flush_task: Task<()>,
}

impl RuntimeBridge {
    /// Refresh cached execution-plane and directory-existence snapshots.
    /// Never call from `render()` or `cx.observe()`.
    ///
    /// Note: `cached_api_key_status` is intentionally NOT refreshed here because
    /// `runtime.api_key_status()` queries the OS keyring (D-Bus Secret Service on
    /// Linux), which can block the GPUI UI thread for seconds. Use
    /// [`Self::refresh_api_key_status_async`] after startup or key mutations.
    pub fn refresh_runtime_caches(&mut self) {
        self.cached_planes = self.runtime.available_planes();
        self.cached_dir_exists.borrow_mut().clear();
    }

    /// Refresh `cached_api_key_status` off the GPUI UI thread.
    ///
    /// Deduplicates in-flight calls so a slow/locked D-Bus Secret Service prompt
    /// never piles up worker threads, and uses a generation counter so a stale
    /// response can never overwrite a newer post-mutation refresh.
    pub fn refresh_api_key_status_async(&mut self, cx: &mut Context<Self>) {
        self.api_key_status_refresh_gen = self.api_key_status_refresh_gen.wrapping_add(1);
        if self.api_key_status_in_flight {
            self.api_key_status_needs_recheck = true;
            return;
        }
        self.api_key_status_in_flight = true;
        self.api_key_status_needs_recheck = false;
        let gen = self.api_key_status_refresh_gen;
        let runtime = Arc::clone(&self.runtime);
        self._api_key_status_task =
            cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                let status = cx
                    .background_executor()
                    .spawn(async move { runtime.api_key_status() })
                    .await;
                let _ = this.update(cx, |bridge, cx| {
                    bridge.api_key_status_in_flight = false;
                    if bridge.api_key_status_refresh_gen == gen {
                        bridge.cached_api_key_status = status;
                        cx.notify();
                    }
                    if bridge.api_key_status_needs_recheck {
                        bridge.api_key_status_needs_recheck = false;
                        bridge.refresh_api_key_status_async(cx);
                    }
                });
            });
    }

    fn dir_exists_cached(&self, path: &str) -> bool {
        if let Some(&exists) = self.cached_dir_exists.borrow().get(path) {
            return exists;
        }
        let exists = Path::new(path).is_dir();
        let mut cache = self.cached_dir_exists.borrow_mut();
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(path.to_string(), exists);
        exists
    }

    pub fn resync_from_runtime(&mut self) {
        self.refresh_runtime_caches();
        let prev_startup_mode = self.bootstrap.startup_mode;
        self.bootstrap = self.runtime.bootstrap();
        if self.bootstrap.startup_mode != prev_startup_mode {
            self.startup_surface = StartupSurface::from_startup_mode(
                self.bootstrap.startup_mode,
                &self.bootstrap.last_active_surface,
            );
        }
        self.turn_checkpoints = self.bootstrap.turn_checkpoints.clone();
        for (pid, snap) in &self.bootstrap.plane_usage {
            self.plane_usage.insert(pid.clone(), snap.clone());
        }
        let updates = self.bootstrap.plane_updates.clone();
        self.apply_plane_updates_metadata(&updates, None);
        self.plane_updates = updates;
        self.prune_opened_login_urls();
        self.plane_updates_checking = self
            .plane_updates
            .values()
            .any(|u| u.state == skarn_protocol::PlaneUpdateState::Checking);
        self.plane_installs = self.bootstrap.plane_installs.clone();
        self.sync_cached_planes_from_updates();
        self.theme_variant = ThemeVariant::from_settings_key(&self.bootstrap.settings.theme);
        self.local_only = self.bootstrap.settings.local_only;
        self.sync_workspace_from_bootstrap();
        self.snapshot = self.runtime.agents_snapshot();
        self.projection.hydrate(&mut self.snapshot.sessions);
        let prev_sid = self.active_session_id.clone();
        self.active_session_id = self
            .snapshot
            .selected_session_id
            .clone()
            .or_else(|| self.snapshot.sessions.first().map(|s| s.session_id.clone()));
        if self.active_session_id != prev_sid {
            self.clear_reply_state();
        }
        if let Some(active) = self.active_session() {
            if let Some(model_id) = &active.model_id {
                self.selected_model_id = Some(model_id.clone());
            }
        } else {
            self.selected_model_id = self.bootstrap.active_model_id.clone();
            if let Some(ref pid) = self.draft_plane_id {
                if !self.merged_plane(pid).is_some_and(|m| m.is_ready()) {
                    self.draft_plane_id = None;
                    self.draft_model_id = None;
                    self.draft_reasoning_effort = None;
                }
            } else {
                self.draft_plane_id = self
                    .persisted_last_execution_plane_id()
                    .filter(|pid| self.merged_plane(pid).is_some_and(|m| m.is_ready()));
            }
        }
        self.seed_task_auto_open_state();
        self.prune_resolved_approvals();
        self.transcript_epoch = self.transcript_epoch.wrapping_add(1);
    }

    pub fn active_session(&self) -> Option<&AgentSessionLiveDto> {
        let sid = self.active_session_id.as_ref()?;
        self.snapshot.sessions.iter().find(|s| &s.session_id == sid)
    }

    fn next_request_id() -> RequestId {
        RequestId::new(format!("req_{}", Uuid::new_v4().simple()))
            .expect("uuid request id is valid")
    }

    fn envelope(
        &self,
        payload: FrontendCommand,
        session_id: Option<SessionId>,
    ) -> RequestEnvelope<FrontendCommand> {
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: Some(self.bootstrap.workspace.id.clone()),
            core_instance_id: Some(self.runtime.core_instance_id()),
            request_id: Self::next_request_id(),
            session_id,
            payload,
        }
    }

    fn record_result(&mut self, res: Result<skarn_protocol::CommandResultDto, ProtocolErrorDto>) {
        if let Err(err) = res {
            if is_untrusted_error(&err.code, &err.message) {
                self.trigger_untrusted_recovery(
                    "Trust this workspace to allow file edits and commands",
                    None,
                );
            }
            self.last_error = Some(err.message);
        } else {
            self.last_error = None;
        }
    }
}

/// Lock-free atomic progress relay forwarding `download_and_verify_update` byte counts
/// from the background Tokio task to the GPUI thread without spawning idle timers.
pub(crate) struct UpdateDownloadProgress {
    downloaded: std::sync::atomic::AtomicU64,
    total: std::sync::atomic::AtomicU64,
    done: std::sync::atomic::AtomicBool,
}

impl UpdateDownloadProgress {
    pub(crate) fn new(initial_total: u64) -> Self {
        Self {
            downloaded: std::sync::atomic::AtomicU64::new(0),
            total: std::sync::atomic::AtomicU64::new(initial_total),
            done: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(crate) fn callback(self: &Arc<Self>) -> impl Fn(u64, u64) + Send + Sync + 'static {
        let state = Arc::clone(self);
        move |downloaded, total| {
            state
                .downloaded
                .store(downloaded, std::sync::atomic::Ordering::Relaxed);
            if total > 0 {
                state
                    .total
                    .store(total, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn snapshot(&self) -> (u64, u64) {
        (
            self.downloaded.load(std::sync::atomic::Ordering::Relaxed),
            self.total.load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    pub(crate) fn mark_done(&self) {
        self.done.store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn is_done(&self) -> bool {
        self.done.load(std::sync::atomic::Ordering::Acquire)
    }
}
