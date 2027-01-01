use super::*;

impl RuntimeBridge {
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

    pub(super) fn send_prompt_to_session_checked(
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
}
