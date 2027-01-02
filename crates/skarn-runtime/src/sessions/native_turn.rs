//! Native Skarn agent turn assembly and dispatch for `SessionEngine`.

use super::*;

impl SessionEngine {
    pub(crate) fn send_native_agent_turn(
        self: &Arc<Self>,
        request: PlaneTurnRequest,
        is_cold_start: bool,
        warm_sessions: Arc<Mutex<std::collections::BTreeSet<SessionId>>>,
    ) -> Result<(), ProtocolErrorDto> {
        let PlaneTurnRequest {
            log,
            envelope_session,
            request_id,
            payload,
            workspace_root: request_workspace_root,
            retry,
        } = request;
        if envelope_session.is_some_and(|session| session != payload.session_id) {
            return Err(stale_session());
        }
        let validated_images = validate_attachments(&payload.attachments)?;
        let api_key = self.fetch_api_key()?;
        let mut model = self.resolve_model_for_dispatch(payload.model_id.as_deref())?;
        let base_url = self.base_url();
        if !validated_images.is_empty() {
            if self.trust.effective_local_only() && !is_loopback_base_url(&base_url) {
                return Err(ProtocolErrorDto {
                    code: "local_only_blocked".into(),
                    message: "Local-only mode blocks sending images to cloud endpoints. Switch to a local Ollama vision endpoint or disable local-only mode.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            if !model.supports_vision && !skarn_ai::infer_vision_support(&model.id) {
                return Err(ProtocolErrorDto {
                    code: "vision_unsupported".into(),
                    message: "Selected model does not support images — switch to a vision model or remove attachments.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
        }
        let workspace_root_opt = request_workspace_root
            .or_else(|| self.effective_workspace_root_for_session(&payload.session_id));
        let has_workspace = workspace_root_opt.is_some();
        let project_meta = self.current_project_metadata();
        let branch_name = workspace_root_opt
            .as_ref()
            .and_then(|root| skarn_git::open_repo(root).ok())
            .and_then(|repo| repo.current_branch());
        let catalog_snapshot = self.catalog_models();
        let previous_cap = model.tool_capability;
        let check_result = ensure_tool_capability_ready(
            &self.tool_capability_cache,
            &catalog_snapshot,
            &base_url,
            &api_key,
            &mut model,
        );
        if model.tool_capability != previous_cap {
            self.update_catalog_tool_capability(&model.id, model.tool_capability);
        }
        check_result?;
        let rules_dto = match workspace_root_opt.as_ref() {
            Some(root) => self.load_and_cache_rules(root, self.trust.is_trusted()),
            None => self.load_scratch_rules(Some(payload.session_id.clone())),
        };
        let rules_instructions = self
            .rules_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .1
            .clone();
        let app_data_dir_for_skills = self
            .app_data_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let available_skills = crate::mentions::discover_skills(
            workspace_root_opt.as_deref(),
            Some(&app_data_dir_for_skills),
        );
        let mut redaction_keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if !api_key.trim().is_empty() && !redaction_keys.contains(&api_key) {
            redaction_keys.push(api_key.clone());
        }
        let resolved_mentions = crate::mentions::resolve_context_mentions(
            workspace_root_opt.as_deref(),
            &payload.context_mentions,
            &available_skills,
            &rules_dto.sources,
            has_workspace && self.trust.is_trusted(),
            &redaction_keys,
        )?;
        let turn_id = fresh_turn_id();
        let prepared_handoff =
            self.prepare_handoff_for_send(&payload.session_id, &base_url, &model, retry.as_ref())?;

        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(ref prepared) = prepared_handoff {
            let current_rev = inner.sessions.get(&payload.session_id).map(|s| s.revision);
            if current_rev != Some(prepared.expected_revision) {
                return Err(model_handoff::handoff_conflict());
            }
        }
        if let Some(target) = &retry {
            truncate_for_retry(&mut inner, target)?;
        }
        let spec = RetrySpec::Agent {
            model_id: payload.model_id.clone(),
            mode: payload.mode,
            reasoning_effort: payload.reasoning_effort.clone(),
            system_instructions: payload.system_instructions.clone(),
            temperature: payload.temperature,
        };
        let message_images: Vec<MessageImageAttachmentDto> = validated_images
            .iter()
            .map(|img| MessageImageAttachmentDto {
                id: format!("img-{}", Uuid::new_v4()),
                name: img.name.clone(),
                mime_type: img.mime_type.clone(),
                width: img.width,
                height: img.height,
                size_bytes: img.decoded_bytes,
                preview_data_url: img.to_data_url(),
            })
            .collect();
        let prior_title_state = inner
            .sessions
            .get(&payload.session_id)
            .map(|s| (s.title.clone(), s.title_is_custom));
        let session = begin_turn(
            &mut inner,
            &request_id,
            &payload.session_id,
            &payload.prompt,
            Some(spec),
            message_images,
            resolved_mentions.badges,
        )?;
        let auto_renamed_state = if prior_title_state
            .as_ref()
            .is_some_and(|(title, is_custom)| {
                !is_custom
                    && should_auto_retitle(title, false)
                    && session.title != *title
                    && !is_placeholder_session_title(&session.title)
            }) {
            Some((
                session.title.clone(),
                session.updated_at,
                session.durable,
                session_state(&payload.session_id, session),
            ))
        } else {
            None
        };
        let open_todos = skarn_ai::plan::snapshot(&session.plan_store).todos;
        let transition = model_handoff::apply_handoff_plan(
            session,
            prepared_handoff.unwrap_or_else(model_handoff::PreparedHandoff::noop),
        );
        // Mode and model are durable session facts. Autopilot is not: the
        // flag lives only in this `ChatSession` and is reset on switch/new.
        // Hard trust gate: untrusted workspaces can NEVER run Auto or Autopilot.
        let effective_mode = if has_workspace
            && !self.trust.is_trusted()
            && matches!(payload.mode, AgentModeDto::Auto | AgentModeDto::Autopilot)
        {
            AgentModeDto::Review
        } else {
            payload.mode
        };
        session.model = Some(model.id.clone());
        session.mode = persist_mode(effective_mode);
        session.auto_approve = matches!(effective_mode, AgentModeDto::Autopilot);
        session.durable = true;
        session.updated_at = skarn_ai::now_millis();
        if session.project_path.is_none() && project_meta.0.is_some() {
            session.project_path = project_meta.0;
            session.project_name = project_meta.1;
        }
        if session.branch_name.is_none() {
            session.branch_name = branch_name;
        }
        if let Some(ref raw_effort) = payload.reasoning_effort {
            session.reasoning_effort = skarn_ai::normalize_reasoning_effort(raw_effort);
        }
        let effective_effort = payload
            .reasoning_effort
            .as_deref()
            .and_then(skarn_ai::normalize_reasoning_effort)
            .or_else(|| session.reasoning_effort.clone());
        if session.restored_park {
            // A new turn supersedes a restored park: it can never execute.
            session.pending_approval = None;
            session.pending_card = None;
            session.pending_tool_name = None;
            session.pending_question = None;
            session.pending_question_card = None;
            session.pending_question_tool_name = None;
            session.restored_park = false;
        }
        let mut tail = conversation_tail_for_turn(session);
        if transition.normalize_history {
            skarn_ai::normalize_conversation_for_handoff(&mut tail);
        }
        if let Some(pending) = &transition.wire_notice {
            skarn_ai::inject_handoff_boundary_before_last_user(
                &mut tail,
                &pending.from_model_id,
                &pending.to_model_id,
                if transition.summary_already_bridged {
                    None
                } else {
                    pending.summary.as_deref()
                },
            );
        }
        if !validated_images.is_empty() {
            if let Some(last) = tail.last_mut() {
                if last.role == skarn_ai::Role::User {
                    last.images = validated_images;
                }
            }
        }
        let plan_store = session.plan_store.clone();
        let steering_queue = Arc::clone(&session.steering_queue);
        self.subagents.begin_turn(payload.session_id.as_str());
        drop(inner);
        if let Some((new_title, updated_at, durable, mut state_snapshot)) = auto_renamed_state {
            if durable {
                if let Ok(Some(store)) = self.store_with_keys() {
                    state_snapshot.title = new_title.clone();
                    state_snapshot.updated_at = updated_at;
                    if let Err(err) = store.save_state(&state_snapshot) {
                        crate::crash_log::record_warning(
                            "session_title_save",
                            &format!(
                                "Failed to save renamed session {}: {err}",
                                payload.session_id.as_str()
                            ),
                        );
                    }
                }
            }
            let redacted_title = redact_with_keys(&new_title, &redaction_keys);
            log.record_session(
                FrontendEvent::AgentSessionRenamed(AgentSessionRenamedDto {
                    session_id: payload.session_id.clone(),
                    title: redacted_title,
                    updated_at,
                }),
                Some(request_id.clone()),
                payload.session_id.clone(),
            );
        }
        if let Some(ev) = transition.recorded_event {
            self.persist_and_emit_handoff(&log, &payload.session_id, &ev, Some(request_id.clone()));
        }
        let perm_mode = permission_mode_from_dto(effective_mode);
        self.live_permission_mode.store(
            skarn_ai::encode_permission_mode(perm_mode),
            std::sync::atomic::Ordering::Release,
        );
        let effective_local_only = self.trust.effective_local_only();
        let _ = RulesBoundaryPolicy::enforce_immutable_frame(
            perm_mode,
            perm_mode,
            RiskLevel::Low,
            RiskLevel::Low,
            effective_local_only,
            effective_local_only,
        );
        let sys_prompt = system_prompt_for_scope_with_mentions(
            &payload,
            workspace_root_opt.as_deref(),
            &rules_instructions,
            &resolved_mentions.prompt_block,
        );
        let mut conversation: Vec<ChatMessage> = vec![ChatMessage::system(sys_prompt)];
        conversation.extend(tail);
        self.flush_session(&payload.session_id);
        log.record_session(
            FrontendEvent::RulesLoaded(rules_dto),
            Some(request_id.clone()),
            payload.session_id.clone(),
        );

        // The turn: 5c's loop over 5a's client and 5b's router, rooted and
        // capped exactly like the egui shell's `spawn_agent` (§17.6).
        let caps = TurnCaps {
            max_tool_iterations: self.config.agent.max_iterations,
            max_turn_secs: self.config.agent.max_turn_secs,
            max_cost_usd: self.config.agent.max_cost_usd,
            ..TurnCaps::spec_defaults(model.context_window.unwrap_or(0))
        };
        let cancel_token = DecisionCancelToken::new();
        let mut input = TurnInput::new(model.clone(), conversation)
            .with_caps(caps.clone())
            .with_manifest(manifest_for(effective_mode))
            .with_permission_mode(perm_mode)
            .with_live_permission_mode(Arc::clone(&self.live_permission_mode))
            .with_question_timeout_secs(skarn_ai::DEFAULT_QUESTION_TIMEOUT_SECS)
            .with_cancel_token(cancel_token.clone())
            .with_compaction(CompactionConfig::default())
            .with_open_todos(open_todos);
        if let Some(temp) = payload.temperature {
            input = input.with_temperature(temp);
        }
        if let Some(ref effort) = effective_effort {
            input = input.with_reasoning_effort(effort.clone());
        }
        let mut tool_settings = agent_tool_settings(&self.config.agent, self.brave_key());
        tool_settings.workspace_trusted = has_workspace && self.trust.is_trusted();
        tool_settings.local_only = effective_local_only;
        // §19.3: a child never inherits the parent's command allowlist or
        // session auto-approve grant: `full` means writes and bash still card
        // in the parent session.
        let child_settings = skarn_ai::AgentToolSettings {
            auto_approve_commands: Vec::new(),
            ..tool_settings.clone()
        };
        self.register_subagent_redaction_key(&api_key);
        let orchestrator = self.build_decision_orchestrator();
        let scratch_root = self
            .app_data_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .join("scratch-workspace");
        let tool_root = workspace_root_opt.clone().unwrap_or(scratch_root);
        let backend: Arc<dyn skarn_ai::SubagentBackend> = Arc::new(DesktopSubagentBackend {
            root: tool_root.clone(),
            has_workspace,
            settings: child_settings,
            base_url: self.base_url(),
            api_key: api_key.clone(),
            orchestrator: Arc::clone(&orchestrator),
        });
        let tool_ctx = if let Some(ref root) = workspace_root_opt {
            let checkpoint_store = self
                .checkpoint_store
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let ws_id = workspace_id_for(root);
            ToolContext::new(root.clone(), tool_settings)
                .with_plan(plan_store)
                .with_subagents(self.subagents.clone(), payload.session_id.as_str())
                .with_subagent_backend(backend, model.clone(), caps.clone())
                .with_permission_mode(perm_mode)
                .with_live_permission_mode(Arc::clone(&self.live_permission_mode))
                .with_workspace_reader(self.workspace_reader_for(root))
                .with_orchestrator(orchestrator)
                .with_scoped_policy(Arc::clone(&self.scoped_policy))
                .with_checkpoint_store(
                    checkpoint_store,
                    ws_id.as_str(),
                    payload.session_id.as_str(),
                    turn_id.as_str(),
                )
                .with_cancel_token(cancel_token.clone())
        } else {
            ToolContext::new(tool_root, tool_settings)
                .with_has_workspace(false)
                .with_plan(plan_store)
                .with_subagents(self.subagents.clone(), payload.session_id.as_str())
                .with_subagent_backend(backend, model.clone(), caps.clone())
                .with_permission_mode(perm_mode)
                .with_live_permission_mode(Arc::clone(&self.live_permission_mode))
                .with_orchestrator(orchestrator)
                .with_scoped_policy(Arc::clone(&self.scoped_policy))
                .with_cancel_token(cancel_token.clone())
        };
        let tools = RouterToolRunner::new(tool_ctx);
        self.active_cancel_tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(request_id.clone(), cancel_token);
        let chat = SteeringChatStream::new(
            skarn_ai::ClientChatStream::new(skarn_ai::SkarnClient::new(&self.base_url(), &api_key)),
            steering_queue,
        );
        let (events_tx, events_rx) = mpsc::unbounded_channel::<skarn_ai::AgentEvent>();
        // The loop spawns on tauri's async runtime; the decision sender
        // stays here (parked in the active map) for `AgentDecision`.
        let tokio_handle = crate::async_rt::handle();
        let initial_conv_len = input.conversation.len();
        let (decision_tx, join) =
            skarn_ai::spawn_agent_turn(&tokio_handle, input, chat, tools, events_tx);
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.active.insert(
                request_id.clone(),
                ActiveRequest::Agent {
                    session_id: payload.session_id.clone(),
                    turn_id: turn_id.clone(),
                    decisions: decision_tx,
                },
            );
        }

        self.ensure_subagent_relay(Arc::clone(&log));
        if is_cold_start {
            crate::plane::emit_launch_state(
                &log,
                &payload.session_id,
                &request_id,
                &skarn_protocol::PlaneId::native_skarn(),
                Some(skarn_protocol::PlaneLaunchStage::Connecting),
                skarn_ai::now_millis(),
            );
        }
        crate::async_rt::spawn(agent_relay(AgentRelayCtx {
            log,
            engine: Arc::clone(self),
            request_id,
            session_id: payload.session_id,
            turn_id,
            model_id: model.id,
            api_key,
            events_rx,
            join,
            initial_conv_len,
            is_cold_start,
            warm_sessions,
        }));
        Ok(())
    }
}
