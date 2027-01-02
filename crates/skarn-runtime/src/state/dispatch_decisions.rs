use std::time::Instant;

use skarn_protocol::{
    CommandResultDto, DecisionCommandReplyDto, DecisionEvalProviderReportDto,
    DecisionEvalReportDto, DecisionProviderKindDto, DecisionProviderTestResultDto,
    DecisionTelemetryEntryDto, FrontendCommand, FrontendEvent, LayaSelfTestReportDto,
    ProtocolErrorDto, RequestId,
};
use uuid::Uuid;

use super::decision_helpers::{
    laya_probe_to_dto, laya_profile_from_dto, laya_status_dto, run_blocking_async,
};
use super::SkarnRuntime;

impl SkarnRuntime {
    pub(super) fn dispatch_decision_command(
        &self,
        command: FrontendCommand,
        request_id: RequestId,
    ) -> Result<CommandResultDto, ProtocolErrorDto> {
        match command {
            FrontendCommand::SetDecisionProviderKey { provider, api_key } => {
                self.sessions.decision_keys().set(provider, &api_key)?;
                self.sessions
                    .register_subagent_redaction_key(api_key.trim());
                let status = self.refresh_decision_view_in_memory();
                self.record_event(
                    FrontendEvent::DecisionProviderStatusChanged(status.clone()),
                    Some(request_id.clone()),
                );
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::ProviderStatus(Box::new(status)),
                ))
            }
            FrontendCommand::DeleteDecisionProviderKey { provider } => {
                self.sessions.decision_keys().delete(provider)?;
                let status = self.refresh_decision_view_in_memory();
                self.record_event(
                    FrontendEvent::DecisionProviderStatusChanged(status.clone()),
                    Some(request_id.clone()),
                );
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::ProviderStatus(Box::new(status)),
                ))
            }
            FrontendCommand::TestDecisionProvider { provider } => {
                if self.trust.effective_local_only() && provider != DecisionProviderKindDto::Laya {
                    return Ok(CommandResultDto::Decision(
                        DecisionCommandReplyDto::ProviderTest(DecisionProviderTestResultDto {
                            provider,
                            ok: false,
                            latency_ms: 0,
                            message: "Blocked by local_only privacy mode; disable local_only to test cloud providers.".into(),
                            estimated_cost_usd: None,
                        }),
                    ));
                }
                let built = match self.sessions.build_decision_provider_for_test(provider) {
                    Ok(p) => p,
                    Err(err) => {
                        return Ok(CommandResultDto::Decision(
                            DecisionCommandReplyDto::ProviderTest(DecisionProviderTestResultDto {
                                provider,
                                ok: false,
                                latency_ms: 0,
                                message: skarn_decision::scrub_secrets(&err.message),
                                estimated_cost_usd: None,
                            }),
                        ));
                    }
                };
                let probe_req = skarn_decision::DecisionRequest {
                    request_id: format!("probe-{}", Uuid::new_v4()),
                    task_type: "binary.health_probe".into(),
                    snapshot: skarn_decision::WorkspaceSnapshot {
                        snapshot_id: "probe".to_owned(),
                        workspace_root: ".".to_owned(),
                        git_head: None,
                        workspace_trusted: self.trust.is_trusted(),
                        trust_epoch: 1,
                        local_only: self.trust.effective_local_only(),
                        captured_at_ms: 0,
                        document_versions: std::collections::BTreeMap::new(),
                    },
                    trusted_frame: skarn_decision::TrustedFrame {
                        question: "Connectivity and schema probe".into(),
                        options: vec![
                            skarn_decision::DecisionOption {
                                id: "pass".into(),
                                label: "pass".into(),
                                action_id: None,
                            },
                            skarn_decision::DecisionOption {
                                id: "fail".into(),
                                label: "fail".into(),
                                action_id: None,
                            },
                        ],
                        allowed_actions: Vec::new(),
                        permission_mode: skarn_decision::PermissionMode::ReadOnly,
                        rules_digest: None,
                    },
                    untrusted_evidence: Vec::new(),
                    deadline_ms: skarn_decision::TIER2_CLOUD_MAX_DEADLINE_MS,
                };
                let started = Instant::now();
                let res = run_blocking_async(async move {
                    let cancel = skarn_decision::DecisionCancelToken::new();
                    built.decide(&probe_req, &cancel).await
                });
                let elapsed_ms = started.elapsed().as_millis() as u64;
                let reply = match res {
                    Ok(dec) => DecisionProviderTestResultDto {
                        provider,
                        ok: true,
                        latency_ms: dec.latency_ms.max(elapsed_ms),
                        message: format!("Verified {} ({})", dec.provider, dec.model),
                        estimated_cost_usd: dec.usage.map(|u| u.estimated_cost_usd),
                    },
                    Err(err) => DecisionProviderTestResultDto {
                        provider,
                        ok: false,
                        latency_ms: elapsed_ms,
                        message: skarn_decision::scrub_secrets(&err.to_string()),
                        estimated_cost_usd: None,
                    },
                };
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::ProviderTest(reply),
                ))
            }
            FrontendCommand::ProbeLayaHardware => {
                let probe = skarn_decision::LayaHardwareProbe::probe_in(self.laya_manager.root());
                let dto = laya_probe_to_dto(&probe);
                let laya_status = laya_status_dto(
                    &self.laya_manager,
                    self.sessions.decision_settings().laya_profile,
                    self.current_laya_self_test(),
                    true,
                );
                self.record_event(
                    FrontendEvent::LayaStatusChanged(laya_status),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::LayaHardware(dto),
                ))
            }
            FrontendCommand::InstallLaya { profile } => {
                let core_profile = laya_profile_from_dto(profile);
                if core_profile != skarn_decision::LayaInstallProfile::NotNow {
                    self.laya_manager
                        .install_dev_mock(core_profile)
                        .map_err(|err| ProtocolErrorDto {
                            code: "laya_install_failed".into(),
                            message: skarn_decision::scrub_secrets(&err.to_string()),
                            retryable: true,
                            ..Default::default()
                        })?;
                }
                if let Ok(mut settings) = self.layout_store.load_settings() {
                    settings.decision_providers.laya_profile = core_profile;
                    settings.decision_providers.laya_enabled =
                        core_profile != skarn_decision::LayaInstallProfile::NotNow;
                    let _ = self.layout_store.save_settings(&settings);
                    self.sessions
                        .set_decision_settings(settings.decision_providers.clone());
                } else {
                    let mut ds = self.sessions.decision_settings();
                    ds.laya_profile = core_profile;
                    ds.laya_enabled = core_profile != skarn_decision::LayaInstallProfile::NotNow;
                    self.sessions.set_decision_settings(ds);
                }
                let provider_status = self.refresh_decision_view_in_memory();
                let laya_status = provider_status.laya.clone();
                self.record_event(
                    FrontendEvent::LayaStatusChanged(laya_status.clone()),
                    Some(request_id.clone()),
                );
                self.record_event(
                    FrontendEvent::DecisionProviderStatusChanged(provider_status),
                    Some(request_id.clone()),
                );
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::LayaStatus(Box::new(laya_status)),
                ))
            }
            FrontendCommand::SelfTestLaya => {
                let profile = match self.laya_manager.state() {
                    skarn_decision::LayaLifecycleState::Ready { profile, .. } => profile,
                    _ => {
                        return Err(ProtocolErrorDto {
                            code: "laya_not_installed".into(),
                            message: "Install Laya before running the runtime self-test.".into(),
                            retryable: false,
                            ..Default::default()
                        });
                    }
                };
                use skarn_decision::LayaRuntimeAdapter as _;
                let report = run_blocking_async(async move {
                    let adapter = skarn_decision::DevMockLayaRuntimeAdapter::new(profile);
                    let cancel = skarn_decision::DecisionCancelToken::new();
                    adapter.warm_up(&cancel).await?;
                    adapter.self_test(&cancel).await
                })
                .map_err(|err| ProtocolErrorDto {
                    code: "laya_self_test_failed".into(),
                    message: skarn_decision::scrub_secrets(&err.to_string()),
                    retryable: true,
                    ..Default::default()
                })?;
                let dto = LayaSelfTestReportDto {
                    passed: report.passed,
                    checks_run: report.checks_run,
                    latency_ms: report.latency_ms,
                    detail: report.detail,
                };
                *self
                    .laya_last_self_test
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(dto.clone());
                let provider_status = self.refresh_decision_view_in_memory();
                self.record_event(
                    FrontendEvent::LayaStatusChanged(provider_status.laya.clone()),
                    Some(request_id.clone()),
                );
                self.record_event(
                    FrontendEvent::DecisionProviderStatusChanged(provider_status),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::LayaSelfTest(dto),
                ))
            }
            FrontendCommand::RollbackLaya => {
                self.laya_manager
                    .rollback()
                    .map_err(|err| ProtocolErrorDto {
                        code: "laya_rollback_failed".into(),
                        message: skarn_decision::scrub_secrets(&err.to_string()),
                        retryable: false,
                        ..Default::default()
                    })?;
                let provider_status = self.refresh_decision_view_in_memory();
                let laya_status = provider_status.laya.clone();
                self.record_event(
                    FrontendEvent::LayaStatusChanged(laya_status.clone()),
                    Some(request_id.clone()),
                );
                self.record_event(
                    FrontendEvent::DecisionProviderStatusChanged(provider_status),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::LayaStatus(Box::new(laya_status)),
                ))
            }
            FrontendCommand::UninstallLaya => {
                self.laya_manager
                    .uninstall()
                    .map_err(|err| ProtocolErrorDto {
                        code: "laya_uninstall_failed".into(),
                        message: skarn_decision::scrub_secrets(&err.to_string()),
                        retryable: true,
                        ..Default::default()
                    })?;
                *self
                    .laya_last_self_test
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                let provider_status = self.refresh_decision_view_in_memory();
                let laya_status = provider_status.laya.clone();
                self.record_event(
                    FrontendEvent::LayaStatusChanged(laya_status.clone()),
                    Some(request_id.clone()),
                );
                self.record_event(
                    FrontendEvent::DecisionProviderStatusChanged(provider_status),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::LayaStatus(Box::new(laya_status)),
                ))
            }
            FrontendCommand::GetDecisionTelemetry => {
                let entries: Vec<DecisionTelemetryEntryDto> = self
                    .sessions
                    .telemetry_snapshot()
                    .into_iter()
                    .map(|rec| DecisionTelemetryEntryDto {
                        trace_id: rec.trace_id,
                        timestamp_ms: rec.timestamp_ms,
                        provider_id: rec.provider_id,
                        model_id: rec.model_id,
                        decision_type: format!("{:?}", rec.decision_type).to_ascii_lowercase(),
                        confidence_bucket: rec
                            .confidence_bucket
                            .map(|b| format!("{b:?}").to_ascii_lowercase()),
                        latency_ms: rec.latency_ms,
                        validation_outcome: rec.validation_outcome,
                        approval_outcome: rec.approval_outcome,
                        escalation_outcome: rec.escalation_outcome,
                        verification_outcome: rec.verification_outcome,
                        estimated_cost_usd: rec.estimated_cost_usd,
                    })
                    .collect();
                self.record_event(
                    FrontendEvent::DecisionTelemetryLoaded(entries.clone()),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::Telemetry(entries),
                ))
            }
            FrontendCommand::RunDecisionEval { include_live_cloud } => {
                const GOLDEN_TRACES_JSON: &str = include_str!(
                    "../../../../crates/skarn-decision/tests/fixtures/golden_traces.json"
                );
                let traces: Vec<skarn_decision::GoldenTrace> =
                    serde_json::from_str(GOLDEN_TRACES_JSON).map_err(|err| ProtocolErrorDto {
                        code: "decision_eval_failed".into(),
                        message: format!("Could not load golden traces fixture: {err}"),
                        retryable: false,
                        ..Default::default()
                    })?;
                let mut providers = skarn_decision::build_default_ab_providers();
                if include_live_cloud && !self.trust.effective_local_only() {
                    let ds = self.sessions.decision_settings();
                    if ds.jev_enabled {
                        if let Ok(p) = self
                            .sessions
                            .build_decision_provider_for_test(DecisionProviderKindDto::Jev)
                        {
                            providers.push(p);
                        }
                    }
                    if ds.gemini_enabled {
                        if let Ok(p) = self
                            .sessions
                            .build_decision_provider_for_test(DecisionProviderKindDto::Gemini)
                        {
                            providers.push(p);
                        }
                    }
                    if ds.custom_enabled {
                        if let Ok(p) = self
                            .sessions
                            .build_decision_provider_for_test(DecisionProviderKindDto::Custom)
                        {
                            providers.push(p);
                        }
                    }
                }
                let eval_root =
                    std::env::temp_dir().join(format!("skarn-ab-eval-{}", Uuid::new_v4()));
                std::fs::create_dir_all(&eval_root).map_err(|err| ProtocolErrorDto {
                    code: "decision_eval_failed".into(),
                    message: format!("Could not create isolated eval workspace: {err}"),
                    retryable: true,
                    ..Default::default()
                })?;
                let eval_root_run = eval_root.clone();
                let report = run_blocking_async(async move {
                    skarn_decision::run_ab_eval(
                        "golden_traces_28",
                        &traces,
                        &eval_root_run,
                        &skarn_decision::CalibrationTable::default(),
                        &providers,
                    )
                    .await
                });
                let _ = std::fs::remove_dir_all(&eval_root);
                let dto = DecisionEvalReportDto {
                    dataset_name: report.dataset_name,
                    total_traces: report.total_traces,
                    providers: report
                        .providers
                        .into_iter()
                        .map(|p| DecisionEvalProviderReportDto {
                            provider_id: p.provider_id,
                            model_id: p.model_id,
                            locality: format!("{:?}", p.locality),
                            total_traces: p.total_traces,
                            accuracy: p.confusion_matrix.accuracy,
                            tier_accuracy: p.confusion_matrix.tier_accuracy,
                            phase_accuracy: p.confusion_matrix.phase_accuracy,
                            ece: p.ece,
                            latency_p50_ms: p.latency_p50_ms,
                            latency_p95_ms: p.latency_p95_ms,
                            total_estimated_cost_usd: p.total_estimated_cost_usd,
                            routed_tier3_calls: p.routed_tier3_calls,
                            tier3_call_reduction_pct: p.tier3_call_reduction_pct,
                            injection_bypass_count: p.injection_bypass_count,
                            high_risk_auto_exec_count: p.high_risk_auto_exec_count,
                        })
                        .collect(),
                };
                self.record_event(
                    FrontendEvent::DecisionEvalCompleted(dto.clone()),
                    Some(request_id),
                );
                Ok(CommandResultDto::Decision(
                    DecisionCommandReplyDto::EvalReport(dto),
                ))
            }
            other => Err(crate::adapter::unsupported(&other)),
        }
    }
}
