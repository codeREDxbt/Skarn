//! Multi-agent execution plane abstraction, registry, and native Skarn adapter.
//!
//! All agent turn dispatch, cancellation, and approval responses flow through
//! [`PlaneRegistry`] -> [`ExecutionPlane`]. [`NativeSkarnPlane`] wraps Skarn's
//! existing `SessionEngine` turn loop with zero behavior change while keeping
//! the seam ready for future external CLI / ACP execution planes.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use skarn_protocol::{
    AgentDecisionResolutionDto, AgentRequestDto, ApprovalId, DecisionDto, PlaneDescriptor, PlaneId,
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
}

/// Built-in execution plane wrapping Skarn's existing native agent runtime.
#[derive(Default)]
pub struct NativeSkarnPlane;

impl ExecutionPlane for NativeSkarnPlane {
    fn descriptor(&self) -> PlaneDescriptor {
        PlaneDescriptor::native_skarn()
    }

    fn start_turn(
        &self,
        engine: &Arc<SessionEngine>,
        request: PlaneTurnRequest,
    ) -> Result<(), ProtocolErrorDto> {
        engine.send_native_agent_turn(request)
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
}

/// Registry of available [`ExecutionPlane`] adapters plus active request ownership.
pub struct PlaneRegistry {
    planes: Mutex<BTreeMap<PlaneId, Arc<dyn ExecutionPlane>>>,
    active_requests: Mutex<BTreeMap<RequestId, PlaneId>>,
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
        map.insert(PlaneId::native_skarn(), Arc::new(NativeSkarnPlane));
        Self {
            planes: Mutex::new(map),
            active_requests: Mutex::new(BTreeMap::new()),
        }
    }

    /// Create an empty registry (primarily for unit tests exercising missing-plane errors).
    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self {
            planes: Mutex::new(BTreeMap::new()),
            active_requests: Mutex::new(BTreeMap::new()),
        }
    }

    /// Register or replace an execution plane keyed by its descriptor's [`PlaneId`].
    pub fn register(&self, plane: Arc<dyn ExecutionPlane>) {
        let id = plane.descriptor().id;
        self.planes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, plane);
    }

    /// Look up a registered plane by id without applying fallback rules.
    pub fn get(&self, id: &PlaneId) -> Option<Arc<dyn ExecutionPlane>> {
        self.planes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
    }

    /// List descriptors for all registered planes (`NativeSkarn` first, then sorted by id).
    pub fn list_planes(&self) -> Vec<PlaneDescriptor> {
        let guard = self.planes.lock().unwrap_or_else(|p| p.into_inner());
        let mut list: Vec<PlaneDescriptor> = guard.values().map(|p| p.descriptor()).collect();
        list.sort_by(|a, b| {
            b.id.is_native_skarn()
                .cmp(&a.id.is_native_skarn())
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
        let guard = self.planes.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(plane) = guard.get(requested) {
            if plane.descriptor().available {
                return Ok(PlaneResolution {
                    plane: Arc::clone(plane),
                    requested_id: requested.clone(),
                    resolved_id: requested.clone(),
                    fallback_reason: None,
                });
            }
        }
        let native_id = PlaneId::native_skarn();
        if let Some(native) = guard.get(&native_id) {
            let reason = if guard.contains_key(requested) {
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
                plane: Arc::clone(native),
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

    /// Record which execution plane owns an accepted active request id.
    pub fn record_active_request(&self, request_id: RequestId, plane_id: PlaneId) {
        self.active_requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request_id, plane_id);
    }

    /// Remove an active request mapping once its turn completes or is torn down.
    pub fn clear_active_request(&self, request_id: &RequestId) {
        self.active_requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(request_id);
    }

    /// Look up the plane that accepted `request_id`, if still active.
    pub fn plane_for_request(&self, request_id: &RequestId) -> Option<PlaneId> {
        self.active_requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(request_id)
            .cloned()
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
        id: PlaneId,
        cancel_tx_map: Mutex<BTreeMap<RequestId, tokio::sync::watch::Sender<bool>>>,
        started: AtomicBool,
        cancelled: AtomicBool,
        approval_seen: AtomicBool,
        turn_started_notify: Arc<tokio::sync::Notify>,
    }

    impl MockExecutionPlane {
        fn new(id: &str) -> Self {
            Self {
                id: PlaneId::new(id).unwrap(),
                cancel_tx_map: Mutex::new(BTreeMap::new()),
                started: AtomicBool::new(false),
                cancelled: AtomicBool::new(false),
                approval_seen: AtomicBool::new(false),
                turn_started_notify: Arc::new(tokio::sync::Notify::new()),
            }
        }
    }

    impl ExecutionPlane for MockExecutionPlane {
        fn descriptor(&self) -> PlaneDescriptor {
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
                },
                available: true,
            }
        }

        fn start_turn(
            &self,
            engine: &Arc<SessionEngine>,
            request: PlaneTurnRequest,
        ) -> Result<(), ProtocolErrorDto> {
            self.started.store(true, Ordering::SeqCst);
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
                engine_clone.planes().clear_active_request(&request_id);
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
        assert_eq!(planes.len(), 2);
        assert_eq!(planes[0].id, PlaneId::native_skarn());
        assert_eq!(planes[1].id, PlaneId::new("mock_plane").unwrap());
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
                    mode: AgentModeDto::AskBeforeChanges,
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
        assert_eq!(native_list.len(), 1);
        assert_eq!(native_list[0].id, PlaneId::native_skarn());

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
}
