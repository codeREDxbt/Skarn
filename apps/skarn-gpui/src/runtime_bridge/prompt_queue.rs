use super::*;

impl RuntimeBridge {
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

    pub(super) fn promote_unconsumed_steering_to_queue(&mut self, sid: &SessionId) {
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

    pub(super) fn handle_turn_done_queue(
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
}
