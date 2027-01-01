//! Connection probe, turn completion, model resolution, and agent relay support types.

use super::*;

impl SessionEngine {
    // -----------------------------------------------------------------
    // The boot connection probe (the model picker's data path)
    // -----------------------------------------------------------------

    /// Read the key, probe the gateway (`list_models` — connected means up
    /// AND the key is valid), cache the catalog, and announce it through
    /// `ModelsChanged` + `SkarnStatusChanged`. A missing key or a failed
    /// probe is a quiet `Disconnected` (never fabricates a catalog and never
    /// overwrites an explicit persisted model selection).
    pub(crate) async fn connect_probe(self: &Arc<Self>, log: Arc<EventLog>) {
        let key = match self.fetch_api_key() {
            Ok(key) => key,
            Err(err) => {
                let is_keyring_err = err.code == "keyring_unavailable";
                let reason = if err.code == "not_connected" {
                    None
                } else {
                    Some(err.message)
                };
                {
                    let mut inner = self
                        .inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    inner.connection = ConnectionStatus::Disconnected;
                    inner.last_connection_error = reason.clone();
                }
                let active = self.active_model_id();
                log.record(
                    status_changed_with_error(ConnectionStatus::Disconnected, &active, reason),
                    None,
                );
                if is_keyring_err {
                    log.record(

                        FrontendEvent::Toast(ToastDto {
                            severity: ToastSeverity::Warning,
                            message: "Saved API key could not be read from Windows Credential Manager — click Connect to re-enter it.".into(),
                        }),
                        None,
                    );
                }
                return;
            }
        };
        let base_url = self.base_url();
        let client = skarn_ai::SkarnClient::new(&base_url, &key);
        let models = match client.list_models().await {
            Ok(models) if !models.is_empty() => models,
            Ok(_) => {
                let reason = discovery_error_message(
                    &base_url,
                    &key,
                    &SkarnError::Ai("provider returned an empty model catalog".into()),
                );
                {
                    let mut inner = self
                        .inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    inner.connection = ConnectionStatus::Disconnected;
                    inner.last_connection_error = Some(reason.clone());
                }
                let active = self.active_model_id();
                log.record(
                    status_changed_with_error(
                        ConnectionStatus::Disconnected,
                        &active,
                        Some(reason),
                    ),
                    None,
                );
                return;
            }
            Err(err) => {
                let reason = discovery_error_message(&base_url, &key, &err);
                {
                    let mut inner = self
                        .inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    inner.connection = ConnectionStatus::Disconnected;
                    inner.last_connection_error = Some(reason.clone());
                }
                let active = self.active_model_id();
                log.record(
                    status_changed_with_error(
                        ConnectionStatus::Disconnected,
                        &active,
                        Some(reason),
                    ),
                    None,
                );
                return;
            }
        };
        let mut models = models;
        self.apply_cached_capabilities_to_models(&mut models);
        self.clear_capability_cache_for(&base_url);
        let active_model = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let active_model = reconcile_catalog_active_model(inner.active_model.clone(), &models);
            inner.models = models;
            inner.connection = ConnectionStatus::Connected;
            inner.last_connection_error = None;
            inner.active_model = active_model.clone();
            active_model
        };
        log.record(
            FrontendEvent::ModelsChanged(ModelsDto {
                models: self.models_dto(),
                discovered_models: self.discovered_models_dto(),
                active_model_id: active_model.clone(),
            }),
            None,
        );
        log.record(
            status_changed(ConnectionStatus::Connected, &active_model),
            None,
        );
    }

    pub(crate) fn set_connection(&self, status: ConnectionStatus) {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .connection = status;
    }

    // -----------------------------------------------------------------
    // Relay-side seams (called between awaits, never across one)
    // -----------------------------------------------------------------

    /// The relay's terminal for a chat stream: unregisters the request and
    /// lands the (possibly partial) assistant message in the transcript.
    pub(super) fn finish_chat(
        &self,
        request_id: &RequestId,
        session_id: &SessionId,
        assistant: Option<(MessageId, String, Option<String>)>,
        last_error: Option<ProtocolErrorDto>,
    ) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.active.remove(request_id);
            if let Some(session) = inner.sessions.get_mut(session_id) {
                if session.active_request.as_ref() == Some(request_id) {
                    session.active_request = None;
                }
                self.capture_and_clear_steering(session_id, session);
                if last_error.is_some() {
                    session.queue_paused = true;
                }
                session.last_error = last_error;
                if let Some((message_id, text, model_id)) = assistant {
                    push_message(
                        session,
                        message_id,
                        MessageRole::Assistant,
                        text,
                        None,
                        model_id,
                        Vec::new(),
                        Vec::new(),
                    );
                }
                session.updated_at = skarn_ai::now_millis();
            }
        }
        self.planes.clear_active_request(request_id);
        self.flush_session(session_id);
    }

    /// The relay's terminal for an agent turn: same teardown, plus clearing
    /// any parked approval (a decision for a dead turn can never apply).
    pub(super) fn finish_agent(
        &self,
        request_id: &RequestId,
        session_id: &SessionId,
        assistant: Option<(MessageId, String, Option<String>)>,
        partial_tool_history: Vec<ChatMessage>,
        last_error: Option<ProtocolErrorDto>,
        latest_usage: Option<skarn_ai::LatestRoundUsage>,
    ) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.active.remove(request_id);
            if let Some(session) = inner.sessions.get_mut(session_id) {
                if session.active_request.as_ref() == Some(request_id) {
                    session.active_request = None;
                }
                self.capture_and_clear_steering(session_id, session);
                if last_error.is_some() {
                    session.queue_paused = true;
                }
                session.last_error = last_error;
                if let Some(usage) = latest_usage {
                    session.latest_usage = Some(usage);
                }
                if let Some(approval) = session.pending_approval.take() {
                    self.question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&approval.approval_id);
                }
                if let Some(question) = session.pending_question.take() {
                    self.question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&question.approval_id);
                }
                session.pending_card = None;
                session.pending_tool_name = None;
                session.pending_question_card = None;
                session.pending_question_tool_name = None;
                session.restored_park = false;
                let pre_partial_len = session.messages.len();
                let was_fully_flushed = session.durable_entries == pre_partial_len;
                let has_steering_user = partial_tool_history
                    .iter()
                    .any(|m| m.role == skarn_ai::Role::User);
                let pushed_partial = !partial_tool_history.is_empty();
                let assistant_model = assistant.as_ref().and_then(|(_, _, m)| m.clone());
                for msg in partial_tool_history {
                    let mut stored = stored_message(&msg, skarn_ai::now_millis());
                    if stored.role == MessageRole::Assistant {
                        stored.model_id = assistant_model.clone();
                    }
                    session.messages.push(stored);
                }
                // `ToolCallStarted` / `ToolResult` were already appended live to the
                // durable JSONL transcript during the turn; advance `durable_entries`
                // past them so `flush_session` does not duplicate them on disk.
                if pushed_partial && was_fully_flushed && session.durable && !has_steering_user {
                    session.durable_entries = session.messages.len();
                }
                if let Some((message_id, text, model_id)) = assistant {
                    let trimmed = text.trim();
                    let already_in_partial = pushed_partial
                        && !trimmed.is_empty()
                        && session.messages[pre_partial_len..]
                            .iter()
                            .any(|m| m.role == MessageRole::Assistant && m.text.trim() == trimmed);
                    if !already_in_partial {
                        push_message(
                            session,
                            message_id,
                            MessageRole::Assistant,
                            text,
                            None,
                            model_id,
                            Vec::new(),
                            Vec::new(),
                        );
                    }
                }
                session.updated_at = skarn_ai::now_millis();
            }
        }
        self.active_cancel_tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(request_id);
        self.planes.clear_active_request(request_id);
        self.flush_session(session_id);
    }

    /// Park the turn's approval card (the single-use slot). The relay calls
    /// this *before* emitting `ApprovalNeeded`, so a decision can never race
    /// the announcement.
    pub(super) fn set_pending_approval(
        &self,
        session_id: &SessionId,
        approval: ApprovalDto,
        card: ApprovalCard,
        tool_name: String,
    ) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.pending_approval = Some(approval);
                session.pending_card = Some(card);
                session.pending_tool_name = Some(tool_name);
                session.restored_park = false;
                session.updated_at = skarn_ai::now_millis();
            }
        }
        self.flush_session(session_id);
    }

    /// Park an interactive user question in its dedicated slot so it never
    /// overwrites or races with a binary tool approval gate.
    pub(super) fn set_pending_question(
        &self,
        session_id: &SessionId,
        question: ApprovalDto,
        card: ApprovalCard,
        tool_name: String,
    ) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.pending_question = Some(question);
                session.pending_question_card = Some(card);
                session.pending_question_tool_name = Some(tool_name);
                session.updated_at = skarn_ai::now_millis();
            }
        }
        self.flush_session(session_id);
    }

    // -----------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------

    pub(crate) fn fetch_api_key(&self) -> Result<String, ProtocolErrorDto> {
        let key = self.config.key_source.get().and_then(|key| {
            key.ok_or_else(|| ProtocolErrorDto {
                code: "not_connected".into(),
                message: "No API key is stored — connect first.".into(),
                retryable: true,
                is_auth_error: true,
                http_status: None,
            })
        })?;
        self.register_subagent_redaction_key(&key);
        Ok(key)
    }

    pub(crate) fn register_subagent_redaction_key(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        let mut keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !keys.iter().any(|known| known == key) {
            keys.push(key.to_owned());
        }
    }

    pub(crate) fn resolve_model(&self, preferred: Option<&str>) -> Result<Model, ProtocolErrorDto> {
        let id = preferred
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                self.active_model_id()
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty())
            })
            .ok_or_else(no_model_selected)?;
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let catalog = self.build_discovered_catalog(&inner);
        if let Some(found) = catalog.iter().find(|model| {
            model.id == id
                || model.id.eq_ignore_ascii_case(&id)
                || model.display_name.eq_ignore_ascii_case(&id)
        }) {
            return Ok(found.clone());
        }
        Ok(bare_model_with_policy(
            id,
            &inner.base_url,
            &self.tool_capability_cache,
        ))
    }

    /// Resolve a model for live dispatch (plain chat, agent turn, or workflow ask).
    ///
    /// - Explicit `preferred` model IDs win for that request.
    /// - Without `preferred`, uses the synchronized active fallback model.
    /// - Refuses retired/unavailable models (e.g. HTTP 410 models).
    /// - Refuses an active fallback model that disappeared from a non-empty
    ///   discovered catalog instead of silently swapping it.
    pub fn resolve_model_for_dispatch(
        &self,
        preferred: Option<&str>,
    ) -> Result<Model, ProtocolErrorDto> {
        let explicit = preferred.map(str::trim).filter(|value| !value.is_empty());
        let id = explicit
            .map(str::to_owned)
            .or_else(|| {
                self.active_model_id()
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty())
            })
            .ok_or_else(no_model_selected)?;
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let catalog = self.build_discovered_catalog(&inner);
        if let Some(found) = catalog.iter().find(|model| {
            model.id == id
                || model.id.eq_ignore_ascii_case(&id)
                || model.display_name.eq_ignore_ascii_case(&id)
        }) {
            if !found.is_available() {
                return Err(model_unavailable_error(&found.id, &catalog, true));
            }
            return Ok(found.clone());
        }
        if explicit.is_none() && !catalog.is_empty() {
            return Err(model_unavailable_error(&id, &catalog, false));
        }
        let bare = bare_model_with_policy(id, &inner.base_url, &self.tool_capability_cache);
        if !bare.is_available() {
            return Err(model_unavailable_error(&bare.id, &catalog, true));
        }
        Ok(bare)
    }

    /// Workflow asks inherit the same per-turn limits, but not session approval grants.
    pub(crate) fn workflow_turn_caps(&self, context_window: u32) -> TurnCaps {
        TurnCaps {
            max_tool_iterations: self.config.agent.max_iterations,
            max_turn_secs: self.config.agent.max_turn_secs,
            max_cost_usd: self.config.agent.max_cost_usd,
            ..TurnCaps::spec_defaults(context_window)
        }
    }

    /// The test seam over [`SessionEngine::resolve_model`] (the boot probe
    /// test proves the cached catalog feeds model resolution).
    #[cfg(test)]
    pub(crate) fn resolve_model_for_test(
        &self,
        preferred: Option<&str>,
    ) -> Result<Model, ProtocolErrorDto> {
        self.resolve_model(preferred)
    }

    /// The Brave key (§17.1 `web_search`): the settings field first, the
    /// keyring entry second (R5's seam — the key never lives in a file once
    /// migrated). Never logged, never in an event.
    pub(super) fn brave_key(&self) -> Option<String> {
        let from_settings = self
            .config
            .agent
            .brave_search_api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_owned);
        from_settings.or_else(|| match self.config.key_source {
            ApiKeySource::Keyring => skarn_settings::keyring::brave_key_get().ok().flatten(),
            ApiKeySource::NoKeyring => None,
            #[cfg(any(test, feature = "test-support"))]
            ApiKeySource::Fixed(_) | ApiKeySource::Mutable(_) => None,
        })
    }
}

// ---------------------------------------------------------------------------
// The agent relay
// ---------------------------------------------------------------------------

pub(super) struct AgentRelayCtx {
    pub(super) log: Arc<EventLog>,
    pub(super) engine: Arc<SessionEngine>,
    pub(super) request_id: RequestId,
    pub(super) session_id: SessionId,
    pub(super) turn_id: TurnId,
    pub(super) model_id: String,
    pub(super) api_key: String,
    pub(super) events_rx: mpsc::UnboundedReceiver<skarn_ai::AgentEvent>,
    pub(super) join: tokio::task::JoinHandle<skarn_ai::AgentTurnReport>,
    pub(super) initial_conv_len: usize,
    pub(super) is_cold_start: bool,
    pub(super) warm_sessions: Arc<Mutex<std::collections::BTreeSet<SessionId>>>,
}

/// Extract completed `(assistant tool_calls, matching tool_results)` pairs from
/// an early-terminated turn's conversation, redacting secrets and enforcing the
/// strict provider wire invariant (zero orphaned `tool_calls` or `tool_results`).
pub(super) fn extract_partial_tool_history(
    conversation: &[ChatMessage],
    initial_conv_len: usize,
    compacted: bool,
    keys: &[String],
) -> Vec<ChatMessage> {
    let mut slice = if !compacted && initial_conv_len <= conversation.len() {
        &conversation[initial_conv_len..]
    } else if let Some(last_user) = conversation
        .iter()
        .rposition(|m| m.role == skarn_ai::Role::User)
    {
        &conversation[last_user + 1..]
    } else {
        &[]
    };
    while slice.last().is_some_and(|m| {
        m.role == skarn_ai::Role::Assistant
            && m.tool_calls.as_ref().is_none_or(|calls| calls.is_empty())
    }) {
        slice = &slice[..slice.len() - 1];
    }
    let mut out: Vec<ChatMessage> = slice.to_vec();
    skarn_ai::sanitize_tool_call_pairs(&mut out);
    if !out.iter().any(|m| {
        m.role == skarn_ai::Role::Tool || m.tool_calls.as_ref().is_some_and(|c| !c.is_empty())
    }) {
        return Vec::new();
    }
    for msg in &mut out {
        msg.content = redact_with_keys(&msg.content, keys);
        if let Some(calls) = msg.tool_calls.as_mut() {
            for call in calls {
                call.id = redact_with_keys(&call.id, keys);
                call.name = redact_with_keys(&call.name, keys);
                call.arguments = redact_json_text(&call.arguments, keys);
            }
        }
        if let Some(id) = msg.tool_call_id.as_mut() {
            *id = redact_with_keys(id, keys);
        }
    }
    out
}
