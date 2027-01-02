//! Steering, approval routing, telemetry/activity streaming, `wait`, and the `wait` tool spec.

use std::collections::BTreeSet;
use std::time::Duration;

use tokio::sync::{broadcast, mpsc};

use crate::agent::{ApprovalId, TurnDecision};
use crate::chat_types::ToolResult;

use super::runtime::{ChildRecord, SubagentRuntime};
use super::types::{
    CancelToken, ChildState, SubagentActivity, SubagentCard, SubagentControlError, SubagentEvent,
    SubagentProgress, WaitError, WaitOutcome,
};
use super::{ChildId, DEFAULT_WAIT_TIMEOUT, MAX_WAIT_TIMEOUT, WAIT_TOOL_NAME};

impl SubagentRuntime {
    /// Register a child's steer queue. The driver owns the receiver and
    /// clears the entry when the run ends.
    pub fn register_steering(&self, child_id: &str, tx: mpsc::UnboundedSender<String>) {
        self.inner
            .steering
            .lock()
            .expect("subagent steering lock")
            .insert(child_id.to_owned(), tx);
    }

    /// Queue one steering message for a running child (FIFO).
    pub fn send_message(
        &self,
        child_id: &str,
        text: impl Into<String>,
    ) -> Result<(), SubagentControlError> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(SubagentControlError::NotRunning(child_id.to_owned()));
        }
        if self.child_state(child_id).is_none() {
            return Err(SubagentControlError::Unknown(child_id.to_owned()));
        }
        let steering = self.inner.steering.lock().expect("subagent steering lock");
        let Some(sender) = steering.get(child_id) else {
            return Err(SubagentControlError::NotRunning(child_id.to_owned()));
        };
        sender
            .send(text)
            .map_err(|_| SubagentControlError::NotRunning(child_id.to_owned()))
    }

    /// Register one parked child card. Called by the driver before the event
    /// is emitted, so the card cannot be answered before it exists.
    pub fn register_decision(
        &self,
        child_id: &str,
        approval_id: ApprovalId,
        tx: mpsc::UnboundedSender<TurnDecision>,
    ) {
        self.inner
            .decisions
            .lock()
            .expect("subagent decision lock")
            .insert(approval_id, tx);
        self.inner
            .child_cards
            .lock()
            .expect("subagent card lock")
            .entry(child_id.to_owned())
            .or_default()
            .insert(approval_id);
    }

    /// Answer one parked child card exactly once. The entry is consumed
    /// before forwarding, so a stale or duplicate id can never apply.
    pub fn decide(
        &self,
        approval_id: ApprovalId,
        decision: TurnDecision,
    ) -> Result<(), SubagentControlError> {
        let sender = self
            .inner
            .decisions
            .lock()
            .expect("subagent decision lock")
            .remove(&approval_id)
            .ok_or(SubagentControlError::StaleApproval)?;
        sender
            .send(decision)
            .map_err(|_| SubagentControlError::Closed)
    }

    /// Drop a child's stale card entries once its turn is no longer live.
    pub fn forget_child_cards(&self, child_id: &str) {
        let cards = self
            .inner
            .child_cards
            .lock()
            .expect("subagent card lock")
            .remove(child_id)
            .unwrap_or_default();
        let mut decisions = self.inner.decisions.lock().expect("subagent decision lock");
        for approval_id in cards {
            decisions.remove(&approval_id);
        }
    }

    /// Drop a child's steer queue when its run ends.
    pub fn forget_steering(&self, child_id: &str) {
        self.inner
            .steering
            .lock()
            .expect("subagent steering lock")
            .remove(child_id);
    }

    /// Atomically drain one queued steering message or remove the child's steer
    /// channel under the same lock so `send_message` never accepts a message
    /// that is silently dropped as the child exits.
    pub(crate) fn try_recv_or_forget_steering(
        &self,
        child_id: &str,
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
    ) -> Option<String> {
        let mut steering = self.inner.steering.lock().expect("subagent steering lock");
        if let Ok(text) = rx.try_recv() {
            return Some(text);
        }
        steering.remove(child_id);
        None
    }

    /// Emit the one `ApprovalNeeded` event for a child card.
    pub fn emit_child_card(&self, card: SubagentCard) {
        self.emit(SubagentEvent::ApprovalNeeded(card));
    }

    /// Record the step budget and start timestamp for a child run.
    pub fn record_start_telemetry(&self, child_id: &str, max_steps: u32, started_at_ms: u64) {
        let mut state = self.inner.state.lock().expect("subagent state lock");
        if let Some(record) = state.children.get_mut(child_id) {
            record.max_steps = max_steps;
            record.started_at_ms = started_at_ms;
        }
    }

    /// Return `(steps_used, max_steps, started_at_ms)` for a tracked child.
    pub fn child_telemetry(&self, child_id: &str) -> Option<(u32, u32, u64)> {
        self.inner
            .state
            .lock()
            .expect("subagent state lock")
            .children
            .get(child_id)
            .map(|record| (record.steps_used, record.max_steps, record.started_at_ms))
    }

    /// Emit one live child progress telemetry update. Progress events are
    /// best-effort: a full bounded sink must NOT cancel a healthy child just
    /// because telemetry lagged behind.
    pub fn emit_progress(&self, progress: SubagentProgress) {
        {
            let mut state = self.inner.state.lock().expect("subagent state lock");
            if let Some(record) = state.children.get_mut(&progress.child_id) {
                record.steps_used = record.steps_used.max(progress.step);
                if progress.max_steps > 0 {
                    record.max_steps = progress.max_steps;
                }
            }
        }
        let event = SubagentEvent::Progress(progress);
        if let Some(sink) = self.inner.sink.lock().expect("subagent sink lock").as_ref() {
            let _ = sink.try_send(event.clone());
        }
        let _ = self.inner.events.send(event);
    }

    /// Emit one live child transcript step.
    pub fn emit_activity(&self, activity: SubagentActivity) {
        self.emit(SubagentEvent::Activity(activity));
    }

    /// Subscribe to the one-event-per-child stream. Late subscribers do not
    /// receive history; the host also persists the completion itself.
    pub fn subscribe(&self) -> broadcast::Receiver<SubagentEvent> {
        self.inner.events.subscribe()
    }

    /// Block until `child_ids` (or every child of the parent when `None`)
    /// has a terminal result, the bound expires, or the parent is cancelled.
    ///
    /// This uses a watch channel, never a spin loop. The timeout is capped by
    /// [`MAX_WAIT_TIMEOUT`]; `Duration::ZERO` still performs one state check.
    pub async fn wait(
        &self,
        parent_session: &str,
        child_ids: Option<Vec<ChildId>>,
        timeout: Duration,
    ) -> Result<WaitOutcome, WaitError> {
        self.wait_with_cancel(parent_session, child_ids, timeout, None)
            .await
    }

    /// [`Self::wait`] plus a turn's cooperative cancellation token.
    pub async fn wait_with_cancel(
        &self,
        parent_session: &str,
        child_ids: Option<Vec<ChildId>>,
        timeout: Duration,
        cancel: Option<&CancelToken>,
    ) -> Result<WaitOutcome, WaitError> {
        let generation = *self
            .inner
            .state
            .lock()
            .expect("subagent state lock")
            .generations
            .get(parent_session)
            .unwrap_or(&0);
        let requested = child_ids.map(|ids| {
            let mut seen = BTreeSet::new();
            ids.into_iter()
                .filter(|id| seen.insert(id.clone()))
                .collect::<Vec<_>>()
        });

        // Validate explicitly requested ids before parking. An unknown id is
        // a caller bug, not something a timeout should hide.
        let ids = match &requested {
            Some(ids) => {
                let state = self.inner.state.lock().expect("subagent state lock");
                let unknown: Vec<String> = ids
                    .iter()
                    .filter(|id| {
                        state.children.get(*id).is_none_or(|record| {
                            record.request.parent_session != parent_session
                                || record.generation != generation
                        })
                    })
                    .cloned()
                    .collect();
                if !unknown.is_empty() {
                    return Err(WaitError::UnknownIds(unknown.join(", ")));
                }
                ids.clone()
            }
            None => self
                .inner
                .state
                .lock()
                .expect("subagent state lock")
                .children
                .values()
                .filter(|record| {
                    record.request.parent_session == parent_session
                        && record.generation == generation
                })
                .map(|record| record.request.child_id.clone())
                .collect(),
        };

        let bounded = timeout.min(MAX_WAIT_TIMEOUT);
        let started = tokio::time::Instant::now();
        let mut changed = self.inner.changed.subscribe();

        loop {
            {
                let state = self.inner.state.lock().expect("subagent state lock");
                if state.cancelled_parents.contains(parent_session)
                    || *state.generations.get(parent_session).unwrap_or(&0) != generation
                {
                    return Err(WaitError::Cancelled);
                }
                let explicit = requested.is_some();
                let records: Vec<&ChildRecord> =
                    ids.iter().filter_map(|id| state.children.get(id)).collect();
                let cancelled: Vec<&str> = records
                    .iter()
                    .filter(|record| record.state == ChildState::Cancelled)
                    .map(|record| record.request.child_id.as_str())
                    .collect();
                if explicit && !cancelled.is_empty() {
                    return Err(WaitError::Cancelled);
                }
                let pending: Vec<ChildId> = records
                    .iter()
                    .filter(|record| !record.state.terminal())
                    .map(|record| record.request.child_id.clone())
                    .collect();
                if pending.is_empty() {
                    let results = records
                        .iter()
                        .filter_map(|record| record.result.clone())
                        .collect::<Vec<_>>();
                    return Ok(WaitOutcome::Completed { results });
                }
                let elapsed = started.elapsed();
                if elapsed >= bounded {
                    return Ok(WaitOutcome::Timeout {
                        pending,
                        waited_ms: elapsed.as_millis().min(u128::from(u64::MAX)) as u64,
                    });
                }
            }

            let remaining = bounded.saturating_sub(started.elapsed());
            let deadline = tokio::time::sleep(remaining);
            tokio::pin!(deadline);

            match cancel {
                Some(cancel) => {
                    if cancel.is_cancelled() {
                        return Err(WaitError::Cancelled);
                    }
                    tokio::select! {
                        changed = changed.changed() => {
                            if changed.is_err() {
                                // The runtime dropped its sender; fall back to
                                // the bound rather than spinning.
                                tokio::time::sleep(remaining).await;
                            }
                        }
                        _ = cancel.cancelled() => return Err(WaitError::Cancelled),
                        _ = &mut deadline => {
                            // Re-check once at the bound (a result may have
                            // landed concurrently with the timer).
                        }
                    }
                }
                None => {
                    tokio::select! {
                        changed = changed.changed() => {
                            if changed.is_err() {
                                tokio::time::sleep(remaining).await;
                            }
                        }
                        _ = &mut deadline => {}
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The `wait` tool
// ---------------------------------------------------------------------------

/// The manifest entry for `wait`. Manifest v3 (Phase 9) adds this one tool.
pub fn wait_tool_spec() -> crate::chat_types::ToolSpec {
    crate::chat_types::ToolSpec::new(
        WAIT_TOOL_NAME,
        "Wait for background subagents to finish. Omit child_ids to wait for every \
         child of this session. Returns each completed child's final message and \
         artifacts, or a truthful timeout with the still-running ids. Unknown ids \
         are an error. The wait is bounded (default 30s, max 300s).",
        serde_json::json!({
            "type": "object",
            "properties": {
                "child_ids": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Subagent ids to wait for. Omit to wait for every child of this session."
                },
                "timeout_secs": {
                    "type": "number",
                    "description": "Bound in seconds (default 30, capped at 300). Fractions are allowed."
                },
                "timeout_ms": {
                    "type": "number",
                    "description": "Bound in milliseconds (alternative to timeout_secs)."
                },
                "timeout": {
                    "type": "number",
                    "description": "Bound in seconds (alias of timeout_secs)."
                }
            },
            "required": []
        }),
    )
}

/// Parse and execute the `wait` tool against a runtime. Used by the router;
/// kept public so hosts with their own tool loops get the same contract.
pub async fn wait_tool_result(
    runtime: &SubagentRuntime,
    parent_session: &str,
    call_id: &str,
    arguments: &str,
) -> ToolResult {
    let args: serde_json::Value = match serde_json::from_str(arguments) {
        Ok(serde_json::Value::Object(map)) => serde_json::Value::Object(map),
        Ok(_) => return ToolResult::error(call_id, "wait: arguments must be a JSON object"),
        Err(error) => {
            return ToolResult::error(call_id, format!("wait: invalid JSON arguments: {error}"))
        }
    };

    let child_ids = match args.get("child_ids") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Array(values)) => {
            let mut ids = Vec::with_capacity(values.len());
            for value in values {
                match value {
                    serde_json::Value::String(id) => ids.push(id.clone()),
                    _ => {
                        return ToolResult::error(
                            call_id,
                            "wait: child_ids must be an array of strings",
                        )
                    }
                }
            }
            Some(ids)
        }
        Some(_) => {
            return ToolResult::error(call_id, "wait: child_ids must be an array of strings")
        }
    };

    let timeout = match parse_timeout(&args) {
        Ok(timeout) => timeout,
        Err(message) => return ToolResult::error(call_id, message),
    };

    match runtime.wait(parent_session, child_ids, timeout).await {
        Ok(WaitOutcome::Completed { results }) => {
            let body = serde_json::json!({
                "status": "completed",
                "children": results,
            });
            ToolResult::success(call_id, body.to_string())
        }
        Ok(WaitOutcome::Timeout { pending, waited_ms }) => {
            // A timeout is truthful, not an error: the child is still alive.
            let body = serde_json::json!({
                "status": "timeout",
                "pending": pending,
                "waited_ms": waited_ms,
            });
            ToolResult::success(call_id, body.to_string())
        }
        Err(WaitError::UnknownIds(ids)) => {
            ToolResult::error(call_id, format!("wait: unknown subagent id(s): {ids}"))
        }
        Err(WaitError::Cancelled) => ToolResult::error(
            call_id,
            "wait: cancelled - the parent turn is no longer running",
        ),
    }
}

fn parse_timeout(args: &serde_json::Value) -> Result<Duration, String> {
    let number = |value: &serde_json::Value| -> Result<f64, String> {
        value
            .as_f64()
            .filter(|value| value.is_finite() && *value >= 0.0)
            .ok_or_else(|| "wait: timeout must be a non-negative number".to_owned())
    };
    let timeout = if let Some(value) = args.get("timeout_ms") {
        Duration::from_millis(number(value)? as u64)
    } else if let Some(value) = args.get("timeout_secs") {
        let secs = number(value)?.min(MAX_WAIT_TIMEOUT.as_secs_f64() + 1.0);
        Duration::from_secs_f64(secs)
    } else if let Some(value) = args.get("timeout") {
        let secs = number(value)?.min(MAX_WAIT_TIMEOUT.as_secs_f64() + 1.0);
        Duration::from_secs_f64(secs)
    } else {
        DEFAULT_WAIT_TIMEOUT
    };
    Ok(timeout.min(MAX_WAIT_TIMEOUT))
}
