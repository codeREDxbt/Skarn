use super::*;

impl RuntimeBridge {
    pub(super) fn record_turn_event_timing(
        &mut self,
        session_id: &SessionId,
        turn_id: &str,
        is_terminal: bool,
    ) {
        let now = now_unix_ms();
        let started_at_ms = self
            .active_turn_anchor
            .get(session_id)
            .map(|(_, s)| *s)
            .or_else(|| self.pending_turn_start_ms.remove(session_id))
            .unwrap_or(now);
        self.active_turn_anchor
            .entry(session_id.clone())
            .or_insert_with(|| (turn_id.to_string(), started_at_ms));
        let per_session = self.turn_timings.entry(session_id.clone()).or_default();
        let entry = per_session
            .entry(turn_id.to_string())
            .or_insert(TurnTiming {
                started_at_ms,
                finished_at_ms: None,
            });
        entry.started_at_ms = entry.started_at_ms.min(started_at_ms);
        if is_terminal {
            entry.finished_at_ms = Some(now);
        }
    }

    pub(super) fn apply_title_update(
        &mut self,
        session_id: &SessionId,
        title: &str,
        updated_at: Option<u64>,
    ) {
        if let Some(session) = self
            .snapshot
            .sessions
            .iter_mut()
            .find(|s| &s.session_id == session_id)
        {
            session.title = title.to_string();
            if let Some(ts) = updated_at {
                session.updated_at = Some(ts);
            }
        }
        if let Some(summary) = self
            .bootstrap
            .agent_sessions
            .iter_mut()
            .find(|s| &s.session_id == session_id)
        {
            summary.title = title.to_string();
            if let Some(ts) = updated_at {
                summary.updated_at = ts;
            }
        }
    }

    pub(super) fn ensure_turn_timer(&mut self, cx: &mut Context<Self>) {
        if self.turn_timer_running {
            return;
        }
        if !self.is_active_turn_running() && self.pending_turn_start_ms.is_empty() {
            return;
        }
        self.turn_timer_running = true;
        self._turn_timer_task =
            cx.spawn(
                async move |this: WeakEntity<Self>, cx: &mut AsyncApp| loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(1000))
                        .await;
                    let keep_going = this
                        .update(cx, |bridge, cx| {
                            let running = bridge.is_active_turn_running()
                                || !bridge.pending_turn_start_ms.is_empty();
                            if running {
                                crate::perf::record_bridge_notify(
                                    crate::perf::NotifyTrigger::TurnTimer,
                                );
                                cx.notify();
                            } else {
                                bridge.turn_timer_running = false;
                            }
                            running
                        })
                        .unwrap_or(false);
                    if !keep_going {
                        break;
                    }
                },
            );
    }

    pub fn active_turn_timings(&self) -> HashMap<String, TurnTiming> {
        self.active_session_id
            .as_ref()
            .and_then(|sid| self.turn_timings.get(sid))
            .cloned()
            .unwrap_or_default()
    }

    /// Consume an approval/question ID from both the local snapshot and the
    /// local `AgentsProjection`, recording it in `resolved_approval_ids` so no
    /// racing snapshot or streaming hydration can resurrect it.
    pub(super) fn mark_approval_resolved(&mut self, approval_id: &ApprovalId) {
        self.resolved_approval_ids.insert(approval_id.clone());
        self.projection.consume_approval(approval_id);
        self.projection.consume_question(approval_id);
        for session in &mut self.snapshot.sessions {
            session
                .approvals
                .retain(|existing| &existing.approval_id != approval_id);
        }
    }

    /// Strip any approval/question whose ID has already been resolved locally.
    #[cfg(test)]
    pub(crate) fn pending_approvals_for_test(
        &self,
        session_id: &SessionId,
    ) -> Vec<ApprovalNeededDto> {
        self.projection.pending_approvals(session_id).to_vec()
    }

    pub(super) fn prune_resolved_approvals(&mut self) {
        if self.resolved_approval_ids.is_empty() {
            return;
        }
        for id in &self.resolved_approval_ids {
            self.projection.consume_approval(id);
            self.projection.consume_question(id);
        }
        for session in &mut self.snapshot.sessions {
            session
                .approvals
                .retain(|existing| !self.resolved_approval_ids.contains(&existing.approval_id));
        }
    }

    pub(super) fn schedule_stream_flush(&mut self, cx: &mut Context<Self>) {
        if self.stream_flush_scheduled {
            return;
        }
        self.stream_flush_scheduled = true;
        self._stream_flush_task =
            cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(STREAM_COALESCE_MS))
                    .await;
                let _ = this.update(cx, |bridge, cx| {
                    bridge.stream_flush_scheduled = false;
                    bridge.flush_stream_deltas(cx);
                });
            });
    }

    pub fn flush_stream_deltas(&mut self, cx: &mut Context<Self>) {
        self.stream_flush_scheduled = false;
        let had_deltas = self.has_pending_stream_deltas || self.pending_delta_session.is_some();
        self.has_pending_stream_deltas = false;
        if !had_deltas {
            self.pending_delta_session = None;
            return;
        }
        self.projection.hydrate(&mut self.snapshot.sessions);
        self.prune_resolved_approvals();
        self.streaming_delta_seq = self.streaming_delta_seq.wrapping_add(1);
        self.last_delta_only_session_id = self.pending_delta_session.take();
        crate::perf::record_bridge_notify(crate::perf::NotifyTrigger::StreamFlush);
        cx.notify();
    }
}
