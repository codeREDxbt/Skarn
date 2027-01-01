use super::*;

impl RuntimeBridge {
    pub fn pending_question_count(&self, session_id: &SessionId) -> usize {
        self.snapshot
            .sessions
            .iter()
            .find(|s| &s.session_id == session_id)
            .map(|s| s.approvals.iter().filter(|a| a.prompt.is_some()).count())
            .unwrap_or(0)
    }

    pub fn answered_questions_for_session(
        &self,
        session_id: &SessionId,
    ) -> &[AnsweredQuestionReceipt] {
        self.answered_questions
            .get(session_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn resolve_approval(
        &mut self,
        approval: &ApprovalNeededDto,
        decision: DecisionDto,
        cx: &mut Context<Self>,
    ) {
        if approval.prompt.is_some() {
            self.last_error = Some(
                "This prompt is an interactive question and must be answered, not approved/denied."
                    .to_string(),
            );
            cx.notify();
            return;
        }
        // Optimistically remove immediately so the card disappears on the same
        // frame and cannot be resurrected by a racing snapshot or hydration.
        self.mark_approval_resolved(&approval.approval_id);
        let env = self.envelope(
            FrontendCommand::AgentDecision {
                request_id: approval.request_id.clone(),
                approval_id: approval.approval_id.clone(),
                decision,
                resolution: None,
            },
            Some(approval.session_id.clone()),
        );
        let res = self.runtime.dispatch_result(env);
        if let Err(err) = res {
            let already_gone = matches!(
                err.code.as_str(),
                "approval_expired"
                    | "approval_mismatch"
                    | "approval_not_pending"
                    | "no_pending_approval"
                    | "park_expired"
                    | "stale_session"
            );
            if already_gone {
                // Keep the stale card pruned cleanly rather than leaving a dead button.
                self.last_error = None;
            } else {
                self.last_error = Some(err.message);
            }
        } else {
            self.last_error = None;
        }
        self.resync_from_runtime();
        cx.notify();
    }

    /// Submit an answer on the dedicated interactive question channel
    /// (`SubmitUserQuestionAnswer`), completely separate from binary approvals.
    pub fn submit_user_question_answer(
        &mut self,
        question: &ApprovalNeededDto,
        option_id: Option<String>,
        text: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.submit_user_question_inner(question, option_id, text, false, cx);
    }

    /// Skip/dismiss a pending interactive question without Approve/Deny language,
    /// recording a quiet skipped Q&A receipt in the session history.
    pub fn skip_user_question(&mut self, question: &ApprovalNeededDto, cx: &mut Context<Self>) {
        self.submit_user_question_inner(
            question,
            None,
            Some("Skipped by user".to_string()),
            true,
            cx,
        );
    }

    fn submit_user_question_inner(
        &mut self,
        question: &ApprovalNeededDto,
        option_id: Option<String>,
        text: Option<String>,
        skipped: bool,
        cx: &mut Context<Self>,
    ) {
        let display_answer = match (&text, &option_id) {
            (Some(t), _) if !t.trim().is_empty() => t.trim().to_string(),
            (_, Some(id)) if !id.trim().is_empty() => id.trim().to_string(),
            _ => {
                if skipped {
                    "Skipped".to_string()
                } else {
                    String::new()
                }
            }
        };
        let (header, prompt_text) = match &question.prompt {
            Some(skarn_protocol::DecisionPromptDto::Question {
                header,
                question: q,
                ..
            }) => (header.clone(), q.clone()),
            None => (None, question.path_or_command.clone()),
        };
        self.mark_approval_resolved(&question.approval_id);
        let res =
            self.runtime
                .submit_user_question_answer(skarn_runtime::SubmitUserQuestionAnswer {
                    request_id: question.request_id.clone(),
                    question_id: question.approval_id.clone(),
                    session_id: Some(question.session_id.clone()),
                    option_id,
                    text,
                });
        if let Err(err) = res {
            self.last_error = Some(err.message);
        } else {
            self.last_error = None;
            let qid = question.approval_id.as_str().to_string();
            let entry = self
                .answered_questions
                .entry(question.session_id.clone())
                .or_default();
            if !entry.iter().any(|r| r.question_id == qid) {
                entry.push(AnsweredQuestionReceipt {
                    question_id: qid,
                    header,
                    question: prompt_text,
                    answer: display_answer,
                    skipped,
                });
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }
}
