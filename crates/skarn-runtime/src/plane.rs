//! Multi-agent execution plane abstraction, registry, and native Skarn adapter.
//!
//! All agent turn dispatch, cancellation, and approval responses flow through
//! [`PlaneRegistry`] -> [`ExecutionPlane`]. [`NativeSkarnPlane`] wraps Skarn's
//! existing `SessionEngine` turn loop with zero behavior change while keeping
//! the seam ready for future external CLI / ACP execution planes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use skarn_protocol::{
    AgentDecisionResolutionDto, AgentRequestDto, ApprovalId, DecisionDto, FrontendEvent,
    PlaneDescriptor, PlaneId, PlaneLaunchStage, PlaneLaunchStateDto, PlaneUsageSnapshotDto,
    ProtocolErrorDto, RequestId, SessionId,
};

use crate::sessions::{RetryTarget, SessionEngine};
use crate::state::EventLog;

/// Request payload delivered to [`ExecutionPlane::start_turn`].
#[derive(Clone)]
pub struct PlaneTurnRequest {
    pub log: Arc<EventLog>,
    pub envelope_session: Option<SessionId>,
    pub request_id: RequestId,
    pub payload: AgentRequestDto,
    /// Effective workspace root for this turn (linked worktree root when the
    /// session uses `WorkspaceIsolation::Worktree`, otherwise the open project root).
    pub workspace_root: Option<PathBuf>,
    pub(crate) retry: Option<RetryTarget>,
}

/// Request payload delivered to [`ExecutionPlane::cancel_turn`].
#[derive(Clone, Debug)]
pub struct PlaneCancelRequest {
    pub request_id: RequestId,
    pub envelope_session: Option<SessionId>,
}

/// Request payload delivered to [`ExecutionPlane::respond_approval`].
#[derive(Clone, Debug)]
pub struct PlaneApprovalRequest {
    pub request_id: RequestId,
    pub approval_id: ApprovalId,
    pub decision: DecisionDto,
    pub envelope_session: Option<SessionId>,
    pub resolution: Option<AgentDecisionResolutionDto>,
}

/// Result of resolving a session's requested [`PlaneId`] through [`PlaneRegistry`].
pub struct PlaneResolution {
    pub plane: Arc<dyn ExecutionPlane>,
    pub requested_id: PlaneId,
    pub resolved_id: PlaneId,
    /// Populated when `requested_id` was missing or unavailable and the
    /// registry fell back cleanly to `NativeSkarn`.
    pub fallback_reason: Option<String>,
}

/// OS-accurate install and native sign-in commands for an external coding plane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlaneSetupCommands {
    pub install_cmd: &'static str,
    pub login_cmd: &'static str,
}

/// Single source of truth for OS-appropriate CLI install & native sign-in commands.
pub fn plane_setup_commands(kind: skarn_protocol::PlaneKind) -> Option<PlaneSetupCommands> {
    match kind {
        skarn_protocol::PlaneKind::AntigravityAcp => Some(PlaneSetupCommands {
            #[cfg(windows)]
            install_cmd: "irm https://antigravity.google/cli/install.ps1 | iex",
            #[cfg(not(windows))]
            install_cmd: "curl -fsSL https://antigravity.google/cli/install.sh | bash",
            login_cmd: "agy acp --login",
        }),
        skarn_protocol::PlaneKind::ClaudeAgentCli => Some(PlaneSetupCommands {
            #[cfg(windows)]
            install_cmd: "irm https://claude.ai/install.ps1 | iex",
            #[cfg(not(windows))]
            install_cmd: "curl -fsSL https://claude.ai/install.sh | bash",
            login_cmd: "claude auth login",
        }),
        skarn_protocol::PlaneKind::CodexAppServer => Some(PlaneSetupCommands {
            install_cmd: "npm install -g @openai/codex",
            login_cmd: "codex login",
        }),
        skarn_protocol::PlaneKind::GeminiCliAcp => Some(PlaneSetupCommands {
            install_cmd: "npm install -g @google/gemini-cli",
            login_cmd: "gemini",
        }),
        _ => None,
    }
}

/// Plug-in contract implemented by Skarn's native agent runtime and future
/// external CLI / ACP execution planes.
///
/// Methods perform synchronous validation and hand long-running async work to
/// `crate::async_rt`, streaming sequenced protocol events onto
/// [`PlaneTurnRequest::log`]. This keeps `SkarnRuntime::dispatch_result`
/// non-blocking on UI threads while allowing fully async turn execution.
pub trait ExecutionPlane: Send + Sync {
    /// Metadata describing this plane's identity, capabilities, and live availability.
    fn descriptor(&self) -> PlaneDescriptor;

    /// Start (or retry) a single agent turn for the target session.
    fn start_turn(
        &self,
        engine: &Arc<SessionEngine>,
        request: PlaneTurnRequest,
    ) -> Result<(), ProtocolErrorDto>;

    /// Cooperatively cancel an active turn. Cancelling an unknown or finished
    /// request must return `Ok(())`.
    fn cancel_turn(
        &self,
        engine: &SessionEngine,
        request: PlaneCancelRequest,
    ) -> Result<(), ProtocolErrorDto>;

    /// Deliver an approval, denial, plan revision, or interactive question
    /// answer for a parked card owned by this plane.
    fn respond_approval(
        &self,
        engine: &SessionEngine,
        request: PlaneApprovalRequest,
    ) -> Result<(), ProtocolErrorDto>;

    /// Notify this plane that a Skarn session was deleted or switched away so
    /// persistent subprocesses can close cleanly.
    fn close_session(&self, _session_id: &SessionId) {}

    /// Apply an optional user-configured executable path override (`None` = auto-detect).
    fn set_executable_override(&self, _path: Option<String>) {}

    /// Return the currently configured executable path override, if any.
    fn configured_override(&self) -> Option<String> {
        None
    }

    /// Attach a shared [`crate::plane_discovery::PlaneDiscoveryCache`] so live
    /// ACP/app-server session discovery publishes models without blocking the UI.
    fn set_discovery_cache(&self, _cache: Arc<crate::plane_discovery::PlaneDiscoveryCache>) {}

    /// Close all persistent subprocesses owned by this plane and wait for exit
    /// so executable file locks are released on Windows before CLI self-updates.
    fn close_all_sessions(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>> {
        Box::pin(async {})
    }

    /// Return the latest cached, secret-free usage snapshot without spawning a subprocess.
    fn usage_snapshot(&self) -> PlaneUsageSnapshotDto {
        PlaneUsageSnapshotDto::unsupported(self.descriptor().id, "API key / external quota")
    }

    /// Configure Skarn's local app-data directory for secret-free usage cache persistence.
    fn configure_usage_cache_dir(&self, _app_data_dir: &std::path::Path) {}

    /// Refresh usage windows for this plane and emit `FrontendEvent::PlaneUsageUpdated`.
    ///
    /// `force == true` corresponds to an explicit user click on `Refresh` (bypasses TTL).
    /// `force == false` corresponds to post-turn settle (must respect >= 60s TTL).
    /// Never invoked on an idle background timer.
    fn refresh_usage(&self, log: Arc<EventLog>, _force: bool, _workspace_root: Option<PathBuf>) {
        let snapshot = self.usage_snapshot();
        log.record(
            skarn_protocol::FrontendEvent::PlaneUsageUpdated { snapshot },
            None,
        );
    }
}

/// Built-in execution plane wrapping Skarn's existing native agent runtime.
#[derive(Default)]
pub struct NativeSkarnPlane {
    warm_sessions: Arc<Mutex<BTreeSet<SessionId>>>,
}

impl ExecutionPlane for NativeSkarnPlane {
    fn descriptor(&self) -> PlaneDescriptor {
        PlaneDescriptor::native_skarn()
    }

    fn start_turn(
        &self,
        engine: &Arc<SessionEngine>,
        request: PlaneTurnRequest,
    ) -> Result<(), ProtocolErrorDto> {
        let is_cold = !self
            .warm_sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(&request.payload.session_id);
        let warm_sessions = Arc::clone(&self.warm_sessions);
        engine.send_native_agent_turn(request, is_cold, warm_sessions)
    }

    fn cancel_turn(
        &self,
        engine: &SessionEngine,
        request: PlaneCancelRequest,
    ) -> Result<(), ProtocolErrorDto> {
        engine.stop_native_chat(&request.request_id, request.envelope_session)
    }

    fn respond_approval(
        &self,
        engine: &SessionEngine,
        request: PlaneApprovalRequest,
    ) -> Result<(), ProtocolErrorDto> {
        engine.native_agent_decision_once(
            &request.request_id,
            &request.approval_id,
            request.decision,
            request.envelope_session,
            request.resolution,
        )
    }

    fn close_session(&self, session_id: &SessionId) {
        self.warm_sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(session_id);
    }

    fn close_all_sessions(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>> {
        self.warm_sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        Box::pin(async {})
    }
}

/// Helper to emit a cold-start launch phase transition (`None` clears atomically).
pub(crate) fn emit_launch_state(
    log: &EventLog,
    session_id: &SessionId,
    request_id: &RequestId,
    plane_id: &PlaneId,
    stage: Option<PlaneLaunchStage>,
    started_at_ms: u64,
) {
    let launch_state = stage.map(|stage| PlaneLaunchStateDto {
        plane_id: plane_id.clone(),
        stage,
        started_at_ms,
    });
    log.record_session(
        FrontendEvent::PlaneLaunchStateChanged {
            session_id: session_id.clone(),
            request_id: Some(request_id.clone()),
            launch_state,
        },
        Some(request_id.clone()),
        session_id.clone(),
    );
}

#[derive(Default)]
struct PlaneActivity {
    active_requests: BTreeMap<RequestId, PlaneId>,
    updating_planes: BTreeSet<PlaneId>,
}

/// Registry of available [`ExecutionPlane`] adapters plus active request ownership.
pub struct PlaneRegistry {
    planes: Mutex<BTreeMap<PlaneId, Arc<dyn ExecutionPlane>>>,
    activity: Mutex<PlaneActivity>,
}

impl Default for PlaneRegistry {
    fn default() -> Self {
        Self::with_native_skarn()
    }
}

impl PlaneRegistry {
    /// Create a registry pre-populated with [`NativeSkarnPlane`].
    pub fn with_native_skarn() -> Self {
        let mut map: BTreeMap<PlaneId, Arc<dyn ExecutionPlane>> = BTreeMap::new();
        map.insert(
            PlaneId::native_skarn(),
            Arc::new(NativeSkarnPlane::default()),
        );
        Self {
            planes: Mutex::new(map),
            activity: Mutex::new(PlaneActivity::default()),
        }
    }

    /// Create a registry pre-populated with Skarn's native plane and all
    /// built-in external CLI / ACP adapters (ordered: `NativeSkarn`,
    /// `AntigravityAcp`, `ClaudeAgentCli`, `CodexAppServer`, `GeminiCliAcp`).
    pub fn with_builtin_planes() -> Self {
        let registry = Self::with_native_skarn();
        registry.register(Arc::new(crate::acp_plane::AcpPlane::antigravity()));
        registry.register(Arc::new(crate::cli_plane::ExternalCliPlane::claude_agent()));
        registry.register(Arc::new(crate::codex_plane::CodexAppServerPlane::codex()));
        registry.register(Arc::new(crate::acp_plane::AcpPlane::gemini_cli()));
        registry
    }

    /// Create an empty registry (primarily for unit tests exercising missing-plane errors).
    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self {
            planes: Mutex::new(BTreeMap::new()),
            activity: Mutex::new(PlaneActivity::default()),
        }
    }

    /// Register or replace an execution plane keyed by its descriptor's [`PlaneId`].
    pub fn register(&self, plane: Arc<dyn ExecutionPlane>) {
        let id = plane.descriptor().id;
        let replaced = self
            .planes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, plane);
        drop(replaced);
    }

    fn registered_planes(&self) -> Vec<Arc<dyn ExecutionPlane>> {
        self.planes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// Attach a shared [`crate::plane_discovery::PlaneDiscoveryCache`] to all registered planes.
    pub fn set_discovery_cache(&self, cache: Arc<crate::plane_discovery::PlaneDiscoveryCache>) {
        for plane in self.registered_planes() {
            plane.set_discovery_cache(Arc::clone(&cache));
        }
    }

    /// Look up a registered plane by id without applying fallback rules.
    pub fn get(&self, id: &PlaneId) -> Option<Arc<dyn ExecutionPlane>> {
        self.planes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
    }

    /// List descriptors for all registered planes in canonical order:
    /// `NativeSkarn`, `AntigravityAcp`, `ClaudeAgentCli`, `CodexAppServer`,
    /// `GeminiCliAcp`, then custom planes sorted by id.
    pub fn list_planes(&self) -> Vec<PlaneDescriptor> {
        let mut list: Vec<_> = self
            .registered_planes()
            .into_iter()
            .map(|p| p.descriptor())
            .collect();
        list.sort_by(|a, b| {
            plane_sort_rank(&a.id)
                .cmp(&plane_sort_rank(&b.id))
                .then_with(|| a.id.cmp(&b.id))
        });
        list
    }

    /// Resolve a plane for a session, falling back cleanly to `NativeSkarn`
    /// if the requested plane is missing or reports `available == false`.
    pub fn resolve_for_session(
        &self,
        requested: &PlaneId,
    ) -> Result<PlaneResolution, ProtocolErrorDto> {
        let native_id = PlaneId::native_skarn();
        let (requested_plane, native) = {
            let guard = self.planes.lock().unwrap_or_else(|p| p.into_inner());
            (
                guard.get(requested).cloned(),
                guard.get(&native_id).cloned(),
            )
        };
        if let Some(plane) = &requested_plane {
            if plane.descriptor().available {
                return Ok(PlaneResolution {
                    plane: Arc::clone(plane),
                    requested_id: requested.clone(),
                    resolved_id: requested.clone(),
                    fallback_reason: None,
                });
            }
        }
        if let Some(native) = native {
            let reason = if requested_plane.is_some() {
                format!(
                    "Execution plane '{}' is currently unavailable; falling back to Native Skarn.",
                    requested.as_str()
                )
            } else {
                format!(
                    "Execution plane '{}' is not registered; falling back to Native Skarn.",
                    requested.as_str()
                )
            };
            return Ok(PlaneResolution {
                plane: native,
                requested_id: requested.clone(),
                resolved_id: native_id,
                fallback_reason: Some(reason),
            });
        }
        Err(ProtocolErrorDto {
            code: "execution_plane_unavailable".into(),
            message: format!(
                "Execution plane '{}' is unavailable and Native Skarn fallback is not registered.",
                requested.as_str()
            ),
            retryable: false,
            ..Default::default()
        })
    }

    /// Atomically record an accepted active request unless the plane is currently updating.
    pub fn try_record_active_request(
        &self,
        request_id: RequestId,
        plane_id: PlaneId,
    ) -> Result<(), ProtocolErrorDto> {
        let mut activity = self.activity.lock().unwrap_or_else(|p| p.into_inner());
        if activity.updating_planes.contains(&plane_id) {
            return Err(ProtocolErrorDto::new(
                "plane_updating",
                "This execution plane is currently updating. Wait for it to finish and retry.",
                true,
            ));
        }
        activity.active_requests.insert(request_id, plane_id);
        Ok(())
    }

    /// Remove an active request mapping once its turn completes or is torn down.
    pub fn clear_active_request(&self, request_id: &RequestId) {
        self.activity
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .active_requests
            .remove(request_id);
    }

    /// Look up the plane that accepted `request_id`, if still active.
    pub fn plane_for_request(&self, request_id: &RequestId) -> Option<PlaneId> {
        self.activity
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .active_requests
            .get(request_id)
            .cloned()
    }

    /// Return `true` if an in-place CLI update is currently running for `plane_id`.
    pub fn is_plane_updating(&self, plane_id: &PlaneId) -> bool {
        self.activity
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .updating_planes
            .contains(plane_id)
    }

    /// Atomically claim an exclusive CLI update slot for `plane_id`.
    ///
    /// Returns:
    /// - `Err(session_busy)` if any active request is running on `plane_id`.
    /// - `Ok(false)` if an update is already running on `plane_id` (deduplicated).
    /// - `Ok(true)` if the caller now owns the update slot and must call
    ///   [`Self::finish_plane_update`] when done.
    pub fn try_claim_plane_update(&self, plane_id: &PlaneId) -> Result<bool, ProtocolErrorDto> {
        let mut activity = self.activity.lock().unwrap_or_else(|p| p.into_inner());
        if activity
            .active_requests
            .values()
            .any(|active_id| active_id == plane_id)
        {
            return Err(ProtocolErrorDto::new(
                "session_busy",
                "A turn is currently running on this plane. Wait for it to finish before updating.",
                true,
            ));
        }
        Ok(activity.updating_planes.insert(plane_id.clone()))
    }

    /// Release an exclusive CLI update slot previously claimed for `plane_id`.
    pub fn finish_plane_update(&self, plane_id: &PlaneId) {
        self.activity
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .updating_planes
            .remove(plane_id);
    }

    /// Close all persistent subprocesses owned by `plane_id` and wait for exit.
    pub fn close_all_sessions_for(
        &self,
        plane_id: &PlaneId,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>> {
        match self.get(plane_id) {
            Some(plane) => plane.close_all_sessions(),
            None => Box::pin(async {}),
        }
    }

    /// Apply persisted per-plane binary path overrides across all built-in external planes.
    pub fn apply_binary_overrides(&self, overrides: &skarn_settings::PlaneBinaryOverrides) {
        let mappings = [
            (PlaneId::antigravity_acp(), overrides.antigravity.clone()),
            (PlaneId::claude_agent_cli(), overrides.claude_agent.clone()),
            (PlaneId::codex_app_server(), overrides.codex.clone()),
            (PlaneId::gemini_cli_acp(), overrides.gemini_cli.clone()),
        ];
        for (plane_id, raw) in mappings {
            let cleaned = raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
            if let Some(plane) = self.get(&plane_id) {
                plane.set_executable_override(cleaned);
            }
        }
    }

    /// Configure Skarn's local app-data directory across all registered planes.
    pub fn configure_usage_cache_dir(&self, app_data_dir: &std::path::Path) {
        for plane in self.registered_planes() {
            plane.configure_usage_cache_dir(app_data_dir);
        }
    }

    /// Return the current cached usage snapshot for all registered planes.
    pub fn usage_map(&self) -> BTreeMap<PlaneId, PlaneUsageSnapshotDto> {
        let planes: Vec<(PlaneId, Arc<dyn ExecutionPlane>)> = self
            .planes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|(id, p)| (id.clone(), Arc::clone(p)))
            .collect();
        planes
            .into_iter()
            .map(|(id, p)| (id, p.usage_snapshot()))
            .collect()
    }

    /// Return the current cached usage snapshot for a single plane.
    pub fn usage_for(&self, plane_id: &PlaneId) -> PlaneUsageSnapshotDto {
        self.get(plane_id)
            .map(|p| p.usage_snapshot())
            .unwrap_or_else(|| {
                PlaneUsageSnapshotDto::unsupported(plane_id.clone(), "API key / external quota")
            })
    }

    /// Trigger a user-requested or post-turn usage refresh for `plane_id`.
    pub fn refresh_usage(
        &self,
        plane_id: &PlaneId,
        log: Arc<EventLog>,
        force: bool,
        workspace_root: Option<PathBuf>,
    ) -> Result<(), ProtocolErrorDto> {
        let Some(plane) = self.get(plane_id) else {
            return Err(ProtocolErrorDto::new(
                "execution_plane_unavailable",
                format!("Execution plane '{}' is not registered.", plane_id.as_str()),
                false,
            ));
        };
        plane.refresh_usage(log, force, workspace_root);
        Ok(())
    }
}

fn plane_sort_rank(id: &PlaneId) -> u8 {
    match id.as_str() {
        skarn_protocol::NATIVE_SKARN_PLANE_ID => 0,
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => 1,
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => 2,
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => 3,
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => 4,
        _ => 5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use skarn_protocol::{
        AgentModeDto, AgentPhase, AgentStateDto, AgentTurnDoneDto, ChatDeltaDto, FrontendCommand,
        FrontendEvent, MessageId, PlaneCapabilities, PlaneKind, TurnId,
    };

    use crate::state::SkarnRuntime;

    struct UnavailablePlane {
        id: PlaneId,
    }

    impl ExecutionPlane for UnavailablePlane {
        fn descriptor(&self) -> PlaneDescriptor {
            PlaneDescriptor {
                id: self.id.clone(),
                kind: PlaneKind::Unknown,
                display_name: "Unavailable External Plane".into(),
                capabilities: PlaneCapabilities::default(),
                available: false,
                resolved_path: None,
                auth_state: skarn_protocol::PlaneAuthState::NotInstalled,
                models: Vec::new(),
                slash_commands: Vec::new(),
                account_label: None,
            }
        }

        fn start_turn(
            &self,
            _engine: &Arc<SessionEngine>,
            _request: PlaneTurnRequest,
        ) -> Result<(), ProtocolErrorDto> {
            Err(ProtocolErrorDto {
                code: "execution_plane_unavailable".into(),
                message: "Should never be invoked when unavailable.".into(),
                retryable: false,
                ..Default::default()
            })
        }

        fn cancel_turn(
            &self,
            _engine: &SessionEngine,
            _request: PlaneCancelRequest,
        ) -> Result<(), ProtocolErrorDto> {
            Ok(())
        }

        fn respond_approval(
            &self,
            _engine: &SessionEngine,
            _request: PlaneApprovalRequest,
        ) -> Result<(), ProtocolErrorDto> {
            Ok(())
        }
    }

    struct MockExecutionPlane {
        registry: std::sync::Weak<PlaneRegistry>,
        id: PlaneId,
        cancel_tx_map: Mutex<BTreeMap<RequestId, tokio::sync::watch::Sender<bool>>>,
        started: AtomicBool,
        cancelled: AtomicBool,
        approval_seen: AtomicBool,
        last_workspace_root: Mutex<Option<PathBuf>>,
        turn_started_notify: Arc<tokio::sync::Notify>,
    }

    impl MockExecutionPlane {
        fn new(id: &str) -> Self {
            Self {
                registry: std::sync::Weak::new(),
                id: PlaneId::new(id).unwrap(),
                cancel_tx_map: Mutex::new(BTreeMap::new()),
                started: AtomicBool::new(false),
                cancelled: AtomicBool::new(false),
                approval_seen: AtomicBool::new(false),
                last_workspace_root: Mutex::new(None),
                turn_started_notify: Arc::new(tokio::sync::Notify::new()),
            }
        }
    }

    impl ExecutionPlane for MockExecutionPlane {
        fn set_discovery_cache(&self, _: Arc<crate::plane_discovery::PlaneDiscoveryCache>) {
            if let Some(registry) = self.registry.upgrade() {
                assert!(registry.planes.try_lock().is_ok());
            }
        }

        fn descriptor(&self) -> PlaneDescriptor {
            if let Some(registry) = self.registry.upgrade() {
                assert!(registry.planes.try_lock().is_ok());
            }
            PlaneDescriptor {
                id: self.id.clone(),
                kind: PlaneKind::Unknown,
                display_name: "Mock Execution Plane".into(),
                capabilities: PlaneCapabilities {
                    streaming: true,
                    checkpoints: false,
                    approvals: true,
                    vision: false,
                    worktrees: false,
                    steering: false,
                },
                available: true,
                resolved_path: None,
                auth_state: skarn_protocol::PlaneAuthState::Authenticated,
                models: Vec::new(),
                slash_commands: Vec::new(),
                account_label: None,
            }
        }

        fn start_turn(
            &self,
            engine: &Arc<SessionEngine>,
            request: PlaneTurnRequest,
        ) -> Result<(), ProtocolErrorDto> {
            self.started.store(true, Ordering::SeqCst);
            *self.last_workspace_root.lock().unwrap() = request.workspace_root.clone();
            let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(false);
            self.cancel_tx_map
                .lock()
                .unwrap()
                .insert(request.request_id.clone(), cancel_tx);

            let log = request.log;
            let request_id = request.request_id;
            let session_id = request.payload.session_id;
            let prompt = request.payload.prompt;
            let turn_id = TurnId::new("mock-turn-1").unwrap();
            let message_id = MessageId::new("mock-msg-1").unwrap();
            let notify = Arc::clone(&self.turn_started_notify);
            let engine_clone = Arc::clone(engine);

            crate::async_rt::spawn(async move {
                log.record_session(
                    FrontendEvent::AgentStateChanged(AgentStateDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        state: AgentPhase::Thinking,
                        tool_name: None,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
                log.record_session(
                    FrontendEvent::ChatDelta(ChatDeltaDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        message_id: message_id.clone(),
                        text: format!("mock:{prompt}"),
                        sequence: 1,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
                notify.notify_waiters();

                let was_cancelled = tokio::select! {
                    _ = cancel_rx.changed() => *cancel_rx.borrow(),
                    _ = tokio::time::sleep(Duration::from_secs(5)) => false,
                };

                engine_clone.planes().clear_active_request(&request_id);
                log.record_session(
                    FrontendEvent::AgentTurnDone(AgentTurnDoneDto {
                        turn_id,
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        total_tokens: 1,
                        cost_usd: 0.0,
                        num_tools: 0,
                        approved: 0,
                        denied: 0,
                        completed: !was_cancelled,
                        end_message: if was_cancelled {
                            "cancelled".into()
                        } else {
                            "done".into()
                        },
                        model_id: Some("mock-model".into()),
                        error: None,
                        context_usage: None,
                    }),
                    Some(request_id.clone()),
                    session_id,
                );
            });
            Ok(())
        }

        fn cancel_turn(
            &self,
            _engine: &SessionEngine,
            request: PlaneCancelRequest,
        ) -> Result<(), ProtocolErrorDto> {
            self.cancelled.store(true, Ordering::SeqCst);
            if let Some(tx) = self
                .cancel_tx_map
                .lock()
                .unwrap()
                .remove(&request.request_id)
            {
                let _ = tx.send(true);
            }
            Ok(())
        }

        fn respond_approval(
            &self,
            _engine: &SessionEngine,
            _request: PlaneApprovalRequest,
        ) -> Result<(), ProtocolErrorDto> {
            self.approval_seen.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn registry_callbacks_run_without_the_registry_lock() {
        let registry = Arc::new(PlaneRegistry::empty());
        let mut mock = MockExecutionPlane::new("lock-test");
        mock.registry = Arc::downgrade(&registry);
        let id = mock.id.clone();
        registry.register(Arc::new(mock));
        registry.set_discovery_cache(Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new()));
        assert_eq!(registry.list_planes().len(), 1);
        assert!(registry.resolve_for_session(&id).is_ok());
    }

    #[test]
    fn registry_lists_native_first_and_falls_back_cleanly_for_missing_or_unavailable_planes() {
        let registry = PlaneRegistry::with_native_skarn();
        let unavailable_id = PlaneId::new("ext_cli_disabled").unwrap();
        registry.register(Arc::new(UnavailablePlane {
            id: unavailable_id.clone(),
        }));

        let list = registry.list_planes();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, PlaneId::native_skarn());
        assert!(list[0].available);
        assert_eq!(list[1].id, unavailable_id);
        assert!(!list[1].available);

        let missing = PlaneId::new("does_not_exist").unwrap();
        let res_missing = registry.resolve_for_session(&missing).unwrap();
        assert_eq!(res_missing.resolved_id, PlaneId::native_skarn());
        assert!(res_missing
            .fallback_reason
            .as_deref()
            .is_some_and(|r| r.contains("not registered")));

        let res_unavail = registry.resolve_for_session(&unavailable_id).unwrap();
        assert_eq!(res_unavail.resolved_id, PlaneId::native_skarn());
        assert!(res_unavail
            .fallback_reason
            .as_deref()
            .is_some_and(|r| r.contains("unavailable")));

        let empty = PlaneRegistry::empty();
        let err = match empty.resolve_for_session(&missing) {
            Ok(_) => panic!("expected error from empty registry"),
            Err(err) => err,
        };
        assert_eq!(err.code, "execution_plane_unavailable");
    }

    fn test_runtime() -> (tempfile::TempDir, SkarnRuntime) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = SkarnRuntime::from_settings_path(dir.path().join("settings.json"));
        (dir, runtime)
    }

    #[test]
    fn mock_execution_plane_handles_dispatch_stream_approval_and_midflight_cancel() {
        let (_dir, runtime) = test_runtime();
        let mock = Arc::new(MockExecutionPlane::new("mock_plane"));
        runtime.sessions().planes().register(mock.clone());

        let mut rx = runtime.subscribe();
        let session_id = runtime.sessions().new_session().unwrap();
        runtime
            .sessions()
            .set_session_plane(&session_id, PlaneId::new("mock_plane").unwrap())
            .unwrap();

        let planes = runtime.available_planes();
        assert_eq!(planes.len(), 6);
        assert_eq!(planes[0].id, PlaneId::native_skarn());
        assert_eq!(planes[1].id, PlaneId::antigravity_acp());
        assert_eq!(planes[2].id, PlaneId::claude_agent_cli());
        assert_eq!(planes[3].id, PlaneId::codex_app_server());
        assert_eq!(planes[4].id, PlaneId::gemini_cli_acp());
        assert_eq!(planes[5].id, PlaneId::new("mock_plane").unwrap());
        assert_eq!(
            runtime.session_plane(&session_id).id,
            PlaneId::new("mock_plane").unwrap()
        );

        let req_id = RequestId::new("req-mock-1").unwrap();
        let env = skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: Some(skarn_protocol::WorkspaceId::new("no-workspace").unwrap()),
            core_instance_id: Some(runtime.event_log().core_instance_id()),
            request_id: RequestId::new("cmd-mock-1").unwrap(),
            session_id: Some(session_id.clone()),
            payload: FrontendCommand::SendAgent {
                request_id: req_id.clone(),
                request: AgentRequestDto {
                    session_id: session_id.clone(),
                    prompt: "hello-seam".into(),
                    model_id: None,
                    mode: AgentModeDto::Review,
                    reasoning_effort: None,
                    system_instructions: None,
                    temperature: None,
                    editor_context: None,
                    attachments: Vec::new(),
                    context_mentions: Vec::new(),
                },
            },
        };
        runtime.dispatch_result(env).unwrap();
        assert!(mock.started.load(Ordering::SeqCst));
        assert_eq!(
            runtime.sessions().planes().plane_for_request(&req_id),
            Some(PlaneId::new("mock_plane").unwrap())
        );

        let approval_env = skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: Some(skarn_protocol::WorkspaceId::new("no-workspace").unwrap()),
            core_instance_id: Some(runtime.event_log().core_instance_id()),
            request_id: RequestId::new("cmd-mock-approve").unwrap(),
            session_id: Some(session_id.clone()),
            payload: FrontendCommand::AgentDecision {
                request_id: req_id.clone(),
                approval_id: ApprovalId::new("mock-app-1").unwrap(),
                decision: DecisionDto::Approve,
                resolution: None,
            },
        };
        runtime.dispatch_result(approval_env).unwrap();
        assert!(mock.approval_seen.load(Ordering::SeqCst));

        // Wait for the streamed delta and then cancel mid-flight.
        let (saw_delta, saw_cancelled_done) = crate::async_rt::block_on(async {
            tokio::time::timeout(Duration::from_secs(3), async {
                let mut saw_delta = false;
                let mut sent_cancel = false;
                let mut saw_cancelled_done = false;
                while let Ok(ev) = rx.recv().await {
                    if let Some(envelope) = ev.envelope() {
                        if envelope.session_id.as_ref() != Some(&session_id) {
                            continue;
                        }
                        match &envelope.payload {
                            FrontendEvent::ChatDelta(delta) if delta.text == "mock:hello-seam" => {
                                saw_delta = true;
                                if !sent_cancel {
                                    sent_cancel = true;
                                    let stop_env = skarn_protocol::RequestEnvelope {
                                        protocol_version: skarn_protocol::PROTOCOL_VERSION,
                                        workspace_id: Some(
                                            skarn_protocol::WorkspaceId::new("no-workspace")
                                                .unwrap(),
                                        ),
                                        core_instance_id: Some(
                                            runtime.event_log().core_instance_id(),
                                        ),
                                        request_id: RequestId::new("cmd-mock-stop").unwrap(),
                                        session_id: Some(session_id.clone()),
                                        payload: FrontendCommand::StopChat {
                                            request_id: req_id.clone(),
                                        },
                                    };
                                    runtime.dispatch_result(stop_env).unwrap();
                                }
                            }
                            FrontendEvent::AgentTurnDone(done)
                                if done.request_id == req_id
                                    && !done.completed
                                    && done.end_message == "cancelled" =>
                            {
                                saw_cancelled_done = true;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
                (saw_delta, saw_cancelled_done)
            })
            .await
            .expect("mock plane events timed out")
        });

        assert!(saw_delta);
        assert!(mock.cancelled.load(Ordering::SeqCst));
        assert!(saw_cancelled_done);
        assert_eq!(runtime.sessions().planes().plane_for_request(&req_id), None);
    }

    #[test]
    fn native_skarn_plane_routes_cancel_and_missing_request_quietly() {
        let (_dir, runtime) = test_runtime();
        let session_id = runtime.sessions().new_session().unwrap();
        assert_eq!(
            runtime.session_plane(&session_id).id,
            PlaneId::native_skarn()
        );
        let native_list = runtime.available_planes();
        assert_eq!(native_list.len(), 5);
        assert_eq!(native_list[0].id, PlaneId::native_skarn());
        assert_eq!(native_list[1].id, PlaneId::antigravity_acp());
        assert_eq!(native_list[2].id, PlaneId::claude_agent_cli());
        assert_eq!(native_list[3].id, PlaneId::codex_app_server());
        assert_eq!(native_list[4].id, PlaneId::gemini_cli_acp());

        // Stopping an unknown request through PlaneRegistry -> NativeSkarnPlane succeeds quietly.
        let stop_env = skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: Some(skarn_protocol::WorkspaceId::new("no-workspace").unwrap()),
            core_instance_id: Some(runtime.event_log().core_instance_id()),
            request_id: RequestId::new("cmd-stop-unknown").unwrap(),
            session_id: Some(session_id),
            payload: FrontendCommand::StopChat {
                request_id: RequestId::new("nonexistent-req").unwrap(),
            },
        };
        assert!(runtime.dispatch_result(stop_env).is_ok());
    }

    fn init_git_repo_with_commit(dir: &std::path::Path) {
        let mut init_opts = git2::RepositoryInitOptions::new();
        init_opts.initial_head("main").expect("initial_head");
        let raw = git2::Repository::init_opts(dir, &init_opts).expect("init repo");
        let mut cfg = raw.config().expect("cfg");
        cfg.set_str("user.name", "Skarn Test").expect("user.name");
        cfg.set_str("user.email", "skarn-test@example.com")
            .expect("user.email");
        cfg.set_bool("core.autocrlf", false).expect("core.autocrlf");
        drop(cfg);
        std::fs::write(dir.join("hello.txt"), "base-content\n").expect("write hello");
        let mut index = raw.index().expect("index");
        index
            .add_path(std::path::Path::new("hello.txt"))
            .expect("add");
        index.write().expect("write index");
        let tree_id = index.write_tree().expect("write tree");
        let tree = raw.find_tree(tree_id).expect("find tree");
        let sig = raw.signature().expect("sig");
        raw.commit(Some("HEAD"), &sig, &sig, "initial commit", &tree, &[])
            .expect("commit");
    }

    #[test]
    fn worktree_session_scopes_plane_turn_request_and_sha256_checkpoints_and_guards_delete() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo_dir = tmp.path().join("repo");
        let app_data_dir = tmp.path().join("app-data");
        std::fs::create_dir_all(&repo_dir).expect("mkdir repo");
        std::fs::create_dir_all(&app_data_dir).expect("mkdir app_data");
        init_git_repo_with_commit(&repo_dir);

        let runtime = SkarnRuntime::from_settings_path(app_data_dir.join("settings.json"));
        runtime.sessions().set_app_data_dir(app_data_dir.clone());
        let open_env = skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: Some(skarn_protocol::WorkspaceId::new("no-workspace").unwrap()),
            core_instance_id: Some(runtime.event_log().core_instance_id()),
            request_id: RequestId::new("cmd-open-wt-repo").unwrap(),
            session_id: None,
            payload: FrontendCommand::OpenFolderAt {
                root: repo_dir.to_string_lossy().into_owned(),
            },
        };
        runtime.dispatch_result(open_env).expect("open folder");

        let ws_id = crate::state::workspace_id_for(&std::fs::canonicalize(&repo_dir).unwrap());
        let create_env = skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: Some(ws_id.clone()),
            core_instance_id: Some(runtime.event_log().core_instance_id()),
            request_id: RequestId::new("cmd-create-wt-session").unwrap(),
            session_id: None,
            payload: FrontendCommand::CreateSession {
                isolation: skarn_protocol::WorkspaceIsolation::Worktree,
                base_ref: None,
                plane_id: None,
                model_id: None,
                reasoning_effort: None,
            },
        };
        let created = match runtime
            .dispatch_result(create_env)
            .expect("create worktree session")
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res,
            other => panic!("expected NewSession result, got {other:?}"),
        };
        let session_id = created.session_id;
        let wt_root = runtime
            .sessions()
            .worktree_root_for_session(&session_id)
            .expect("worktree root assigned");
        assert_ne!(
            skarn_fs::display_path(&wt_root),
            skarn_fs::display_path(&std::fs::canonicalize(&repo_dir).unwrap())
        );
        assert!(
            skarn_fs::display_path(&wt_root).starts_with(&skarn_fs::display_path(
                &std::fs::canonicalize(app_data_dir.join("worktrees")).unwrap()
            ))
        );
        assert_eq!(
            runtime.active_effective_workspace_root().as_deref(),
            Some(wt_root.as_path())
        );

        // Verify PlaneTurnRequest receives the isolated worktree root.
        let mock = Arc::new(MockExecutionPlane::new("wt_mock_plane"));
        runtime.sessions().planes().register(mock.clone());
        runtime
            .sessions()
            .set_session_plane(&session_id, PlaneId::new("wt_mock_plane").unwrap())
            .expect("set plane");
        let req_id = RequestId::new("req-wt-1").unwrap();
        let send_env = skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: Some(ws_id.clone()),
            core_instance_id: Some(runtime.event_log().core_instance_id()),
            request_id: RequestId::new("cmd-wt-send").unwrap(),
            session_id: Some(session_id.clone()),
            payload: FrontendCommand::SendAgent {
                request_id: req_id.clone(),
                request: AgentRequestDto {
                    session_id: session_id.clone(),
                    prompt: "edit in worktree".into(),
                    model_id: None,
                    mode: AgentModeDto::Auto,
                    reasoning_effort: None,
                    system_instructions: None,
                    temperature: None,
                    editor_context: None,
                    attachments: Vec::new(),
                    context_mentions: Vec::new(),
                },
            },
        };
        runtime.dispatch_result(send_env).expect("send agent");
        assert_eq!(
            mock.last_workspace_root.lock().unwrap().as_deref(),
            Some(wt_root.as_path())
        );
        // Cancel the mock turn so the session is idle for checkpoint & delete checks.
        let stop_env = skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: Some(ws_id.clone()),
            core_instance_id: Some(runtime.event_log().core_instance_id()),
            request_id: RequestId::new("cmd-wt-stop").unwrap(),
            session_id: Some(session_id.clone()),
            payload: FrontendCommand::StopChat { request_id: req_id },
        };
        runtime.dispatch_result(stop_env).expect("stop mock");

        // Run a real SHA-256 checkpoint snapshot & undo strictly inside the worktree.
        let cp_store = skarn_decision::TurnCheckpointStore::new(app_data_dir.join("checkpoints"));
        let wt_ws_id = crate::state::workspace_id_for(&wt_root);
        let turn_id = TurnId::new("turn-wt-cp-1").unwrap();
        let target_file = wt_root.join("hello.txt");
        let before_bytes = std::fs::read(&target_file).expect("read before");
        let after_bytes = b"edited-in-worktree\n".to_vec();
        std::fs::write(&target_file, &after_bytes).expect("write in worktree");
        let manifest = cp_store
            .record_turn(
                wt_ws_id.as_str(),
                session_id.as_str(),
                turn_id.as_str(),
                skarn_ai::now_millis(),
                &[skarn_decision::TurnFileChange {
                    rel_path: "hello.txt".into(),
                    before_bytes: Some(before_bytes),
                    after_bytes: Some(after_bytes),
                }],
            )
            .expect("record turn checkpoint");
        // Main checkout must remain completely untouched.
        assert_eq!(
            std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap(),
            "base-content\n"
        );
        assert_eq!(
            std::fs::read_to_string(&target_file).unwrap(),
            "edited-in-worktree\n"
        );
        // Record manifest into session engine and test undo_or_reapply_turn.
        runtime
            .sessions()
            .record_turn_checkpoint(&session_id, &manifest);
        runtime
            .sessions()
            .undo_or_reapply_turn(&session_id, &turn_id, true)
            .expect("undo turn inside worktree");
        assert_eq!(
            std::fs::read_to_string(&target_file).unwrap(),
            "base-content\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap(),
            "base-content\n"
        );
        // Reapply inside worktree; now the worktree is dirty again.
        runtime
            .sessions()
            .undo_or_reapply_turn(&session_id, &turn_id, false)
            .expect("reapply turn inside worktree");
        assert_eq!(
            std::fs::read_to_string(&target_file).unwrap(),
            "edited-in-worktree\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo_dir.join("hello.txt")).unwrap(),
            "base-content\n"
        );

        // DeleteSession with cleanup_worktree: true, force_worktree: false MUST fail with
        // dirty_worktree AND preserve the session intact.
        let del_safe_env = skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: Some(ws_id.clone()),
            core_instance_id: Some(runtime.event_log().core_instance_id()),
            request_id: RequestId::new("cmd-del-safe").unwrap(),
            session_id: Some(session_id.clone()),
            payload: FrontendCommand::DeleteSession {
                session_id: session_id.clone(),
                cleanup_worktree: true,
                force_worktree: false,
            },
        };
        let err = runtime
            .dispatch_result(del_safe_env)
            .expect_err("dirty worktree must block safe delete");
        assert_eq!(err.code, "dirty_worktree");
        assert!(wt_root.exists());
        assert!(runtime
            .sessions()
            .live_sessions()
            .iter()
            .any(|s| s.session_id == session_id));

        // Force delete removes both worktree and durable session cleanly.
        let del_force_env = skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: Some(ws_id),
            core_instance_id: Some(runtime.event_log().core_instance_id()),
            request_id: RequestId::new("cmd-del-force").unwrap(),
            session_id: Some(session_id.clone()),
            payload: FrontendCommand::DeleteSession {
                session_id: session_id.clone(),
                cleanup_worktree: true,
                force_worktree: true,
            },
        };
        runtime
            .dispatch_result(del_force_env)
            .expect("force delete worktree session");
        assert!(!wt_root.exists());
        assert!(!runtime
            .sessions()
            .live_sessions()
            .iter()
            .any(|s| s.session_id == session_id));
    }

    #[test]
    fn create_worktree_session_on_non_git_folder_returns_clean_error() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let plain_dir = tmp.path().join("plain");
        let app_data_dir = tmp.path().join("app-data");
        std::fs::create_dir_all(&plain_dir).expect("mkdir plain");
        std::fs::create_dir_all(&app_data_dir).expect("mkdir app_data");

        let runtime = SkarnRuntime::from_settings_path(app_data_dir.join("settings.json"));
        runtime.sessions().set_app_data_dir(app_data_dir.clone());
        let open_env = skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: Some(skarn_protocol::WorkspaceId::new("no-workspace").unwrap()),
            core_instance_id: Some(runtime.event_log().core_instance_id()),
            request_id: RequestId::new("cmd-open-plain").unwrap(),
            session_id: None,
            payload: FrontendCommand::OpenFolderAt {
                root: plain_dir.to_string_lossy().into_owned(),
            },
        };
        runtime
            .dispatch_result(open_env)
            .expect("open plain folder");
        let ws_id = crate::state::workspace_id_for(&std::fs::canonicalize(&plain_dir).unwrap());
        let create_env = skarn_protocol::RequestEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            workspace_id: Some(ws_id),
            core_instance_id: Some(runtime.event_log().core_instance_id()),
            request_id: RequestId::new("cmd-create-wt-plain").unwrap(),
            session_id: None,
            payload: FrontendCommand::CreateSession {
                isolation: skarn_protocol::WorkspaceIsolation::Worktree,
                base_ref: None,
                plane_id: None,
                model_id: None,
                reasoning_effort: None,
            },
        };
        let err = runtime
            .dispatch_result(create_env)
            .expect_err("non-git folder must reject worktree isolation");
        assert_eq!(err.code, "not_a_git_repo");
        assert!(!app_data_dir.join("worktrees").exists());
    }

    #[test]
    fn binary_override_updates_plane_descriptor_and_invalid_override_fails_honestly() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let fake_agy = tmp.path().join(if cfg!(windows) {
            "agy-custom.exe"
        } else {
            "agy-custom"
        });
        std::fs::write(&fake_agy, "stub").expect("write stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&fake_agy).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_agy, perms).unwrap();
        }

        let registry = PlaneRegistry::with_builtin_planes();
        let overrides = skarn_settings::PlaneBinaryOverrides {
            antigravity: Some(fake_agy.to_string_lossy().into_owned()),
            ..Default::default()
        };
        registry.apply_binary_overrides(&overrides);
        let agy = registry
            .get(&PlaneId::antigravity_acp())
            .expect("agy registered");
        let desc = agy.descriptor();
        assert!(desc.available);
        assert!(desc.resolved_path.is_some());

        // Missing absolute override must report unavailable (never silently fall back).
        let bad = skarn_settings::PlaneBinaryOverrides {
            antigravity: Some(
                tmp.path()
                    .join("does-not-exist")
                    .to_string_lossy()
                    .into_owned(),
            ),
            ..Default::default()
        };
        registry.apply_binary_overrides(&bad);
        let bad_desc = agy.descriptor();
        assert!(!bad_desc.available);
        assert!(bad_desc.resolved_path.is_none());

        let setup = plane_setup_commands(PlaneKind::AntigravityAcp).expect("setup cmds");
        assert_eq!(setup.login_cmd, "agy acp --login");
        assert!(setup.install_cmd.contains("antigravity.google/cli/install"));
    }
}
