use super::*;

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
                    self.apply_protocol_event(
                        envelope,
                        &mut needs_snapshot,
                        &mut needs_bootstrap,
                        &mut turn_activity_seen,
                        cx,
                    );
                }
                RuntimeEvent::SubagentStarted { .. }
                | RuntimeEvent::SubagentProgress { .. }
                | RuntimeEvent::SubagentFinished { .. }
                | RuntimeEvent::SwarmPlanUpdated { .. } => {
                    self.apply_subagent_event(event, cx);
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

    #[cfg(test)]
    pub fn ingest_runtime_events_for_test(
        &mut self,
        events: Vec<RuntimeEvent>,
        cx: &mut Context<Self>,
    ) {
        self.apply_runtime_events(events, cx);
    }
}
