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

mod agent_observers;
mod bootstrap;
mod context;
mod editor;
mod inspector;
mod plane_management;
mod plane_selection;
mod plane_status;
mod prompts;
mod session_state;
mod sidebar;
mod startup;
mod terminal;
mod transcript;
mod turn_events;
mod turn_summary;
mod workspace_observers;

#[cfg(test)]
mod tests;

pub use context::*;
pub use editor::*;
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
    pub is_provider_connecting: bool,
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
    /// Returns `true` when callers should emit an immediate `cx.notify()`.
    /// High-frequency `TurnDelta`-only batches are coalesced on a smooth ~50ms frame cadence.
    pub(crate) fn apply_runtime_events(
        &mut self,
        events: Vec<RuntimeEvent>,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut needs_snapshot = false;
        let mut needs_bootstrap = false;
        let mut turn_activity_seen = false;
        let mut delta_only = !events.is_empty();
        let mut terminal_only = !events.is_empty();
        let mut delta_session: Option<SessionId> = None;
        let mut starts_new_message = false;
        let mut queue_actions: Vec<(SessionId, bool)> = Vec::new();

        for event in &events {
            if !matches!(event, RuntimeEvent::TurnDelta { .. }) {
                delta_only = false;
            }
            if !matches!(
                event,
                RuntimeEvent::Protocol {
                    envelope: skarn_protocol::EventEnvelope {
                        payload: FrontendEvent::TerminalCreated(_)
                            | FrontendEvent::TerminalOutput(_)
                            | FrontendEvent::TerminalExited(_),
                        ..
                    },
                    ..
                }
            ) {
                terminal_only = false;
            }
            match event {
                RuntimeEvent::TurnDelta { envelope } => {
                    self.projection.apply(envelope);
                    if let Some(sid) = &envelope.session_id {
                        if let FrontendEvent::ChatDelta(delta) = &envelope.payload {
                            let msg_id = delta.message_id.as_str();
                            if delta.sequence <= 1
                                || self.last_stream_message_id.as_deref() != Some(msg_id)
                            {
                                starts_new_message = true;
                                self.last_stream_message_id = Some(msg_id.to_string());
                            }
                            self.record_turn_event_timing(sid, delta.turn_id.as_str(), false);
                            turn_activity_seen = true;
                            delta_session = Some(sid.clone());
                        }
                        if self.active_session_id.as_ref() != Some(sid) {
                            self.unread_sessions.insert(sid.clone());
                        }
                    }
                }
                RuntimeEvent::TurnDone { envelope } => {
                    self.projection.apply(envelope);
                    if let Some(sid) = &envelope.session_id {
                        match &envelope.payload {
                            FrontendEvent::AgentTurnDone(done) => {
                                self.record_turn_event_timing(sid, done.turn_id.as_str(), true);
                                self.active_turn_anchor.remove(sid);
                                self.pending_turn_start_ms.remove(sid);
                                self.last_stream_message_id = None;
                                let user_cancelled = self.user_cancelled_sessions.remove(sid);
                                let completed_normally =
                                    done.completed && done.error.is_none() && !user_cancelled;
                                queue_actions.push((sid.clone(), completed_normally));
                                if let Some(pid) = self
                                    .snapshot
                                    .sessions
                                    .iter()
                                    .find(|s| &s.session_id == sid)
                                    .map(|s| s.plane_id.clone())
                                {
                                    if !pid.is_native_skarn() {
                                        if done.error.as_ref().is_some_and(|e| {
                                            e.is_auth_error || e.code == "cli_auth_required"
                                        }) {
                                            self.plane_auth_required.insert(pid.clone());
                                            if let Some(info) = self.plane_updates.get_mut(&pid) {
                                                info.auth_state =
                                                    skarn_protocol::PlaneAuthState::AuthRequired;
                                                info.account_label = None;
                                                info.available_models.clear();
                                            }
                                            self.sync_cached_planes_from_updates();
                                        } else if done.completed {
                                            self.plane_auth_required.remove(&pid);
                                            if let Some(info) = self.plane_updates.get_mut(&pid) {
                                                if info.auth_state
                                                    == skarn_protocol::PlaneAuthState::AuthRequired
                                                {
                                                    info.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
                                                }
                                            }
                                            self.sync_cached_planes_from_updates();
                                        }
                                    }
                                }
                            }
                            FrontendEvent::ChatFailed(fail) => {
                                self.record_turn_event_timing(sid, fail.turn_id.as_str(), true);
                                self.active_turn_anchor.remove(sid);
                                self.pending_turn_start_ms.remove(sid);
                                self.last_stream_message_id = None;
                                self.user_cancelled_sessions.remove(sid);
                                queue_actions.push((sid.clone(), false));
                            }
                            FrontendEvent::ChatCompleted(done) => {
                                self.record_turn_event_timing(sid, done.turn_id.as_str(), true);
                                self.last_stream_message_id = None;
                                let user_cancelled = self.user_cancelled_sessions.remove(sid);
                                queue_actions.push((sid.clone(), !user_cancelled));
                            }
                            _ => {}
                        }
                        self.promote_unconsumed_steering_to_queue(sid);
                        if self.active_session_id.as_ref() != Some(sid) {
                            self.unread_sessions.insert(sid.clone());
                        }
                    }
                    if !self.window_focused {
                        self.push_toast(
                            ToastTone::Ok,
                            "Agent turn completed",
                            Some(self.active_session_title()),
                            Some(SoundCue::TurnComplete),
                            cx,
                        );
                    }
                    needs_snapshot = true;
                }
                RuntimeEvent::AgentStateChanged { envelope } => {
                    self.projection.apply(envelope);
                    if let Some(sid) = &envelope.session_id {
                        if let FrontendEvent::AgentStateChanged(st) = &envelope.payload {
                            let is_done = matches!(st.state, AgentPhase::Done);
                            self.record_turn_event_timing(sid, st.turn_id.as_str(), is_done);
                            if !is_done {
                                turn_activity_seen = true;
                            }
                        }
                    }
                    needs_snapshot = true;
                }
                RuntimeEvent::PlaneLaunchStateChanged { envelope } => {
                    self.projection.apply(envelope);
                    if let FrontendEvent::PlaneLaunchStateChanged { launch_state, .. } =
                        &envelope.payload
                    {
                        if launch_state.is_some() {
                            turn_activity_seen = true;
                        }
                    }
                    needs_snapshot = true;
                }
                RuntimeEvent::ApprovalRequested { envelope } => {
                    let already_resolved = matches!(
                        &envelope.payload,
                        FrontendEvent::ApprovalNeeded(a)
                            if self.resolved_approval_ids.contains(&a.approval_id)
                    );
                    if !already_resolved {
                        self.projection.apply(envelope);
                        let detail = match &envelope.payload {
                            FrontendEvent::ApprovalNeeded(a) => {
                                if let Some(sa_id) = a.subagent_id.as_deref() {
                                    if let Some(entry) = self.subagents.get_mut(sa_id) {
                                        entry.awaiting_approval = true;
                                        entry.summary_line = Some("Waiting approval".to_string());
                                    }
                                }
                                Some(format!("{}: {}", a.tool_name, a.path_or_command))
                            }
                            _ => None,
                        };
                        self.push_toast(
                            ToastTone::Warn,
                            "Approval required",
                            detail,
                            Some(SoundCue::ApprovalRequired),
                            cx,
                        );
                        needs_snapshot = true;
                    }
                }
                RuntimeEvent::UserQuestionPrompt { envelope } => {
                    let already_resolved = matches!(
                        &envelope.payload,
                        FrontendEvent::ApprovalNeeded(q)
                            if self.resolved_approval_ids.contains(&q.approval_id)
                    );
                    if !already_resolved {
                        self.projection.apply(envelope);
                        if let FrontendEvent::ApprovalNeeded(q) = &envelope.payload {
                            let detail = Some(q.path_or_command.clone());
                            self.push_toast(
                                ToastTone::Info,
                                "Question for you",
                                detail,
                                Some(SoundCue::ApprovalRequired),
                                cx,
                            );
                        }
                        needs_snapshot = true;
                    }
                }
                RuntimeEvent::ModelHandoff { envelope }
                | RuntimeEvent::SessionUpdated { envelope } => {
                    self.projection.apply(envelope);
                    if let FrontendEvent::AgentSessionRenamed(renamed) = &envelope.payload {
                        self.apply_title_update(
                            &renamed.session_id,
                            &renamed.title,
                            Some(renamed.updated_at),
                        );
                    }
                    needs_snapshot = true;
                    needs_bootstrap = true;
                }
                RuntimeEvent::Protocol { envelope } => {
                    self.projection.apply(envelope);
                    match &envelope.payload {
                        FrontendEvent::ToolCallStarted(started) => {
                            self.record_turn_event_timing(
                                &started.session_id,
                                started.turn_id.as_str(),
                                false,
                            );
                            turn_activity_seen = true;
                        }
                        FrontendEvent::ToolResult(result) => {
                            self.record_turn_event_timing(
                                &result.session_id,
                                result.turn_id.as_str(),
                                false,
                            );
                            if result.is_err && is_untrusted_error("", &result.result_summary) {
                                self.trigger_untrusted_recovery(
                                    "Trust this workspace to allow file edits and commands",
                                    None,
                                );
                            }
                            turn_activity_seen = true;
                        }
                        FrontendEvent::BootstrapState(bs) => {
                            let prev_startup_mode = self.bootstrap.startup_mode;
                            self.bootstrap = (**bs).clone();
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
                            self.apply_plane_updates_metadata(&updates, Some(cx));
                            self.plane_updates = updates;
                            self.prune_opened_login_urls();
                            self.plane_updates_checking = self
                                .plane_updates
                                .values()
                                .any(|u| u.state == skarn_protocol::PlaneUpdateState::Checking);
                            self.plane_installs = self.bootstrap.plane_installs.clone();
                            self.refresh_runtime_caches();
                            self.sync_cached_planes_from_updates();
                            self.sync_workspace_from_bootstrap();
                            needs_snapshot = true;
                        }
                        FrontendEvent::PlaneUsageUpdated { snapshot } => {
                            self.plane_usage_refreshing.remove(&snapshot.plane_id);
                            match snapshot.status {
                                skarn_protocol::PlaneUsageStatus::AuthRequired => {
                                    let already_authed = self
                                        .plane_updates
                                        .get(&snapshot.plane_id)
                                        .is_some_and(|u| {
                                            u.auth_state
                                                == skarn_protocol::PlaneAuthState::Authenticated
                                        });
                                    if !already_authed {
                                        self.plane_auth_required.insert(snapshot.plane_id.clone());
                                    }
                                }
                                skarn_protocol::PlaneUsageStatus::Available => {
                                    self.plane_auth_required.remove(&snapshot.plane_id);
                                }
                                _ => {}
                            }
                            self.plane_usage
                                .insert(snapshot.plane_id.clone(), snapshot.clone());
                            self.sync_cached_planes_from_updates();
                        }
                        FrontendEvent::PlaneUpdatesChanged { updates } => {
                            self.apply_plane_updates_metadata(updates, Some(cx));
                            self.sync_plane_login_flows(updates, cx);
                            self.plane_updates = updates.clone();
                            self.plane_updates_checking = updates
                                .values()
                                .any(|u| u.state == skarn_protocol::PlaneUpdateState::Checking);
                            self.plane_redetecting = false;
                            self.cached_planes = self.runtime.available_planes();
                            self.sync_cached_planes_from_updates();
                        }
                        FrontendEvent::PlaneInstallsChanged { installs } => {
                            for (pid, st) in installs {
                                if let skarn_protocol::PlaneInstallState::Installed {
                                    resolved_path,
                                } = st
                                {
                                    self.bootstrap.settings.plane_binaries = self
                                        .bootstrap
                                        .settings
                                        .plane_binaries
                                        .clone()
                                        .with_plane_override(pid, Some(resolved_path.clone()));
                                    self.plane_auth_required.remove(pid);
                                }
                            }
                            self.plane_installs = installs.clone();
                            self.cached_planes = self.runtime.available_planes();
                            self.sync_cached_planes_from_updates();
                        }
                        FrontendEvent::PlaneLoginCommandReady { plane_id, command } => {
                            self.settings_open = false;
                            self.plane_login_pending.insert(plane_id.clone());
                            self.run_command_in_terminal(command, cx);
                            let name = skarn_runtime::managed_plane_display_name(plane_id);
                            self.push_toast(
                                ToastTone::Info,
                                format!("Opening {name} sign-in in Terminal"),
                                Some(
                                    "Finish sign-in in the Terminal — paste the auth code there if prompted."
                                        .to_owned(),
                                ),
                                None,
                                cx,
                            );
                        }
                        FrontendEvent::FileTreeChanged(tree) => {
                            self.file_tree = tree.clone();
                            self.file_tree_revision = self.file_tree_revision.wrapping_add(1);
                            self.cached_dir_exists.borrow_mut().clear();
                        }
                        FrontendEvent::BufferSnapshot(buf) => {
                            self.upsert_buffer_snapshot(buf.clone());
                        }
                        FrontendEvent::BufferChanged(changed) => {
                            if let Some(existing) = self
                                .open_buffers
                                .iter_mut()
                                .find(|b| b.buffer_id == changed.buffer_id)
                            {
                                apply_text_changes_to_string(&mut existing.text, &changed.changes);
                                existing.version = changed.version;
                                existing.dirty = true;
                            }
                        }
                        FrontendEvent::GitStatusChanged(status) => {
                            self.git_status = status.clone();
                            if status.branch.is_some() {
                                self.git_branch = status.branch.clone();
                            }
                            self.reload_git_repo_entries();
                        }
                        FrontendEvent::GitDiffReady(diff) => {
                            let key = (diff.path.as_str().to_string(), false);
                            self.diffs
                                .entry(key)
                                .and_modify(|d| {
                                    d.fallback_unified = diff.unified_diff.clone();
                                })
                                .or_insert_with(|| ActiveDiffState {
                                    path: diff.path.clone(),
                                    staged: false,
                                    file_diff: skarn_git::FileDiff::default(),
                                    fallback_unified: diff.unified_diff.clone(),
                                });
                        }
                        FrontendEvent::DiagnosticsChanged(diags) => {
                            self.diagnostics = diags.clone();
                        }
                        FrontendEvent::LspServerStateChanged(state) => {
                            if let Some(existing) = self
                                .lsp_servers
                                .iter_mut()
                                .find(|s| s.language == state.language)
                            {
                                *existing = state.clone();
                            } else {
                                self.lsp_servers.push(state.clone());
                            }
                        }
                        FrontendEvent::ModelsChanged(_) | FrontendEvent::SkarnStatusChanged(_) => {
                            needs_bootstrap = true;
                        }
                        FrontendEvent::TerminalCreated(created) => {
                            let id = created.terminal_id.clone();
                            let buf = TerminalSessionBuffer::new(
                                id.clone(),
                                created.shell.clone(),
                                created.cwd.clone(),
                                self.last_terminal_cols,
                                self.last_terminal_rows,
                            );
                            if !self.terminals.iter().any(|t| t.terminal_id == id) {
                                self.terminals.push(buf);
                            }
                            self.active_terminal_id = Some(id.clone());
                            if let Some(pending_cmd) = self.pending_terminal_command.take() {
                                let payload =
                                    if pending_cmd.ends_with('\n') || pending_cmd.ends_with('\r') {
                                        pending_cmd
                                    } else {
                                        format!("{pending_cmd}\r")
                                    };
                                self.send_terminal_input(&id, &payload);
                            }
                        }
                        FrontendEvent::TerminalOutput(out) => {
                            let replies = if let Some(term) = self
                                .terminals
                                .iter_mut()
                                .find(|t| t.terminal_id == out.terminal_id)
                            {
                                term.push_output(&out.data)
                            } else {
                                Vec::new()
                            };
                            for reply in replies {
                                self.send_terminal_input(&out.terminal_id, &reply);
                            }
                        }
                        FrontendEvent::TerminalExited(exited) => {
                            if let Some(term) = self
                                .terminals
                                .iter_mut()
                                .find(|t| t.terminal_id == exited.terminal_id)
                            {
                                term.exit_code = Some(exited.code);
                            }
                        }
                        FrontendEvent::WorkflowStarted(started) => {
                            self.workflow_request_ids
                                .insert(started.run_id.clone(), started.request_id.clone());
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == started.run_id)
                            {
                                run.status = WorkflowStatus::Running;
                            } else {
                                self.workflow_runs.insert(
                                    0,
                                    WorkflowRunDto {
                                        run_id: started.run_id.clone(),
                                        name: started.name.clone(),
                                        status: WorkflowStatus::Running,
                                        phases: Vec::new(),
                                        steps: Vec::new(),
                                        reports: Vec::new(),
                                        artifacts: Vec::new(),
                                        phase_usage: Vec::new(),
                                        tokens: 0,
                                        cost_usd: 0.0,
                                        max_cost_usd: started.max_cost_usd,
                                        error: None,
                                    },
                                );
                            }
                            self.active_workflow_run_id = Some(started.run_id.clone());
                        }
                        FrontendEvent::WorkflowPhase(ev) => {
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == ev.run_id)
                            {
                                if let Some(existing) =
                                    run.phases.iter_mut().find(|p| p.name == ev.phase.name)
                                {
                                    *existing = ev.phase.clone();
                                } else {
                                    run.phases.push(ev.phase.clone());
                                }
                            }
                        }
                        FrontendEvent::WorkflowStep(ev) => {
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == ev.run_id)
                            {
                                if let Some(existing) =
                                    run.steps.iter_mut().find(|s| s.id == ev.step.id)
                                {
                                    *existing = ev.step.clone();
                                } else {
                                    run.steps.push(ev.step.clone());
                                }
                            }
                        }
                        FrontendEvent::WorkflowReport(ev) => {
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == ev.run_id)
                            {
                                run.reports.push(ev.report.clone());
                            }
                        }
                        FrontendEvent::WorkflowArtifact(ev) => {
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == ev.run_id)
                            {
                                run.artifacts.push(ev.artifact.clone());
                            }
                        }
                        FrontendEvent::WorkflowApprovalNeeded(ev) => {
                            if !self
                                .workflow_approvals
                                .iter()
                                .any(|a| a.approval_id == ev.approval_id)
                            {
                                self.workflow_approvals.push(ev.clone());
                            }
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == ev.run_id)
                            {
                                run.status = WorkflowStatus::AwaitingApproval;
                            }
                            self.push_toast(
                                ToastTone::Warn,
                                "Workflow approval needed",
                                Some(ev.summary.clone()),
                                Some(SoundCue::ApprovalRequired),
                                cx,
                            );
                        }
                        FrontendEvent::WorkflowFinished(ev) => {
                            let mut wf_name = ev.run_id.clone();
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == ev.run_id)
                            {
                                wf_name = run.name.clone();
                                run.status = ev.status;
                                run.tokens = ev.tokens;
                                run.cost_usd = ev.cost_usd;
                                run.max_cost_usd = ev.max_cost_usd;
                                if !ev.phase_usage.is_empty() {
                                    run.phase_usage = ev.phase_usage.clone();
                                }
                                run.error = ev.error.clone();
                            }
                            self.workflow_approvals.retain(|a| a.run_id != ev.run_id);
                            let (tone, label) = match ev.status {
                                WorkflowStatus::Completed => (ToastTone::Ok, "Workflow completed"),
                                WorkflowStatus::Stopped => (ToastTone::Info, "Workflow stopped"),
                                _ => (ToastTone::Error, "Workflow failed"),
                            };
                            self.push_toast(
                                tone,
                                label,
                                Some(ev.error.clone().unwrap_or(wf_name)),
                                Some(SoundCue::WorkflowFinished),
                                cx,
                            );
                        }
                        FrontendEvent::ScopedGrantsChanged(changed) => {
                            self.scoped_grants = changed.grants.clone();
                        }
                        FrontendEvent::TurnCheckpointUpdated(summary) => {
                            self.upsert_turn_checkpoint(summary.clone());
                            needs_snapshot = true;
                        }
                        FrontendEvent::DecisionTrace(trace) => {
                            self.decision_traces.insert(0, trace.clone());
                            if self.decision_traces.len() > MAX_DECISION_TRACES {
                                self.decision_traces.truncate(MAX_DECISION_TRACES);
                            }
                        }
                        FrontendEvent::Toast(t) => {
                            let tone = match t.severity {
                                skarn_protocol::ToastSeverity::Error => ToastTone::Error,
                                skarn_protocol::ToastSeverity::Warning => ToastTone::Warn,
                                skarn_protocol::ToastSeverity::Success => ToastTone::Ok,
                                skarn_protocol::ToastSeverity::Info => ToastTone::Info,
                            };
                            let cue = (tone == ToastTone::Error).then_some(SoundCue::Error);
                            self.push_toast(tone, t.message.clone(), None, cue, cx);
                        }
                        FrontendEvent::SubagentActivity(activity) => {
                            self.record_subagent_activity_log(activity);
                        }
                        FrontendEvent::Error(err) => {
                            self.last_error = Some(err.message.clone());
                            self.push_toast(
                                ToastTone::Error,
                                "Runtime error",
                                Some(err.message.clone()),
                                Some(SoundCue::Error),
                                cx,
                            );
                        }
                        _ => {}
                    }
                }
                RuntimeEvent::SubagentStarted {
                    id,
                    parent_session_id,
                    mission,
                    policy,
                    max_steps,
                    started_at_ms,
                } => {
                    let clean_mission = sanitize_mission_headline(mission);
                    if !self.subagent_order.iter().any(|existing| existing == id) {
                        self.subagent_order.push(id.clone());
                    }
                    let entry =
                        self.subagents
                            .entry(id.clone())
                            .or_insert_with(|| SubagentCardState {
                                id: id.clone(),
                                parent_session_id: parent_session_id.clone(),
                                mission: clean_mission.clone(),
                                policy: *policy,
                                status: None,
                                step: 0,
                                max_steps: *max_steps,
                                active_tool: None,
                                summary_line: Some("Starting…".to_string()),
                                summary: None,
                                started_at_ms: *started_at_ms,
                                elapsed_ms: 0,
                                logs: Vec::new(),
                                stop_requested: false,
                                task_preview: None,
                                task_count: 0,
                                awaiting_approval: false,
                            });
                    entry.mission = clean_mission;
                    entry.policy = *policy;
                    if *max_steps > 0 {
                        entry.max_steps = *max_steps;
                    }
                    if *started_at_ms > 0 {
                        entry.started_at_ms = *started_at_ms;
                    }
                    entry.push_log(SubagentLogEntry {
                        kind: SubagentLogKind::Status,
                        label: "Started".to_string(),
                        detail: Some(entry.mission.clone()),
                        is_err: false,
                    });
                    if self.active_session_id.as_ref() == Some(parent_session_id)
                        && !self
                            .inspector_pinned_closed_sessions
                            .contains(parent_session_id)
                    {
                        self.auto_surface_inspector_pending = true;
                    }
                }
                RuntimeEvent::SubagentProgress {
                    id,
                    parent_session_id,
                    step,
                    max_steps,
                    active_tool,
                    summary_line,
                    elapsed_ms,
                } => {
                    let entry = self.subagents.entry(id.clone()).or_insert_with(|| {
                        if !self.subagent_order.iter().any(|existing| existing == id) {
                            self.subagent_order.push(id.clone());
                        }
                        SubagentCardState {
                            id: id.clone(),
                            parent_session_id: parent_session_id.clone(),
                            mission: "Subagent task".to_string(),
                            policy: SubagentPolicyDto::ReadOnly,
                            status: None,
                            step: 0,
                            max_steps: *max_steps,
                            active_tool: None,
                            summary_line: None,
                            summary: None,
                            started_at_ms: 0,
                            elapsed_ms: 0,
                            logs: Vec::new(),
                            stop_requested: false,
                            task_preview: None,
                            task_count: 0,
                            awaiting_approval: false,
                        }
                    });
                    entry.step = entry.step.max(*step);
                    if *max_steps > 0 {
                        entry.max_steps = *max_steps;
                    }
                    entry.elapsed_ms = entry.elapsed_ms.max(*elapsed_ms);
                    entry.active_tool = active_tool.clone();
                    if let Some(line) = summary_line.as_ref().filter(|l| !l.trim().is_empty()) {
                        let clean = skarn_ai::strip_think_blocks(line);
                        if !clean.is_empty() {
                            entry.awaiting_approval =
                                clean.eq_ignore_ascii_case("waiting approval");
                            entry.summary_line = Some(clean);
                        }
                    }
                }
                RuntimeEvent::SubagentFinished {
                    id,
                    parent_session_id,
                    status,
                    steps_used,
                    max_steps,
                    elapsed_ms,
                    summary,
                } => {
                    let clean_summary = skarn_ai::strip_think_blocks(summary);
                    let entry = self.subagents.entry(id.clone()).or_insert_with(|| {
                        if !self.subagent_order.iter().any(|existing| existing == id) {
                            self.subagent_order.push(id.clone());
                        }
                        SubagentCardState {
                            id: id.clone(),
                            parent_session_id: parent_session_id.clone(),
                            mission: "Subagent task".to_string(),
                            policy: SubagentPolicyDto::ReadOnly,
                            status: None,
                            step: 0,
                            max_steps: *max_steps,
                            active_tool: None,
                            summary_line: None,
                            summary: None,
                            started_at_ms: 0,
                            elapsed_ms: 0,
                            logs: Vec::new(),
                            stop_requested: false,
                            task_preview: None,
                            task_count: 0,
                            awaiting_approval: false,
                        }
                    });
                    entry.status = Some(*status);
                    entry.stop_requested = false;
                    entry.awaiting_approval = false;
                    entry.active_tool = None;
                    if *steps_used > 0 {
                        entry.step = entry.step.max(*steps_used);
                    }
                    if *max_steps > 0 {
                        entry.max_steps = *max_steps;
                    }
                    entry.elapsed_ms = entry.elapsed_ms.max(*elapsed_ms);
                    if !clean_summary.is_empty() {
                        entry.summary_line = clean_summary
                            .lines()
                            .map(str::trim)
                            .find(|l| !l.is_empty())
                            .map(str::to_string);
                        entry.summary = Some(clean_summary.clone());
                    }
                    entry.push_log(SubagentLogEntry {
                        kind: SubagentLogKind::Summary,
                        label: status.label().to_string(),
                        detail: (!clean_summary.is_empty()).then_some(clean_summary),
                        is_err: matches!(status, SubagentTerminalStatus::Failed),
                    });
                    let toast_mission = entry.mission.clone();
                    if !matches!(status, SubagentTerminalStatus::Completed)
                        && self.active_session_id.as_ref() == Some(parent_session_id)
                        && !self.window_focused
                    {
                        self.push_toast(
                            if matches!(status, SubagentTerminalStatus::Failed) {
                                ToastTone::Error
                            } else {
                                ToastTone::Warn
                            },
                            format!("Subagent {}", status.label().to_ascii_lowercase()),
                            Some(toast_mission),
                            None,
                            cx,
                        );
                    }
                }
                RuntimeEvent::SwarmPlanUpdated {
                    parent_session_id,
                    goal_title,
                    goal_line,
                    workers,
                } => {
                    if goal_title.is_some() || goal_line.is_some() {
                        self.swarm_goals.insert(
                            parent_session_id.clone(),
                            (goal_title.clone(), goal_line.clone()),
                        );
                    }
                    for meta in workers {
                        if let Some(entry) = self.subagents.get_mut(&meta.id) {
                            let clean_title = sanitize_mission_headline(&meta.title);
                            if !clean_title.is_empty() {
                                entry.mission = clean_title;
                            }
                            if meta.task_preview.is_some() {
                                entry.task_preview = meta.task_preview.clone();
                            }
                            if meta.task_count > 0 {
                                entry.task_count = meta.task_count;
                            }
                        }
                    }
                }
                RuntimeEvent::AgentPreferencesUpdated(prefs) => {
                    if !prefs.selected_model.trim().is_empty() {
                        self.selected_model_id = Some(prefs.selected_model.clone());
                    }
                }
            }
        }

        if terminal_only && !needs_bootstrap && !needs_snapshot {
            return true;
        }
        if delta_only && !needs_bootstrap && !needs_snapshot && !starts_new_message {
            if let Some(sid) = delta_session {
                self.pending_delta_session = Some(sid);
            }
            self.has_pending_stream_deltas = true;
            if turn_activity_seen {
                self.ensure_turn_timer(cx);
            }
            self.schedule_stream_flush(cx);
            return false;
        }

        // Urgent/non-delta event (or first delta of a new streaming message):
        // flush any coalesced deltas synchronously instead of dropping them.
        let had_pending_deltas = self.has_pending_stream_deltas || delta_session.is_some();
        self.stream_flush_scheduled = false;
        self.has_pending_stream_deltas = false;
        self._stream_flush_task = Task::ready(());
        self.pending_delta_session = None;
        self.last_delta_only_session_id = None;

        if needs_bootstrap {
            self.bootstrap = self.runtime.bootstrap();
            self.theme_variant = ThemeVariant::from_settings_key(&self.bootstrap.settings.theme);
            self.local_only = self.bootstrap.settings.local_only;
            self.sync_workspace_from_bootstrap();
        }
        if needs_snapshot {
            let prev_sid = self.active_session_id.clone();
            self.snapshot = self.runtime.agents_snapshot();
            self.active_session_id = self
                .snapshot
                .selected_session_id
                .clone()
                .or_else(|| self.active_session_id.clone())
                .filter(|sid| self.snapshot.sessions.iter().any(|s| &s.session_id == sid))
                .or_else(|| self.snapshot.sessions.first().map(|s| s.session_id.clone()));
            if self.active_session_id != prev_sid {
                self.clear_reply_state();
            }
            if let Some(active) = self.active_session() {
                if let Some(model_id) = &active.model_id {
                    self.selected_model_id = Some(model_id.clone());
                }
            } else if self.selected_model_id.is_none() {
                self.selected_model_id = self.bootstrap.active_model_id.clone();
            }
        }
        let _ = had_pending_deltas;
        self.projection.hydrate(&mut self.snapshot.sessions);
        self.prune_resolved_approvals();
        for (sid, completed_normally) in queue_actions {
            self.handle_turn_done_queue(&sid, completed_normally, cx);
        }
        let _ = self.sync_auto_open_task_list();
        self.transcript_epoch = self.transcript_epoch.wrapping_add(1);
        if turn_activity_seen {
            self.ensure_turn_timer(cx);
        }
        true
    }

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

    /// Read-only: whether the active session runs inside a Skarn-managed Git worktree.
    pub fn active_session_is_worktree(&self) -> bool {
        self.active_session().is_some_and(|s| {
            s.workspace_isolation == skarn_protocol::WorkspaceIsolation::Worktree
                && s.worktree_path
                    .as_deref()
                    .is_some_and(|p| !p.trim().is_empty())
        })
    }

    /// Read-only: checked-out branch of the active session's managed worktree, if any.
    pub fn active_session_worktree_branch(&self) -> Option<&str> {
        let session = self.active_session()?;
        if session.workspace_isolation != skarn_protocol::WorkspaceIsolation::Worktree {
            return None;
        }
        session
            .worktree_branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
    }

    /// Read-only: effective workspace root for the active session (linked
    /// worktree root when isolated, otherwise the open workspace root).
    pub fn active_effective_workspace_root(&self) -> Option<&str> {
        if let Some(session) = self.active_session() {
            if session.workspace_isolation == skarn_protocol::WorkspaceIsolation::Worktree {
                if let Some(wt) = session
                    .worktree_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                {
                    return Some(wt);
                }
            }
        }
        self.bootstrap.workspace.root.as_deref()
    }

    /// Resolve explicit `(plane_id, model_id, reasoning_effort)` arguments for
    /// creating a session from the empty welcome screen (`active_session_id == None`).
    pub(crate) fn draft_create_session_args(
        &self,
    ) -> (
        Option<skarn_protocol::PlaneId>,
        Option<String>,
        Option<String>,
    ) {
        if self.active_session_id.is_some() {
            return (None, None, None);
        }
        let resolved = self.resolved_draft_plane();
        let model_for_plane = if resolved.id.is_native_skarn() {
            self.draft_model_id
                .clone()
                .or_else(|| self.selected_model_id.clone())
                .or_else(|| self.bootstrap.active_model_id.clone())
        } else {
            self.draft_model_id
                .clone()
                .or_else(|| resolved.models.first().map(|m| m.id.clone()))
        };
        (
            Some(resolved.id),
            model_for_plane,
            self.draft_reasoning_effort.clone(),
        )
    }

    /// Create a new session with opt-in workspace isolation (defaults to `Direct`).
    /// When creating from the empty welcome screen (`active_session_id == None`),
    /// forwards the draft execution plane, model, and reasoning effort explicitly
    /// so turn 1 launches directly on the selected plane.
    pub fn create_session_with_isolation(
        &mut self,
        isolation: skarn_protocol::WorkspaceIsolation,
        base_ref: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let prev_root = self.active_effective_workspace_root().map(str::to_owned);
        let (plane_id, model_id, reasoning_effort) = self.draft_create_session_args();
        let env = self.envelope(
            FrontendCommand::CreateSession {
                isolation,
                base_ref,
                plane_id,
                model_id,
                reasoning_effort,
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        match res {
            Ok(skarn_protocol::CommandResultDto::NewSession(created)) => {
                self.active_session_id = Some(created.session_id);
                self.clear_reply_state();
                self.last_error = None;
            }
            Ok(_) => {}
            Err(err) => {
                self.last_error = Some(err.message);
            }
        }
        self.resync_from_runtime();
        if self.active_effective_workspace_root() != prev_root.as_deref() {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    /// Safely remove a session's managed Git worktree. Returns
    /// `Err(ProtocolErrorDto)` (e.g. code `"dirty_worktree"`) when `force == false`
    /// and uncommitted changes exist, so the Workspace HUD popover can render an
    /// inline two-step confirmation without emitting a noisy error toast.
    pub fn cleanup_session_worktree(
        &mut self,
        session_id: SessionId,
        force: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let prev_root = self.active_effective_workspace_root().map(str::to_owned);
        let env = self.envelope(
            FrontendCommand::CleanupWorktree {
                session_id: session_id.clone(),
                force,
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        let out = match res {
            Ok(_) => {
                self.last_error = None;
                Ok(())
            }
            Err(err) => {
                if force || err.code != "dirty_worktree" {
                    self.last_error = Some(err.message.clone());
                    self.push_toast(
                        ToastTone::Error,
                        "Could not remove worktree",
                        Some(err.message.clone()),
                        Some(SoundCue::Error),
                        cx,
                    );
                }
                Err(err)
            }
        };
        self.resync_from_runtime();
        if self.active_effective_workspace_root() != prev_root.as_deref() {
            self.reload_git_repo_entries();
        }
        cx.notify();
        out
    }

    pub fn open_lightbox(
        &mut self,
        data: crate::image_preview_window::PreviewImageData,
        cx: &mut Context<Self>,
    ) {
        self.lightbox_image = Some(data);
        cx.notify();
    }

    pub fn close_lightbox(&mut self, cx: &mut Context<Self>) {
        if self.lightbox_image.take().is_some() {
            cx.notify();
        }
    }

    pub fn persist_pending_image(&self, att: &crate::image_attachments::PendingImageAttachment) {
        if let Some(sid) = self.active_session_id.as_ref() {
            let _ = self.runtime.save_pending_image_attachment(
                sid.as_str(),
                &att.id,
                &att.mime_type,
                &att.data_base64,
                Some(att.name.clone()),
                Some(att.width),
                Some(att.height),
            );
        }
    }

    pub fn remove_pending_image(&self, attachment_id: &str) {
        if let Some(sid) = self.active_session_id.as_ref() {
            self.runtime
                .remove_pending_image_attachment(sid.as_str(), attachment_id);
        }
    }

    pub fn effective_model_id(&self) -> Option<String> {
        if let Some(session) = self.active_session() {
            let session_plane = self.active_session_plane();
            if !session_plane.id.is_native_skarn() {
                return self.reconcile_model_for_plane(&session_plane, session.model_id.as_deref());
            }
            if let Some(ref model_id) = session.model_id {
                if self.is_model_valid_for_plane(&session_plane, model_id) {
                    return Some(model_id.clone());
                }
            }
            return self.reconcile_model_for_plane(&session_plane, None);
        }
        let draft_plane = self.resolved_draft_plane();
        self.reconcile_model_for_plane(&draft_plane, self.draft_model_id.as_deref())
    }

    fn plane_model_dto_for(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        model_id: &str,
    ) -> Option<skarn_protocol::PlaneModelOptionDto> {
        if let Some(m) = plane.models.iter().find(|m| m.id == model_id) {
            return Some(m.clone());
        }
        if plane.models.is_empty() {
            return skarn_runtime::evergreen_plane_model_aliases(&plane.id)
                .into_iter()
                .find(|m| m.id == model_id);
        }
        None
    }

    pub fn reasoning_capability_for_plane_model(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        model_id: Option<&str>,
    ) -> ReasoningCapabilityDto {
        if plane.id.is_native_skarn() {
            if let Some(id) = model_id {
                if let Some(model) = self.models_slice().iter().find(|m| m.id == id) {
                    return model.reasoning_capability.clone();
                }
            }
        } else if let Some(id) = model_id {
            if let Some(dto) = self.plane_model_dto_for(plane, id) {
                if !dto.supported_efforts.is_empty() {
                    return ReasoningCapabilityDto {
                        kind: ReasoningKindDto::Levels,
                        supported_levels: dto.supported_efforts,
                        default_level: dto.default_effort,
                        mandatory: true,
                        supports_custom_passthrough: false,
                    };
                }
                if dto.effort.is_some() {
                    // Slug-grouped external plane models (e.g. Antigravity `-low`/`-high`)
                    // expose effort variants directly as separate model slugs.
                    return ReasoningCapabilityDto::default();
                }
            }
        }
        let Some(id) = model_id else {
            return ReasoningCapabilityDto::default();
        };
        let mut cap = skarn_ai::infer_reasoning_capability(id);
        let base_url = if plane.id.is_native_skarn() {
            self.bootstrap
                .active_provider_id
                .as_deref()
                .unwrap_or_default()
        } else {
            ""
        };
        skarn_ai::apply_provider_reasoning_policy(base_url, id, &mut cap);
        ReasoningCapabilityDto {
            kind: match cap.kind {
                skarn_ai::ReasoningKind::None => ReasoningKindDto::None,
                skarn_ai::ReasoningKind::Toggle => ReasoningKindDto::Toggle,
                skarn_ai::ReasoningKind::Levels => ReasoningKindDto::Levels,
                skarn_ai::ReasoningKind::Budget => ReasoningKindDto::Budget,
            },
            supported_levels: cap.supported_levels,
            default_level: cap.default_level,
            mandatory: cap.mandatory,
            supports_custom_passthrough: cap.supports_custom_passthrough,
        }
    }

    /// Reconcile the active reasoning effort for `(plane, model_id)`:
    /// 1. Last-used valid effort remembered for `(plane.id, model_id)`
    /// 2. Model's advertised default effort
    /// 3. First supported effort
    /// 4. `None` when the model exposes no effort control
    pub fn reconcile_reasoning_effort_for_plane_model(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        model_id: Option<&str>,
    ) -> Option<String> {
        let cap = self.reasoning_capability_for_plane_model(plane, model_id);
        if cap.kind == ReasoningKindDto::None {
            return None;
        }
        if let Some(id) = model_id {
            if let Some(remembered) = self
                .last_effort_by_plane_model
                .get(&(plane.id.clone(), id.to_ascii_lowercase()))
            {
                if let Some(valid) =
                    resolve_effective_reasoning_effort(Some(remembered.as_str()), &cap)
                {
                    return Some(valid);
                }
            }
        }
        if let Some(ref default) = cap.default_level {
            if let Some(valid) = resolve_effective_reasoning_effort(Some(default.as_str()), &cap) {
                return Some(valid);
            }
        }
        visible_reasoning_levels(&cap)
            .into_iter()
            .next()
            .map(|o| o.id)
    }

    fn dispatch_session_reasoning_effort(
        &mut self,
        session_id: &SessionId,
        effort: Option<String>,
    ) {
        let env = self.envelope(
            FrontendCommand::SetSessionReasoningEffort {
                session_id: session_id.clone(),
                effort,
            },
            Some(session_id.clone()),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
    }

    pub fn active_reasoning_capability(&self) -> ReasoningCapabilityDto {
        let plane = self.active_session_plane();
        let model_id = self.effective_model_id();
        self.reasoning_capability_for_plane_model(&plane, model_id.as_deref())
    }

    pub fn active_reasoning_effort(&self) -> Option<String> {
        let cap = self.active_reasoning_capability();
        let raw = self
            .active_session()
            .and_then(|s| s.reasoning_effort.as_deref())
            .or_else(|| {
                if self.active_session_id.is_none() {
                    self.draft_reasoning_effort.as_deref()
                } else {
                    None
                }
            })
            .filter(|s| !s.is_empty());
        let fallback = self.runtime.agent_preferences().default_reasoning_effort();
        if cap.kind != ReasoningKindDto::None {
            if let Some(raw_val) = raw {
                if let Some(exact) = cap
                    .supported_levels
                    .iter()
                    .find(|l| l.eq_ignore_ascii_case(raw_val.trim()))
                {
                    return Some(exact.clone());
                }
            }
            if raw.is_none() {
                if let Some(ref model_default) = cap.default_level {
                    if let Some(exact) =
                        resolve_effective_reasoning_effort(Some(model_default), &cap)
                    {
                        return Some(exact);
                    }
                }
            }
        }
        resolve_effective_reasoning_effort(raw.or(fallback.as_deref()), &cap)
    }

    pub fn active_context_metrics(&self) -> ContextWindowMetrics {
        let session = self.active_session();
        let fallback_window = self.active_model_ref().and_then(|m| m.context_window);
        compute_live_context_metrics(session, fallback_window, self.is_active_turn_running())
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

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        self.sidebar_auto_collapsed_by_inspector = false;
        cx.notify();
    }

    pub fn set_view_mode(&mut self, mode: TranscriptViewMode, cx: &mut Context<Self>) {
        self.view_mode = mode;
        cx.notify();
    }

    pub fn cycle_view_mode(&mut self, cx: &mut Context<Self>) {
        self.view_mode = self.view_mode.next();
        cx.notify();
    }

    fn save_gpui_preferences(&mut self) {
        if let Some(path) = &self.gpui_prefs_path {
            let prefs = GpuiPreferences {
                default_view_mode: self.default_view_mode.key().to_string(),
                startup_surface: self.startup_surface.key().to_string(),
                editor_right_dock_open: self.editor_right_dock_open,
                sound_cues_enabled: self.sound_cues_enabled,
                rich_composer: self.rich_composer_enabled,
                auto_open_task_list: self.auto_open_task_list,
                inspector_width_px: self.inspector_width_px,
                check_updates_on_startup: self.check_updates_on_startup,
                recent_workspaces: self
                    .recent_workspaces
                    .iter()
                    .map(|p| skarn_fs::strip_verbatim_prefix(p).into_owned())
                    .collect(),
                last_workspace: self
                    .last_workspace
                    .as_deref()
                    .map(skarn_fs::strip_verbatim_path),
            };
            if let Err(err) = prefs.save(path) {
                self.last_error = Some(format!("Could not save preferences: {err}"));
            }
        }
    }

    pub fn set_default_view_mode(&mut self, mode: TranscriptViewMode, cx: &mut Context<Self>) {
        self.default_view_mode = mode;
        self.view_mode = mode;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_startup_surface(&mut self, surface: StartupSurface, cx: &mut Context<Self>) {
        self.startup_surface = surface;
        let mode = surface.to_startup_mode();
        let env = self.envelope(FrontendCommand::SetStartupMode { mode }, None);
        let res = self.runtime.dispatch_result(env);
        if res.is_ok() {
            self.bootstrap.startup_mode = mode;
            self.bootstrap.settings.startup_mode = mode;
        } else if let Err(err) = res {
            self.record_result(Err(err));
        }
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_theme(&mut self, variant: ThemeVariant, cx: &mut Context<Self>) {
        self.theme_variant = variant;
        let patch = SettingsPatchDto {
            theme: Some(variant.settings_key().to_string()),
            ..Default::default()
        };
        let env = self.envelope(FrontendCommand::SettingsUpdate { patch }, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn set_local_only(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.local_only = enabled;
        if enabled {
            self._update_task = Task::ready(());
            self.update_status = UpdateStatus::BlockedLocalOnly;
        } else if matches!(self.update_status, UpdateStatus::BlockedLocalOnly) {
            self.update_status = if crate::updates::UPDATES_ENABLED {
                UpdateStatus::Idle
            } else {
                UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into())
            };
        }
        let patch = SettingsPatchDto {
            local_only: Some(enabled),
            ..Default::default()
        };
        let env = self.envelope(FrontendCommand::SettingsUpdate { patch }, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn open_settings(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.settings_tab = tab;
        self.settings_open = true;
        self.provider_feedback = None;
        cx.notify();
    }

    /// Open `Settings → Providers` and expand/focus the given coding plane card.
    pub fn open_settings_for_plane(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) {
        self.settings_tab = SettingsTab::Providers;
        self.settings_focused_plane = Some(plane_id);
        self.settings_open = true;
        self.provider_feedback = None;
        cx.notify();
    }

    pub fn take_settings_focused_plane(&mut self) -> Option<skarn_protocol::PlaneId> {
        self.settings_focused_plane.take()
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.settings_open = false;
            cx.notify();
        }
    }

    pub fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.close_settings(cx);
        } else {
            self.open_settings(self.settings_tab, cx);
        }
    }

    pub fn set_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.settings_tab = tab;
        cx.notify();
    }

    pub fn clear_last_error(&mut self, cx: &mut Context<Self>) {
        if self.last_error.take().is_some() {
            cx.notify();
        }
    }

    pub fn clear_provider_feedback(&mut self, cx: &mut Context<Self>) {
        if self.provider_feedback.take().is_some() {
            cx.notify();
        }
    }

    pub fn set_sidebar_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.sidebar_search = query;
        cx.notify();
    }

    pub fn pin_session(&mut self, session_id: SessionId, pinned: bool, cx: &mut Context<Self>) {
        let env = self.envelope(
            FrontendCommand::SetSessionPinned {
                session_id: session_id.clone(),
                pinned,
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn rename_session(&mut self, session_id: SessionId, title: String, cx: &mut Context<Self>) {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return;
        }
        let env = self.envelope(
            FrontendCommand::RenameSession {
                session_id: session_id.clone(),
                title: trimmed.to_string(),
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn delete_session(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        self.delete_session_with_options(session_id, false, false, cx);
    }

    pub fn delete_session_with_options(
        &mut self,
        session_id: SessionId,
        cleanup_worktree: bool,
        force_worktree: bool,
        cx: &mut Context<Self>,
    ) {
        let prev_root = self.active_effective_workspace_root().map(str::to_owned);
        let was_active = self.active_session_id.as_ref() == Some(&session_id);
        let env = self.envelope(
            FrontendCommand::DeleteSession {
                session_id: session_id.clone(),
                cleanup_worktree,
                force_worktree,
            },
            Some(session_id.clone()),
        );
        let res = self.runtime.dispatch_result(env);
        let ok = res.is_ok();
        self.record_result(res);
        if ok {
            self.projection.remove_session(&session_id);
            self.unread_sessions.remove(&session_id);
            self.active_turn_anchor.remove(&session_id);
            self.pending_turn_start_ms.remove(&session_id);
            self.user_cancelled_sessions.remove(&session_id);
            if was_active {
                self.last_stream_message_id = None;
                self.clear_reply_state();
            }
        }
        self.resync_from_runtime();
        // Ensure safe fallback if active session was deleted (never leave a dangling id).
        if ok && (was_active || self.active_session_id.as_ref() == Some(&session_id)) {
            if self.active_session_id.as_ref() == Some(&session_id) {
                self.active_session_id = self
                    .snapshot
                    .sessions
                    .iter()
                    .find(|s| s.session_id != session_id)
                    .map(|s| s.session_id.clone());
            }
            self.last_stream_message_id = None;
            self.clear_reply_state();
        }
        if self.active_effective_workspace_root() != prev_root.as_deref() {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    pub fn connect_provider(
        &mut self,
        api_key: String,
        base_url: String,
        use_stored_key: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_provider_connecting {
            return;
        }
        self.is_provider_connecting = true;
        self.provider_feedback = None;
        cx.notify();

        let runtime = Arc::clone(&self.runtime);
        let base_opt = {
            let trimmed = base_url.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };

        self._connect_task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let handle = skarn_runtime::async_rt::spawn(async move {
                runtime
                    .connect_api_key(api_key, base_opt, use_stored_key)
                    .await
            });
            let result = match handle.await {
                Ok(inner) => inner,
                Err(join_err) => Err(ProtocolErrorDto {
                    code: "connect_task_failed".into(),
                    message: format!("Connection task failed: {join_err}"),
                    retryable: true,
                    ..Default::default()
                }),
            };
            let _ = this.update(cx, |bridge, cx| {
                bridge.is_provider_connecting = false;
                match result {
                    Ok(res) => {
                        bridge.provider_feedback = Some(Ok(format!(
                            "Connected ({} models discovered).",
                            res.models_count
                        )));
                        bridge.last_error = None;
                    }
                    Err(err) => {
                        bridge.provider_feedback = Some(Err(err.message));
                    }
                }
                bridge.resync_from_runtime();
                bridge.refresh_api_key_status_async(cx);
                cx.notify();
            });
        });
    }

    pub fn disconnect_provider(&mut self, cx: &mut Context<Self>) {
        match self.runtime.disconnect_api_key() {
            Ok(()) => {
                self.provider_feedback = Some(Ok("Provider key removed from keyring.".to_string()));
                self.last_error = None;
            }
            Err(err) => {
                self.provider_feedback = Some(Err(err.message));
            }
        }
        self.resync_from_runtime();
        self.refresh_api_key_status_async(cx);
        cx.notify();
    }

    pub fn set_provider_enabled_models(
        &mut self,
        provider_id: String,
        model_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let env = self.envelope(
            FrontendCommand::SetProviderEnabledModels {
                provider_id,
                model_ids,
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    /// Attempt to set the active workspace permission mode (live + persisted).
    /// Returns `false` if blocked by the workspace trust gate (`Untrusted` or `Scratch`
    /// when selecting `Auto` / `Autopilot`).
    pub fn set_permission_mode(&mut self, mode: AgentModeDto, cx: &mut Context<Self>) -> bool {
        match self.runtime.set_permission_mode(mode) {
            Ok(applied) => {
                self.permission_mode = applied;
                self.last_error = None;
                cx.notify();
                true
            }
            Err(err) => {
                if is_untrusted_error(&err.code, &err.message) {
                    self.trigger_untrusted_recovery(
                        "Trust this workspace to allow file edits and commands",
                        Some(mode),
                    );
                }
                self.push_toast(
                    ToastTone::Warn,
                    "Workspace trust required",
                    Some(err.message),
                    None,
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn is_path_trusted(&self, path: &str) -> bool {
        let clean = skarn_fs::strip_verbatim_prefix(path.trim()).into_owned();
        if clean.is_empty() {
            return false;
        }
        self.runtime.is_workspace_trusted(Path::new(&clean))
    }

    pub fn is_active_workspace_trusted(&self) -> bool {
        let Some(proj) = self.active_project() else {
            return false;
        };
        self.runtime.is_workspace_trusted(Path::new(&proj.root))
    }

    pub fn should_show_trust_banner(&self) -> bool {
        let Some(proj) = self.active_project() else {
            return false;
        };
        if self.runtime.is_workspace_trusted(Path::new(&proj.root)) {
            return false;
        }
        let key = project_key(Some(&proj.root));
        self.trust_banner_dismissed_for.as_deref() != Some(key.as_str())
    }

    pub fn trust_active_workspace(&mut self, cx: &mut Context<Self>) {
        if let Some(proj) = self.active_project() {
            self.trust_workspace_path(&proj.root, cx);
        }
    }

    pub fn trust_workspace_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let clean = skarn_fs::strip_verbatim_prefix(path.trim()).into_owned();
        if clean.is_empty() {
            return;
        }
        match self.runtime.trust_workspace(Path::new(&clean)) {
            Ok(snapshot) => {
                self.bootstrap = snapshot;
                let key = project_key(Some(&clean));
                if self.trust_banner_dismissed_for.as_deref() == Some(key.as_str()) {
                    self.trust_banner_dismissed_for = None;
                }
                self.pending_untrusted_recovery = None;
                self.permission_mode = self.runtime.effective_permission_mode();
                self.last_error = None;
                self.push_toast(ToastTone::Ok, "Workspace trusted", Some(clean), None, cx);
            }
            Err(err) => {
                self.last_error = Some(err.message);
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn revoke_workspace_trust_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let clean = skarn_fs::strip_verbatim_prefix(path.trim()).into_owned();
        if clean.is_empty() {
            return;
        }
        match self.runtime.revoke_workspace_trust(Path::new(&clean)) {
            Ok(snapshot) => {
                self.bootstrap = snapshot;
                self.trust_banner_dismissed_for = None;
                self.permission_mode = self.runtime.effective_permission_mode();
                self.last_error = None;
                self.push_toast(
                    ToastTone::Info,
                    "Workspace trust revoked",
                    Some(clean),
                    None,
                    cx,
                );
            }
            Err(err) => {
                self.last_error = Some(err.message);
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn stay_readonly_for_active_workspace(&mut self, cx: &mut Context<Self>) {
        if let Some(proj) = self.active_project() {
            self.trust_banner_dismissed_for = Some(project_key(Some(&proj.root)));
        }
        let _ = self.runtime.set_permission_mode(AgentModeDto::ReadOnly);
        self.permission_mode = AgentModeDto::ReadOnly;
        cx.notify();
    }

    pub fn pending_question_count(&self, session_id: &SessionId) -> usize {
        self.snapshot
            .sessions
            .iter()
            .find(|s| &s.session_id == session_id)
            .map(|s| s.approvals.iter().filter(|a| a.prompt.is_some()).count())
            .unwrap_or(0)
    }

    pub fn answered_questions_for_session(
        &self,
        session_id: &SessionId,
    ) -> &[AnsweredQuestionReceipt] {
        self.answered_questions
            .get(session_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn set_work_mode(&mut self, mode: ComposerWorkMode, cx: &mut Context<Self>) {
        if self.work_mode != mode {
            self.work_mode = mode;
            cx.notify();
        }
    }

    pub fn toggle_work_mode(&mut self, cx: &mut Context<Self>) {
        self.work_mode = self.work_mode.toggle();
        cx.notify();
    }

    /// Approve a structured `PlanCard`: switches back to `Build` mode and kicks off execution.
    pub fn approve_plan_and_build(
        &mut self,
        plan_id: String,
        steps: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.approved_plan_ids.insert(plan_id);
        self.work_mode = ComposerWorkMode::Build;
        if self.permission_mode == AgentModeDto::ReadOnly {
            self.permission_mode = AgentModeDto::Review;
        }
        let checklist = steps
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}. {s}", i + 1))
            .collect::<Vec<_>>()
            .join("\n");
        let prompt =
            format!("Approved plan — proceed to build and implement each step:\n{checklist}");
        self.send_prompt(prompt, cx);
    }

    /// Return `true` only when the active session has a running turn on a
    /// steer-capable plane and is NOT currently parked on an approval or question.
    pub fn can_steer_active_turn(&self) -> bool {
        let Some(sid) = self.active_session_id.as_ref() else {
            return false;
        };
        let Some(session) = self.active_session() else {
            return false;
        };
        if !self.is_active_turn_running() {
            return false;
        }
        if matches!(
            session.state.as_ref().map(|st| st.state),
            Some(AgentPhase::AwaitingApproval | AgentPhase::Done)
        ) {
            return false;
        }
        if !session.approvals.is_empty()
            || !self.projection.pending_approvals(sid).is_empty()
            || !self.projection.pending_questions(sid).is_empty()
        {
            return false;
        }
        self.active_session_plane().capabilities.steering
    }

    pub fn is_active_queue_paused(&self) -> bool {
        self.active_session_id
            .as_ref()
            .is_some_and(|sid| self.paused_queue_sessions.contains(sid))
    }

    pub fn active_queued_prompts(&self) -> &[QueuedPrompt] {
        self.active_session_id
            .as_ref()
            .and_then(|sid| self.queued_prompts.get(sid))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn queued_prompts_for(&self, session_id: &SessionId) -> &[QueuedPrompt] {
        self.queued_prompts
            .get(session_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn has_pending_composer_draft(&self) -> bool {
        self.pending_composer_draft.is_some()
    }

    pub fn take_pending_composer_draft(&mut self) -> Option<ComposerDraftRestore> {
        self.pending_composer_draft.take()
    }

    /// Queue a mid-flight steering note for the active session while a turn is running.
    /// Returns `false` honestly when the runtime rejects the note (never fabricates a fake chip).
    pub fn queue_steering_note(&mut self, text: String, cx: &mut Context<Self>) -> bool {
        self.queue_steering_note_inner(text, None, Vec::new(), Vec::new(), Vec::new(), cx)
            .is_ok()
    }

    /// Queue a live mid-flight steering note preserving `reply_to`, images, files, and snippets.
    /// Returns `Err(reason)` if live steering is unavailable or rejected by the runtime.
    pub fn steer_turn_with_context(
        &mut self,
        text: String,
        reply_to: Option<ComposerReplyTarget>,
        images: Vec<crate::image_attachments::PendingImageAttachment>,
        files: Vec<crate::file_attachments::PendingFileAttachment>,
        snippets: Vec<QueuedTextSnippet>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !self.can_steer_active_turn() {
            return Err("Live steering is unavailable for the current turn state.".to_string());
        }
        self.queue_steering_note_inner(text, reply_to, images, files, snippets, cx)
    }

    fn queue_steering_note_inner(
        &mut self,
        text: String,
        reply_to: Option<ComposerReplyTarget>,
        images: Vec<crate::image_attachments::PendingImageAttachment>,
        files: Vec<crate::file_attachments::PendingFileAttachment>,
        snippets: Vec<QueuedTextSnippet>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let wire_text = format_prompt_with_reply_and_snippets(&text, reply_to.as_ref(), &snippets);
        let trimmed_wire = wire_text.trim();
        if trimmed_wire.is_empty() && images.is_empty() && files.is_empty() {
            return Err("Steering note cannot be empty.".to_string());
        }
        let Some(sid) = self.active_session_id.clone() else {
            return Err("No active session.".to_string());
        };
        let Some(runtime_note) = self
            .runtime
            .queue_steering_note(&sid, trimmed_wire.to_string())
        else {
            return Err("Active session could not accept a steering note.".to_string());
        };
        let display_text = make_single_line_preview(
            &text,
            reply_to.as_ref(),
            images.len(),
            files.len(),
            snippets.len(),
        );
        self.steering_notes
            .entry(sid)
            .or_default()
            .push(SteeringNote {
                id: runtime_note.id,
                text: display_text,
                raw_text: text,
                wire_text: runtime_note.text,
                reply_to,
                images,
                files,
                snippets,
            });
        cx.notify();
        Ok(())
    }

    /// Append a composed prompt to the session's FIFO Follow-Up Queue.
    /// Always succeeds while a turn is running (streaming, tool call, approval-paused, or external plane).
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_prompt(
        &mut self,
        session_id: SessionId,
        text: String,
        reply_to: Option<ComposerReplyTarget>,
        images: Vec<crate::image_attachments::PendingImageAttachment>,
        files: Vec<crate::file_attachments::PendingFileAttachment>,
        snippets: Vec<QueuedTextSnippet>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if text.trim().is_empty()
            && images.is_empty()
            && files.is_empty()
            && snippets.is_empty()
            && reply_to.is_none()
        {
            return None;
        }
        let id = format!("q-{}", Uuid::new_v4().simple());
        self.queued_prompts
            .entry(session_id)
            .or_default()
            .push(QueuedPrompt {
                id: id.clone(),
                text,
                reply_to,
                images,
                files,
                snippets,
            });
        cx.notify();
        Some(id)
    }

    /// Remove a queued prompt from `session_id`'s Follow-Up Queue.
    pub fn remove_queued_prompt(
        &mut self,
        session_id: &SessionId,
        id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let removed = if let Some(list) = self.queued_prompts.get_mut(session_id) {
            let before = list.len();
            list.retain(|item| item.id != id);
            let did_remove = list.len() != before;
            if list.is_empty() {
                self.queued_prompts.remove(session_id);
                self.paused_queue_sessions.remove(session_id);
            }
            did_remove
        } else {
            false
        };
        if removed {
            cx.notify();
        }
        removed
    }

    /// Clear all queued prompts for `session_id`.
    pub fn clear_queued_prompts(&mut self, session_id: &SessionId, cx: &mut Context<Self>) {
        let cleared = self.queued_prompts.remove(session_id).is_some();
        let unpaused = self.paused_queue_sessions.remove(session_id);
        if cleared || unpaused {
            cx.notify();
        }
    }

    /// Remove a queued prompt and stage its exact text, `reply_to`, images, and snippets
    /// for restoration back into the composer.
    pub fn pop_queued_prompt_for_edit(
        &mut self,
        session_id: &SessionId,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Option<QueuedPrompt> {
        let list = self.queued_prompts.get_mut(session_id)?;
        let idx = list.iter().position(|item| item.id == id)?;
        let item = list.remove(idx);
        if list.is_empty() {
            self.queued_prompts.remove(session_id);
            self.paused_queue_sessions.remove(session_id);
        }
        if self.active_session_id.as_ref() == Some(session_id) {
            self.pending_composer_draft = Some(ComposerDraftRestore {
                text: item.text.clone(),
                reply_to: item.reply_to.clone(),
                images: item.images.clone(),
                files: item.files.clone(),
                snippets: item.snippets.clone(),
            });
            self.pending_composer_focus = true;
        }
        cx.notify();
        Some(item)
    }

    /// Promote a queued prompt immediately to a live steering note when the active turn supports steering.
    /// Restores the item to its original position if steering fails (zero-loss invariant).
    pub fn promote_queued_prompt_to_steer(
        &mut self,
        session_id: &SessionId,
        id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.active_session_id.as_ref() != Some(session_id) || !self.can_steer_active_turn() {
            return false;
        }
        let Some((idx, item)) = self.queued_prompts.get_mut(session_id).and_then(|list| {
            let idx = list.iter().position(|q| q.id == id)?;
            Some((idx, list.remove(idx)))
        }) else {
            return false;
        };
        match self.steer_turn_with_context(
            item.text.clone(),
            item.reply_to.clone(),
            item.images.clone(),
            item.files.clone(),
            item.snippets.clone(),
            cx,
        ) {
            Ok(()) => {
                if self
                    .queued_prompts
                    .get(session_id)
                    .is_some_and(Vec::is_empty)
                {
                    self.queued_prompts.remove(session_id);
                    self.paused_queue_sessions.remove(session_id);
                }
                cx.notify();
                true
            }
            Err(err) => {
                let list = self.queued_prompts.entry(session_id.clone()).or_default();
                let insert_at = idx.min(list.len());
                list.insert(insert_at, item);
                self.push_toast(
                    ToastTone::Warn,
                    "Could not steer active turn",
                    Some(err),
                    None,
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    /// Manually resume and dispatch the head queued prompt for `session_id`.
    pub fn send_next_queued_prompt(
        &mut self,
        session_id: &SessionId,
        cx: &mut Context<Self>,
    ) -> bool {
        self.paused_queue_sessions.remove(session_id);
        let Some(item) = self.pop_head_queued_prompt(session_id) else {
            cx.notify();
            return false;
        };
        let ok = self.dispatch_queued_prompt(session_id, item, cx);
        cx.notify();
        ok
    }

    fn pop_head_queued_prompt(&mut self, session_id: &SessionId) -> Option<QueuedPrompt> {
        let list = self.queued_prompts.get_mut(session_id)?;
        if list.is_empty() {
            self.queued_prompts.remove(session_id);
            return None;
        }
        let item = list.remove(0);
        if list.is_empty() {
            self.queued_prompts.remove(session_id);
            self.paused_queue_sessions.remove(session_id);
        }
        Some(item)
    }

    fn restore_head_queued_prompt(&mut self, session_id: &SessionId, item: QueuedPrompt) {
        self.queued_prompts
            .entry(session_id.clone())
            .or_default()
            .insert(0, item);
    }

    fn promote_unconsumed_steering_to_queue(&mut self, sid: &SessionId) {
        let local_notes = self.steering_notes.remove(sid).unwrap_or_default();
        let runtime_unconsumed = self.runtime.take_unconsumed_steering_notes(sid);
        if runtime_unconsumed.is_empty() {
            return;
        }
        let mut to_prepend = Vec::with_capacity(runtime_unconsumed.len());
        for rt_note in runtime_unconsumed {
            if let Some(local) = local_notes.iter().find(|n| n.id == rt_note.id) {
                to_prepend.push(QueuedPrompt {
                    id: format!("q-{}", Uuid::new_v4().simple()),
                    text: local.raw_text.clone(),
                    reply_to: local.reply_to.clone(),
                    images: local.images.clone(),
                    files: local.files.clone(),
                    snippets: local.snippets.clone(),
                });
            } else {
                to_prepend.push(QueuedPrompt {
                    id: format!("q-{}", Uuid::new_v4().simple()),
                    text: rt_note.text,
                    reply_to: None,
                    images: Vec::new(),
                    files: Vec::new(),
                    snippets: Vec::new(),
                });
            }
        }
        if !to_prepend.is_empty() {
            let entry = self.queued_prompts.entry(sid.clone()).or_default();
            to_prepend.extend(std::mem::take(entry));
            *entry = to_prepend;
        }
    }

    fn handle_turn_done_queue(
        &mut self,
        sid: &SessionId,
        completed_normally: bool,
        cx: &mut Context<Self>,
    ) {
        let has_queued = self.queued_prompts.get(sid).is_some_and(|q| !q.is_empty());
        if !has_queued {
            if completed_normally {
                self.paused_queue_sessions.remove(sid);
            }
            return;
        }
        if !completed_normally || self.paused_queue_sessions.contains(sid) {
            self.paused_queue_sessions.insert(sid.clone());
            return;
        }
        let still_running = self
            .snapshot
            .sessions
            .iter()
            .find(|s| &s.session_id == sid)
            .is_some_and(|s| s.active_request_id.is_some());
        if still_running {
            return;
        }
        if let Some(next) = self.pop_head_queued_prompt(sid) {
            let _ = self.dispatch_queued_prompt(sid, next, cx);
        }
    }

    fn dispatch_queued_prompt(
        &mut self,
        session_id: &SessionId,
        item: QueuedPrompt,
        cx: &mut Context<Self>,
    ) -> bool {
        let formatted = format_prompt_with_reply_and_snippets(
            &item.text,
            item.reply_to.as_ref(),
            &item.snippets,
        );
        let mut attachments = item
            .images
            .iter()
            .map(|img| img.to_attachment_dto())
            .collect::<Vec<_>>();
        attachments.extend(item.files.iter().map(|f| f.to_attachment_dto()));
        match self.send_prompt_to_session_checked(session_id.clone(), formatted, attachments, cx) {
            Ok(()) => true,
            Err(err) => {
                self.restore_head_queued_prompt(session_id, item);
                self.paused_queue_sessions.insert(session_id.clone());
                self.push_toast(
                    ToastTone::Error,
                    "Queued prompt could not start",
                    Some(err),
                    None,
                    cx,
                );
                false
            }
        }
    }

    /// Cancel a pending mid-flight steering note chip before it is consumed.
    pub fn cancel_steering_note(&mut self, note_id: &str, cx: &mut Context<Self>) {
        let Some(sid) = self.active_session_id.clone() else {
            return;
        };
        let _ = self.runtime.cancel_steering_note(&sid, note_id);
        if let Some(list) = self.steering_notes.get_mut(&sid) {
            list.retain(|n| n.id != note_id);
            if list.is_empty() {
                self.steering_notes.remove(&sid);
            }
        }
        cx.notify();
    }

    pub fn active_steering_notes(&self) -> &[SteeringNote] {
        self.active_session_id
            .as_ref()
            .and_then(|sid| self.steering_notes.get(sid))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn new_session(&mut self, cx: &mut Context<Self>) {
        self.clear_reply_state();
        let env = self.envelope(FrontendCommand::NewSession, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn switch_session(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        let prev_root = self.active_effective_workspace_root().map(str::to_owned);
        self.clear_reply_state();
        self.last_stream_message_id = None;
        self.unread_sessions.remove(&session_id);
        self.active_session_id = Some(session_id.clone());
        let env = self.envelope(
            FrontendCommand::SwitchSession {
                session_id: session_id.clone(),
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        if self.active_effective_workspace_root() != prev_root.as_deref() {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    pub fn send_prompt(&mut self, prompt: String, cx: &mut Context<Self>) {
        self.send_prompt_with_attachments(prompt, Vec::new(), cx);
    }

    pub fn send_prompt_with_attachments(
        &mut self,
        prompt: String,
        attachments: Vec<AttachmentDto>,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_prompt_with_attachments_checked(prompt, attachments, cx);
    }

    pub fn send_prompt_with_attachments_checked(
        &mut self,
        prompt: String,
        attachments: Vec<AttachmentDto>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let session_id = match self.active_session_id.clone() {
            Some(id) => id,
            None => {
                self.create_session_with_isolation(
                    skarn_protocol::WorkspaceIsolation::Direct,
                    None,
                    cx,
                );
                match self.active_session_id.clone() {
                    Some(id) => id,
                    None => return Err("Could not create a new session.".to_string()),
                }
            }
        };
        self.send_prompt_to_session_checked(session_id, prompt, attachments, cx)
    }

    fn send_prompt_to_session_checked(
        &mut self,
        session_id: SessionId,
        prompt: String,
        attachments: Vec<AttachmentDto>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let trimmed = prompt.trim();
        let has_images = attachments
            .iter()
            .any(|a| a.kind == skarn_protocol::AttachmentKindDto::Image);
        let has_files = attachments
            .iter()
            .any(|a| a.kind == skarn_protocol::AttachmentKindDto::File);
        if trimmed.is_empty() && !has_images && !has_files {
            return Err("Message cannot be empty.".to_string());
        }
        if has_images && !self.active_model_supports_vision() {
            let msg = "Switch to a vision model or remove attachments.".to_string();
            self.push_toast(
                ToastTone::Warn,
                "Model does not support images",
                Some(msg.clone()),
                None,
                cx,
            );
            return Err(msg);
        }
        // Instant frame-1 auto-titling for untitled "New Agent Session" so titlebar & sidebar
        // update immediately before the runtime round-trip or provider response completes.
        let optimistic_title = self
            .snapshot
            .sessions
            .iter()
            .find(|s| s.session_id == session_id)
            .filter(|s| {
                !s.title_is_custom && s.messages.is_empty() && should_auto_retitle(&s.title, false)
            })
            .map(|_| derive_session_title(trimmed));
        if let Some(ref title) = optimistic_title {
            self.apply_title_update(&session_id, title, Some(now_unix_ms()));
        }
        self.active_turn_anchor.remove(&session_id);
        self.pending_turn_start_ms
            .insert(session_id.clone(), now_unix_ms());
        self.ensure_turn_timer(cx);

        let model_id = self.effective_model_id();
        let reasoning_effort = self.active_reasoning_effort();
        let req_id = Self::next_request_id();
        let (effective_mode, system_instructions) = if self.work_mode == ComposerWorkMode::Plan {
            (
                AgentModeDto::ReadOnly,
                Some(PLAN_MODE_SYSTEM_INSTRUCTION.to_string()),
            )
        } else {
            (self.permission_mode, None)
        };
        #[cfg(test)]
        self.dispatched_prompts.push(trimmed.to_string());
        let env = self.envelope(
            FrontendCommand::SendAgent {
                request_id: req_id,
                request: skarn_protocol::AgentRequestDto {
                    session_id: session_id.clone(),
                    prompt: trimmed.to_string(),
                    model_id,
                    mode: effective_mode,
                    reasoning_effort,
                    system_instructions,
                    temperature: None,
                    editor_context: None,
                    attachments,
                    context_mentions: Vec::new(),
                },
            },
            Some(session_id.clone()),
        );
        let res = self.runtime.dispatch_result(env);
        let err_msg = res.as_ref().err().map(|e| e.message.clone());
        let dispatch_err = err_msg.is_some();
        self.record_result(res);
        self.resync_from_runtime();
        if dispatch_err {
            self.pending_turn_start_ms.remove(&session_id);
            if let Some(title) = optimistic_title {
                let still_placeholder = self
                    .snapshot
                    .sessions
                    .iter()
                    .find(|s| s.session_id == session_id)
                    .is_some_and(|s| is_placeholder_session_title(&s.title));
                if still_placeholder {
                    self.apply_title_update(&session_id, &title, Some(now_unix_ms()));
                }
            }
        }
        cx.notify();
        match err_msg {
            Some(msg) => Err(msg),
            None => Ok(()),
        }
    }

    pub fn stop_active_turn(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.active_session() else {
            return;
        };
        let sid = session.session_id.clone();
        let Some(active_req) = session.active_request_id.clone() else {
            let stuck_launch = session.launch_state.is_some();
            let stuck_phase = session
                .state
                .clone()
                .filter(|st| matches!(st.state, AgentPhase::Thinking | AgentPhase::RunningTool));
            if stuck_launch || stuck_phase.is_some() {
                let clear_launch = skarn_protocol::EventEnvelope {
                    protocol_version: skarn_protocol::PROTOCOL_VERSION,
                    workspace_id: None,
                    core_instance_id: self.runtime.core_instance_id(),
                    sequence: 0,
                    request_id: None,
                    session_id: Some(sid.clone()),
                    payload: FrontendEvent::PlaneLaunchStateChanged {
                        session_id: sid.clone(),
                        request_id: None,
                        launch_state: None,
                    },
                };
                self.projection.apply(&clear_launch);
                if let Some(mut st) = stuck_phase {
                    st.state = AgentPhase::Done;
                    st.tool_name = None;
                    let clear_state = skarn_protocol::EventEnvelope {
                        protocol_version: skarn_protocol::PROTOCOL_VERSION,
                        workspace_id: None,
                        core_instance_id: self.runtime.core_instance_id(),
                        sequence: 0,
                        request_id: None,
                        session_id: Some(sid.clone()),
                        payload: FrontendEvent::AgentStateChanged(st),
                    };
                    self.projection.apply(&clear_state);
                }
                if let Some(s) = self
                    .snapshot
                    .sessions
                    .iter_mut()
                    .find(|s| s.session_id == sid)
                {
                    s.launch_state = None;
                    if let Some(st) = s.state.as_mut() {
                        if matches!(st.state, AgentPhase::Thinking | AgentPhase::RunningTool) {
                            st.state = AgentPhase::Done;
                            st.tool_name = None;
                        }
                    }
                }
                self.active_turn_anchor.remove(&sid);
                self.pending_turn_start_ms.remove(&sid);
                self.last_stream_message_id = None;
                self.user_cancelled_sessions.remove(&sid);
                cx.notify();
            }
            return;
        };
        self.user_cancelled_sessions.insert(sid.clone());
        if self.queued_prompts.get(&sid).is_some_and(|q| !q.is_empty())
            || self.steering_notes.get(&sid).is_some_and(|n| !n.is_empty())
        {
            self.paused_queue_sessions.insert(sid.clone());
        }
        let env = self.envelope(
            FrontendCommand::StopChat {
                request_id: active_req,
            },
            Some(sid),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn resolve_approval(
        &mut self,
        approval: &ApprovalNeededDto,
        decision: DecisionDto,
        cx: &mut Context<Self>,
    ) {
        if approval.prompt.is_some() {
            self.last_error = Some(
                "This prompt is an interactive question and must be answered, not approved/denied."
                    .to_string(),
            );
            cx.notify();
            return;
        }
        // Optimistically remove immediately so the card disappears on the same
        // frame and cannot be resurrected by a racing snapshot or hydration.
        self.mark_approval_resolved(&approval.approval_id);
        let env = self.envelope(
            FrontendCommand::AgentDecision {
                request_id: approval.request_id.clone(),
                approval_id: approval.approval_id.clone(),
                decision,
                resolution: None,
            },
            Some(approval.session_id.clone()),
        );
        let res = self.runtime.dispatch_result(env);
        if let Err(err) = res {
            let already_gone = matches!(
                err.code.as_str(),
                "approval_expired"
                    | "approval_mismatch"
                    | "approval_not_pending"
                    | "no_pending_approval"
                    | "park_expired"
                    | "stale_session"
            );
            if already_gone {
                // Keep the stale card pruned cleanly rather than leaving a dead button.
                self.last_error = None;
            } else {
                self.last_error = Some(err.message);
            }
        } else {
            self.last_error = None;
        }
        self.resync_from_runtime();
        cx.notify();
    }

    /// Submit an answer on the dedicated interactive question channel
    /// (`SubmitUserQuestionAnswer`), completely separate from binary approvals.
    pub fn submit_user_question_answer(
        &mut self,
        question: &ApprovalNeededDto,
        option_id: Option<String>,
        text: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.submit_user_question_inner(question, option_id, text, false, cx);
    }

    /// Skip/dismiss a pending interactive question without Approve/Deny language,
    /// recording a quiet skipped Q&A receipt in the session history.
    pub fn skip_user_question(&mut self, question: &ApprovalNeededDto, cx: &mut Context<Self>) {
        self.submit_user_question_inner(
            question,
            None,
            Some("Skipped by user".to_string()),
            true,
            cx,
        );
    }

    fn submit_user_question_inner(
        &mut self,
        question: &ApprovalNeededDto,
        option_id: Option<String>,
        text: Option<String>,
        skipped: bool,
        cx: &mut Context<Self>,
    ) {
        let display_answer = match (&text, &option_id) {
            (Some(t), _) if !t.trim().is_empty() => t.trim().to_string(),
            (_, Some(id)) if !id.trim().is_empty() => id.trim().to_string(),
            _ => {
                if skipped {
                    "Skipped".to_string()
                } else {
                    String::new()
                }
            }
        };
        let (header, prompt_text) = match &question.prompt {
            Some(skarn_protocol::DecisionPromptDto::Question {
                header,
                question: q,
                ..
            }) => (header.clone(), q.clone()),
            None => (None, question.path_or_command.clone()),
        };
        self.mark_approval_resolved(&question.approval_id);
        let res =
            self.runtime
                .submit_user_question_answer(skarn_runtime::SubmitUserQuestionAnswer {
                    request_id: question.request_id.clone(),
                    question_id: question.approval_id.clone(),
                    session_id: Some(question.session_id.clone()),
                    option_id,
                    text,
                });
        if let Err(err) = res {
            self.last_error = Some(err.message);
        } else {
            self.last_error = None;
            let qid = question.approval_id.as_str().to_string();
            let entry = self
                .answered_questions
                .entry(question.session_id.clone())
                .or_default();
            if !entry.iter().any(|r| r.question_id == qid) {
                entry.push(AnsweredQuestionReceipt {
                    question_id: qid,
                    header,
                    question: prompt_text,
                    answer: display_answer,
                    skipped,
                });
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn select_model(&mut self, model_id: String, cx: &mut Context<Self>) {
        match self.runtime.set_active_model(&model_id) {
            Ok(canonical) => {
                self.selected_model_id = Some(canonical.clone());
                self.last_model_by_plane
                    .insert(skarn_protocol::PlaneId::native_skarn(), canonical.clone());
                if self.active_session_id.is_none()
                    && self.resolved_draft_plane().id.is_native_skarn()
                {
                    self.draft_model_id = Some(canonical.clone());
                }
                self.last_error = None;
                if let Some(sid) = self.active_session_id.clone() {
                    let has_turns = self
                        .active_session()
                        .is_some_and(|s| !s.messages.is_empty() || !s.timeline.is_empty());
                    if has_turns {
                        let env = self.envelope(
                            FrontendCommand::HandoffSessionModel {
                                session_id: sid.clone(),
                                target_model_id: canonical,
                                compact: false,
                            },
                            Some(sid),
                        );
                        let res = self.runtime.dispatch_result(env);
                        self.record_result(res);
                    }
                }
            }
            Err(err) => {
                self.last_error = Some(err.message);
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    /// Atomically switch both execution plane and active model.
    ///
    /// When `active_session_id == None` (empty welcome screen), updates and persists
    /// the draft plane + model with zero error toast and zero empty ghost sessions.
    /// When `active_session_id == Some(id)`, switches the active session atomically
    /// and rolls back on failure.
    pub fn select_plane_and_model(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        model_id: String,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let prev_plane = self.active_session_plane();
        let prev_plane_id = prev_plane.id.clone();
        let prev_model_id = self.effective_model_id();
        if let Some(ref pm) = prev_model_id {
            let prev_eff = self
                .active_session()
                .and_then(|s| s.reasoning_effort.as_deref())
                .or_else(|| {
                    if self.active_session_id.is_none() {
                        self.draft_reasoning_effort.as_deref()
                    } else {
                        None
                    }
                });
            if let Some(eff) = prev_eff {
                let prev_cap = self.reasoning_capability_for_plane_model(&prev_plane, Some(pm));
                if let Some(valid) = resolve_effective_reasoning_effort(Some(eff), &prev_cap) {
                    self.last_effort_by_plane_model
                        .insert((prev_plane_id.clone(), pm.to_ascii_lowercase()), valid);
                }
            }
        }
        let switching_plane = prev_plane_id != plane_id;
        let has_session = self.active_session_id.is_some();

        if !has_session {
            let target_desc = match self.validate_plane_selectable(&plane_id) {
                Ok(merged) => merged.descriptor,
                Err(err) => {
                    if switching_plane {
                        self.push_toast(
                            ToastTone::Warn,
                            "Could not switch execution plane",
                            Some(err.message.clone()),
                            None,
                            cx,
                        );
                    }
                    cx.notify();
                    return Err(err);
                }
            };
            let prev_draft_plane = self.draft_plane_id.clone();
            let prev_draft_model = self.draft_model_id.clone();
            let prev_draft_effort = self.draft_reasoning_effort.clone();
            if plane_id.is_native_skarn() {
                match self.runtime.set_active_model(&model_id) {
                    Ok(canonical) => {
                        self.selected_model_id = Some(canonical.clone());
                        self.last_model_by_plane
                            .insert(plane_id.clone(), canonical.clone());
                        self.draft_plane_id = Some(plane_id.clone());
                        self.draft_reasoning_effort = self
                            .reconcile_reasoning_effort_for_plane_model(
                                &target_desc,
                                Some(&canonical),
                            );
                        self.draft_model_id = Some(canonical);
                        self.last_error = None;
                        self.persist_last_execution_plane(&plane_id);
                        cx.notify();
                        return Ok(());
                    }
                    Err(err) => {
                        self.draft_plane_id = prev_draft_plane;
                        self.draft_model_id = prev_draft_model;
                        self.draft_reasoning_effort = prev_draft_effort;
                        self.last_error = Some(err.message.clone());
                        cx.notify();
                        return Err(err);
                    }
                }
            }
            self.draft_plane_id = Some(plane_id.clone());
            self.draft_reasoning_effort =
                self.reconcile_reasoning_effort_for_plane_model(&target_desc, Some(&model_id));
            self.draft_model_id = Some(model_id.clone());
            self.last_model_by_plane.insert(plane_id.clone(), model_id);
            self.last_error = None;
            self.persist_last_execution_plane(&plane_id);
            cx.notify();
            return Ok(());
        }

        if switching_plane {
            if let Err(err) = self.set_session_plane(plane_id.clone()) {
                self.push_toast(
                    ToastTone::Warn,
                    "Could not switch execution plane",
                    Some(err.message.clone()),
                    None,
                    cx,
                );
                cx.notify();
                return Err(err);
            }
        }

        // External planes persist the session-scoped model directly without
        // mutating Native Skarn's global BYOK `settings.skarn.active_model`.
        if !plane_id.is_native_skarn() {
            let sid = self.active_session_id.clone().expect("checked above");
            match self.runtime.set_session_model_only(&sid, Some(&model_id)) {
                Ok(()) => {
                    self.last_model_by_plane
                        .insert(plane_id.clone(), model_id.clone());
                    if let Some(merged) = self.merged_plane(&plane_id) {
                        let next_effort = self.reconcile_reasoning_effort_for_plane_model(
                            &merged.descriptor,
                            Some(&model_id),
                        );
                        self.dispatch_session_reasoning_effort(&sid, next_effort);
                    }
                    self.last_error = None;
                    self.resync_from_runtime();
                    cx.notify();
                    return Ok(());
                }
                Err(err) => {
                    if switching_plane {
                        let _ = self.set_session_plane(prev_plane_id);
                    }
                    self.last_error = Some(err.message.clone());
                    self.resync_from_runtime();
                    cx.notify();
                    return Err(err);
                }
            }
        }

        match self.runtime.set_active_model(&model_id) {
            Ok(canonical) => {
                self.selected_model_id = Some(canonical.clone());
                self.last_model_by_plane
                    .insert(plane_id.clone(), canonical.clone());
                self.last_error = None;
                if plane_id.is_native_skarn() {
                    if let Some(sid) = self.active_session_id.clone() {
                        if let Some(merged) = self.merged_plane(&plane_id) {
                            let next_effort = self.reconcile_reasoning_effort_for_plane_model(
                                &merged.descriptor,
                                Some(&canonical),
                            );
                            self.dispatch_session_reasoning_effort(&sid, next_effort);
                        }
                        let has_turns = self
                            .active_session()
                            .is_some_and(|s| !s.messages.is_empty() || !s.timeline.is_empty());
                        if has_turns {
                            let env = self.envelope(
                                FrontendCommand::HandoffSessionModel {
                                    session_id: sid.clone(),
                                    target_model_id: canonical,
                                    compact: false,
                                },
                                Some(sid),
                            );
                            let res = self.runtime.dispatch_result(env);
                            self.record_result(res);
                        }
                    }
                }
                self.resync_from_runtime();
                cx.notify();
                Ok(())
            }
            Err(err) => {
                // Roll back plane switch so plane_id and model_id remain atomic.
                if switching_plane {
                    let _ = self.set_session_plane(prev_plane_id);
                }
                self.last_error = Some(err.message.clone());
                self.resync_from_runtime();
                cx.notify();
                Err(err)
            }
        }
    }

    pub fn set_reasoning_effort(&mut self, effort: Option<String>, cx: &mut Context<Self>) {
        let plane = self.active_session_plane();
        let model_id = self.effective_model_id();
        let cap = self.reasoning_capability_for_plane_model(&plane, model_id.as_deref());
        let sanitized = effort
            .as_deref()
            .and_then(|e| resolve_effective_reasoning_effort(Some(e), &cap))
            .or(effort);
        if let (Some(ref m), Some(ref eff)) = (&model_id, &sanitized) {
            if let Some(valid) = resolve_effective_reasoning_effort(Some(eff.as_str()), &cap) {
                self.last_effort_by_plane_model
                    .insert((plane.id.clone(), m.to_ascii_lowercase()), valid);
            }
        }
        let Some(sid) = self.active_session_id.clone() else {
            self.draft_reasoning_effort = sanitized;
            cx.notify();
            return;
        };
        self.dispatch_session_reasoning_effort(&sid, sanitized);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn compact_active_context(&mut self, cx: &mut Context<Self>) {
        let Some(sid) = self.active_session_id.clone() else {
            return;
        };
        let Some(model_id) = self.effective_model_id() else {
            self.last_error = Some("Select a model before compacting context.".to_string());
            cx.notify();
            return;
        };
        let env = self.envelope(
            FrontendCommand::HandoffSessionModel {
                session_id: sid.clone(),
                target_model_id: model_id,
                compact: true,
            },
            Some(sid),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Dual-Window IDE Workspace, Explorer, Editor, Git & LSP Methods
    // -----------------------------------------------------------------------

    pub fn runtime(&self) -> Arc<SkarnRuntime> {
        Arc::clone(&self.runtime)
    }

    pub fn preferred_startup_surface(&self) -> StartupSurface {
        self.startup_surface
    }

    pub fn record_surface_focus(&self, surface: AppSurface) {
        self.runtime.record_surface_focus(surface);
    }

    pub fn workspace_root(&self) -> Option<&str> {
        self.bootstrap.workspace.root.as_deref()
    }

    /// Explicit workspace representation: `None` means `Scratch (No Project)` mode.
    pub fn active_project(&self) -> Option<WorkspaceProject> {
        let raw_root = self.bootstrap.workspace.root.as_deref()?.trim();
        if raw_root.is_empty() {
            return None;
        }
        let root = skarn_fs::strip_verbatim_prefix(raw_root).into_owned();
        let raw_name = self.bootstrap.workspace.display_name.trim();
        let name = if raw_name.is_empty() || raw_name == "No workspace open" {
            skarn_settings::project_basename(Path::new(&root))
        } else {
            raw_name.to_string()
        };
        Some(WorkspaceProject {
            root,
            name,
            branch: self.git_branch.clone(),
            is_git_repo: self.git_is_repo,
        })
    }

    pub fn is_scratch_mode(&self) -> bool {
        self.active_project().is_none()
    }

    pub fn workspace_display_name(&self) -> String {
        self.active_project()
            .map(|p| p.name)
            .unwrap_or_else(|| "Scratch".to_string())
    }

    /// Compact grounding label for composer badge & workspace switchers.
    pub fn workspace_badge_label(&self) -> String {
        match self.active_project() {
            Some(proj) => match proj.branch.as_deref().filter(|b| !b.is_empty()) {
                Some(branch) => format!("{} · {branch}", proj.name),
                None => proj.name,
            },
            None => "Scratch · No Project".to_string(),
        }
    }

    /// Deduplicated, verbatim-stripped recent project list ordered newest-first.
    pub fn recent_workspace_entries(&self) -> Vec<RecentWorkspaceEntry> {
        let active_key = self.active_project().map(|p| project_key(Some(&p.root)));
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut push_path = |raw: &str, name_hint: Option<&str>| {
            let clean = skarn_fs::strip_verbatim_prefix(raw.trim()).into_owned();
            if clean.is_empty() {
                return;
            }
            let key = project_key(Some(&clean));
            if !seen.insert(key.clone()) {
                return;
            }
            let name = name_hint
                .map(str::trim)
                .filter(|n| !n.is_empty() && *n != "No workspace open")
                .map(str::to_string)
                .unwrap_or_else(|| skarn_settings::project_basename(Path::new(&clean)));
            let is_trusted = self.runtime.is_workspace_trusted(Path::new(&clean));
            out.push(RecentWorkspaceEntry {
                is_active: active_key.as_deref() == Some(key.as_str()),
                path: clean,
                name,
                is_trusted,
            });
        };
        for p in &self.recent_workspaces {
            push_path(p, None);
        }
        for p in &self.bootstrap.recent_projects {
            push_path(&p.path, Some(&p.name));
        }
        out.truncate(skarn_settings::MAX_RECENT_PROJECTS);
        out
    }

    pub fn set_folder_picker_hook(&mut self, hook: FolderPickerHook) {
        self.folder_picker_hook = Some(hook);
    }

    fn record_recent_workspace(&mut self, clean_root: &str) {
        let clean = skarn_fs::strip_verbatim_prefix(clean_root.trim()).into_owned();
        if clean.is_empty() {
            return;
        }
        let key = project_key(Some(&clean));
        self.recent_workspaces
            .retain(|p| project_key(Some(p)) != key);
        self.recent_workspaces.insert(0, clean.clone());
        self.recent_workspaces
            .truncate(skarn_settings::MAX_RECENT_PROJECTS);
        self.last_workspace = Some(PathBuf::from(clean));
    }

    fn sync_workspace_from_bootstrap(&mut self) {
        self.file_tree = self.bootstrap.file_tree.clone();
        self.file_tree_revision = self.file_tree_revision.wrapping_add(1);
        self.open_buffers = self.bootstrap.buffers.clone();
        self.active_buffer_id = self.bootstrap.active_buffer_id.clone();
        self.git_status = self.bootstrap.git.clone();
        self.diagnostics = self.bootstrap.diagnostics.clone();
        self.lsp_servers = self.bootstrap.lsp_servers.clone();
        self.scoped_grants = self.bootstrap.scoped_grants.clone();
        for w in &self.bootstrap.workflows {
            if !self.workflow_runs.iter().any(|r| r.run_id == w.run_id) {
                self.workflow_runs.push(WorkflowRunDto {
                    run_id: w.run_id.clone(),
                    name: w.name.clone(),
                    status: w.status,
                    phases: w
                        .phases
                        .iter()
                        .map(|name| skarn_protocol::WorkflowPhaseDto {
                            name: name.clone(),
                            status: w.status,
                        })
                        .collect(),
                    steps: w.steps.clone(),
                    reports: w.reports.clone(),
                    artifacts: w.artifacts.clone(),
                    phase_usage: w.phase_usage.clone(),
                    tokens: w.tokens,
                    cost_usd: w.cost_usd,
                    max_cost_usd: 5.0,
                    error: w.detail.clone(),
                });
            }
        }

        // Keep open diff tabs intact while pruning closed file tabs.
        let valid_ids: HashSet<BufferId> = self
            .open_buffers
            .iter()
            .map(|b| b.buffer_id.clone())
            .collect();
        self.open_tabs.retain(|tab| match tab {
            EditorTabKind::File(id) => valid_ids.contains(id),
            EditorTabKind::Diff { .. } | EditorTabKind::Binary { .. } => true,
        });
        for buf in &self.open_buffers {
            let tab = EditorTabKind::File(buf.buffer_id.clone());
            if !self.open_tabs.contains(&tab) {
                self.open_tabs.push(tab);
            }
        }
        if let Some(active) = &self.active_tab {
            if !self.open_tabs.contains(active) {
                self.active_tab = self
                    .active_buffer_id
                    .clone()
                    .map(EditorTabKind::File)
                    .or_else(|| self.open_tabs.first().cloned());
            }
        } else {
            self.active_tab = self
                .active_buffer_id
                .clone()
                .map(EditorTabKind::File)
                .or_else(|| self.open_tabs.first().cloned());
        }

        self.reload_git_repo_entries();
    }

    fn upsert_buffer_snapshot(&mut self, buf: BufferSnapshotDto) {
        if let Some(existing) = self
            .open_buffers
            .iter_mut()
            .find(|b| b.buffer_id == buf.buffer_id)
        {
            *existing = buf.clone();
        } else {
            self.open_buffers.push(buf.clone());
        }
        let tab = EditorTabKind::File(buf.buffer_id);
        if !self.open_tabs.contains(&tab) {
            self.open_tabs.push(tab);
        }
    }

    pub fn reload_git_repo_entries(&mut self) {
        let (is_repo, entries, branch, diff_stats) =
            read_git_repo_entries(self.active_effective_workspace_root());
        self.git_is_repo = is_repo;
        self.git_entries = entries;
        self.git_diff_stats = diff_stats;
        if branch.is_some() {
            self.git_branch = branch;
        } else if self.git_status.branch.is_some() {
            self.git_branch = self.git_status.branch.clone();
        } else if !is_repo {
            self.git_branch = None;
        }
    }

    pub fn buffer_by_id(&self, id: &BufferId) -> Option<&BufferSnapshotDto> {
        self.open_buffers.iter().find(|b| &b.buffer_id == id)
    }

    pub fn active_buffer(&self) -> Option<&BufferSnapshotDto> {
        match &self.active_tab {
            Some(EditorTabKind::File(id)) => self.buffer_by_id(id),
            _ => self
                .active_buffer_id
                .as_ref()
                .and_then(|id| self.buffer_by_id(id)),
        }
    }

    pub fn diagnostics_for_path(&self, rel_path: &str) -> Vec<&DiagnosticDto> {
        let norm = rel_path.replace('\\', "/");
        self.diagnostics
            .iter()
            .filter(|d| d.path.as_str().replace('\\', "/") == norm)
            .collect()
    }

    pub fn diagnostic_counts(&self, rel_path: Option<&str>) -> (usize, usize) {
        let norm = rel_path.map(|p| p.replace('\\', "/"));
        let mut errors = 0usize;
        let mut warnings = 0usize;
        for d in &self.diagnostics {
            if let Some(target) = &norm {
                if d.path.as_str().replace('\\', "/") != *target {
                    continue;
                }
            }
            match d.severity {
                DiagnosticSeverity::Error => errors += 1,
                DiagnosticSeverity::Warning => warnings += 1,
                _ => {}
            }
        }
        (errors, warnings)
    }

    pub fn open_folder_at(&mut self, root: String, cx: &mut Context<Self>) {
        let clean_root = skarn_fs::strip_verbatim_prefix(root.trim()).into_owned();
        let prev_missing = self
            .active_session()
            .and_then(|s| s.project_path.clone().map(|p| (s.session_id.clone(), p)))
            .filter(|(_, p)| {
                let norm = skarn_fs::strip_verbatim_prefix(p.trim());
                !norm.is_empty() && !Path::new(norm.as_ref()).is_dir()
            });
        let env = self.envelope(FrontendCommand::OpenFolderAt { root: clean_root }, None);
        let res = self.runtime.dispatch_result(env);
        let ok = res.is_ok();
        self.record_result(res);
        self.open_tabs.clear();
        self.active_tab = None;
        self.diffs.clear();
        self.agents_selected_diff = None;
        self.file_preview = None;
        self.git_feedback = None;
        self.trust_banner_dismissed_for = None;
        self.pending_untrusted_recovery = None;
        self.resync_from_runtime();
        self.permission_mode = self.runtime.effective_permission_mode();
        if ok {
            if let Some((sid, missing_path)) = prev_missing {
                self.relinked_missing_folder_sessions
                    .insert(sid, missing_path);
            }
            if let Some(ws_root) = self.workspace_root().map(str::to_string) {
                self.record_recent_workspace(&ws_root);
                self.save_gpui_preferences();
            }
        }
        cx.notify();
    }

    /// Detach the active workspace and return cleanly to `Scratch (No Project)`
    /// mode without closing open peer windows or wiping chat history.
    pub fn close_project(&mut self, cx: &mut Context<Self>) {
        let env = self.envelope(FrontendCommand::CloseFolder, None);
        let res = self.runtime.dispatch_result(env);
        let ok = res.is_ok();
        self.record_result(res);
        self.open_tabs.clear();
        self.active_tab = None;
        self.open_buffers.clear();
        self.active_buffer_id = None;
        self.diffs.clear();
        self.agents_selected_diff = None;
        self.file_preview = None;
        self.git_feedback = None;
        self.git_entries.clear();
        self.git_branch = None;
        self.git_is_repo = false;
        self.git_diff_stats = WorkingTreeDiffStats::default();
        self.trust_banner_dismissed_for = None;
        self.pending_untrusted_recovery = None;
        self.resync_from_runtime();
        self.permission_mode = self.runtime.effective_permission_mode();
        if ok {
            self.last_workspace = None;
            self.save_gpui_preferences();
            self.push_toast(
                ToastTone::Info,
                "Project closed",
                Some("Returned to Scratch (No Project) mode.".into()),
                None,
                cx,
            );
        }
        cx.notify();
    }

    /// Open the native OS directory picker via GPUI `cx.prompt_for_paths`,
    /// or invoke the registered headless hook when running in tests.
    pub fn prompt_open_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(hook) = self.folder_picker_hook.clone() {
            if let Some(path) = hook() {
                self.open_folder_at(skarn_fs::display_path(&path), cx);
            }
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Project Folder".into()),
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(path) = paths.into_iter().next() {
                    let clean = skarn_fs::display_path(&path);
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.open_folder_at(clean, cx);
                    });
                }
            }
        })
        .detach();
    }

    /// Create and attach an isolated Git worktree for a parallel session so
    /// concurrent sessions do not collide on the main checkout.
    pub fn new_session_in_worktree(&mut self, cx: &mut Context<Self>) {
        let Some(root_str) = self.workspace_root().map(str::to_string) else {
            self.push_toast(
                ToastTone::Warn,
                "No project open",
                Some("Open a Git repository before creating a worktree session.".into()),
                None,
                cx,
            );
            return;
        };
        let root_path = PathBuf::from(&root_str);
        let short_id = Uuid::new_v4().simple().to_string()[..6].to_string();
        let repo_name = skarn_settings::project_basename(&root_path);
        let wt_name = format!("{repo_name}-wt-{short_id}");
        let branch_name = format!("skarn/session-{short_id}");
        let parent_dir = root_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root_path.clone());
        let target_dir = parent_dir.join(".skarn-worktrees").join(&wt_name);

        self.push_toast(
            ToastTone::Info,
            "Creating worktree…",
            Some(branch_name.clone()),
            None,
            cx,
        );

        let bg = cx.background_executor().clone();
        let branch_for_task = branch_name.clone();
        let task = bg.spawn(async move {
            let repo = skarn_git::GitRepo::open(&root_path)
                .map_err(|err| ("Not a Git repository", err.to_string()))?;
            repo.create_worktree(&wt_name, &branch_for_task, &target_dir)
                .map_err(|err| {
                    (
                        "Could not create worktree",
                        skarn_fs::scrub_verbatim_prefixes(&err.to_string()),
                    )
                })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |bridge, cx| match result {
                Ok(wt_path) => {
                    let display_wt = skarn_fs::display_path(&wt_path);
                    bridge.open_folder_at(display_wt.clone(), cx);
                    bridge.new_session(cx);
                    bridge.push_toast(
                        ToastTone::Ok,
                        format!("Worktree created: {branch_name}"),
                        Some(display_wt),
                        None,
                        cx,
                    );
                }
                Err((title, detail)) => {
                    bridge.push_toast(
                        ToastTone::Error,
                        title,
                        Some(detail),
                        Some(SoundCue::Error),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        let env = self.envelope(FrontendCommand::RefreshTree, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn open_file_tab(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized.clone()) else {
            self.last_error = Some(format!("Invalid workspace path: {normalized}"));
            cx.notify();
            return;
        };
        let env = self.envelope(
            FrontendCommand::OpenFile {
                path: ws_path.clone(),
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if let Err(err) = res {
            if err.code == "binary_file" {
                let size_bytes = self
                    .workspace_root()
                    .and_then(|root| std::fs::metadata(Path::new(root).join(&normalized)).ok())
                    .map(|m| m.len())
                    .unwrap_or(0);
                let tab = EditorTabKind::Binary {
                    path: ws_path,
                    size_bytes,
                    file_type: binary_file_type_label(&normalized).to_string(),
                };
                if !self.open_tabs.iter().any(|existing| match existing {
                    EditorTabKind::Binary { path, .. } => {
                        path.as_str().replace('\\', "/") == normalized
                    }
                    _ => false,
                }) {
                    self.open_tabs.push(tab.clone());
                }
                self.active_tab = Some(tab);
                self.last_error = None;
                cx.notify();
                return;
            }
            self.last_error = Some(err.message);
            cx.notify();
            return;
        }
        self.last_error = None;
        self.resync_from_runtime();
        if let Some(buf) = self
            .open_buffers
            .iter()
            .find(|b| b.path.as_str().replace('\\', "/") == normalized)
        {
            let id = buf.buffer_id.clone();
            self.active_buffer_id = Some(id.clone());
            self.active_tab = Some(EditorTabKind::File(id.clone()));
            let _ = self.runtime.dispatch_result(
                self.envelope(FrontendCommand::SetActiveBuffer { buffer_id: id }, None),
            );
        }
        cx.notify();
    }

    pub fn set_active_tab(&mut self, tab: EditorTabKind, cx: &mut Context<Self>) {
        if let EditorTabKind::File(ref id) = tab {
            self.active_buffer_id = Some(id.clone());
            let _ = self.runtime.dispatch_result(self.envelope(
                FrontendCommand::SetActiveBuffer {
                    buffer_id: id.clone(),
                },
                None,
            ));
        }
        self.active_tab = Some(tab);
        cx.notify();
    }

    pub fn close_tab(&mut self, tab: &EditorTabKind, cx: &mut Context<Self>) {
        if let Some(idx) = self.open_tabs.iter().position(|t| t == tab) {
            self.open_tabs.remove(idx);
            if let EditorTabKind::File(id) = tab {
                let _ = self.runtime.dispatch_result(self.envelope(
                    FrontendCommand::CloseBuffer {
                        buffer_id: id.clone(),
                    },
                    None,
                ));
                self.open_buffers.retain(|b| &b.buffer_id != id);
            } else if let EditorTabKind::Diff { path, staged } = tab {
                self.diffs.remove(&(path.as_str().to_string(), *staged));
            }
            if self.active_tab.as_ref() == Some(tab) {
                let next = if self.open_tabs.is_empty() {
                    None
                } else {
                    let pick = idx.min(self.open_tabs.len() - 1);
                    Some(self.open_tabs[pick].clone())
                };
                self.active_tab = next.clone();
                if let Some(EditorTabKind::File(id)) = next {
                    self.active_buffer_id = Some(id);
                } else {
                    self.active_buffer_id = None;
                }
            }
            cx.notify();
        }
    }

    pub fn close_active_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(active) = self.active_tab.clone() {
            self.close_tab(&active, cx);
        }
    }

    pub fn apply_buffer_text(
        &mut self,
        buffer_id: &BufferId,
        new_text: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((version, change)) = self
            .buffer_by_id(buffer_id)
            .and_then(|b| compute_minimal_text_change(&b.text, new_text).map(|c| (b.version, c)))
        else {
            return false;
        };
        let env = self.envelope(
            FrontendCommand::ApplyEditorChange {
                buffer_id: buffer_id.clone(),
                version,
                changes: vec![change.clone()],
            },
            None,
        );
        match self.runtime.dispatch_result(env) {
            Ok(_) => {
                if let Some(buf) = self
                    .open_buffers
                    .iter_mut()
                    .find(|b| &b.buffer_id == buffer_id)
                {
                    buf.text = new_text.to_string();
                    buf.version = version.saturating_add(1);
                    buf.dirty = true;
                }
                self.last_error = None;
                cx.notify();
                true
            }
            Err(err) => {
                self.last_error = Some(err.message.clone());
                self.push_toast(
                    ToastTone::Error,
                    "Save failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn save_buffer(&mut self, buffer_id: &BufferId, cx: &mut Context<Self>) -> bool {
        let env = self.envelope(
            FrontendCommand::SaveBuffer {
                buffer_id: buffer_id.clone(),
            },
            None,
        );
        match self.runtime.dispatch_result(env) {
            Ok(_) => {
                self.last_error = None;
                if let Some(buf) = self
                    .open_buffers
                    .iter_mut()
                    .find(|b| &b.buffer_id == buffer_id)
                {
                    buf.dirty = false;
                }
                self.resync_from_runtime();
                cx.notify();
                true
            }
            Err(err) => {
                self.last_error = Some(err.message.clone());
                self.push_toast(
                    ToastTone::Error,
                    "Save failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn save_active_buffer(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(EditorTabKind::File(id)) = self.active_tab.clone() else {
            return false;
        };
        self.save_buffer(&id, cx)
    }

    pub fn refresh_git(&mut self, cx: &mut Context<Self>) {
        self.reload_git_repo_entries();
        self.resync_from_runtime();
        // Refresh any open diff tabs so stage/unstage/edit changes show immediately.
        let open_diff_keys: Vec<(WorkspacePath, bool)> = self
            .diffs
            .values()
            .map(|d| (d.path.clone(), d.staged))
            .collect();
        for (path, staged) in open_diff_keys {
            self.load_git_diff_into_cache(&path, staged);
        }
        cx.notify();
    }

    pub fn git_stage(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized) else {
            self.git_feedback = Some(Err(format!("Invalid path: {rel_path}")));
            cx.notify();
            return;
        };
        let res = self
            .runtime
            .dispatch_result(self.envelope(FrontendCommand::GitStage { path: ws_path }, None));
        match res {
            Ok(_) => {
                self.git_feedback = None;
                self.refresh_git(cx);
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message));
                cx.notify();
            }
        }
    }

    pub fn git_unstage(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized) else {
            self.git_feedback = Some(Err(format!("Invalid path: {rel_path}")));
            cx.notify();
            return;
        };
        let res = self
            .runtime
            .dispatch_result(self.envelope(FrontendCommand::GitUnstage { path: ws_path }, None));
        match res {
            Ok(_) => {
                self.git_feedback = None;
                self.refresh_git(cx);
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message));
                cx.notify();
            }
        }
    }

    pub fn git_discard(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized.clone()) else {
            self.git_feedback = Some(Err(format!("Invalid path: {rel_path}")));
            cx.notify();
            return;
        };
        let res = self
            .runtime
            .dispatch_result(self.envelope(FrontendCommand::GitDiscard { path: ws_path }, None));
        match res {
            Ok(_) => {
                self.git_feedback = Some(Ok(format!("Discarded changes in {normalized}.")));
                self.refresh_git(cx);
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message));
                cx.notify();
            }
        }
    }

    pub fn git_commit(&mut self, message: &str, cx: &mut Context<Self>) -> bool {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            self.git_feedback = Some(Err("Commit message cannot be empty.".to_string()));
            cx.notify();
            return false;
        }
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::GitCommit {
                message: trimmed.to_string(),
            },
            None,
        ));
        match res {
            Ok(_) => {
                let short_sha = self.latest_git_short_sha();
                let summary = match short_sha {
                    Some(sha) => format!("Committed {sha}"),
                    None => format!("Committed: {trimmed}"),
                };
                self.git_feedback = Some(Ok(summary.clone()));
                self.push_toast(ToastTone::Ok, summary, Some(trimmed.to_string()), None, cx);
                self.refresh_git(cx);
                true
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message.clone()));
                self.push_toast(
                    ToastTone::Error,
                    "Commit failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    fn latest_git_short_sha(&self) -> Option<String> {
        let root = self.bootstrap.workspace.root.as_deref()?;
        let repo = skarn_git::GitRepo::open(Path::new(root)).ok()?;
        let commits = repo.log(1, None).ok()?;
        commits.into_iter().next().map(|c| c.short_id)
    }

    /// Commit staged changes (or stage all tracked/untracked workspace changes when
    /// nothing is staged yet) from the Right Inspector `Changes` rail, honoring
    /// workspace trust and refreshing status immediately.
    pub fn commit_workspace_changes(&mut self, message: &str, cx: &mut Context<Self>) -> bool {
        let trimmed = message.trim();
        if trimmed.is_empty() || self.git_op_in_flight {
            return false;
        }
        if !self.is_active_workspace_trusted() {
            let reason = "Trust this workspace to allow file edits and commands";
            self.trigger_untrusted_recovery(reason, None);
            self.git_feedback = Some(Err("Trust this workspace to commit changes.".to_string()));
            self.push_toast(
                ToastTone::Warn,
                "Workspace trust required",
                Some("Trust this workspace to commit changes.".to_string()),
                None,
                cx,
            );
            cx.notify();
            return false;
        }
        self.git_op_in_flight = true;
        cx.notify();

        let has_staged = self.git_entries.iter().any(|e| e.is_staged());
        if !has_staged {
            let stage_res = self
                .runtime
                .dispatch_result(self.envelope(FrontendCommand::GitStageAll, None));
            if let Err(err) = stage_res {
                self.git_op_in_flight = false;
                self.git_feedback = Some(Err(err.message.clone()));
                self.push_toast(
                    ToastTone::Error,
                    "Commit failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                cx.notify();
                return false;
            }
        }

        let commit_res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::GitCommit {
                message: trimmed.to_string(),
            },
            None,
        ));
        self.git_op_in_flight = false;
        match commit_res {
            Ok(_) => {
                let short_sha = self.latest_git_short_sha();
                let summary = match short_sha {
                    Some(sha) => format!("Committed {sha}"),
                    None => format!("Committed: {trimmed}"),
                };
                self.git_feedback = Some(Ok(summary.clone()));
                self.push_toast(ToastTone::Ok, summary, Some(trimmed.to_string()), None, cx);
                self.refresh_git(cx);
                true
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message.clone()));
                self.push_toast(
                    ToastTone::Error,
                    "Commit failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                self.refresh_git(cx);
                false
            }
        }
    }

    pub fn record_editor_handoff(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        self.last_editor_handoff_path = Some(rel_path.replace('\\', "/"));
        self.open_file_tab(rel_path, cx);
    }

    pub fn trigger_untrusted_recovery(
        &mut self,
        reason: impl Into<String>,
        requested_mode: Option<AgentModeDto>,
    ) {
        let Some(proj) = self.active_project() else {
            return;
        };
        if self.is_active_workspace_trusted() {
            return;
        }
        self.pending_untrusted_recovery = Some(PendingUntrustedRecovery {
            reason: reason.into(),
            requested_mode,
            workspace_key: project_key(Some(&proj.root)),
        });
    }

    pub fn active_recovery_state(&self) -> Option<ComposerRecoveryState> {
        let session = self.active_session()?;

        // 1. Workspace folder missing on disk (highest priority).
        if let Some(proj_path) = session.project_path.as_deref() {
            let clean = skarn_fs::strip_verbatim_prefix(proj_path.trim()).into_owned();
            let already_relinked = self
                .relinked_missing_folder_sessions
                .get(&session.session_id)
                .is_some_and(|old| project_key(Some(old)) == project_key(Some(&clean)));
            if !clean.is_empty() && !already_relinked && !self.dir_exists_cached(&clean) {
                return Some(ComposerRecoveryState::FolderMissing {
                    path: clean,
                    session_id: session.session_id.clone(),
                });
            }
        } else if let Some(root) = self.workspace_root() {
            let clean = skarn_fs::strip_verbatim_prefix(root.trim()).into_owned();
            if !clean.is_empty() && !self.dir_exists_cached(&clean) {
                return Some(ComposerRecoveryState::FolderMissing {
                    path: clean,
                    session_id: session.session_id.clone(),
                });
            }
        }

        // 2. Workspace trust required (resolves PR #13 follow-up inline).
        if let Some(proj) = self.active_project() {
            if !self.is_active_workspace_trusted() {
                let ws_key = project_key(Some(&proj.root));
                if let Some(pending) = self.pending_untrusted_recovery.as_ref() {
                    if pending.workspace_key == ws_key {
                        return Some(ComposerRecoveryState::WorkspaceUntrusted {
                            reason: pending.reason.clone(),
                            requested_mode: pending.requested_mode,
                        });
                    }
                }
                if let Some(err) = session.last_error.as_ref() {
                    if is_untrusted_error(&err.code, &err.message) {
                        let sig = format!("{}:{}", err.code, err.message);
                        if self.dismissed_turn_error_for.as_ref()
                            != Some(&(session.session_id.clone(), sig))
                        {
                            return Some(ComposerRecoveryState::WorkspaceUntrusted {
                                reason: "Trust this workspace to allow file edits and commands"
                                    .to_string(),
                                requested_mode: None,
                            });
                        }
                    }
                }
            }
        }

        // 3. Branch drift relative to the session's recorded starting/expected branch.
        if let Some(proj) = self.active_project() {
            let same_workspace = match session.project_path.as_deref() {
                Some(p) => project_key(Some(p)) == project_key(Some(&proj.root)),
                None => true,
            };
            if same_workspace && self.git_is_repo {
                if let (Some(expected), Some(current)) = (
                    session
                        .branch_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    self.git_branch
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                ) {
                    if expected != current {
                        return Some(ComposerRecoveryState::BranchDrifted {
                            session_id: session.session_id.clone(),
                            expected: expected.to_string(),
                            current: current.to_string(),
                        });
                    }
                }
            }
        }

        // 4. Most recent turn failed due to provider/auth/model error.
        if !self.is_active_turn_running() {
            if let Some(err) = session.last_error.as_ref() {
                if !is_untrusted_error(&err.code, &err.message) {
                    let sig = format!("{}:{}", err.code, err.message);
                    if self.dismissed_turn_error_for.as_ref()
                        != Some(&(session.session_id.clone(), sig))
                    {
                        let last_user = session
                            .messages
                            .iter()
                            .rev()
                            .find(|m| m.role == skarn_protocol::MessageRole::User);
                        return Some(ComposerRecoveryState::TurnFailed {
                            session_id: session.session_id.clone(),
                            message: compact_human_error(&err.message),
                            retry_message_id: last_user.map(|m| m.message_id.clone()),
                            retry_prompt: last_user.map(|m| m.text.clone()),
                        });
                    }
                }
            }
        }

        None
    }

    pub fn dismiss_recovery_bar(&mut self, cx: &mut Context<Self>) {
        match self.active_recovery_state() {
            Some(ComposerRecoveryState::WorkspaceUntrusted { .. }) => {
                self.pending_untrusted_recovery = None;
                if let Some(session) = self.active_session() {
                    if let Some(err) = session.last_error.as_ref() {
                        if is_untrusted_error(&err.code, &err.message) {
                            let sig = format!("{}:{}", err.code, err.message);
                            self.dismissed_turn_error_for = Some((session.session_id.clone(), sig));
                        }
                    }
                }
                cx.notify();
            }
            Some(ComposerRecoveryState::TurnFailed { session_id, .. }) => {
                if let Some(session) = self
                    .snapshot
                    .sessions
                    .iter()
                    .find(|s| s.session_id == session_id)
                {
                    if let Some(err) = session.last_error.as_ref() {
                        let sig = format!("{}:{}", err.code, err.message);
                        self.dismissed_turn_error_for = Some((session_id, sig));
                    }
                }
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn restore_expected_branch(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ComposerRecoveryState::BranchDrifted { expected, .. }) =
            self.active_recovery_state()
        else {
            return false;
        };
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::GitSwitchBranch {
                name: expected.clone(),
            },
            None,
        ));
        match res {
            Ok(_) => {
                self.last_error = None;
                self.refresh_git(cx);
                self.push_toast(
                    ToastTone::Ok,
                    format!("Restored branch {expected}"),
                    None,
                    None,
                    cx,
                );
                true
            }
            Err(err) => {
                self.push_toast(
                    ToastTone::Warn,
                    format!("Could not switch to {expected}"),
                    Some(err.message),
                    None,
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn keep_current_branch(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ComposerRecoveryState::BranchDrifted {
            session_id,
            current,
            ..
        }) = self.active_recovery_state()
        else {
            return false;
        };
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::SetSessionExpectedBranch {
                session_id: session_id.clone(),
                branch_name: Some(current.clone()),
            },
            Some(session_id.clone()),
        ));
        match res {
            Ok(_) => {
                if let Some(session) = self
                    .snapshot
                    .sessions
                    .iter_mut()
                    .find(|s| s.session_id == session_id)
                {
                    session.branch_name = Some(current.clone());
                }
                self.resync_from_runtime();
                cx.notify();
                true
            }
            Err(err) => {
                self.push_toast(
                    ToastTone::Warn,
                    "Could not update session branch",
                    Some(err.message),
                    None,
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn retry_prompt_for_turn(&mut self, prompt: String, cx: &mut Context<Self>) -> bool {
        if self.is_active_turn_running() || prompt.trim().is_empty() {
            return false;
        }
        self.dismissed_turn_error_for = None;
        self.send_prompt(prompt, cx);
        true
    }

    pub fn retry_last_failed_turn(&mut self, cx: &mut Context<Self>) {
        let Some(ComposerRecoveryState::TurnFailed {
            session_id,
            retry_message_id,
            retry_prompt,
            ..
        }) = self.active_recovery_state()
        else {
            return;
        };
        self.dismissed_turn_error_for = None;
        if let Some(message_id) = retry_message_id {
            let res = self.runtime.dispatch_result(self.envelope(
                FrontendCommand::RetryMessage {
                    session_id: session_id.clone(),
                    message_id,
                },
                Some(session_id.clone()),
            ));
            match res {
                Ok(_) => {
                    self.pending_turn_start_ms.insert(session_id, now_unix_ms());
                    self.ensure_turn_timer(cx);
                    self.resync_from_runtime();
                    cx.notify();
                }
                Err(err) => {
                    self.last_error = Some(err.message.clone());
                    self.push_toast(
                        ToastTone::Warn,
                        "Retry unavailable",
                        Some(err.message),
                        None,
                        cx,
                    );
                    cx.notify();
                }
            }
            return;
        }
        if let Some(prompt) = retry_prompt.filter(|p| !p.trim().is_empty()) {
            self.send_prompt(prompt, cx);
        }
    }

    fn load_git_diff_into_cache(&mut self, path: &WorkspacePath, staged: bool) {
        let mut file_diff = skarn_git::FileDiff::default();
        if let Some(root) = self.active_effective_workspace_root() {
            if let Ok(repo) = skarn_git::GitRepo::open(Path::new(root)) {
                let rel = Path::new(path.as_str());
                let res = if staged {
                    repo.diff_index(rel)
                } else {
                    repo.diff_workdir(rel)
                };
                if let Ok(d) = res {
                    file_diff = d;
                }
            }
        }
        let fallback_unified = file_diff.to_unified();
        self.diffs.insert(
            (path.as_str().to_string(), staged),
            ActiveDiffState {
                path: path.clone(),
                staged,
                file_diff,
                fallback_unified,
            },
        );
    }

    pub fn open_git_diff_tab(&mut self, rel_path: &str, staged: bool, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized.clone()) else {
            self.git_feedback = Some(Err(format!("Invalid diff path: {normalized}")));
            cx.notify();
            return;
        };
        self.load_git_diff_into_cache(&ws_path, staged);
        let tab = EditorTabKind::Diff {
            path: ws_path,
            staged,
        };
        if !self.open_tabs.contains(&tab) {
            self.open_tabs.push(tab.clone());
        }
        self.active_tab = Some(tab);
        self.agents_selected_diff = Some((normalized, staged));
        cx.notify();
    }

    pub fn select_agents_diff(&mut self, rel_path: &str, staged: bool, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized.clone()) else {
            return;
        };
        self.load_git_diff_into_cache(&ws_path, staged);
        self.agents_selected_diff = Some((normalized, staged));
        cx.notify();
    }

    pub fn clear_agents_diff(&mut self, cx: &mut Context<Self>) {
        self.agents_selected_diff = None;
        cx.notify();
    }

    pub fn diff_for(&self, rel_path: &str, staged: bool) -> Option<&ActiveDiffState> {
        let normalized = rel_path.replace('\\', "/");
        self.diffs.get(&(normalized, staged))
    }

    pub fn toggle_quick_open(&mut self, cx: &mut Context<Self>) {
        self.quick_open_visible = !self.quick_open_visible;
        cx.notify();
    }

    pub fn close_quick_open(&mut self, cx: &mut Context<Self>) {
        if self.quick_open_visible {
            self.quick_open_visible = false;
            cx.notify();
        }
    }

    pub fn open_command_palette(&mut self, cx: &mut Context<Self>) {
        self.command_palette_open = true;
        self.quick_open_visible = false;
        cx.notify();
    }

    pub fn close_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.command_palette_open {
            self.command_palette_open = false;
            cx.notify();
        }
    }

    pub fn toggle_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.command_palette_open {
            self.close_command_palette(cx);
        } else {
            self.open_command_palette(cx);
        }
    }

    pub fn toggle_frame_timing_hud(&mut self, cx: &mut Context<Self>) {
        self.frame_timing_hud_visible = !self.frame_timing_hud_visible;
        cx.notify();
    }

    pub fn live_sidebar_width_px(&self) -> f32 {
        f32::from_bits(
            self.live_sidebar_width_bits
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    pub fn set_live_sidebar_width_px(&self, width_px: f32) {
        self.live_sidebar_width_bits.store(
            width_px.max(0.0).to_bits(),
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    pub fn close_folder(&mut self, cx: &mut Context<Self>) {
        let env = self.envelope(FrontendCommand::CloseFolder, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.open_tabs.clear();
        self.active_tab = None;
        self.diffs.clear();
        self.agents_selected_diff = None;
        self.file_preview = None;
        self.git_feedback = None;
        self.resync_from_runtime();
        cx.notify();
    }

    /// Open a modified file from an inline turn file-change pill.
    /// In `AgentsWindow` opens the Right Inspector readable `FilePreviewPaneView` (`Preview | Diff`);
    /// in `EditorWindow` opens or focuses its diff tab in the center workbench.
    fn upsert_turn_checkpoint(&mut self, summary: TurnCheckpointSummaryDto) {
        self.turn_checkpoints
            .retain(|cp| !(cp.session_id == summary.session_id && cp.turn_id == summary.turn_id));
        self.turn_checkpoints.push(summary);
        self.transcript_epoch = self.transcript_epoch.wrapping_add(1);
    }

    pub fn checkpoint_for_turn(
        &self,
        session_id: &SessionId,
        turn_id: &str,
    ) -> Option<&TurnCheckpointSummaryDto> {
        self.turn_checkpoints
            .iter()
            .find(|cp| &cp.session_id == session_id && cp.turn_id.as_str() == turn_id)
    }

    /// Returns `true` iff `(session_id, turn_id)` has a valid, un-undone, conflict-free
    /// checkpoint in `skarn-runtime` with no later non-undone checkpoint or dirty buffer
    /// touching any of the same workspace files.
    pub fn is_checkpoint_safely_undoable(&self, session_id: &SessionId, turn_id: &str) -> bool {
        let Some((idx, cp)) = self
            .turn_checkpoints
            .iter()
            .enumerate()
            .find(|(_, cp)| &cp.session_id == session_id && cp.turn_id.as_str() == turn_id)
        else {
            return false;
        };
        if cp.undone || !cp.conflicts.is_empty() || cp.files.is_empty() {
            return false;
        }
        let norm = |p: &str| {
            let replaced = p.replace('\\', "/");
            #[cfg(windows)]
            {
                replaced.to_ascii_lowercase()
            }
            #[cfg(not(windows))]
            {
                replaced
            }
        };
        let touched: HashSet<String> = cp.files.iter().map(|f| norm(&f.path)).collect();
        // Invalidate if any later non-undone checkpoint in the same session edited the same file.
        for (other_idx, other) in self.turn_checkpoints.iter().enumerate() {
            if other_idx == idx || &other.session_id != session_id || other.undone {
                continue;
            }
            let is_later = other.created_at_ms > cp.created_at_ms
                || (other.created_at_ms == cp.created_at_ms && other_idx > idx);
            if is_later && other.files.iter().any(|f| touched.contains(&norm(&f.path))) {
                return false;
            }
        }
        // Also bail cleanly if an open editor buffer for any touched file has unsaved edits.
        !self
            .open_buffers
            .iter()
            .any(|b| b.dirty && touched.contains(&norm(b.path.as_str())))
    }

    /// Dispatch safe atomic `UndoAgentTurn` via `skarn-runtime` / `TurnCheckpointStore`.
    pub fn undo_agent_turn(
        &mut self,
        session_id: SessionId,
        turn_id: TurnId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let file_count = self
            .checkpoint_for_turn(&session_id, turn_id.as_str())
            .map(|cp| cp.files.len())
            .unwrap_or(0);
        let env = self.envelope(
            FrontendCommand::UndoAgentTurn {
                session_id: session_id.clone(),
                turn_id,
            },
            Some(session_id),
        );
        match self.runtime.dispatch_result(env) {
            Ok(_) => {
                self.resync_from_runtime();
                self.reload_git_repo_entries();
                self.push_toast(
                    ToastTone::Ok,
                    format!(
                        "Undone {file_count} {}",
                        if file_count == 1 {
                            "file edit"
                        } else {
                            "file edits"
                        }
                    ),
                    None,
                    None,
                    cx,
                );
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.resync_from_runtime();
                self.push_toast(
                    ToastTone::Warn,
                    "Undo unavailable",
                    Some(err.message.clone()),
                    None,
                    cx,
                );
                cx.notify();
                Err(err.message)
            }
        }
    }

    /// Open and focus the docked Right Inspector directly on the `Changes` tab list.
    pub fn open_changes_inspector(&mut self, cx: &mut Context<Self>) {
        self.file_preview = None;
        self.agents_selected_diff = None;
        self.set_inspector_tab(InspectorTab::Changes, cx);
    }

    pub fn open_turn_file_diff(&mut self, rel_path: &str, in_editor: bool, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        if in_editor {
            self.open_git_diff_tab(&normalized, false, cx);
        } else {
            self.open_file_preview(&normalized, false, FilePreviewMode::Preview, cx);
        }
    }

    /// Open a workspace file in `AgentsWindow`'s Right Inspector readable Preview pane.
    pub fn open_file_preview(
        &mut self,
        rel_path: &str,
        staged: bool,
        mode: FilePreviewMode,
        cx: &mut Context<Self>,
    ) {
        let normalized = rel_path.replace('\\', "/");
        if let Ok(ws_path) = WorkspacePath::new(normalized.clone()) {
            self.load_git_diff_into_cache(&ws_path, staged);
        }
        let (additions, deletions) = self
            .compute_preview_diff_counts(&normalized, staged)
            .unwrap_or((0, 0));
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.inspector_tab = if staged || mode == FilePreviewMode::Diff {
            InspectorTab::Changes
        } else {
            InspectorTab::Files
        };
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.agents_selected_diff = None;
        self.file_preview = Some(FilePreviewState {
            rel_path: normalized,
            mode,
            staged,
            additions,
            deletions,
            inline_content: None,
            inline_lang: None,
        });
        self.file_preview_revision = self.file_preview_revision.wrapping_add(1);
        self.reload_git_repo_entries();
        cx.notify();
    }

    /// Open an inline assistant message / code snippet in the readable Preview pane.
    pub fn open_inline_preview(
        &mut self,
        title: String,
        content: String,
        lang: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.inspector_tab = InspectorTab::Files;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.agents_selected_diff = None;
        self.file_preview = Some(FilePreviewState {
            rel_path: title,
            mode: FilePreviewMode::Preview,
            staged: false,
            additions: 0,
            deletions: 0,
            inline_content: Some(content),
            inline_lang: lang,
        });
        self.file_preview_revision = self.file_preview_revision.wrapping_add(1);
        cx.notify();
    }

    /// Toggle `Preview | Diff` inside the active readable file preview pane.
    pub fn set_file_preview_mode(&mut self, mode: FilePreviewMode, cx: &mut Context<Self>) {
        let Some(ref mut fp) = self.file_preview else {
            return;
        };
        if fp.mode != mode {
            fp.mode = mode;
            if mode == FilePreviewMode::Diff && fp.inline_content.is_none() {
                let path = fp.rel_path.clone();
                let staged = fp.staged;
                if let Ok(ws_path) = WorkspacePath::new(path) {
                    self.load_git_diff_into_cache(&ws_path, staged);
                }
            }
            cx.notify();
        }
    }

    /// Close the readable file preview pane and return to the inspector tab content.
    pub fn close_file_preview(&mut self, cx: &mut Context<Self>) {
        if self.file_preview.take().is_some() {
            cx.notify();
        }
    }

    /// Refresh diff cache and bump preview revision so `FilePreviewPaneView` reloads from disk.
    #[allow(dead_code)]
    pub fn bump_file_preview_revision(&mut self, cx: &mut Context<Self>) {
        if let Some((path, staged)) = self
            .file_preview
            .as_ref()
            .filter(|fp| fp.inline_content.is_none())
            .map(|fp| (fp.rel_path.clone(), fp.staged))
        {
            if let Ok(ws_path) = WorkspacePath::new(path.clone()) {
                self.load_git_diff_into_cache(&ws_path, staged);
            }
            if let Some((a, d)) = self.compute_preview_diff_counts(&path, staged) {
                if let Some(ref mut fp) = self.file_preview {
                    fp.additions = a;
                    fp.deletions = d;
                }
            }
            self.file_preview_revision = self.file_preview_revision.wrapping_add(1);
            cx.notify();
        }
    }

    fn compute_preview_diff_counts(&self, rel_path: &str, staged: bool) -> Option<(usize, usize)> {
        let diff = self.diff_for(rel_path, staged)?;
        let rows = if !diff.file_diff.is_empty() || diff.file_diff.truncated {
            crate::diff_view::flatten_file_diff(&diff.file_diff)
        } else {
            crate::diff_view::parse_unified_diff(&diff.fallback_unified)
        };
        Some(crate::diff_view::diff_line_counts(&rows))
    }

    pub fn toggle_agents_changes(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open && self.inspector_tab == InspectorTab::Changes {
            self.close_inspector(cx);
        } else {
            self.set_inspector_tab(InspectorTab::Changes, cx);
        }
    }

    pub fn toggle_overview_popover(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open && self.inspector_overview_mode {
            self.close_inspector(cx);
            return;
        }
        self.overview_popover_open = !self.overview_popover_open;
        if self.overview_popover_open {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    pub fn close_overview_popover(&mut self, cx: &mut Context<Self>) -> bool {
        if self.overview_popover_open {
            self.overview_popover_open = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    pub fn dock_inspector_overview(&mut self, cx: &mut Context<Self>) {
        self.overview_popover_open = false;
        self.inspector_open = true;
        self.inspector_overview_mode = true;
        self.agents_changes_open = true;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.reload_git_repo_entries();
        cx.notify();
    }

    pub fn open_inspector_overview_mode(&mut self, cx: &mut Context<Self>) {
        self.overview_popover_open = false;
        self.inspector_open = true;
        self.inspector_overview_mode = true;
        self.agents_changes_open = true;
        self.file_preview = None;
        self.agents_selected_diff = None;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.reload_git_repo_entries();
        cx.notify();
    }

    pub fn open_inspector_tool(&mut self, tab: InspectorTab, cx: &mut Context<Self>) {
        self.inspector_overview_mode = false;
        if tab == InspectorTab::Terminal {
            self.open_inspector_terminal(cx);
        } else {
            self.set_inspector_tab(tab, cx);
        }
    }

    pub fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open {
            self.close_inspector(cx);
        } else {
            self.inspector_open = true;
            self.agents_changes_open = true;
            if let Some(sid) = self.active_session_id.clone() {
                self.inspector_pinned_closed_sessions.remove(&sid);
            }
            if self.inspector_overview_mode || self.inspector_tab == InspectorTab::Changes {
                self.reload_git_repo_entries();
            } else if self.inspector_tab == InspectorTab::Files {
                self.refresh_tree(cx);
            }
            cx.notify();
        }
    }

    pub fn close_inspector(&mut self, cx: &mut Context<Self>) {
        self.inspector_open = false;
        self.agents_changes_open = false;
        self.auto_surface_inspector_pending = false;
        if self.sidebar_auto_collapsed_by_inspector {
            self.sidebar_open = true;
            self.sidebar_auto_collapsed_by_inspector = false;
        }
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.insert(sid);
        }
        cx.notify();
    }

    pub fn set_inspector_tab(&mut self, tab: InspectorTab, cx: &mut Context<Self>) {
        self.inspector_tab = tab;
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.file_preview = None;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        if tab == InspectorTab::Changes {
            self.reload_git_repo_entries();
        } else if tab == InspectorTab::Files && self.file_tree.root.is_none() {
            self.refresh_tree(cx);
        }
        cx.notify();
    }

    pub fn effective_inspector_width(&self, window_width_px: f32) -> f32 {
        if self.inspector_expanded {
            expanded_inspector_width(window_width_px, self.sidebar_open)
        } else {
            clamp_inspector_width(self.inspector_width_px, window_width_px, self.sidebar_open)
        }
    }

    #[allow(dead_code)]
    pub fn set_inspector_width(&mut self, width_px: f32, cx: &mut Context<Self>) {
        self.inspector_expanded = false;
        self.inspector_width_px = width_px.clamp(INSPECTOR_MIN_WIDTH_PX, INSPECTOR_MAX_WIDTH_PX);
        cx.notify();
    }

    pub fn toggle_inspector_expanded(&mut self, cx: &mut Context<Self>) {
        self.toggle_inspector_expanded_for_viewport(1280.0, cx);
    }

    /// Expand or restore the right inspector while protecting at least
    /// `TRANSCRIPT_MIN_WIDTH_PX` (`480px`) for the center transcript. If the
    /// left sidebar is open and expanding would crush the transcript below
    /// `480px`, auto-collapse the sidebar and restore it cleanly on Restore.
    pub fn toggle_inspector_expanded_for_viewport(
        &mut self,
        window_width_px: f32,
        cx: &mut Context<Self>,
    ) {
        if !self.inspector_expanded {
            self.inspector_expanded = true;
            if self.sidebar_open && expanded_inspector_needs_sidebar_collapse(window_width_px) {
                self.sidebar_open = false;
                self.sidebar_auto_collapsed_by_inspector = true;
            }
        } else {
            self.inspector_expanded = false;
            if self.sidebar_auto_collapsed_by_inspector {
                self.sidebar_open = true;
                self.sidebar_auto_collapsed_by_inspector = false;
            }
        }
        cx.notify();
    }

    pub fn reset_inspector_width(&mut self, cx: &mut Context<Self>) {
        self.inspector_expanded = false;
        self.inspector_resizing = false;
        if self.sidebar_auto_collapsed_by_inspector {
            self.sidebar_open = true;
            self.sidebar_auto_collapsed_by_inspector = false;
        }
        self.inspector_width_px = INSPECTOR_DEFAULT_WIDTH_PX;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn begin_inspector_resize(
        &mut self,
        start_x: f32,
        current_rendered_width_px: f32,
        cx: &mut Context<Self>,
    ) {
        self.inspector_resizing = true;
        self.inspector_drag_start_x = start_x;
        self.inspector_drag_start_width = current_rendered_width_px;
        cx.notify();
    }

    pub fn update_inspector_resize(
        &mut self,
        current_x: f32,
        window_width_px: f32,
        cx: &mut Context<Self>,
    ) {
        if !self.inspector_resizing {
            return;
        }
        let dx = current_x - self.inspector_drag_start_x;
        let next_w = self.inspector_drag_start_width - dx;
        let was_expanded = self.inspector_expanded;
        self.inspector_expanded = false;
        if was_expanded && self.sidebar_auto_collapsed_by_inspector {
            self.sidebar_open = true;
            self.sidebar_auto_collapsed_by_inspector = false;
        }
        let clamped = clamp_inspector_width(next_w, window_width_px, self.sidebar_open);
        if was_expanded || (self.inspector_width_px - clamped).abs() > 0.01 {
            self.inspector_width_px = clamped;
            cx.notify();
        }
    }

    pub fn end_inspector_resize(&mut self, cx: &mut Context<Self>) {
        if self.inspector_resizing {
            self.inspector_resizing = false;
            self.save_gpui_preferences();
            cx.notify();
        }
    }

    pub fn focus_subagent(&mut self, id: &str, cx: &mut Context<Self>) {
        self.inspector_tab = InspectorTab::Agents;
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.focused_subagent_id = Some(id.to_owned());
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        cx.notify();
    }

    pub fn toggle_focused_subagent(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.focused_subagent_id.as_deref() == Some(id) {
            self.focused_subagent_id = None;
        } else {
            self.focused_subagent_id = Some(id.to_owned());
        }
        cx.notify();
    }

    /// Cancel a single running subagent without stopping the parent turn or siblings.
    pub fn cancel_subagent(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let cancelled = self.runtime.cancel_subagent(id);
        if let Some(card) = self.subagents.get_mut(id) {
            if card.is_running() {
                card.stop_requested = true;
                card.active_tool = None;
                card.summary_line = Some("Stopping…".to_string());
                card.push_log(SubagentLogEntry {
                    kind: SubagentLogKind::Status,
                    label: "Stop requested".to_string(),
                    detail: Some(if cancelled {
                        "Cancellation signal sent to subagent.".to_string()
                    } else {
                        "Subagent already finishing or untracked.".to_string()
                    }),
                    is_err: false,
                });
            }
        }
        cx.notify();
        cancelled
    }

    /// Consume any pending fan-out auto-surface request on wide viewports.
    pub fn maybe_auto_surface_inspector(&mut self, viewport_width_px: f32) -> bool {
        if !self.auto_surface_inspector_pending {
            return false;
        }
        self.auto_surface_inspector_pending = false;
        if viewport_width_px < INSPECTOR_AUTO_SURFACE_MIN_VIEWPORT_PX {
            return false;
        }
        // Keep the user in Overview (floating or docked) when swarm workers appear;
        // Overview already renders the live Swarm section directly.
        if self.overview_popover_open || (self.inspector_open && self.inspector_overview_mode) {
            return false;
        }
        if let Some(sid) = self.active_session_id.as_ref() {
            if self.inspector_pinned_closed_sessions.contains(sid) {
                return false;
            }
        }
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.inspector_tab = InspectorTab::Agents;
        true
    }

    fn session_task_turn_key(session: &AgentSessionLiveDto) -> String {
        if let Some(turn_id) = session.active_turn_id.as_ref() {
            turn_id.as_str().to_string()
        } else if let Some(req_id) = session.active_request_id.as_ref() {
            req_id.as_str().to_string()
        } else if let Some(last_turn) =
            session
                .timeline
                .iter()
                .next_back()
                .map(|entry| match &entry.event {
                    AgentTimelineEventDto::ToolCallStarted(e) => e.turn_id.as_str(),
                    AgentTimelineEventDto::ToolResult(e) => e.turn_id.as_str(),
                    AgentTimelineEventDto::Message(e) => e.turn_id.as_str(),
                    AgentTimelineEventDto::ChatCompleted(e) => e.turn_id.as_str(),
                    AgentTimelineEventDto::ChatFailed(e) => e.turn_id.as_str(),
                    AgentTimelineEventDto::AgentTurnDone(e) => e.turn_id.as_str(),
                })
        {
            last_turn.to_string()
        } else {
            format!("session:{}", session.session_id.as_str())
        }
    }

    fn session_task_fingerprint(session: &AgentSessionLiveDto) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        session.todos.len().hash(&mut h);
        for todo in &session.todos {
            todo.id.hash(&mut h);
            todo.title.hash(&mut h);
        }
        h.finish()
    }

    fn session_is_turn_running(session: &AgentSessionLiveDto) -> bool {
        session.active_request_id.is_some()
            || session.launch_state.is_some()
            || matches!(
                session.state.as_ref().map(|st| st.state),
                Some(AgentPhase::Thinking | AgentPhase::RunningTool)
            )
    }

    /// Record baseline task state on startup/session-switch so existing checklists
    /// do not spuriously pop open the Right Inspector.
    pub fn seed_task_auto_open_state(&mut self) {
        for session in &self.snapshot.sessions {
            let sid = session.session_id.clone();
            let count = session.todos.len();
            let fp = Self::session_task_fingerprint(session);
            self.last_seen_task_count.insert(sid.clone(), count);
            self.last_seen_task_fingerprint.insert(sid.clone(), fp);
            if count > 0 {
                self.last_auto_opened_task_turn_key
                    .insert(sid, Self::session_task_turn_key(session));
            }
        }
    }

    /// Auto-open the Right Inspector to `InspectorTab::Tasks` once per active turn
    /// when a session's checklist transitions `0 -> >0` or a fresh checklist replaces
    /// the previous turn's list. Never overrides subsequent manual close or tab switches
    /// within the same turn.
    pub fn sync_auto_open_task_list(&mut self) -> bool {
        let Some(sid) = self.active_session_id.clone() else {
            return false;
        };
        let Some(session) = self.snapshot.sessions.iter().find(|s| s.session_id == sid) else {
            return false;
        };
        let count = session.todos.len();
        let fp = Self::session_task_fingerprint(session);
        let prev_count = self.last_seen_task_count.get(&sid).copied().unwrap_or(0);
        let prev_fp = self.last_seen_task_fingerprint.get(&sid).copied();
        let running = Self::session_is_turn_running(session);
        let turn_key = Self::session_task_turn_key(session);

        self.last_seen_task_count.insert(sid.clone(), count);
        self.last_seen_task_fingerprint.insert(sid.clone(), fp);

        if !self.auto_open_task_list || !running || count == 0 {
            return false;
        }
        let already_opened = self
            .last_auto_opened_task_turn_key
            .get(&sid)
            .map(String::as_str)
            == Some(turn_key.as_str());
        if already_opened {
            return false;
        }
        let fresh_checklist = prev_count == 0 || prev_fp != Some(fp);
        if !fresh_checklist {
            return false;
        }
        self.last_auto_opened_task_turn_key.insert(sid, turn_key);
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.inspector_tab = InspectorTab::Tasks;
        true
    }

    /// Active session's latest ACP swarm goal title, if enriched from `plan.json`.
    pub fn active_swarm_goal(&self) -> Option<&str> {
        let sid = self.active_session_id.as_ref()?;
        self.swarm_goals
            .get(sid)
            .and_then(|(title, _)| title.as_deref())
    }

    /// Subagents belonging to the active session, in spawn order.
    pub fn session_subagents(&self) -> Vec<&SubagentCardState> {
        let Some(active) = self.active_session_id.as_ref() else {
            return Vec::new();
        };
        self.subagent_order
            .iter()
            .filter_map(|id| self.subagents.get(id))
            .filter(|s| &s.parent_session_id == active)
            .collect()
    }

    pub fn running_subagents_count(&self) -> usize {
        self.session_subagents()
            .into_iter()
            .filter(|s| s.is_running())
            .count()
    }

    pub fn running_terminals_count(&self) -> usize {
        self.terminals
            .iter()
            .filter(|t| t.exit_code.is_none())
            .count()
    }

    pub fn pending_decisions_count(&self) -> usize {
        let session_approvals = self
            .active_session_id
            .as_ref()
            .map(|sid| self.projection.pending_approvals(sid).len())
            .unwrap_or(0);
        session_approvals + self.workflow_approvals.len()
    }

    pub fn running_workflows_count(&self) -> usize {
        self.workflow_runs
            .iter()
            .filter(|r| {
                matches!(
                    r.status,
                    WorkflowStatus::Running
                        | WorkflowStatus::AwaitingApproval
                        | WorkflowStatus::Pending
                )
            })
            .count()
    }

    pub fn overview_background_tasks_count(&self) -> usize {
        let subagents = self.session_subagents().len();
        let todos = self
            .active_session()
            .map(|s| {
                s.todos
                    .iter()
                    .filter(|td| td.status != skarn_protocol::TodoStatusDto::Completed)
                    .count()
            })
            .unwrap_or(0);
        let running_terms = self.running_terminals_count();
        subagents + todos + running_terms
    }

    /// Match a `spawn_subagent` transcript tool call to its live `SubagentCardState`.
    pub fn find_subagent_for_tool(&self, tool: &ToolWorkItem) -> Option<&SubagentCardState> {
        if let Some(summary) = tool.result_summary.as_deref() {
            if let Some(id) = extract_subagent_id_from_tool_result(summary) {
                if let Some(state) = self.subagents.get(&id) {
                    return Some(state);
                }
            }
        }
        let (mission, _) = parse_spawn_subagent_args(&tool.args_summary);
        self.session_subagents()
            .into_iter()
            .find(|s| s.mission == mission)
    }

    fn record_subagent_activity_log(&mut self, activity: &SubagentActivityDto) {
        match activity {
            SubagentActivityDto::ToolCallStarted {
                child_id,
                parent_session_id,
                tool_name,
                args_json,
                ..
            } => {
                let ticker = skarn_ai::format_tool_activity_ticker(tool_name, args_json);
                let entry = self.subagents.entry(child_id.clone()).or_insert_with(|| {
                    if !self
                        .subagent_order
                        .iter()
                        .any(|existing| existing == child_id)
                    {
                        self.subagent_order.push(child_id.clone());
                    }
                    SubagentCardState {
                        id: child_id.clone(),
                        parent_session_id: parent_session_id.clone(),
                        mission: "Subagent task".to_string(),
                        policy: SubagentPolicyDto::ReadOnly,
                        status: None,
                        step: 0,
                        max_steps: 0,
                        active_tool: Some(tool_name.clone()),
                        summary_line: Some(ticker.clone()),
                        summary: None,
                        started_at_ms: 0,
                        elapsed_ms: 0,
                        logs: Vec::new(),
                        stop_requested: false,
                        task_preview: None,
                        task_count: 0,
                        awaiting_approval: false,
                    }
                });
                entry.awaiting_approval = false;
                entry.summary_line = Some(ticker.clone());
                entry.active_tool = Some(tool_name.clone());
                entry.push_log(SubagentLogEntry {
                    kind: SubagentLogKind::ToolCall,
                    label: ticker,
                    detail: None,
                    is_err: false,
                });
            }
            SubagentActivityDto::ToolResult {
                child_id,
                result_summary,
                is_err,
                ..
            } => {
                if let Some(entry) = self.subagents.get_mut(child_id) {
                    entry.awaiting_approval = false;
                    let clean = skarn_ai::strip_think_blocks(result_summary);
                    let snippet = if clean.chars().count() > 220 {
                        let clipped: String = clean.chars().take(219).collect();
                        format!("{clipped}…")
                    } else {
                        clean
                    };
                    entry.push_log(SubagentLogEntry {
                        kind: SubagentLogKind::ToolResult,
                        label: if *is_err {
                            "Tool error".to_string()
                        } else {
                            "Tool result".to_string()
                        },
                        detail: (!snippet.is_empty()).then_some(snippet),
                        is_err: *is_err,
                    });
                }
            }
            _ => {}
        }
        if let SubagentActivityDto::StateChanged {
            child_id, state, ..
        } = activity
        {
            if let Some(entry) = self.subagents.get_mut(child_id) {
                let waiting = matches!(state, skarn_protocol::SubagentRunState::AwaitingApproval);
                entry.awaiting_approval = waiting;
                if waiting {
                    entry.summary_line = Some("Waiting approval".to_string());
                }
            }
        }
    }

    #[cfg(test)]
    pub fn ingest_runtime_events_for_test(
        &mut self,
        events: Vec<RuntimeEvent>,
        cx: &mut Context<Self>,
    ) {
        self.apply_runtime_events(events, cx);
    }

    pub fn toggle_editor_left_sidebar(&mut self, cx: &mut Context<Self>) {
        self.editor_left_sidebar_open = !self.editor_left_sidebar_open;
        cx.notify();
    }

    pub fn set_editor_left_tab(&mut self, tab: EditorLeftTab, cx: &mut Context<Self>) {
        self.editor_left_tab = tab;
        self.editor_left_sidebar_open = true;
        if tab == EditorLeftTab::Changes {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    pub fn toggle_editor_right_dock(&mut self, cx: &mut Context<Self>) {
        self.editor_right_dock_open = !self.editor_right_dock_open;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_editor_left_width(&mut self, width_px: f32, cx: &mut Context<Self>) {
        self.editor_left_width_px = width_px.clamp(180.0, 460.0);
        cx.notify();
    }

    pub fn set_editor_right_width(&mut self, width_px: f32, cx: &mut Context<Self>) {
        self.editor_right_width_px = width_px.clamp(280.0, 620.0);
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Stage G5: Terminal, Workflows, Decisions, Toasts, Sound & Live Browser
    // -----------------------------------------------------------------------

    pub fn set_sound_cues_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.sound_cues_enabled = enabled;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_rich_composer_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.rich_composer_enabled = enabled;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_auto_open_task_list(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.auto_open_task_list = enabled;
        self.save_gpui_preferences();
        cx.notify();
    }

    /// Strictly resolve a candidate file path against the active workspace root ONLY.
    /// Rejects traversal escapes, symlinks escaping the workspace, and missing/non-file targets.
    pub fn resolve_workspace_file_path(&self, raw: &str) -> Option<String> {
        let root_str = self.bootstrap.workspace.root.as_deref()?;
        let root = std::fs::canonicalize(root_str).ok()?;
        let cleaned = raw
            .trim()
            .trim_matches(|c: char| matches!(c, '`' | '"' | '\''))
            .strip_prefix("./")
            .or_else(|| raw.trim().strip_prefix(".\\"))
            .unwrap_or(raw.trim());
        // Strip trailing `:line` or `:line:col` suffixes cleanly.
        let path_part = strip_line_col_suffix(cleaned);
        if path_part.is_empty()
            || path_part.contains('\0')
            || path_part.starts_with("http://")
            || path_part.starts_with("https://")
            || path_part.starts_with("mailto:")
        {
            return None;
        }
        let candidate_path = Path::new(path_part);
        let joined = if candidate_path.is_absolute() {
            candidate_path.to_path_buf()
        } else {
            root.join(candidate_path)
        };
        let canonical = std::fs::canonicalize(&joined).ok()?;
        if !canonical.starts_with(&root) || !canonical.is_file() {
            return None;
        }
        let rel = canonical.strip_prefix(&root).ok()?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.is_empty() {
            return None;
        }
        Some(rel_str)
    }

    /// Open the integrated terminal inside `Skarn — Agents`'s Right Inspector (`Terminal` tab)
    /// and execute `command` in the active shell PTY. Creates a session on demand if none exists.
    pub fn run_command_in_terminal(&mut self, command: &str, cx: &mut Context<Self>) {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return;
        }
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.inspector_tab = InspectorTab::Terminal;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.pending_terminal_focus = true;
        let payload = if trimmed.ends_with('\n') || trimmed.ends_with('\r') {
            trimmed.to_string()
        } else {
            format!("{trimmed}\r")
        };
        if let Some(term_id) = self.active_terminal_id.clone() {
            if self.terminals.iter().any(|t| t.terminal_id == term_id) {
                self.send_terminal_input(&term_id, &payload);
                cx.notify();
                return;
            }
        }
        if let Some(first_id) = self.terminals.first().map(|t| t.terminal_id.clone()) {
            self.active_terminal_id = Some(first_id.clone());
            self.send_terminal_input(&first_id, &payload);
            cx.notify();
            return;
        }
        self.pending_terminal_command = Some(payload);
        let cols = self.last_terminal_cols;
        let rows = self.last_terminal_rows;
        self.create_terminal(cols, rows, cx);
    }

    /// Open Skarn's terminal pane with `command` staged at the prompt (NO trailing Enter)
    /// so the user can review and confirm before running. Never executes silently.
    pub fn open_terminal_ready_with_command(&mut self, command: &str, cx: &mut Context<Self>) {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return;
        }
        self.settings_open = false;
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.inspector_tab = InspectorTab::Terminal;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.pending_terminal_focus = true;
        let staged = trimmed.replace(['\r', '\n'], " ");
        if let Some(term_id) = self.active_terminal_id.clone() {
            if self.terminals.iter().any(|t| t.terminal_id == term_id) {
                self.send_terminal_input(&term_id, &staged);
                self.push_toast(
                    ToastTone::Info,
                    "Ready in terminal",
                    Some("Review the command and press Enter to run.".into()),
                    None,
                    cx,
                );
                cx.notify();
                return;
            }
        }
        if let Some(first_id) = self.terminals.first().map(|t| t.terminal_id.clone()) {
            self.active_terminal_id = Some(first_id.clone());
            self.send_terminal_input(&first_id, &staged);
            self.push_toast(
                ToastTone::Info,
                "Ready in terminal",
                Some("Review the command and press Enter to run.".into()),
                None,
                cx,
            );
            cx.notify();
            return;
        }
        self.pending_terminal_command = Some(staged);
        let cols = self.last_terminal_cols;
        let rows = self.last_terminal_rows;
        self.create_terminal(cols, rows, cx);
        self.push_toast(
            ToastTone::Info,
            "Ready in terminal",
            Some("Review the command and press Enter to run.".into()),
            None,
            cx,
        );
    }

    pub fn set_window_focused(&mut self, focused: bool) {
        self.window_focused = focused;
    }

    pub fn push_toast(
        &mut self,
        tone: ToastTone,
        title: impl Into<String>,
        detail: Option<String>,
        cue: Option<SoundCue>,
        cx: &mut Context<Self>,
    ) {
        let now = std::time::Instant::now();
        self.toasts.push(tone, title, detail, now);
        if let Some(c) = cue {
            play_cue(c, self.sound_cues_enabled);
        }
        self.ensure_toast_timer(cx);
        crate::perf::record_bridge_notify(crate::perf::NotifyTrigger::Toast);
        cx.notify();
    }

    pub fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts.dismiss(id);
        crate::perf::record_bridge_notify(crate::perf::NotifyTrigger::Toast);
        cx.notify();
    }

    pub fn hover_toast(&mut self, id: u64, hovered: bool, cx: &mut Context<Self>) {
        if self
            .toasts
            .set_hovered(id, hovered, std::time::Instant::now())
            && !hovered
        {
            self.ensure_toast_timer(cx);
        }
    }

    fn ensure_toast_timer(&mut self, cx: &mut Context<Self>) {
        if self.toasts.is_empty() || self.toasts.all_hovered() {
            return;
        }
        self._toast_task = cx.spawn(
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let keep_going = this
                    .update(cx, |bridge, cx| {
                        if bridge.toasts.tick(std::time::Instant::now()) {
                            crate::perf::record_bridge_notify(crate::perf::NotifyTrigger::Toast);
                            cx.notify();
                        }
                        !bridge.toasts.is_empty() && !bridge.toasts.all_hovered()
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            },
        );
    }

    pub fn set_agents_sidebar_tab(&mut self, tab: AgentsSidebarTab, cx: &mut Context<Self>) {
        self.agents_sidebar_tab = tab;
        cx.notify();
    }

    pub fn toggle_bottom_dock(&mut self, cx: &mut Context<Self>) {
        self.bottom_dock_open = !self.bottom_dock_open;
        cx.notify();
    }

    pub fn open_bottom_dock_tab(&mut self, tab: BottomDockTab, cx: &mut Context<Self>) {
        self.bottom_dock_tab = tab;
        self.bottom_dock_open = true;
        cx.notify();
    }

    pub fn set_bottom_dock_height(&mut self, height_px: f32, cx: &mut Context<Self>) {
        self.bottom_dock_height_px =
            height_px.clamp(BOTTOM_DOCK_MIN_HEIGHT_PX, BOTTOM_DOCK_MAX_HEIGHT_PX);
        cx.notify();
    }

    pub fn open_inspector_terminal(&mut self, cx: &mut Context<Self>) {
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.inspector_tab = InspectorTab::Terminal;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.pending_terminal_focus = true;
        cx.notify();
    }

    pub fn toggle_inspector_terminal(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open
            && !self.inspector_overview_mode
            && self.inspector_tab == InspectorTab::Terminal
        {
            self.inspector_open = false;
            if let Some(sid) = self.active_session_id.clone() {
                self.inspector_pinned_closed_sessions.insert(sid);
            }
            cx.notify();
        } else {
            self.open_inspector_terminal(cx);
        }
    }

    pub fn open_agents_decisions(&mut self, cx: &mut Context<Self>) {
        self.set_inspector_tab(InspectorTab::Decisions, cx);
    }

    pub fn open_agents_workflows(&mut self, cx: &mut Context<Self>) {
        self.set_inspector_tab(InspectorTab::Workflows, cx);
    }

    pub fn create_terminal(&mut self, cols: u16, rows: u16, cx: &mut Context<Self>) {
        let safe_cols = cols.clamp(2, 1000);
        let safe_rows = rows.clamp(1, 1000);
        self.last_terminal_cols = safe_cols;
        self.last_terminal_rows = safe_rows;
        let req_id = Self::next_request_id();
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalCreate {
                request_id: req_id,
                cols: safe_cols,
                rows: safe_rows,
            },
            None,
        ));
        if let Err(err) = res {
            self.push_toast(
                ToastTone::Error,
                "Could not open terminal",
                Some(err.message),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
    }

    pub fn send_terminal_input(&mut self, terminal_id: &str, data: &str) {
        if let Err(err) = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalInput {
                terminal_id: terminal_id.to_string(),
                data: data.to_string(),
            },
            None,
        )) {
            self.last_error = Some(err.message);
        }
    }

    pub fn resize_terminal(&mut self, terminal_id: &str, cols: u16, rows: u16) {
        let safe_cols = cols.clamp(2, 1000);
        let safe_rows = rows.clamp(1, 1000);
        self.last_terminal_cols = safe_cols;
        self.last_terminal_rows = safe_rows;
        if let Some(term) = self
            .terminals
            .iter_mut()
            .find(|t| t.terminal_id == terminal_id)
        {
            if term.cols == safe_cols && term.rows == safe_rows {
                return;
            }
            term.resize(safe_cols, safe_rows);
        }
        let _ = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalResize {
                terminal_id: terminal_id.to_string(),
                cols: safe_cols,
                rows: safe_rows,
            },
            None,
        ));
    }

    pub fn close_terminal(&mut self, terminal_id: &str, cx: &mut Context<Self>) {
        let _ = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalClose {
                terminal_id: terminal_id.to_string(),
            },
            None,
        ));
        if let Some(pos) = self
            .terminals
            .iter()
            .position(|t| t.terminal_id == terminal_id)
        {
            self.terminals.remove(pos);
            if self.active_terminal_id.as_deref() == Some(terminal_id) {
                self.active_terminal_id = self
                    .terminals
                    .get(pos.min(self.terminals.len().saturating_sub(1)))
                    .map(|t| t.terminal_id.clone());
            }
        }
        cx.notify();
    }

    pub fn select_terminal(&mut self, terminal_id: String, cx: &mut Context<Self>) {
        self.active_terminal_id = Some(terminal_id);
        cx.notify();
    }

    pub fn run_workflow_spec(&mut self, spec: WorkflowSpecDto, cx: &mut Context<Self>) {
        let req_id = Self::next_request_id();
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::WorkflowRun {
                request_id: req_id,
                spec,
            },
            None,
        ));
        if let Err(err) = res {
            self.push_toast(
                ToastTone::Error,
                "Workflow could not start",
                Some(err.message),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
    }

    pub fn stop_workflow(&mut self, run_id: &str, cx: &mut Context<Self>) {
        let Some(req_id) = self.workflow_request_ids.get(run_id).cloned() else {
            return;
        };
        let res = self.runtime.dispatch_result(
            self.envelope(FrontendCommand::WorkflowStop { request_id: req_id }, None),
        );
        if let Err(err) = res {
            self.push_toast(
                ToastTone::Error,
                "Could not stop workflow",
                Some(err.message),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
    }

    pub fn answer_workflow_approval(
        &mut self,
        request_id: RequestId,
        approval_id: ApprovalId,
        decision: DecisionDto,
        cx: &mut Context<Self>,
    ) {
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::WorkflowDecision {
                request_id,
                approval_id: approval_id.clone(),
                decision,
            },
            None,
        ));
        if res.is_ok() {
            self.workflow_approvals
                .retain(|a| a.approval_id != approval_id);
        }
        cx.notify();
    }

    pub fn select_workflow_run(&mut self, run_id: String, cx: &mut Context<Self>) {
        self.active_workflow_run_id = Some(run_id);
        cx.notify();
    }

    pub fn revoke_scoped_grant(
        &mut self,
        action_class: ActionClassDto,
        target_pattern: String,
        session_scoped: bool,
        cx: &mut Context<Self>,
    ) {
        let sid = if session_scoped {
            self.active_session_id.clone()
        } else {
            None
        };
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::RevokeScopedGrant {
                session_id: sid,
                action_class,
                target_pattern: target_pattern.clone(),
            },
            self.active_session_id.clone(),
        ));
        match res {
            Ok(_) => {
                self.scoped_grants.retain(|g| {
                    !(g.action_class == action_class && g.target_pattern == target_pattern)
                });
                self.push_toast(
                    ToastTone::Ok,
                    "Grant revoked",
                    Some(target_pattern),
                    None,
                    cx,
                );
            }
            Err(err) => {
                self.push_toast(
                    ToastTone::Error,
                    "Could not revoke grant",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn toggle_live_browser(&mut self, cx: &mut Context<Self>) {
        self.live_browser_open = !self.live_browser_open;
        cx.notify();
    }

    pub fn set_live_browser_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.live_browser_open != open {
            self.live_browser_open = open;
            cx.notify();
        }
    }

    pub fn queue_composer_context(&mut self, context: String, cx: &mut Context<Self>) {
        if context.trim().is_empty() {
            return;
        }
        self.pending_composer_context = Some(context);
        self.push_toast(
            ToastTone::Info,
            "Console context sent to Agent",
            Some("Attached to the active session composer.".to_string()),
            None,
            cx,
        );
        cx.notify();
    }

    /// Queue arbitrary text / `@file` mention into the active composer with a custom toast label.
    pub fn queue_composer_mention(
        &mut self,
        text: String,
        toast_title: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        if text.trim().is_empty() {
            return;
        }
        self.pending_composer_context = Some(text);
        self.push_toast(ToastTone::Info, toast_title.into(), None, None, cx);
        cx.notify();
    }

    pub fn take_composer_context(&mut self) -> Option<String> {
        self.pending_composer_context.take()
    }

    fn clear_reply_state(&mut self) {
        self.reply_target = None;
        self.edit_target = None;
        self.pending_edit_load = None;
        self.pending_composer_focus = false;
    }

    pub fn active_edit_target(&self) -> Option<&ComposerEditTarget> {
        self.edit_target
            .as_ref()
            .filter(|e| self.active_session_id.as_ref() == Some(&e.session_id))
    }

    pub fn has_pending_edit_load(&self) -> bool {
        self.pending_edit_load.is_some()
    }

    pub fn take_pending_edit_load(&mut self) -> Option<ComposerEditTarget> {
        self.pending_edit_load.take()
    }

    pub fn begin_edit_prompt(
        &mut self,
        message_id: String,
        full_text: String,
        cx: &mut Context<Self>,
    ) {
        if self.is_active_turn_running() {
            self.push_toast(
                ToastTone::Warn,
                "Stop the current run before editing an earlier prompt",
                None,
                None,
                cx,
            );
            return;
        }
        let Some(session_id) = self.active_session_id.clone() else {
            return;
        };
        let Ok(mid) = skarn_protocol::MessageId::new(message_id) else {
            return;
        };
        let target = ComposerEditTarget {
            session_id,
            message_id: mid,
            original_text: full_text,
        };
        self.edit_target = Some(target.clone());
        self.pending_edit_load = Some(target);
        self.reply_target = None;
        self.pending_composer_focus = true;
        cx.notify();
    }

    pub fn clear_edit_target(&mut self, cx: &mut Context<Self>) {
        let cleared = self.edit_target.take().is_some();
        let cleared_load = self.pending_edit_load.take().is_some();
        let cleared_focus = std::mem::take(&mut self.pending_composer_focus);
        if cleared || cleared_load || cleared_focus {
            cx.notify();
        }
    }

    pub fn edit_message_checked(
        &mut self,
        session_id: SessionId,
        message_id: skarn_protocol::MessageId,
        content: String,
        attachments: Vec<AttachmentDto>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let has_images = attachments
            .iter()
            .any(|a| a.kind == skarn_protocol::AttachmentKindDto::Image);
        if content.trim().is_empty() && attachments.is_empty() && !has_images {
            return Err("Edited prompt cannot be empty.".to_string());
        }
        if self.is_active_turn_running() {
            return Err("Stop the current run before editing an earlier prompt.".to_string());
        }
        self.dismissed_turn_error_for = None;
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::EditMessage {
                session_id: session_id.clone(),
                message_id,
                content,
                attachments,
            },
            Some(session_id.clone()),
        ));
        match res {
            Ok(_) => {
                self.edit_target = None;
                self.pending_edit_load = None;
                self.pending_turn_start_ms.insert(session_id, now_unix_ms());
                self.ensure_turn_timer(cx);
                self.resync_from_runtime();
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.last_error = Some(err.message.clone());
                Err(err.message)
            }
        }
    }

    pub fn active_reply_target(&self) -> Option<&ComposerReplyTarget> {
        self.reply_target
            .as_ref()
            .filter(|r| r.session_id == self.active_session_id)
    }

    pub fn set_reply_target(&mut self, turn_id: String, full_text: String, cx: &mut Context<Self>) {
        if full_text.trim().is_empty() {
            return;
        }
        self.reply_target = Some(ComposerReplyTarget::new(
            self.active_session_id.clone(),
            turn_id,
            full_text,
        ));
        self.pending_composer_focus = true;
        cx.notify();
    }

    pub fn clear_reply_target(&mut self, cx: &mut Context<Self>) {
        let cleared_target = self.reply_target.take().is_some();
        let cleared_focus = std::mem::take(&mut self.pending_composer_focus);
        if cleared_target || cleared_focus {
            cx.notify();
        }
    }

    pub fn take_reply_target(&mut self) -> Option<ComposerReplyTarget> {
        self.pending_composer_focus = false;
        self.reply_target
            .take()
            .filter(|r| r.session_id == self.active_session_id)
    }

    // -----------------------------------------------------------------------
    // Stage G6: Native GPUI auto-updater
    // -----------------------------------------------------------------------

    pub fn set_check_updates_on_startup(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.check_updates_on_startup = enabled;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if self.local_only {
            self._update_task = Task::ready(());
            self.update_status = UpdateStatus::BlockedLocalOnly;
            self.push_toast(
                ToastTone::Warn,
                "Update check blocked",
                Some("Disable Local-only privacy mode to check for updates.".into()),
                None,
                cx,
            );
            cx.notify();
            return;
        }
        if !crate::updates::UPDATES_ENABLED {
            self.update_status =
                UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into());
            cx.notify();
            return;
        }

        self.update_status = UpdateStatus::Checking;
        cx.notify();
        self._update_task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let outcome = skarn_runtime::async_rt::spawn(check_for_update(false)).await;
            let _ = this.update(cx, |bridge, cx| {
                if bridge.local_only {
                    bridge.update_status = UpdateStatus::BlockedLocalOnly;
                    cx.notify();
                    return;
                }
                match outcome {
                    Ok(Ok(info)) => {
                        if info.newer {
                            let tag = info.latest_tag.clone();
                            bridge.update_status = UpdateStatus::UpdateAvailable(info);
                            bridge.push_toast(
                                ToastTone::Info,
                                format!("Update available: {tag}"),
                                Some("Ready to download & verify signature in Settings.".into()),
                                None,
                                cx,
                            );
                        } else {
                            bridge.update_status = UpdateStatus::UpToDate {
                                checked_version: crate::updates::CURRENT_VERSION.to_string(),
                            };
                        }
                    }
                    Ok(Err(UpdateError::LocalOnly)) => {
                        bridge.update_status = UpdateStatus::BlockedLocalOnly;
                    }
                    Ok(Err(UpdateError::Disabled(msg))) => {
                        bridge.update_status = UpdateStatus::Disabled(msg);
                    }
                    Ok(Err(UpdateError::LaunchBlocked {
                        message,
                        release_url,
                    })) => {
                        bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                            message: message.clone(),
                            release_url,
                        };
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update check failed",
                            Some(message),
                            Some(SoundCue::Error),
                            cx,
                        );
                    }
                    Ok(Err(UpdateError::Failed(msg))) => {
                        bridge.update_status = UpdateStatus::Failed(msg.clone());
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update check failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                    }
                    Err(join_err) => {
                        let msg = format!("Update task failed: {join_err}");
                        bridge.update_status = UpdateStatus::Failed(msg.clone());
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update check failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        });
    }

    pub fn download_and_install_update(&mut self, cx: &mut Context<Self>) {
        if self.local_only {
            self.update_status = UpdateStatus::BlockedLocalOnly;
            cx.notify();
            return;
        }
        let release: UpdateCheckResult = match &self.update_status {
            UpdateStatus::UpdateAvailable(info) if info.newer && info.installer_available => {
                info.clone()
            }
            _ => return,
        };
        if !crate::updates::UPDATES_ENABLED {
            self.update_status =
                UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into());
            cx.notify();
            return;
        }

        self.update_status = UpdateStatus::Downloading {
            downloaded: 0,
            total: release.installer.as_ref().map(|a| a.size).unwrap_or(0),
        };
        cx.notify();

        let local_only = self.local_only;
        let release_tag = release.latest_tag.clone();
        let release_url = release.release_url.clone();
        let init_total = release.installer.as_ref().map(|a| a.size).unwrap_or(0);
        let progress_state = Arc::new(UpdateDownloadProgress::new(init_total));
        let progress_for_worker = Arc::clone(&progress_state);
        let progress_for_ui = Arc::clone(&progress_state);
        self._update_task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let worker = skarn_runtime::async_rt::spawn(async move {
                let cb = progress_for_worker.callback();
                let res = download_and_verify_update(&release, local_only, &cb).await;
                progress_for_worker.mark_done();
                res
            });
            let mut last_reported = (0u64, init_total);
            while !progress_for_ui.is_done() {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let snap = progress_for_ui.snapshot();
                if snap != last_reported {
                    last_reported = snap;
                    let _ = this.update(cx, |bridge, cx| {
                        if matches!(bridge.update_status, UpdateStatus::Downloading { .. }) {
                            bridge.update_status = UpdateStatus::Downloading {
                                downloaded: snap.0,
                                total: snap.1,
                            };
                            cx.notify();
                        }
                    });
                }
            }
            let outcome = worker.await;
            let install_path = match outcome {
                Ok(Ok(setup_path)) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::Installing;
                        cx.notify();
                    });
                    Some(setup_path)
                }
                Ok(Err(UpdateError::LocalOnly)) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::BlockedLocalOnly;
                        cx.notify();
                    });
                    None
                }
                Ok(Err(UpdateError::Disabled(msg))) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::Disabled(msg);
                        cx.notify();
                    });
                    None
                }
                Ok(Err(UpdateError::LaunchBlocked {
                    message,
                    release_url,
                })) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                            message: message.clone(),
                            release_url,
                        };
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update launch blocked",
                            Some(message),
                            Some(SoundCue::Error),
                            cx,
                        );
                        cx.notify();
                    });
                    None
                }
                Ok(Err(UpdateError::Failed(msg))) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                            message: msg.clone(),
                            release_url: release_url.clone(),
                        };
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update verification failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                        cx.notify();
                    });
                    None
                }
                Err(join_err) => {
                    let _ = this.update(cx, |bridge, cx| {
                        let msg = format!("Update download task failed: {join_err}");
                        bridge.update_status = UpdateStatus::Failed(msg.clone());
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update download failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                        cx.notify();
                    });
                    None
                }
            };
            let mut exit_after_installing = false;
            if let Some(setup_path) = install_path {
                let release_url_for_worker = release_url.clone();
                let install_res =
                    cx.background_executor()
                        .spawn(async move {
                            install_verified_update(&setup_path, &release_url_for_worker)
                        })
                        .await;
                let _ = this.update(cx, |bridge, cx| {
                    match install_res {
                        Ok(InstallOutcome::ExitToComplete) => {
                            bridge.push_toast(
                                ToastTone::Ok,
                                "Installer started",
                                Some("Skarn will restart once the upgrade finishes.".into()),
                                None,
                                cx,
                            );
                            exit_after_installing = true;
                        }
                        Ok(InstallOutcome::RestartRequired) => {
                            bridge.update_status = UpdateStatus::RestartRequired {
                                tag: release_tag.clone(),
                            };
                            bridge.push_toast(
                                ToastTone::Ok,
                                "Update ready",
                                Some("Restart Skarn to finish updating.".into()),
                                None,
                                cx,
                            );
                        }
                        Ok(InstallOutcome::ManualInstall { path, command }) => {
                            bridge.update_status = UpdateStatus::ManualInstall {
                                path,
                                command,
                                release_url: release_url.clone(),
                            };
                            bridge.push_toast(
                                ToastTone::Info,
                                "Verified update downloaded",
                                Some(
                                    "Run the install command shown in Settings -> Updates.".into(),
                                ),
                                None,
                                cx,
                            );
                        }
                        Err(UpdateError::LaunchBlocked {
                            message,
                            release_url,
                        }) => {
                            bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                                message: message.clone(),
                                release_url,
                            };
                            bridge.push_toast(
                                ToastTone::Error,
                                "Installer launch blocked",
                                Some(message),
                                Some(SoundCue::Error),
                                cx,
                            );
                        }
                        Err(err) => {
                            let msg = err.message().to_string();
                            bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                                message: msg.clone(),
                                release_url: release_url.clone(),
                            };
                            bridge.push_toast(
                                ToastTone::Error,
                                "Installer launch failed",
                                Some(msg),
                                Some(SoundCue::Error),
                                cx,
                            );
                        }
                    }
                    cx.notify();
                });
            }
            if exit_after_installing {
                // Allow the Installing callout + toast one brief paint cycle before quitting.
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(120))
                    .await;
                cx.update(|cx| cx.quit());
            }
        });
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

fn read_git_repo_entries(
    root: Option<&str>,
) -> (
    bool,
    Vec<skarn_git::FileStatus>,
    Option<String>,
    WorkingTreeDiffStats,
) {
    let Some(root_str) = root.filter(|s| !s.trim().is_empty()) else {
        return (false, Vec::new(), None, WorkingTreeDiffStats::default());
    };
    let Ok(repo) = skarn_git::GitRepo::open(Path::new(root_str)) else {
        return (false, Vec::new(), None, WorkingTreeDiffStats::default());
    };
    match repo.status() {
        Ok(status) => {
            let stats = compute_working_tree_diff_stats(&repo, &status.entries);
            (true, status.entries, status.branch, stats)
        }
        Err(_) => (true, Vec::new(), None, WorkingTreeDiffStats::default()),
    }
}

fn compute_working_tree_diff_stats(
    repo: &skarn_git::GitRepo,
    entries: &[skarn_git::FileStatus],
) -> WorkingTreeDiffStats {
    let mut additions = 0usize;
    let mut deletions = 0usize;
    const MAX_DIFF_STAT_FILES: usize = 64;
    for entry in entries.iter().take(MAX_DIFF_STAT_FILES) {
        if entry.staged != skarn_git::Slot::Unmodified {
            if let Ok(diff) = repo.diff_index(&entry.path) {
                let (a, d) = count_file_diff_lines(&diff);
                additions += a;
                deletions += d;
            }
        }
        if entry.worktree != skarn_git::Slot::Unmodified {
            if let Ok(diff) = repo.diff_workdir(&entry.path) {
                let (a, d) = count_file_diff_lines(&diff);
                additions += a;
                deletions += d;
            }
        }
    }
    WorkingTreeDiffStats {
        files: entries.len(),
        additions,
        deletions,
    }
}

fn count_file_diff_lines(diff: &skarn_git::FileDiff) -> (usize, usize) {
    let mut add = 0usize;
    let mut del = 0usize;
    for hunk in &diff.hunks {
        for line in &hunk.lines {
            match line.origin {
                '+' => add += 1,
                '-' => del += 1,
                _ => {}
            }
        }
    }
    (add, del)
}
