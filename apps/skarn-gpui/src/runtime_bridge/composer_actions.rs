use super::*;

impl RuntimeBridge {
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

    pub(super) fn clear_reply_state(&mut self) {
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
}
