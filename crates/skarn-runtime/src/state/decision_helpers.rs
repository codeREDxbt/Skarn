use skarn_protocol::{
    CustomAuthHeaderModeDto, DecisionProviderKindDto, DecisionProviderStatusDto, GeminiTierModeDto,
    LayaHardwareProbeDto, LayaLifecycleStateDto, LayaProfileDto, LayaSelfTestReportDto,
    LayaStatusDto, ProtocolErrorDto, SettingsViewDto,
};
use url::Url;

use crate::sessions::SessionEngine;

use super::settings_helpers::settings_view_with_decisions;
use super::SkarnRuntime;

pub(super) fn laya_profile_from_dto(dto: LayaProfileDto) -> skarn_decision::LayaInstallProfile {
    match dto {
        LayaProfileDto::Recommended => skarn_decision::LayaInstallProfile::Recommended,
        LayaProfileDto::CpuOnly => skarn_decision::LayaInstallProfile::CpuOnly,
        LayaProfileDto::GpuAccelerated => skarn_decision::LayaInstallProfile::GpuAccelerated,
        LayaProfileDto::CustomModel => skarn_decision::LayaInstallProfile::CustomModel,
        LayaProfileDto::NotNow => skarn_decision::LayaInstallProfile::NotNow,
    }
}

pub(super) fn laya_profile_to_dto(profile: skarn_decision::LayaInstallProfile) -> LayaProfileDto {
    match profile {
        skarn_decision::LayaInstallProfile::Recommended => LayaProfileDto::Recommended,
        skarn_decision::LayaInstallProfile::CpuOnly => LayaProfileDto::CpuOnly,
        skarn_decision::LayaInstallProfile::GpuAccelerated => LayaProfileDto::GpuAccelerated,
        skarn_decision::LayaInstallProfile::CustomModel => LayaProfileDto::CustomModel,
        skarn_decision::LayaInstallProfile::NotNow => LayaProfileDto::NotNow,
    }
}

pub(super) fn laya_probe_to_dto(probe: &skarn_decision::LayaHardwareProbe) -> LayaHardwareProbeDto {
    LayaHardwareProbeDto {
        os: probe.os.clone(),
        arch: probe.arch.clone(),
        logical_cpu_cores: probe.logical_cpu_cores,
        total_ram_bytes: probe.total_ram_bytes,
        available_ram_bytes: probe.available_ram_bytes,
        gpu_present: probe.gpu_present,
        gpu_name: probe.gpu_name.clone(),
        free_disk_bytes: probe.free_disk_bytes,
        laya_dir: probe.laya_dir.clone(),
        recommended_profile: laya_profile_to_dto(probe.recommended_profile),
    }
}

pub(super) fn laya_lifecycle_to_dto(
    state: &skarn_decision::LayaLifecycleState,
) -> LayaLifecycleStateDto {
    match state {
        skarn_decision::LayaLifecycleState::NotInstalled => LayaLifecycleStateDto::NotInstalled,
        skarn_decision::LayaLifecycleState::Installing {
            progress_pct,
            stage,
        } => LayaLifecycleStateDto::Installing {
            progress_pct: *progress_pct,
            stage: stage.clone(),
        },
        skarn_decision::LayaLifecycleState::Ready {
            version,
            profile,
            digest,
        } => LayaLifecycleStateDto::Ready {
            version: version.clone(),
            profile: laya_profile_to_dto(*profile),
            digest: digest.clone(),
        },
        skarn_decision::LayaLifecycleState::Failed { reason } => LayaLifecycleStateDto::Failed {
            reason: skarn_decision::scrub_secrets(reason),
        },
    }
}

pub(super) fn laya_status_dto(
    manager: &skarn_decision::LayaLifecycleManager,
    selected_profile: skarn_decision::LayaInstallProfile,
    last_self_test: Option<LayaSelfTestReportDto>,
    include_hardware: bool,
) -> LayaStatusDto {
    let meta = manager.active_metadata();
    let lifecycle = laya_lifecycle_to_dto(&manager.state());
    let hardware = if include_hardware {
        Some(laya_probe_to_dto(
            &skarn_decision::LayaHardwareProbe::probe_in(manager.root()),
        ))
    } else {
        None
    };
    LayaStatusDto {
        lifecycle,
        selected_profile: laya_profile_to_dto(selected_profile),
        active_version: meta.as_ref().map(|m| m.active_version.clone()),
        previous_version: meta.and_then(|m| m.previous_version),
        hardware,
        last_self_test,
    }
}

pub(super) fn build_decision_provider_status_dto(
    ds: &skarn_settings::DecisionProviderSettings,
    sessions: &SessionEngine,
    trust: &crate::workspace::LiveTrustState,
    laya_manager: &skarn_decision::LayaLifecycleManager,
    last_self_test: Option<LayaSelfTestReportDto>,
    include_hardware: bool,
) -> DecisionProviderStatusDto {
    let ws_order = sessions.workspace_provider_order();
    let effective_order = ws_order
        .clone()
        .unwrap_or_else(|| ds.provider_order.clone());
    let keys = sessions.decision_keys();
    DecisionProviderStatusDto {
        laya: laya_status_dto(
            laya_manager,
            ds.laya_profile,
            last_self_test,
            include_hardware,
        ),
        laya_enabled: ds.laya_enabled,
        jev_enabled: ds.jev_enabled,
        jev_model: ds.jev_model.clone(),
        jev_base_url: ds.jev_base_url.clone(),
        jev_key_configured: keys.has_key(DecisionProviderKindDto::Jev),
        gemini_enabled: ds.gemini_enabled,
        gemini_model: ds.gemini_model.clone(),
        gemini_base_url: ds.gemini_base_url.clone(),
        gemini_tier_mode: match ds.gemini_tier_mode {
            skarn_settings::GeminiTierMode::Free => GeminiTierModeDto::Free,
            skarn_settings::GeminiTierMode::Paid => GeminiTierModeDto::Paid,
        },
        gemini_free_tier_acknowledged: ds.gemini_free_tier_acknowledged,
        gemini_key_configured: keys.has_key(DecisionProviderKindDto::Gemini),
        custom_enabled: ds.custom_enabled,
        custom_endpoint_url: ds.custom_endpoint_url.clone(),
        custom_model_id: ds.custom_model_id.clone(),
        custom_auth_header_mode: match ds.custom_auth_header_mode {
            skarn_settings::CustomAuthHeaderMode::Bearer => CustomAuthHeaderModeDto::Bearer,
            skarn_settings::CustomAuthHeaderMode::XApiKey => CustomAuthHeaderModeDto::XApiKey,
        },
        custom_decision_key_configured: keys.has_key(DecisionProviderKindDto::Custom),
        provider_order: ds.provider_order.clone(),
        workspace_provider_order: ws_order,
        effective_provider_order: effective_order,
        effective_local_only: trust.effective_local_only(),
    }
}

pub(super) fn validate_decision_endpoint_url(
    raw: &str,
    label: &str,
) -> Result<String, ProtocolErrorDto> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = Url::parse(trimmed).map_err(|err| ProtocolErrorDto {
        code: "invalid_decision_provider_url".into(),
        message: format!("{label} endpoint URL `{trimmed}` is invalid: {err}"),
        retryable: false,
        ..Default::default()
    })?;
    let host = parsed.host_str().unwrap_or_default();
    let is_loopback = matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]");
    match parsed.scheme() {
        "https" => Ok(trimmed.to_owned()),
        "http" if is_loopback => Ok(trimmed.to_owned()),
        _ => Err(ProtocolErrorDto {
            code: "invalid_decision_provider_url".into(),
            message: format!(
                "{label} endpoint URL `{trimmed}` must use https:// (http:// is allowed only for loopback addresses)."
            ),
            retryable: false,
            ..Default::default()
        }),
    }
}

pub(super) fn normalize_provider_order(ids: &[String]) -> Result<Vec<String>, ProtocolErrorDto> {
    let mut out: Vec<String> = Vec::with_capacity(ids.len());
    for raw in ids {
        let id = raw.trim().to_ascii_lowercase();
        if !matches!(id.as_str(), "laya" | "jev" | "gemini" | "custom") {
            return Err(ProtocolErrorDto {
                code: "invalid_decision_provider_order".into(),
                message: format!(
                    "Unknown decision provider `{id}`. Allowed: laya, jev, gemini, custom."
                ),
                retryable: false,
                ..Default::default()
            });
        }
        if !out.contains(&id) {
            out.push(id);
        }
    }
    if out.is_empty() {
        return Err(ProtocolErrorDto {
            code: "invalid_decision_provider_order".into(),
            message: "Decision provider order cannot be empty.".into(),
            retryable: false,
            ..Default::default()
        });
    }
    Ok(out)
}

pub(super) fn run_blocking_async<F, T>(fut: F) -> T
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build current-thread tokio runtime for blocking decision command");
        rt.block_on(fut)
    })
    .join()
    .expect("decision async command thread panicked")
}

impl SkarnRuntime {
    pub(super) fn current_laya_self_test(&self) -> Option<LayaSelfTestReportDto> {
        self.laya_last_self_test
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(super) fn decision_provider_status(
        &self,
        include_hardware: bool,
    ) -> DecisionProviderStatusDto {
        let ds = self.sessions.decision_settings();
        build_decision_provider_status_dto(
            &ds,
            &self.sessions,
            &self.trust,
            &self.laya_manager,
            self.current_laya_self_test(),
            include_hardware,
        )
    }

    pub(super) fn sync_decision_settings_view(
        &self,
        settings: &skarn_settings::Settings,
    ) -> SettingsViewDto {
        let app_data_dir = self.hot_exit_app_data_dir();
        let next = settings_view_with_decisions(
            settings,
            &self.trust,
            Some(self.sessions.as_ref()),
            Some(self.laya_manager.as_ref()),
            self.current_laya_self_test(),
            Some(app_data_dir.as_path()),
        );
        *self
            .settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = next.clone();
        next
    }

    pub(super) fn refresh_decision_view_in_memory(&self) -> DecisionProviderStatusDto {
        let status = self.decision_provider_status(false);
        let mut view = self
            .settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        view.workspace_trusted = self.trust.is_trusted();
        view.local_only = self.trust.global_local_only();
        view.workspace_local_only = self.trust.workspace_local_only();
        view.effective_local_only = self.trust.effective_local_only();
        view.jev_key_configured = status.jev_key_configured;
        view.gemini_key_configured = status.gemini_key_configured;
        view.custom_decision_key_configured = status.custom_decision_key_configured;
        view.decision_providers = Some(status.clone());
        status
    }
}
