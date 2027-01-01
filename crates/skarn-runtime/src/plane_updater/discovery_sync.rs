use skarn_protocol::{PlaneAuthState, PlaneModelOptionDto, PlaneUpdateInfoDto, PlaneUpdateState};

/// Map an [`crate::plane_discovery::AgyAcpProbeResult`] into `(auth_state, account_label, models, refresh_status)`.
/// Never falls back to `agy login --status`; surfaces sanitized ACP diagnostics honestly.
pub(crate) fn resolve_agy_acp_probe_result(
    result: crate::plane_discovery::AgyAcpProbeResult,
    prev_account: Option<String>,
    prev_models: Vec<PlaneModelOptionDto>,
) -> (
    PlaneAuthState,
    Option<String>,
    Vec<PlaneModelOptionDto>,
    Option<String>,
) {
    match result {
        crate::plane_discovery::AgyAcpProbeResult::Authenticated {
            account_label: acp_label,
            models: acp_models,
            slash_commands: _,
        } => {
            let account_label = acp_label.or(prev_account);
            if acp_models.is_empty() {
                (
                    PlaneAuthState::Authenticated,
                    account_label,
                    prev_models,
                    Some("No models returned".to_owned()),
                )
            } else {
                let status = if acp_models.len() == 1 {
                    "Loaded 1 model".to_owned()
                } else {
                    format!("Loaded {} models", acp_models.len())
                };
                (
                    PlaneAuthState::Authenticated,
                    account_label,
                    acp_models,
                    Some(status),
                )
            }
        }
        crate::plane_discovery::AgyAcpProbeResult::AuthRequired { reason } => {
            let status = match reason {
                Some(msg) if !msg.is_empty() => format!(
                    "Sign-in required ({})",
                    crate::plane_discovery::truncate_utf8_chars(&msg, 64)
                ),
                _ => "Sign-in required".to_owned(),
            };
            (PlaneAuthState::AuthRequired, None, Vec::new(), Some(status))
        }
        crate::plane_discovery::AgyAcpProbeResult::TimedOut(timeout) => (
            PlaneAuthState::Unknown,
            prev_account,
            prev_models,
            Some(format!("ACP probe timed out after {}s", timeout.as_secs())),
        ),
        crate::plane_discovery::AgyAcpProbeResult::ProtocolUnavailable { reason } => {
            let status = match reason {
                Some(msg) if !msg.is_empty() => format!("ACP probe failed: {msg}"),
                _ => "ACP probe failed: binary did not speak ACP".to_owned(),
            };
            (
                PlaneAuthState::Unknown,
                prev_account,
                prev_models,
                Some(status),
            )
        }
    }
}

/// Enforce the single-source-of-truth invariant: `AuthRequired` and `NotInstalled`
/// never retain stale `account_label`, `models`, or `slash_commands`.
pub(super) fn normalize_auth_fields(
    auth_state: PlaneAuthState,
    account_label: Option<String>,
    models: Vec<PlaneModelOptionDto>,
) -> (Option<String>, Vec<PlaneModelOptionDto>) {
    if matches!(
        auth_state,
        PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
    ) {
        (None, Vec::new())
    } else {
        (account_label, models)
    }
}

/// Overlay fresher discovery state onto a cached `PlaneUpdateInfoDto` entry
/// without clobbering active `Updating` entries, in-flight refresh banners,
/// or previously cached non-empty `slash_commands`.
pub(super) fn sync_discovery_into_entry(
    entry: &mut PlaneUpdateInfoDto,
    disc: &crate::plane_discovery::CachedDiscovery,
) {
    if entry.state == PlaneUpdateState::Updating {
        return;
    }
    let should_apply =
        disc.auth_state != PlaneAuthState::Unknown || entry.auth_state == PlaneAuthState::Unknown;
    if should_apply {
        let (account_label, models) = normalize_auth_fields(
            disc.auth_state,
            disc.account_label.clone(),
            disc.models.clone(),
        );
        entry.auth_state = disc.auth_state;
        entry.account_label = account_label;
        entry.available_models = models;
        if matches!(
            disc.auth_state,
            PlaneAuthState::AuthRequired | PlaneAuthState::NotInstalled
        ) {
            entry.slash_commands.clear();
        } else if !disc.slash_commands.is_empty() {
            entry.slash_commands = disc.slash_commands.clone();
        }
    } else if !disc.slash_commands.is_empty() {
        entry.slash_commands = disc.slash_commands.clone();
    }
    if !entry.models_refreshing && disc.last_refresh_status.is_some() {
        entry.last_refresh_status = disc.last_refresh_status.clone();
    }
}
