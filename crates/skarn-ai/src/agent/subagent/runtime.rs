//! Core `SubagentRuntime` lifecycle: registration, background spawning, completion, and cancellation.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex};

use tokio::sync::{broadcast, mpsc, watch};

use crate::agent::{ApprovalId, TurnDecision};

use super::types::{
    ChildOutcome, ChildState, CompletionDisposition, SpawnError, SpawnRequest, SubagentCompletion,
    SubagentEvent, SubagentHandle,
};
use super::ChildId;

pub(super) struct ChildRecord {
    pub(super) request: SpawnRequest,
    pub(super) state: ChildState,
    pub(super) result: Option<SubagentCompletion>,
    pub(super) generation: u64,
    task: Option<tokio::task::AbortHandle>,
    pub(super) started_at_ms: u64,
    pub(super) max_steps: u32,
    pub(super) steps_used: u32,
}

#[derive(Default)]
pub(super) struct RuntimeState {
    pub(super) children: BTreeMap<ChildId, ChildRecord>,
    pub(super) cancelled_parents: BTreeSet<String>,
    pub(super) generations: BTreeMap<String, u64>,
}

pub(super) struct RuntimeInner {
    pub(super) state: Mutex<RuntimeState>,
    pub(super) events: broadcast::Sender<SubagentEvent>,
    /// Every accepted completion or cancellation bumps this watch. `wait`
    /// subscribes before reading the state, so no wakeup can be lost.
    pub(super) changed: watch::Sender<u64>,
    /// §19.3: the desktop relay's event sink. Broadcast alone can drop an
    /// event emitted before its receiver subscribes, so the session installs
    /// one sink at construction time.
    pub(super) sink: Mutex<Option<mpsc::Sender<SubagentEvent>>>,
    /// Reserved terminal delivery: one slot per child, independent of the
    /// bounded activity sink. A full sink can never lose the event that
    /// retires a child from the UI.
    terminals: Mutex<BTreeMap<ChildId, SubagentEvent>>,
    /// Pending child cards: the single-use decision route. `decide` removes
    /// the entry before forwarding, so a duplicate is inert.
    pub(super) decisions: Mutex<BTreeMap<ApprovalId, mpsc::UnboundedSender<TurnDecision>>>,
    /// Every card id registered by a child, so the driver can forget its
    /// stale entries when the turn ends.
    pub(super) child_cards: Mutex<BTreeMap<ChildId, BTreeSet<ApprovalId>>>,
    /// FIFO steering channel per running child. A child drains it between
    /// turns; a finished child has no channel and refuses steering.
    pub(super) steering: Mutex<BTreeMap<ChildId, mpsc::UnboundedSender<String>>>,
}

/// The session-owned background subagent runtime. Cloning is cheap and
/// shares the same state (the desktop engine and its tool contexts use the
/// same instance).
#[derive(Clone)]
pub struct SubagentRuntime {
    pub(super) inner: Arc<RuntimeInner>,
}

impl Default for SubagentRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for SubagentRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.inner.state.lock().expect("subagent state lock");
        f.debug_struct("SubagentRuntime")
            .field("children", &state.children.len())
            .field("cancelled_parents", &state.cancelled_parents)
            .finish()
    }
}

fn completion_from_outcome(record: &ChildRecord, outcome: ChildOutcome) -> SubagentCompletion {
    let terminal_status = outcome.resolved_status();
    let steps_used = if outcome.steps_used > 0 {
        outcome.steps_used
    } else {
        record.steps_used
    };
    let max_steps = if outcome.max_steps > 0 {
        outcome.max_steps
    } else {
        record.max_steps
    };
    SubagentCompletion {
        child_id: record.request.child_id.clone(),
        parent_session: record.request.parent_session.clone(),
        policy: record.request.policy,
        ok: outcome.ok,
        error: if outcome.ok {
            None
        } else {
            Some(
                outcome
                    .error
                    .unwrap_or_else(|| "subagent failed without a message".to_owned()),
            )
        },
        final_message: outcome.final_message,
        artifacts: outcome.artifacts,
        terminal_status: Some(terminal_status),
        steps_used,
        max_steps,
        elapsed_ms: outcome.elapsed_ms,
    }
}

impl SubagentRuntime {
    /// Start a new turn without reviving children cancelled by an earlier turn.
    pub fn begin_turn(&self, parent_session: &str) {
        let mut state = self.inner.state.lock().expect("subagent state lock");
        *state
            .generations
            .entry(parent_session.to_owned())
            .or_default() += 1;
        state.cancelled_parents.remove(parent_session);
        self.bump(&state);
    }

    pub fn new() -> Self {
        let (events, _) = broadcast::channel(256);
        let (changed, _) = watch::channel(0);
        Self {
            inner: Arc::new(RuntimeInner {
                state: Mutex::new(RuntimeState::default()),
                events,
                changed,
                sink: Mutex::new(None),
                terminals: Mutex::new(BTreeMap::new()),
                decisions: Mutex::new(BTreeMap::new()),
                child_cards: Mutex::new(BTreeMap::new()),
                steering: Mutex::new(BTreeMap::new()),
            }),
        }
    }

    /// Install the session relay's event sink. Activity and card events share
    /// the bounded sink (an overflow cancels the child); terminal events use
    /// the reserved slot in [`Self::take_sink_terminal`] and are never dropped.
    pub fn set_event_sink(&self, sink: mpsc::Sender<SubagentEvent>) {
        *self.inner.sink.lock().expect("subagent sink lock") = Some(sink);
    }

    pub(super) fn emit(&self, event: SubagentEvent) {
        if matches!(
            &event,
            SubagentEvent::Completed(_) | SubagentEvent::Cancelled { .. }
        ) {
            // Reserved capacity: a terminal does not compete with activity for
            // the bounded sink, so overflow cannot strand a child in the UI.
            self.defer_sink_terminal(event.clone());
            let _ = self.inner.events.send(event);
            return;
        }
        let failed = self
            .inner
            .sink
            .lock()
            .expect("subagent sink lock")
            .as_ref()
            .is_some_and(|sink| sink.try_send(event.clone()).is_err());
        let child = match &event {
            SubagentEvent::Activity(activity) => Some(activity.child_id.clone()),
            SubagentEvent::ApprovalNeeded(card) => Some(card.child_id.clone()),
            _ => None,
        };
        let _ = self.inner.events.send(event);
        if failed {
            if let Some(child) = child {
                self.cancel_child(&child);
            }
        }
    }

    /// Keep a terminal event in its reserved per-child slot until the relay
    /// takes it. At most one terminal is retained per child, so the queue is
    /// bounded by the number of children.
    pub fn defer_sink_terminal(&self, event: SubagentEvent) {
        let child = match &event {
            SubagentEvent::Completed(completion) => &completion.child_id,
            SubagentEvent::Cancelled { child_id, .. } => child_id,
            _ => return,
        };
        self.inner
            .terminals
            .lock()
            .expect("subagent terminal lock")
            .entry(child.clone())
            .or_insert(event);
        // Wake a relay parked on the change watch even when the bounded sink
        // is full and no further activity arrives.
        self.inner.changed.send_modify(|sequence| *sequence += 1);
    }

    /// Take one reserved terminal for the session relay.
    pub fn take_sink_terminal(&self) -> Option<SubagentEvent> {
        self.inner
            .terminals
            .lock()
            .expect("subagent terminal lock")
            .pop_first()
            .map(|(_, event)| event)
    }

    /// Observe changes that can make a deferred terminal available.
    pub fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.inner.changed.subscribe()
    }

    /// Register a child without running it. Hosts that own their own task
    /// (Phase 8's engine) call this, run the ask, then [`Self::complete`].
    pub fn register(&self, request: SpawnRequest) -> Result<SubagentHandle, SpawnError> {
        if request.child_id.trim().is_empty() {
            return Err(SpawnError::EmptyId);
        }
        if request.mission.trim().is_empty() {
            return Err(SpawnError::EmptyMission);
        }
        let mut state = self.inner.state.lock().expect("subagent state lock");
        if state.cancelled_parents.contains(&request.parent_session) {
            return Err(SpawnError::Cancelled);
        }
        if state.children.contains_key(&request.child_id) {
            return Err(SpawnError::Duplicate(request.child_id));
        }
        let handle = SubagentHandle {
            child_id: request.child_id.clone(),
            parent_session: request.parent_session.clone(),
            policy: request.policy,
        };
        let generation = *state.generations.get(&request.parent_session).unwrap_or(&0);
        state.children.insert(
            request.child_id.clone(),
            ChildRecord {
                request,
                state: ChildState::Running,
                result: None,
                generation,
                task: None,
                started_at_ms: 0,
                max_steps: 0,
                steps_used: 0,
            },
        );
        self.bump(&state);
        Ok(handle)
    }

    /// Alias for [`Self::register`] (the spawn tool's natural spelling).
    pub fn spawn(&self, request: SpawnRequest) -> Result<SubagentHandle, SpawnError> {
        self.register(request)
    }

    /// Register and run a child on the tokio runtime. The task is *not*
    /// joined into the parent turn; dropping the parent's future leaves the
    /// child running. Use a runtime that lives as long as the session.
    /// Returns [`SpawnError::NoRuntime`] outside a tokio runtime instead of
    /// panicking.
    pub fn spawn_background<F>(
        &self,
        request: SpawnRequest,
        work: F,
    ) -> Result<SubagentHandle, SpawnError>
    where
        F: Future<Output = ChildOutcome> + Send + 'static,
    {
        let handle = self.register(request)?;
        let Ok(tokio_handle) = tokio::runtime::Handle::try_current() else {
            self.cancel_child(&handle.child_id);
            return Err(SpawnError::NoRuntime);
        };
        let runtime = self.clone();
        let child_id = handle.child_id.clone();
        let (start, ready) = tokio::sync::oneshot::channel();
        let task = tokio_handle.spawn(async move {
            if ready.await.is_err() {
                return;
            }
            let outcome = work.await;
            runtime.complete(&child_id, outcome);
        });
        let mut state = self.inner.state.lock().expect("subagent state lock");
        if let Some(record) = state.children.get_mut(&handle.child_id) {
            if record.state == ChildState::Cancelled {
                task.abort();
            } else if !record.state.terminal() {
                record.task = Some(task.abort_handle());
                let _ = start.send(());
            }
        }
        Ok(handle)
    }

    /// Accept one terminal outcome. Returns `true` only for a result that
    /// was stored and emitted exactly once.
    pub fn complete(&self, child_id: &str, outcome: ChildOutcome) -> bool {
        self.complete_detailed(child_id, outcome).emitted()
    }

    /// The auditable form of [`Self::complete`].
    pub fn complete_detailed(
        &self,
        child_id: &str,
        outcome: ChildOutcome,
    ) -> CompletionDisposition {
        let mut state = self.inner.state.lock().expect("subagent state lock");
        let Some(parent_session) = state
            .children
            .get(child_id)
            .map(|record| record.request.parent_session.clone())
        else {
            return CompletionDisposition::Unknown;
        };
        let parent_cancelled = state.cancelled_parents.contains(&parent_session)
            && state.children[child_id].generation
                == *state.generations.get(&parent_session).unwrap_or(&0);
        let record = state
            .children
            .get_mut(child_id)
            .expect("checked by the lookup above");
        if record.state == ChildState::Cancelled {
            return CompletionDisposition::Discarded;
        }
        if record.state.terminal() {
            return CompletionDisposition::Duplicate;
        }
        if parent_cancelled {
            // A late result from a cancelled child/parent is discarded, not
            // resurrected. Marking the child cancelled is idempotent.
            record.state = ChildState::Cancelled;
            record.result = None;
            self.bump(&state);
            return CompletionDisposition::Discarded;
        }
        let completion = completion_from_outcome(record, outcome);
        record.state = if completion.ok {
            ChildState::Completed
        } else {
            ChildState::Failed
        };
        record.result = Some(completion.clone());
        record.task = None;
        self.bump(&state);
        drop(state);
        self.forget_child_cards(child_id);
        self.forget_steering(child_id);
        self.emit(SubagentEvent::Completed(completion));
        CompletionDisposition::Emitted
    }

    /// Convenience failure path; still one event with `ok: false`.
    pub fn fail(&self, child_id: &str, error: impl Into<String>) -> bool {
        self.complete(child_id, ChildOutcome::failed(error))
    }

    /// Cancel one child. Siblings keep running. A result that arrives later
    /// is discarded. Returns whether this call changed the state.
    pub fn cancel_child(&self, child_id: &str) -> bool {
        let mut state = self.inner.state.lock().expect("subagent state lock");
        let Some(record) = state.children.get_mut(child_id) else {
            return false;
        };
        if record.state.terminal() {
            return false;
        }
        let parent_session = record.request.parent_session.clone();
        record.state = ChildState::Cancelled;
        record.result = None;
        if let Some(task) = record.task.take() {
            task.abort();
        }
        self.bump(&state);
        drop(state);
        self.forget_child_cards(child_id);
        self.forget_steering(child_id);
        self.emit(SubagentEvent::Cancelled {
            child_id: child_id.to_owned(),
            parent_session,
        });
        true
    }

    /// Stop every child of one parent. Returns how many were still running.
    pub fn cancel_parent(&self, parent_session: &str) -> usize {
        let mut state = self.inner.state.lock().expect("subagent state lock");
        state.cancelled_parents.insert(parent_session.to_owned());
        let generation = *state.generations.get(parent_session).unwrap_or(&0);
        let mut cancelled = 0;
        let mut cancelled_ids = Vec::new();
        for record in state.children.values_mut() {
            if record.request.parent_session == parent_session
                && record.generation == generation
                && !record.state.terminal()
            {
                record.state = ChildState::Cancelled;
                record.result = None;
                cancelled_ids.push(record.request.child_id.clone());
                if let Some(task) = record.task.take() {
                    task.abort();
                }
                cancelled += 1;
            }
        }
        self.bump(&state);
        drop(state);
        for child_id in cancelled_ids {
            self.forget_child_cards(&child_id);
            self.forget_steering(&child_id);
            self.emit(SubagentEvent::Cancelled {
                child_id,
                parent_session: parent_session.to_owned(),
            });
        }
        cancelled
    }

    /// True when the parent session was cancelled. Late results are dropped.
    pub fn is_parent_cancelled(&self, parent_session: &str) -> bool {
        self.inner
            .state
            .lock()
            .expect("subagent state lock")
            .cancelled_parents
            .contains(parent_session)
    }

    /// The child's current state, or `None` for an unknown id.
    pub fn child_state(&self, child_id: &str) -> Option<ChildState> {
        self.inner
            .state
            .lock()
            .expect("subagent state lock")
            .children
            .get(child_id)
            .map(|record| record.state)
    }

    /// The stored terminal result for `child_id` (never a cancelled child).
    pub fn result(&self, child_id: &str) -> Option<SubagentCompletion> {
        self.inner
            .state
            .lock()
            .expect("subagent state lock")
            .children
            .get(child_id)
            .and_then(|record| record.result.clone())
    }

    /// Wait for one child's terminal state, including cancellation, without retaining a broadcast task.
    pub async fn wait_for_child(&self, child_id: &str) -> Option<SubagentCompletion> {
        let mut changed = self.inner.changed.subscribe();
        loop {
            {
                let state = self.inner.state.lock().expect("subagent state lock");
                let record = state.children.get(child_id)?;
                if record.state.terminal() {
                    return record.result.clone();
                }
            }
            if changed.changed().await.is_err() {
                return None;
            }
        }
    }

    /// Every completed/failed result for a parent, in registration order.
    pub fn results_for_parent(&self, parent_session: &str) -> Vec<SubagentCompletion> {
        let state = self.inner.state.lock().expect("subagent state lock");
        let generation = *state.generations.get(parent_session).unwrap_or(&0);
        state
            .children
            .values()
            .filter(|record| {
                record.request.parent_session == parent_session && record.generation == generation
            })
            .filter_map(|record| record.result.clone())
            .collect()
    }

    /// All ids belonging to `parent_session`, in registration order.
    pub fn child_ids(&self, parent_session: &str) -> Vec<ChildId> {
        self.inner
            .state
            .lock()
            .expect("subagent state lock")
            .children
            .values()
            .filter(|record| record.request.parent_session == parent_session)
            .map(|record| record.request.child_id.clone())
            .collect()
    }

    fn bump(&self, _state: &RuntimeState) {
        self.inner.changed.send_modify(|sequence| *sequence += 1);
    }
}
