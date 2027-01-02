use skarn_protocol::{
    ApprovalId, CoreInstanceId, EventEnvelope, FrontendEvent, SessionId, PROTOCOL_VERSION,
};
use std::sync::{Mutex, MutexGuard};
use tokio::sync::broadcast;

use crate::events::RuntimeEvent;
use crate::sessions::SessionEngine;

use super::SkarnRuntime;

/// Ã‚Â§3.4 (docs/ui/PHASE_Z2_ARCHITECTURE.md): keep the most recent 1024
/// events; a replay request older than the oldest retained event simply
/// yields a gap at the gate and the frontend re-bootstraps Ã¢â‚¬â€  the failure
/// mode is already designed for.
pub(super) const EVENT_RETENTION_CAP: usize = 1024;

/// The monotonic event log behind `skarn://event` (§2.4/§3.4): one global
/// sequence, the 1024-event replay ring, and the emit path. Extracted in
/// Z3 so the session relays ([`crate::sessions`]) record through the same
/// seam the layout commands do Ã¢â‚¬â€  every event, layout or agent, rides one
/// monotonic sequence.
pub struct EventLog {
    core_instance_id: CoreInstanceId,
    sequence: Mutex<u64>,
    events: Mutex<Vec<EventEnvelope<FrontendEvent>>>,
    /// Serializes sequence assignment with emission. The sequence is assigned
    /// while this guard is held and the event is broadcast before it is
    /// released, so two producers can never deliver n+1 before n.
    broadcaster: Mutex<Option<broadcast::Sender<RuntimeEvent>>>,
    agents: Mutex<crate::events::AgentsProjection>,
    /// Test-only capture of emission order (the monotonic-delivery test).
    #[cfg(test)]
    emitted: Mutex<Vec<u64>>,
}

impl EventLog {
    pub fn new(core_instance_id: CoreInstanceId) -> Self {
        let (broadcaster, _) = broadcast::channel(4096);
        Self {
            core_instance_id,
            sequence: Mutex::new(0),
            events: Mutex::new(Vec::new()),
            broadcaster: Mutex::new(Some(broadcaster)),
            agents: Mutex::new(crate::events::AgentsProjection::default()),
            #[cfg(test)]
            emitted: Mutex::new(Vec::new()),
        }
    }

    fn broadcaster(&self) -> MutexGuard<'_, Option<broadcast::Sender<RuntimeEvent>>> {
        self.broadcaster.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn close(&self) {
        let mut sender = self.broadcaster();
        drop(sender.take());
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        match self.broadcaster().as_ref() {
            Some(sender) => sender.subscribe(),
            None => broadcast::channel(1).1,
        }
    }

    pub fn emit_runtime_event(&self, event: RuntimeEvent) {
        if let Some(sender) = self.broadcaster().as_ref() {
            let _ = sender.send(event);
        }
    }

    pub fn core_instance_id(&self) -> CoreInstanceId {
        self.core_instance_id.clone()
    }

    pub fn agents_snapshot(
        &self,
        engine: &SessionEngine,
        workspace_id: String,
    ) -> skarn_protocol::AgentsSnapshotDto {
        let _order = self.broadcaster();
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
        let _order = self.broadcaster();
        let mut guard = self.agents.lock().expect("agents projection lock");
        guard.consume_approval(approval_id);
        guard.consume_question(approval_id);
    }

    pub fn consume_user_question(&self, question_id: &ApprovalId) {
        let _order = self.broadcaster();
        self.agents
            .lock()
            .expect("agents projection lock")
            .consume_question(question_id);
    }

    pub fn remove_agent_session(&self, session_id: &SessionId) {
        let _order = self.broadcaster();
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

    /// Record and emit with the session on the envelope Ã¢â‚¬â€  the Z3 session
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
        let order = self.broadcaster();
        let Some(sender) = order.as_ref() else {
            return;
        };
        let event = self.prepare(payload, request_id, session_id);
        #[cfg(test)]
        self.emitted
            .lock()
            .expect("emitted lock")
            .push(event.sequence);
        let _ = sender.send(RuntimeEvent::from_envelope(event));
    }

    /// Record without emitting Ã¢â‚¬â€  the Ã‚Â§4.4 boot toast is recorded during
    /// `DesktopState` construction, before any `AppHandle` exists; the
    /// replay flow (Ã‚Â§3.4) delivers it.
    pub(crate) fn push(
        &self,
        payload: FrontendEvent,
        request_id: Option<skarn_protocol::RequestId>,
        session_id: Option<SessionId>,
    ) -> Option<EventEnvelope<FrontendEvent>> {
        // A no-emit record still takes the order guard, so it cannot take a
        // sequence that an in-flight emission is about to deliver.
        let order = self.broadcaster();
        order.as_ref()?;
        Some(self.prepare(payload, request_id, session_id))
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

impl SkarnRuntime {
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

    /// Record without emitting Ã¢â‚¬â€  the Z2 state tests' seam (the Ã‚Â§4.4 boot
    /// toast path; the log's own `push` carries the session id).
    #[cfg(test)]
    pub(super) fn push_event(
        &self,
        payload: FrontendEvent,
        request_id: Option<skarn_protocol::RequestId>,
    ) {
        self.log.push(payload, request_id, None);
    }

    /// `get_events_after` replay backing store.
    pub fn events_after(&self, sequence: u64) -> Vec<EventEnvelope<FrontendEvent>> {
        self.log.events_after(sequence)
    }
}

#[test]
fn runtime_drop_closes_broadcast_before_worker_releases_log() {
    use broadcast::error::TryRecvError;
    use skarn_protocol::{ToastDto, ToastSeverity};
    use std::future::Future;
    use std::sync::{mpsc, Arc};
    use std::task::{Context, Wake, Waker};
    use std::thread;

    struct WakeThread(mpsc::Sender<thread::ThreadId>);
    impl Wake for WakeThread {
        fn wake(self: Arc<Self>) {
            self.0.send(thread::current().id()).expect("wake observer");
        }
    }

    let runtime = SkarnRuntime::with_settings(Default::default());
    let log = Arc::clone(&runtime.log);
    let mut receiver = log.subscribe();
    let (wake, observed) = mpsc::channel();
    let waker = Waker::from(Arc::new(WakeThread(wake)));
    let (release, wait) = mpsc::channel();
    let worker = thread::spawn(move || {
        wait.recv().expect("runtime dropped");
        let sequence = log.snapshot_sequence();
        let toast = FrontendEvent::Toast(ToastDto {
            severity: ToastSeverity::Info,
            message: "late event".into(),
        });
        log.record(toast.clone(), None);
        assert!(log.push(toast, None, None).is_none());
        assert_eq!(log.snapshot_sequence(), sequence);
        assert!(matches!(
            log.subscribe().try_recv(),
            Err(TryRecvError::Closed)
        ));
    });

    {
        let mut pending = std::pin::pin!(receiver.recv());
        assert!(pending
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending());
        drop(runtime);
        assert_eq!(observed.try_recv(), Ok(thread::current().id()));
    }
    assert!(matches!(receiver.try_recv(), Err(TryRecvError::Closed)));
    release.send(()).expect("release worker");
    worker.join().expect("worker exits cleanly");
    assert!(observed.try_recv().is_err());
}
