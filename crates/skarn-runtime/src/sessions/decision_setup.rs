//! SessionEngine construction, desktop wiring, decision orchestrator, and live trust setup.

use super::*;

impl SessionEngine {
    pub(crate) fn new(config: EngineConfig) -> Self {
        let initial_key = config.key_source.get().ok().flatten();
        let decision_keys = DecisionKeyStore::from_api_source(&config.key_source);
        let initial_telemetry = if config.key_source.is_test_override() {
            Arc::new(DecisionTelemetrySink::new_in_memory(256))
        } else if let Some(path) = skarn_decision::telemetry::default_telemetry_jsonl_path() {
            Arc::new(DecisionTelemetrySink::with_jsonl_path(512, path))
        } else {
            Arc::new(DecisionTelemetrySink::new_in_memory(512))
        };
        // Never fabricate models or report Connected before real discovery.
        let initial_connection = ConnectionStatus::Disconnected;
        let initial_models = Vec::new();
        let initial_active_model = config
            .active_model
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let trust = Arc::new(LiveTrustState::new(
            config.agent.workspace_trusted,
            config.agent.local_only,
        ));
        let scoped_store = ScopedPolicyStore::load_persisted(config.agent.scoped_grants.clone());
        let app_data_dir = skarn_settings::Settings::default_path()
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let checkpoint_store = Arc::new(TurnCheckpointStore::new(app_data_dir.join("checkpoints")));

        let tool_capability_cache = Arc::new(ToolCapabilityCache::default());
        if !config.key_source.is_test_override() {
            tool_capability_cache
                .configure_cache_path(Some(app_data_dir.join("tool-capability-cache.json")));
        }

        let planes = PlaneRegistry::with_builtin_planes();
        if !config.key_source.is_test_override() {
            planes.configure_usage_cache_dir(&app_data_dir);
        }

        let runtime = skarn_ai::SubagentRuntime::new();
        let (tx, rx) = mpsc::channel(256);
        runtime.set_event_sink(tx);
        Self {
            operations: Mutex::new(()),
            accepted_sends: Mutex::new(BTreeMap::new()),
            accepted_decisions: Mutex::new(BTreeMap::new()),
            metadata_io: Mutex::new(()),
            queue_allowed: AtomicBool::new(true),
            action_operations: Mutex::new(()),
            action_results: Mutex::new(BTreeMap::new()),
            inner: Mutex::new(EngineInner {
                base_url: config.base_url.clone(),
                active_model: initial_active_model,
                sessions: BTreeMap::new(),
                active: BTreeMap::new(),
                models: initial_models,
                provider_models: BTreeMap::new(),
                connection: initial_connection,
                last_connection_error: None,
                activity_counter: 0,
                active_session: None,
            }),
            config,
            tool_capability_cache,
            workspace_root: Mutex::new(None),
            trust,
            workspace: Mutex::new(None),
            refresh_hook: Mutex::new(None),
            sync_grants_hook: Mutex::new(None),
            scoped_policy: Arc::new(Mutex::new(scoped_store)),
            app_data_dir: Mutex::new(app_data_dir),
            allow_scratch_store: AtomicBool::new(false),
            checkpoint_store: Mutex::new(checkpoint_store),
            turn_checkpoints: Mutex::new(Vec::new()),
            active_cancel_tokens: Mutex::new(BTreeMap::new()),
            live_permission_mode: Arc::new(std::sync::atomic::AtomicU8::new(
                skarn_ai::encode_permission_mode(PermissionMode::Review),
            )),
            question_timeouts: Mutex::new(BTreeMap::new()),
            rules_state: Mutex::new((Vec::new(), String::new(), None)),
            decision_settings: Mutex::new(skarn_settings::DecisionProviderSettings::default()),
            workspace_provider_order: Mutex::new(None),
            decision_keys,
            telemetry_sink: Mutex::new(initial_telemetry),
            subagents: runtime,
            subagent_events: Mutex::new(Some(rx)),
            subagent_cards: Mutex::new(BTreeMap::new()),
            subagent_redaction_keys: Mutex::new(initial_key.into_iter().collect()),
            pending_transcript: Mutex::new(Vec::new()),
            unconsumed_steering: Mutex::new(HashMap::new()),
            planes,
        }
    }

    /// Share `LiveTrustState`, `Workspace`, `app_data_dir`, refresh hook, and
    /// grant persistence callback from `DesktopState`.
    pub(crate) fn configure_desktop(
        &self,
        trust: Arc<LiveTrustState>,
        workspace: Arc<Mutex<Option<Workspace>>>,
        app_data_dir: PathBuf,
        refresh_hook: Arc<dyn Fn() + Send + Sync>,
        sync_grants_hook: SyncGrantsHook,
    ) {
        // Keep the same `Arc<LiveTrustState>`? Replace internal state? Wait:
        // `SessionEngine` holds `trust: Arc<LiveTrustState>`. Wait — if `SessionEngine`
        // uses `trust` initialized in `new`, let's overwrite `self.trust`? No,
        // `trust` is not behind a Mutex unless we either pass `trust` into `EngineConfig`
        // OR expose `engine.trust()`. Look! Even cleaner: `DesktopState` shares
        // `let trust = engine.live_trust()` OR `DesktopState` initializes `trust` from
        // `sessions.live_trust()`! Let's keep both working cleanly: sync initial values
        // into `self.trust` AND expose `pub(crate) fn live_trust(&self) -> Arc<LiveTrustState>`!
        self.trust.set_trusted(trust.is_trusted());
        self.trust.set_global_local_only(trust.global_local_only());
        self.trust
            .set_workspace_local_only(trust.workspace_local_only());
        *self
            .workspace
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(workspace);
        *self
            .refresh_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(refresh_hook);
        *self
            .sync_grants_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(sync_grants_hook);
        *self
            .app_data_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = app_data_dir.clone();
        self.allow_scratch_store.store(true, Ordering::SeqCst);
        *self
            .checkpoint_store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Arc::new(TurnCheckpointStore::new(app_data_dir.join("checkpoints")));
        self.tool_capability_cache
            .configure_cache_path(Some(app_data_dir.join("tool-capability-cache.json")));
        self.planes.configure_usage_cache_dir(&app_data_dir);
        let telemetry_path = app_data_dir.join("telemetry").join("decisions.jsonl");
        let sink = if self.config.key_source.is_test_override() {
            Arc::new(DecisionTelemetrySink::with_jsonl_path(256, telemetry_path))
        } else if let Some(default_path) = skarn_decision::telemetry::default_telemetry_jsonl_path()
        {
            Arc::new(DecisionTelemetrySink::with_jsonl_path(512, default_path))
        } else {
            Arc::new(DecisionTelemetrySink::with_jsonl_path(512, telemetry_path))
        };
        *self
            .telemetry_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = sink;
    }

    pub(crate) fn live_trust(&self) -> Arc<LiveTrustState> {
        Arc::clone(&self.trust)
    }

    pub(crate) fn decision_keys(&self) -> &DecisionKeyStore {
        &self.decision_keys
    }

    pub(crate) fn set_decision_settings(&self, settings: skarn_settings::DecisionProviderSettings) {
        *self
            .decision_settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings;
    }

    pub(crate) fn decision_settings(&self) -> skarn_settings::DecisionProviderSettings {
        self.decision_settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn set_workspace_provider_order(&self, order: Option<Vec<String>>) {
        *self
            .workspace_provider_order
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = order;
    }

    pub(crate) fn workspace_provider_order(&self) -> Option<Vec<String>> {
        self.workspace_provider_order
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn telemetry_snapshot(&self) -> Vec<DecisionTelemetryRecord> {
        let sink = self
            .telemetry_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        sink.snapshot()
    }

    pub(crate) fn record_decision_telemetry(&self, trace: &skarn_ai::ToolDecisionTrace) {
        let sink = self
            .telemetry_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let validation_outcome = if trace.validation_errors.is_empty() {
            "passed".to_owned()
        } else {
            "rejected".to_owned()
        };
        let approval_outcome = match trace.phase {
            DecisionPhase::ApprovalPending => "pending",
            DecisionPhase::Executed | DecisionPhase::Verified => "approved_or_auto",
            DecisionPhase::Rejected => "rejected",
            DecisionPhase::Cancelled => "cancelled",
            DecisionPhase::Stale => "stale",
            DecisionPhase::Failed => "failed",
            _ => "none",
        };
        let escalation_outcome = if trace.explanation.hop_count > 1 {
            format!("hop_{}", trace.explanation.hop_count)
        } else if trace.explanation.privacy_blocked_cloud {
            "local_only_blocked".to_owned()
        } else {
            "direct".to_owned()
        };
        let verification_outcome = match trace.phase {
            DecisionPhase::Verified => "verified",
            DecisionPhase::Failed => "failed",
            DecisionPhase::Stale => "stale",
            DecisionPhase::Cancelled => "cancelled",
            DecisionPhase::Rejected => "rejected",
            _ => "pending",
        };
        let record = DecisionTelemetryRecord {
            trace_id: skarn_decision::scrub_secrets(&trace.explanation.trace_id),
            timestamp_ms: skarn_ai::now_millis(),
            provider_id: trace
                .explanation
                .provider_id
                .as_deref()
                .map(skarn_decision::scrub_secrets),
            model_id: trace
                .explanation
                .model_id
                .as_deref()
                .map(skarn_decision::scrub_secrets),
            decision_type: skarn_decision::DecisionType::Action,
            confidence_bucket: trace
                .explanation
                .raw_confidence
                .and_then(skarn_decision::ConfidenceBucket::from_confidence),
            latency_ms: trace.explanation.latency_ms,
            validation_outcome,
            approval_outcome: approval_outcome.to_owned(),
            escalation_outcome,
            verification_outcome: verification_outcome.to_owned(),
            estimated_cost_usd: trace
                .explanation
                .usage
                .map(|u| u.estimated_cost_usd)
                .unwrap_or(0.0),
        };
        sink.record(record);
    }

    pub(crate) fn build_decision_provider_for_test(
        &self,
        kind: DecisionProviderKindDto,
    ) -> Result<Arc<dyn DecisionProvider>, ProtocolErrorDto> {
        let ds = self.decision_settings();
        match kind {
            DecisionProviderKindDto::Laya => {
                Ok(Arc::new(DevMockLayaRuntimeAdapter::new(ds.laya_profile)))
            }
            DecisionProviderKindDto::Jev => {
                let key = self
                    .decision_keys
                    .get(DecisionProviderKindDto::Jev)?
                    .ok_or_else(|| ProtocolErrorDto {
                        code: "missing_decision_provider_key".into(),
                        message: "Jev API key is not configured in the OS keyring.".into(),
                        retryable: false,
                        ..Default::default()
                    })?;
                self.register_subagent_redaction_key(&key);
                if let Err(err) = skarn_ai::validate_decision_endpoint_url(&ds.jev_base_url) {
                    return Err(ProtocolErrorDto {
                        code: "invalid_decision_provider_config".into(),
                        message: err.to_string(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                Ok(Arc::new(skarn_ai::JevDecisionProvider::new(
                    skarn_ai::JevConfig {
                        base_url: ds.jev_base_url,
                        model: ds.jev_model,
                        api_key: key,
                    },
                )))
            }
            DecisionProviderKindDto::Gemini => {
                let key = self
                    .decision_keys
                    .get(DecisionProviderKindDto::Gemini)?
                    .ok_or_else(|| ProtocolErrorDto {
                        code: "missing_decision_provider_key".into(),
                        message: "Gemini Decisions API key is not configured in the OS keyring."
                            .into(),
                        retryable: false,
                        ..Default::default()
                    })?;
                self.register_subagent_redaction_key(&key);
                if let Err(err) = skarn_ai::validate_decision_endpoint_url(&ds.gemini_base_url) {
                    return Err(ProtocolErrorDto {
                        code: "invalid_decision_provider_config".into(),
                        message: err.to_string(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                let tier_mode = match ds.gemini_tier_mode {
                    skarn_settings::GeminiTierMode::Free => skarn_ai::GeminiTierMode::Free,
                    skarn_settings::GeminiTierMode::Paid => skarn_ai::GeminiTierMode::Paid,
                };
                Ok(Arc::new(skarn_ai::GeminiDecisionsProvider::new(
                    skarn_ai::GeminiDecisionsConfig {
                        base_url: ds.gemini_base_url,
                        model: ds.gemini_model,
                        api_key: key,
                        tier_mode,
                        free_tier_acknowledged: ds.gemini_free_tier_acknowledged,
                    },
                )))
            }
            DecisionProviderKindDto::Custom => {
                let key = self
                    .decision_keys
                    .get(DecisionProviderKindDto::Custom)?
                    .ok_or_else(|| ProtocolErrorDto {
                        code: "missing_decision_provider_key".into(),
                        message:
                            "Custom decision provider API key is not configured in the OS keyring."
                                .into(),
                        retryable: false,
                        ..Default::default()
                    })?;
                self.register_subagent_redaction_key(&key);
                if let Err(err) = skarn_ai::validate_decision_endpoint_url(&ds.custom_endpoint_url)
                {
                    return Err(ProtocolErrorDto {
                        code: "invalid_decision_provider_config".into(),
                        message: err.to_string(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                let auth_header_mode = match ds.custom_auth_header_mode {
                    skarn_settings::CustomAuthHeaderMode::Bearer => {
                        skarn_ai::CustomAuthHeaderMode::Bearer
                    }
                    skarn_settings::CustomAuthHeaderMode::XApiKey => {
                        skarn_ai::CustomAuthHeaderMode::XApiKey
                    }
                };
                Ok(Arc::new(skarn_ai::CustomDecisionProvider::new(
                    skarn_ai::CustomDecisionConfig {
                        endpoint_url: ds.custom_endpoint_url,
                        model_id: ds.custom_model_id,
                        auth_header_mode,
                        api_key: key,
                    },
                )))
            }
        }
    }

    pub(crate) fn build_decision_orchestrator(&self) -> Arc<DecisionOrchestrator> {
        let ds = self.decision_settings();
        let ws_order = self.workspace_provider_order();
        let local_only = self.trust.effective_local_only();
        let mut providers: Vec<Arc<dyn DecisionProvider>> = Vec::new();
        if ds.laya_enabled && ds.laya_profile != LayaInstallProfile::NotNow {
            providers.push(Arc::new(DevMockLayaRuntimeAdapter::new(ds.laya_profile)));
        }
        if !local_only {
            if ds.jev_enabled {
                if let Ok(p) = self.build_decision_provider_for_test(DecisionProviderKindDto::Jev) {
                    providers.push(p);
                }
            }
            if ds.gemini_enabled {
                if let Ok(p) =
                    self.build_decision_provider_for_test(DecisionProviderKindDto::Gemini)
                {
                    providers.push(p);
                }
            }
            if ds.custom_enabled {
                if let Ok(p) =
                    self.build_decision_provider_for_test(DecisionProviderKindDto::Custom)
                {
                    providers.push(p);
                }
            }
        }
        Arc::new(
            DecisionOrchestrator::new(skarn_decision::CalibrationTable::default(), providers)
                .with_preferences(&DecisionProviderPreference {
                    provider_order: ds.provider_order,
                    workspace_override: ws_order,
                }),
        )
    }

    #[cfg(test)]
    pub(crate) fn set_app_data_dir(&self, dir: PathBuf) {
        *self
            .app_data_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = dir.clone();
        self.allow_scratch_store.store(true, Ordering::SeqCst);
        *self
            .checkpoint_store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Arc::new(TurnCheckpointStore::new(dir.join("checkpoints")));
        self.tool_capability_cache
            .configure_cache_path(Some(dir.join("tool-capability-cache.json")));
        self.planes.configure_usage_cache_dir(&dir);
        let sink = Arc::new(DecisionTelemetrySink::with_jsonl_path(
            256,
            dir.join("telemetry").join("decisions.jsonl"),
        ));
        *self
            .telemetry_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = sink;
    }

    pub(crate) fn refresh_workspace_buffers(&self) {
        let hook = self
            .refresh_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Shared atomic handle tracking the live permission mode for running turns
    /// and external execution planes.
    pub(crate) fn live_permission_mode_handle(&self) -> Arc<std::sync::atomic::AtomicU8> {
        Arc::clone(&self.live_permission_mode)
    }

    /// Propagate a validated permission mode change into running turns and the
    /// active session immediately (including mid-turn switches to `Autopilot`).
    pub(crate) fn set_live_permission_mode(&self, mode: AgentModeDto) {
        let perm = permission_mode_from_dto(mode);
        self.live_permission_mode.store(
            skarn_ai::encode_permission_mode(perm),
            std::sync::atomic::Ordering::Release,
        );
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let active_sid = inner.active_session.clone();
        if let Some(sid) = active_sid {
            if let Some(session) = inner.sessions.get_mut(&sid) {
                session.mode = persist_mode(mode);
                session.auto_approve = matches!(mode, AgentModeDto::Autopilot);
            }
        }
    }

    pub(crate) fn revoke_live_trust(&self) {
        self.live_permission_mode.store(
            skarn_ai::encode_permission_mode(PermissionMode::Review),
            std::sync::atomic::Ordering::Release,
        );
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for session in inner.sessions.values_mut() {
                session.auto_approve = false;
                if matches!(session.mode, AgentModeDto::Auto | AgentModeDto::Autopilot) {
                    session.mode = AgentModeDto::Review;
                }
            }
        }
        let tokens: Vec<DecisionCancelToken> = self
            .active_cancel_tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect();
        for token in tokens {
            token.cancel();
        }
    }
}
