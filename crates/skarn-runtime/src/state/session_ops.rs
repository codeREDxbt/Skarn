use skarn_protocol::{
    CommandResultDto, FrontendCommand, FrontendEvent, ProtocolErrorDto, RequestId, SessionId,
};

use crate::events::RuntimeEvent;

use super::SkarnRuntime;

impl SkarnRuntime {
    /// Queue a mid-flight steering note to be injected cleanly before the next agent round.
    pub fn submit_user_question_answer(
        &self,
        answer: crate::events::SubmitUserQuestionAnswer,
    ) -> Result<(), ProtocolErrorDto> {
        let question_id = answer.question_id.clone();
        self.sessions.submit_user_question_answer(answer)?;
        self.log.consume_user_question(&question_id);
        Ok(())
    }

    pub fn queue_steering_note(
        &self,
        session_id: &skarn_protocol::SessionId,
        text: String,
    ) -> Option<crate::sessions::QueuedSteeringNote> {
        self.sessions.queue_steering_note(session_id, text)
    }

    /// Cancel a queued mid-flight steering note before it is injected.
    pub fn cancel_steering_note(
        &self,
        session_id: &skarn_protocol::SessionId,
        note_id: &str,
    ) -> bool {
        self.sessions.cancel_steering_note(session_id, note_id)
    }

    /// Snapshot pending mid-flight steering notes for `session_id`.
    pub fn queued_steering_notes(
        &self,
        session_id: &skarn_protocol::SessionId,
    ) -> Vec<crate::sessions::QueuedSteeringNote> {
        self.sessions.queued_steering_notes(session_id)
    }

    /// Return `true` only when `session_id` has an active turn on a steer-capable
    /// plane and is not parked on an approval or interactive question.
    pub fn can_steer_session(&self, session_id: &skarn_protocol::SessionId) -> bool {
        self.sessions.can_steer_session(session_id)
    }

    /// Drain steering notes left unconsumed when the previous turn ended, errored,
    /// or was cancelled so the UI can preserve them in the Follow-Up Queue.
    pub fn take_unconsumed_steering_notes(
        &self,
        session_id: &skarn_protocol::SessionId,
    ) -> Vec<crate::sessions::QueuedSteeringNote> {
        self.sessions.take_unconsumed_steering_notes(session_id)
    }

    /// Apply the process-wide active-model selection.
    ///
    /// The shared Agents preference, the persisted gateway setting, the live
    /// session engine, and the published bootstrap must never disagree. This
    /// method is the one write path that keeps those four facts in sync.
    /// `model_id: None` clears the fallback; an explicit per-request model
    /// still takes precedence in [`SessionEngine::resolve_model`].
    pub fn set_active_model_state(
        &self,
        model_id: Option<&str>,
    ) -> Result<Option<String>, ProtocolErrorDto> {
        let requested = match model_id {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(ProtocolErrorDto {
                        code: "invalid_model".into(),
                        message: "The active model id cannot be empty.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                if trimmed.len() > 512 {
                    return Err(ProtocolErrorDto {
                        code: "invalid_model".into(),
                        message: "The active model id is too long.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                Some(trimmed)
            }
            None => None,
        };

        // Resolve catalog aliases (including display names) to the provider's
        // real model id. An id that is not in the catalog is still allowed:
        // custom providers can expose a model only after a manual override.
        let canonical = match requested {
            Some(id) => Some(self.sessions.resolve_model(Some(id))?.id),
            None => None,
        };

        let _settings_io = self
            .settings_io_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut settings = self
            .layout_store
            .load_settings()
            .map_err(|error| ProtocolErrorDto {
                code: "model_selection_failed".into(),
                message: format!("Could not load settings while selecting the model: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        settings.skarn.active_model = canonical.clone();
        self.layout_store
            .save_settings(&settings)
            .map_err(|error| ProtocolErrorDto {
                code: "model_selection_failed".into(),
                message: format!("Could not save the selected model: {error}"),
                retryable: true,
                ..Default::default()
            })?;

        // Persistence succeeded: update the live fallback and active session
        // before publishing the authoritative bootstrap to either window.
        self.sessions.set_active_model_id(canonical.clone());
        if let Some(ref model_id) = canonical {
            self.sessions.set_active_session_model(model_id);
        }
        let snapshot = self.bootstrap();
        self.record_event(FrontendEvent::BootstrapState(Box::new(snapshot)), None);
        Ok(canonical)
    }

    /// Select a non-empty active model and return its canonical provider id.
    pub fn set_active_model(&self, model_id: &str) -> Result<String, ProtocolErrorDto> {
        self.set_active_model_state(Some(model_id))?
            .ok_or_else(|| ProtocolErrorDto {
                code: "invalid_model".into(),
                message: "The active model id cannot be empty.".into(),
                retryable: false,
                ..Default::default()
            })
    }

    /// Persist a session-scoped model ID without mutating the global Native Skarn
    /// BYOK `settings.skarn.active_model` setting (used for external coding planes).
    pub fn set_session_model_only(
        &self,
        session_id: &SessionId,
        model_id: Option<&str>,
    ) -> Result<(), ProtocolErrorDto> {
        self.sessions.set_session_model_only(session_id, model_id)?;
        let snapshot = self.bootstrap();
        self.record_event(FrontendEvent::BootstrapState(Box::new(snapshot)), None);
        Ok(())
    }

    pub fn persist_skarn_connection(
        &self,
        base_url: &str,
        active_model: Option<String>,
    ) -> Result<(), skarn_settings::SkarnError> {
        let mut settings = self.layout_store.load_settings().unwrap_or_default();
        settings.skarn.base_url = base_url.to_owned();
        settings.skarn.active_model = active_model;
        self.layout_store.save_settings(&settings)
    }

    pub fn sync_discovered_active_model(&self, active_model: Option<&str>) {
        if let Some(prefs_path) = &self.preferences_path {
            let _ =
                crate::agents_preferences::sync_selected_model_to_path(prefs_path, active_model);
        }
        if let Some(updated) = self.agent_preferences.sync_in_memory(active_model) {
            self.log
                .emit_runtime_event(RuntimeEvent::AgentPreferencesUpdated(updated));
        }
    }

    pub async fn run_boot_probe(&self) {
        if !self.sessions.key_source().is_test_override() {
            let _ = skarn_settings::keyring::brave_key_get();
        }
        let previous = self.sessions.active_model_id();
        if !self.sessions.connect_probe(self.event_log()).await {
            return;
        }
        let current = self.sessions.active_model_id();
        if current != previous {
            let base_url = self.sessions.base_url();
            let _ = self.persist_skarn_connection(&base_url, current.clone());
            self.sync_discovered_active_model(current.as_deref());
            let snapshot = self.bootstrap();
            self.record_event(FrontendEvent::BootstrapState(Box::new(snapshot)), None);
        }
    }

    pub(super) fn dispatch_session_command(
        &self,
        command: FrontendCommand,
        request_id: RequestId,
        envelope_session_id: Option<SessionId>,
    ) -> Result<CommandResultDto, ProtocolErrorDto> {
        match command {
            // The session commands carry their own request identity (the
            // `request_id` field on the variant Ã¢â‚¬â€ stable across the
            // request's lifetime, the id `StopChat`/`AgentDecision` name
            // and every stream event echoes). The envelope's request id
            // stays transport-level: it correlates the invoke's rejection.
            FrontendCommand::SendChat {
                request_id: command_request,
                request: payload,
            } => {
                self.sessions.send_chat(
                    self.event_log(),
                    envelope_session_id,
                    command_request,
                    payload,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::StopChat {
                request_id: command_request,
            } => {
                let target_session = envelope_session_id
                    .clone()
                    .or_else(|| self.sessions.session_id_for_request(&command_request));
                self.sessions
                    .stop_chat(&command_request, envelope_session_id)?;
                if let Some(session_id) = target_session {
                    self.event_log().record_session(
                        FrontendEvent::PlaneLaunchStateChanged {
                            session_id: session_id.clone(),
                            request_id: Some(command_request),
                            launch_state: None,
                        },
                        None,
                        session_id,
                    );
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SendAgent {
                request_id: command_request,
                request: payload,
            } => {
                self.sessions.send_agent(
                    self.event_log(),
                    envelope_session_id,
                    command_request,
                    payload,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::AgentDecision {
                request_id: command_request,
                approval_id,
                decision,
                resolution,
            } => {
                self.sessions.agent_decision_with_resolution(
                    &command_request,
                    &approval_id,
                    decision,
                    envelope_session_id,
                    resolution,
                )?;
                self.log.consume_agent_approval(&approval_id);
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            // Phase 9 session slice: real sessions owned by the engine. Each
            // accepted transition publishes the same full bootstrap snapshot
            // the boot path hydrates from, then answers the small ack.
            FrontendCommand::NewSession => {
                let default_effort = self.agent_preferences.default_reasoning_effort();
                let session_id = self.sessions.new_session_with_effort(default_effort)?;
                self.finalize_new_session(&session_id, None, None, None)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::NewSession(
                    skarn_protocol::NewSessionResultDto { session_id },
                ))
            }
            FrontendCommand::CreateSession {
                isolation,
                base_ref,
                plane_id,
                model_id,
                reasoning_effort,
            } => {
                let default_effort = reasoning_effort
                    .clone()
                    .or_else(|| self.agent_preferences.default_reasoning_effort());
                let session_id = self.sessions.create_session_with_isolation(
                    default_effort,
                    isolation,
                    base_ref,
                )?;
                self.finalize_new_session(&session_id, plane_id, model_id, reasoning_effort)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::NewSession(
                    skarn_protocol::NewSessionResultDto { session_id },
                ))
            }
            FrontendCommand::CleanupWorktree { session_id, force } => {
                self.sessions.cleanup_session_worktree(&session_id, force)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetSessionReasoningEffort { session_id, effort } => {
                self.sessions
                    .set_session_reasoning_effort(&session_id, effort)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetSessionPinned { session_id, pinned } => {
                self.sessions.set_session_pinned(&session_id, pinned)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetSessionExpectedBranch {
                session_id,
                branch_name,
            } => {
                self.sessions
                    .set_session_expected_branch(&session_id, branch_name)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ToggleSessionTask {
                session_id,
                task_id,
                status,
            } => {
                let todos_dto = self
                    .sessions
                    .toggle_session_task(&session_id, &task_id, status)?;
                self.log.record_session(
                    FrontendEvent::TodosChanged(todos_dto),
                    Some(request_id),
                    session_id,
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::MutateSessionTasks { session_id, op } => {
                let todos_dto = self.sessions.mutate_session_tasks(&session_id, op)?;
                self.log.record_session(
                    FrontendEvent::TodosChanged(todos_dto),
                    Some(request_id),
                    session_id,
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RenameSession { session_id, title } => {
                let renamed = self.sessions.rename_session(&session_id, title)?;
                self.log.record_session(
                    FrontendEvent::AgentSessionRenamed(renamed),
                    Some(request_id),
                    session_id,
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::QueueAgent {
                request_id: queued_id,
                request,
            } => {
                self.sessions.queue_agent(
                    self.event_log(),
                    envelope_session_id,
                    queued_id,
                    request,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::UpdateQueuedAgent {
                session_id,
                request_id,
                request,
            } => {
                self.sessions.mutate_queue(
                    &self.log,
                    &session_id,
                    crate::sessions::QueueMutation::Update(request_id, Box::new(request)),
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RemoveQueuedAgent {
                session_id,
                request_id,
            } => {
                self.sessions.mutate_queue(
                    &self.log,
                    &session_id,
                    crate::sessions::QueueMutation::Remove(request_id),
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ReorderAgentQueue {
                session_id,
                request_ids,
            } => {
                self.sessions.mutate_queue(
                    &self.log,
                    &session_id,
                    crate::sessions::QueueMutation::Reorder(request_ids),
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ClearAgentQueue { session_id } => {
                self.sessions.mutate_queue(
                    &self.log,
                    &session_id,
                    crate::sessions::QueueMutation::Clear,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ResumeAgentQueue { session_id } => {
                self.sessions.mutate_queue(
                    &self.log,
                    &session_id,
                    crate::sessions::QueueMutation::Resume,
                )?;
                self.sessions.kick_queue(self.event_log(), &session_id);
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SwitchSession { session_id } => {
                self.sessions.switch_session(&session_id)?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::DeleteSession {
                session_id,
                cleanup_worktree,
                force_worktree,
            } => {
                self.sessions.delete_session_with_options(
                    &session_id,
                    cleanup_worktree,
                    force_worktree,
                )?;
                self.log.remove_agent_session(&session_id);
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RetryMessage {
                session_id,
                message_id,
            } => {
                self.sessions.retry_message(
                    self.event_log(),
                    envelope_session_id,
                    session_id,
                    message_id,
                )?;
                // The retry minted a new request id inside the engine; the
                // snapshot is how the frontend learns which stream to route.
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::EditMessage {
                session_id,
                message_id,
                content,
                attachments,
            } => {
                self.sessions.edit_message(
                    self.event_log(),
                    envelope_session_id,
                    session_id,
                    message_id,
                    content,
                    attachments,
                )?;
                self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            // Phase 9d — durable sessions. Every arm publishes a bootstrap
            // so the rail/transcript follow without a reload.
            FrontendCommand::ListAgentSessions => {
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
                    Some(request_id),
                );
                Ok(CommandResultDto::Snapshot(Box::new(snapshot)))
            }
            FrontendCommand::SetAgentAutoApprove {
                session_id,
                enabled,
            } => {
                self.sessions.set_auto_approve(&session_id, enabled)?;
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            FrontendCommand::UndoAgentTurn {
                session_id,
                turn_id,
            } => match self
                .sessions
                .undo_or_reapply_turn(&session_id, &turn_id, true)
            {
                Ok(summary) => {
                    self.record_event(
                        FrontendEvent::TurnCheckpointUpdated(summary),
                        Some(request_id),
                    );
                    Ok(CommandResultDto::Ack(self.command_ack()))
                }
                Err((maybe_summary, err)) => {
                    if let Some(summary) = maybe_summary {
                        self.record_event(
                            FrontendEvent::TurnCheckpointUpdated(summary),
                            Some(request_id),
                        );
                    }
                    Err(err)
                }
            },
            FrontendCommand::ReapplyAgentTurn {
                session_id,
                turn_id,
            } => match self
                .sessions
                .undo_or_reapply_turn(&session_id, &turn_id, false)
            {
                Ok(summary) => {
                    self.record_event(
                        FrontendEvent::TurnCheckpointUpdated(summary),
                        Some(request_id),
                    );
                    Ok(CommandResultDto::Ack(self.command_ack()))
                }
                Err((maybe_summary, err)) => {
                    if let Some(summary) = maybe_summary {
                        self.record_event(
                            FrontendEvent::TurnCheckpointUpdated(summary),
                            Some(request_id),
                        );
                    }
                    Err(err)
                }
            },
            FrontendCommand::RevokeScopedGrant {
                session_id,
                action_class,
                target_pattern,
            } => {
                let grants = self
                    .sessions
                    .revoke_scoped_grant(action_class, &target_pattern);
                self.record_event(
                    FrontendEvent::ScopedGrantsChanged(skarn_protocol::ScopedGrantsChangedDto {
                        session_id,
                        grants,
                    }),
                    Some(request_id.clone()),
                );
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetQuestionCountdown {
                request_id: question_request,
                approval_id,
                paused,
            } => {
                self.sessions.set_question_countdown_paused(
                    &question_request,
                    &approval_id,
                    paused,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            other => Err(crate::adapter::unsupported(&other)),
        }
    }
}
