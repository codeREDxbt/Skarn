//! Antigravity ACP usage probing, quota JSON parsing, and tier fallbacks.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use skarn_protocol::{
    FrontendEvent, PlaneAuthState, PlaneId, PlaneKind, PlaneUsageSnapshotDto, PlaneUsageStatus,
    UsageGroupDto, UsageWindowDto,
};

use crate::cli_process::{
    canonical_cwd_path, looks_like_auth_error, run_bounded_cli_probe, sanitize_diagnostic_text,
};
use crate::plane_usage::{
    classify_window_name, format_credits_label, now_epoch_secs, parse_timestamp_epoch_secs,
    window_short_label, window_sort_rank, MAX_USAGE_PROBE_BYTES, USAGE_CACHE_TTL,
};

use super::{resolve_acp_launch_args_and_env, AcpPlaneSpec, AcpShared};

/// Wall-clock timeout for `agy usage --json` (live Windows cold calls take ~7s,
/// exceeding the generic 5s `USAGE_PROBE_TIMEOUT`).
pub const AGY_USAGE_PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// Honest note shown when an authenticated isolated Antigravity ACP profile
/// exposes plan/tier metadata (e.g. `Google AI Pro · Trial`) without percentage
/// quota windows (`agy usage` lacks `--gemini-dir` / `--app-data-dir` in v1.6.5).
pub const ANTIGRAVITY_ISOLATED_USAGE_NOTE: &str = "Quota meter unavailable in isolated ACP mode";

pub(super) fn cached_discovery_entry(
    shared: &AcpShared,
    plane_id: &PlaneId,
) -> Option<crate::plane_discovery::CachedDiscovery> {
    let cache = shared
        .discovery_cache
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()?;
    cache.get(plane_id)
}

pub(super) fn isolated_acp_tier_fallback(
    plane_id: &PlaneId,
    account_label: Option<String>,
    updated_at_epoch_secs: Option<i64>,
) -> PlaneUsageSnapshotDto {
    let plan_label = account_label
        .and_then(|s| crate::plane_discovery::sanitize_account_label(&s))
        .filter(|s| s != "Google OAuth (isolated)");
    PlaneUsageSnapshotDto {
        plane_id: plane_id.clone(),
        status: PlaneUsageStatus::Unavailable,
        groups: Vec::new(),
        credits_label: None,
        plan_label,
        updated_at_epoch_secs,
        note: Some(ANTIGRAVITY_ISOLATED_USAGE_NOTE.to_owned()),
    }
}

pub(super) fn guard_authenticated_usage_snapshot(
    shared: &AcpShared,
    plane_id: &PlaneId,
    snap: PlaneUsageSnapshotDto,
) -> PlaneUsageSnapshotDto {
    if snap.status == PlaneUsageStatus::AuthRequired {
        if let Some(entry) = cached_discovery_entry(shared, plane_id) {
            if entry.auth_state == PlaneAuthState::Authenticated {
                return isolated_acp_tier_fallback(
                    plane_id,
                    entry.account_label,
                    snap.updated_at_epoch_secs,
                );
            }
        }
    }
    snap
}

fn parse_usage_groups_and_credits(
    data: &Value,
) -> (Vec<UsageGroupDto>, Option<String>, Option<String>) {
    let raw_groups = data.get("groups").and_then(Value::as_array);
    let mut groups = Vec::new();
    if let Some(arr) = raw_groups {
        for group_val in arr {
            let Some(g_obj) = group_val.as_object() else {
                continue;
            };
            let name = g_obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let mut windows = Vec::new();
            if let Some(buckets) = g_obj.get("buckets").and_then(Value::as_array) {
                for bucket in buckets {
                    let Some(b_obj) = bucket.as_object() else {
                        continue;
                    };
                    let remaining_percent = if let Some(rem) = b_obj
                        .get("remaining_percent")
                        .or_else(|| b_obj.get("remainingPercent"))
                        .and_then(Value::as_f64)
                        .filter(|n| n.is_finite())
                    {
                        (rem as f32).clamp(0.0, 100.0)
                    } else if let Some(frac) = b_obj
                        .get("remaining_fraction")
                        .or_else(|| b_obj.get("remainingFraction"))
                        .and_then(Value::as_f64)
                        .filter(|n| n.is_finite())
                    {
                        if frac <= 1.0 {
                            (frac as f32 * 100.0).clamp(0.0, 100.0)
                        } else {
                            (frac as f32).clamp(0.0, 100.0)
                        }
                    } else if let Some(used) = b_obj
                        .get("used_percent")
                        .or_else(|| b_obj.get("usedPercent"))
                        .and_then(Value::as_f64)
                        .filter(|n| n.is_finite())
                    {
                        (100.0 - used as f32).clamp(0.0, 100.0)
                    } else if let Some(util) = b_obj
                        .get("utilization")
                        .and_then(Value::as_f64)
                        .filter(|n| n.is_finite())
                    {
                        if util <= 1.0 {
                            ((1.0 - util as f32) * 100.0).clamp(0.0, 100.0)
                        } else {
                            (100.0 - util as f32).clamp(0.0, 100.0)
                        }
                    } else {
                        continue;
                    };
                    let window_raw = b_obj
                        .get("window")
                        .or_else(|| b_obj.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let duration_mins = b_obj
                        .get("duration_mins")
                        .or_else(|| b_obj.get("windowDurationMins"))
                        .and_then(Value::as_u64)
                        .map(|m| m.min(u32::MAX as u64) as u32);
                    let kind = classify_window_name(window_raw, duration_mins);
                    let resets_at = b_obj
                        .get("resets_at")
                        .or_else(|| b_obj.get("resetsAt"))
                        .or_else(|| b_obj.get("reset_time"))
                        .or_else(|| b_obj.get("resetTime"))
                        .and_then(parse_timestamp_epoch_secs);
                    let status = b_obj
                        .get("status")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    windows.push(UsageWindowDto::new(
                        kind,
                        window_short_label(kind),
                        remaining_percent,
                        resets_at,
                        status,
                    ));
                }
            }
            windows.sort_by_key(|w| window_sort_rank(w.kind));
            if !windows.is_empty() {
                groups.push(UsageGroupDto { name, windows });
            }
        }
    }

    let credits_label = data
        .get("credits")
        .or_else(|| data.get("ai_credits"))
        .or_else(|| data.get("aiCredits"))
        .and_then(format_credits_label);
    let plan_label = data
        .get("plan")
        .or_else(|| data.get("plan_type"))
        .or_else(|| data.get("planType"))
        .and_then(Value::as_str)
        .and_then(crate::plane_discovery::sanitize_account_label);
    (groups, credits_label, plan_label)
}

/// Extract a secret-free usage/tier snapshot from an authenticated Antigravity
/// ACP `session/new` JSON result (`_meta.antigravity`).
///
/// Parses real quota `groups`/`credits` if a newer `agy acp` emits them under
/// `_meta.antigravity`, `_meta.antigravity.usage`, or `_meta.antigravity.quota`.
/// Otherwise (as in `agy v1.6.5`), exposes the sanitized tier name in
/// `plan_label` with [`PlaneUsageStatus::Unavailable`] and
/// [`ANTIGRAVITY_ISOLATED_USAGE_NOTE`] — never `AuthRequired`.
pub fn parse_antigravity_acp_meta_usage(
    plane_id: &PlaneId,
    session_new_result: &Value,
    updated_at_epoch_secs: i64,
) -> PlaneUsageSnapshotDto {
    let tier_label = crate::plane_discovery::extract_acp_tier_name(session_new_result);
    let meta = session_new_result.pointer("/_meta/antigravity");

    let mut groups = Vec::new();
    let mut credits_label = None;
    let mut plan_label = tier_label;

    if let Some(meta_val) = meta {
        for candidate in [Some(meta_val), meta_val.get("usage"), meta_val.get("quota")]
            .into_iter()
            .flatten()
        {
            let (cand_groups, cand_credits, cand_plan) = parse_usage_groups_and_credits(candidate);
            if groups.is_empty() && !cand_groups.is_empty() {
                groups = cand_groups;
            }
            if credits_label.is_none() {
                credits_label = cand_credits;
            }
            if plan_label.is_none() {
                plan_label = cand_plan;
            }
        }
    }

    if !groups.is_empty() {
        PlaneUsageSnapshotDto {
            plane_id: plane_id.clone(),
            status: PlaneUsageStatus::Available,
            groups,
            credits_label,
            plan_label,
            updated_at_epoch_secs: Some(updated_at_epoch_secs),
            note: None,
        }
    } else {
        PlaneUsageSnapshotDto {
            plane_id: plane_id.clone(),
            status: PlaneUsageStatus::Unavailable,
            groups: Vec::new(),
            credits_label,
            plan_label,
            updated_at_epoch_secs: Some(updated_at_epoch_secs),
            note: Some(ANTIGRAVITY_ISOLATED_USAGE_NOTE.to_owned()),
        }
    }
}

/// Parse the JSON stdout emitted by unmodified `agy usage --json`.
///
/// Handles `remaining_percent` / `used_percent` / `utilization` bucket schemas
/// and returns `PlaneUsageStatus::Unsupported` cleanly for API-key sessions or
/// non-JSON outputs without panicking.
pub fn parse_antigravity_usage_json(
    plane_id: &PlaneId,
    stdout: &str,
    updated_at_epoch_secs: i64,
) -> PlaneUsageSnapshotDto {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return PlaneUsageSnapshotDto::unsupported(plane_id.clone(), "API key / external quota");
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return PlaneUsageSnapshotDto::unsupported(plane_id.clone(), "API key / external quota");
    };
    let Some(obj) = val.as_object() else {
        return PlaneUsageSnapshotDto::unsupported(plane_id.clone(), "API key / external quota");
    };

    if let Some(status) = obj.get("status").and_then(Value::as_str) {
        let upper = status.trim().to_ascii_uppercase();
        if upper != "SUCCESS" {
            let msg = obj
                .get("message")
                .or_else(|| obj.get("error"))
                .or_else(|| val.pointer("/command/message"))
                .or_else(|| val.pointer("/command/error"))
                .and_then(|v| {
                    v.as_str()
                        .or_else(|| v.get("message").and_then(Value::as_str))
                })
                .unwrap_or("");
            if matches!(upper.as_str(), "AUTH_REQUIRED" | "UNAUTHENTICATED")
                || looks_like_auth_error(msg)
            {
                return PlaneUsageSnapshotDto {
                    plane_id: plane_id.clone(),
                    status: PlaneUsageStatus::AuthRequired,
                    groups: Vec::new(),
                    credits_label: None,
                    plan_label: None,
                    updated_at_epoch_secs: Some(updated_at_epoch_secs),
                    note: Some("Run `agy acp --login` to view quota".to_owned()),
                };
            }
            let lower_msg = msg.to_ascii_lowercase();
            if lower_msg.contains("api key")
                || lower_msg.contains("api_key")
                || lower_msg.contains("unsupported")
                || lower_msg.contains("not available")
            {
                return PlaneUsageSnapshotDto::unsupported(
                    plane_id.clone(),
                    "API key / external quota",
                );
            }
            return PlaneUsageSnapshotDto {
                plane_id: plane_id.clone(),
                status: PlaneUsageStatus::Unavailable,
                groups: Vec::new(),
                credits_label: None,
                plan_label: None,
                updated_at_epoch_secs: Some(updated_at_epoch_secs),
                note: Some(if msg.is_empty() {
                    "Usage unavailable".to_owned()
                } else {
                    sanitize_diagnostic_text(msg)
                }),
            };
        }
    }

    let data = val
        .pointer("/command/data")
        .or_else(|| val.get("data"))
        .unwrap_or(&val);
    let (groups, credits_label, plan_label) = parse_usage_groups_and_credits(data);

    if groups.is_empty() {
        return PlaneUsageSnapshotDto::unsupported(plane_id.clone(), "API key / external quota");
    }

    PlaneUsageSnapshotDto {
        plane_id: plane_id.clone(),
        status: PlaneUsageStatus::Available,
        groups,
        credits_label,
        plan_label,
        updated_at_epoch_secs: Some(updated_at_epoch_secs),
        note: None,
    }
}

async fn run_agy_usage_cli_probe(
    plane_id: &PlaneId,
    executable: &Path,
    cwd: &Path,
    merged_env: &[(String, String)],
    now: i64,
) -> PlaneUsageSnapshotDto {
    let args = vec!["usage".to_owned(), "--json".to_owned()];
    let env_refs: Vec<(&str, &str)> = merged_env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let probe_res = run_bounded_cli_probe(
        executable,
        &args,
        &canonical_cwd_path(cwd),
        &env_refs,
        AGY_USAGE_PROBE_TIMEOUT,
        MAX_USAGE_PROBE_BYTES,
    )
    .await;

    match probe_res {
        Ok(out) if out.timed_out => PlaneUsageSnapshotDto {
            plane_id: plane_id.clone(),
            status: PlaneUsageStatus::Unavailable,
            groups: Vec::new(),
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: Some(now),
            note: Some("Usage check timed out".to_owned()),
        },
        Ok(out) if !out.success => {
            if !out.stdout.trim().is_empty() && out.stdout.trim_start().starts_with('{') {
                parse_antigravity_usage_json(plane_id, &out.stdout, now)
            } else if looks_like_auth_error(&out.stderr) {
                PlaneUsageSnapshotDto {
                    plane_id: plane_id.clone(),
                    status: PlaneUsageStatus::AuthRequired,
                    groups: Vec::new(),
                    credits_label: None,
                    plan_label: None,
                    updated_at_epoch_secs: Some(now),
                    note: Some("Run `agy acp --login` to view quota".to_owned()),
                }
            } else {
                PlaneUsageSnapshotDto::unsupported(plane_id.clone(), "API key / external quota")
            }
        }
        Ok(out) => parse_antigravity_usage_json(plane_id, &out.stdout, now),
        Err(err) => PlaneUsageSnapshotDto {
            plane_id: plane_id.clone(),
            status: PlaneUsageStatus::Error,
            groups: Vec::new(),
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: Some(now),
            note: Some(sanitize_diagnostic_text(&format!(
                "Usage probe failed: {err}"
            ))),
        },
    }
}

pub(super) fn spawn_agy_usage_probe(
    spec: AcpPlaneSpec,
    shared: Arc<AcpShared>,
    log: Arc<crate::state::EventLog>,
    force: bool,
    workspace_root: Option<PathBuf>,
) {
    if spec.kind != PlaneKind::AntigravityAcp {
        return;
    }
    let app_data_dir = shared
        .app_data_dir
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let current_source_fp = app_data_dir.as_deref().and_then(|root| {
        let profile = crate::plane_discovery::antigravity_profile_paths(root);
        crate::plane_discovery::antigravity_source_token_fingerprint(&profile)
    });
    {
        let mut usage = shared.usage.lock().unwrap_or_else(|p| p.into_inner());
        let source_unchanged =
            app_data_dir.is_none() || usage.last_source_fingerprint == current_source_fp;
        if !force && source_unchanged {
            if let Some(last) = usage.last_probed_at {
                if last.elapsed() < USAGE_CACHE_TTL {
                    if let Some(snap) = usage.last_snapshot.clone() {
                        drop(usage);
                        let guarded = guard_authenticated_usage_snapshot(&shared, &spec.id, snap);
                        log.record(FrontendEvent::PlaneUsageUpdated { snapshot: guarded }, None);
                    }
                    return;
                }
            }
        }
        if usage.in_flight {
            return;
        }
        usage.in_flight = true;
    }

    // NEVER read vendor OAuth token contents; `agy` owns its credentials in
    // OS Keychain / Credential Manager or Skarn's isolated profile (`usage-home`
    // only performs a metadata-gated raw byte copy).
    let Some((executable, base_args)) = spec.resolve_candidate() else {
        let mut usage = shared.usage.lock().unwrap_or_else(|p| p.into_inner());
        usage.in_flight = false;
        let snap =
            PlaneUsageSnapshotDto::unavailable(spec.id.clone(), "Antigravity CLI not installed");
        usage.last_snapshot = Some(snap.clone());
        drop(usage);
        log.record(FrontendEvent::PlaneUsageUpdated { snapshot: snap }, None);
        return;
    };

    let cwd = workspace_root
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);

    crate::async_rt::spawn(async move {
        let now = now_epoch_secs();
        let mut probed_source_fp = current_source_fp;
        let snapshot = if let Some(ref root) = app_data_dir {
            let profile = crate::plane_discovery::antigravity_profile_paths(root);
            let _ = crate::plane_discovery::ensure_antigravity_profile_dirs(&profile);
            let cached_before = cached_discovery_entry(&shared, &spec.id);
            let prev_plan_label = shared
                .usage
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .last_snapshot
                .as_ref()
                .and_then(|s| s.plan_label.clone());
            let known_plan_label = cached_before
                .as_ref()
                .and_then(|e| e.account_label.clone())
                .and_then(|s| crate::plane_discovery::sanitize_account_label(&s))
                .filter(|s| s != "Google OAuth (isolated)")
                .or(prev_plan_label.clone());
            let synced = crate::plane_discovery::sync_antigravity_usage_home(&profile, false)
                .unwrap_or(false);
            probed_source_fp =
                crate::plane_discovery::antigravity_source_token_fingerprint(&profile);

            if synced {
                let usage_env = crate::plane_discovery::merge_env_overrides(
                    crate::plane_discovery::antigravity_usage_home_env(&profile),
                    &spec.fixed_env,
                );
                let mut cli_snap =
                    run_agy_usage_cli_probe(&spec.id, &executable, &cwd, &usage_env, now).await;
                if cli_snap.status == PlaneUsageStatus::AuthRequired
                    && crate::plane_discovery::sync_antigravity_usage_home(&profile, true)
                        .unwrap_or(false)
                {
                    probed_source_fp =
                        crate::plane_discovery::antigravity_source_token_fingerprint(&profile);
                    cli_snap =
                        run_agy_usage_cli_probe(&spec.id, &executable, &cwd, &usage_env, now).await;
                }
                if cli_snap.status == PlaneUsageStatus::Available
                    || (cli_snap.status == PlaneUsageStatus::Unavailable
                        && cli_snap.note.as_deref() == Some("Usage check timed out"))
                {
                    if cli_snap.plan_label.is_none() {
                        cli_snap.plan_label = known_plan_label;
                    }
                    cli_snap
                } else {
                    isolated_acp_tier_fallback(&spec.id, known_plan_label, Some(now))
                }
            } else {
                // No isolated file token present yet: fall back to the zero-token ACP
                // probe for `_meta.antigravity` tier/quota metadata and live discovery.
                let (launch_args, merged_env) =
                    resolve_acp_launch_args_and_env(&spec, Some(root.as_path()), &base_args);
                let env_refs: Vec<(&str, &str)> = merged_env
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                let (probe_res, session_result) =
                    crate::plane_discovery::probe_antigravity_acp_with_session_result_in_cwd(
                        &executable,
                        &launch_args,
                        &env_refs,
                        Some(cwd.as_path()),
                        crate::plane_discovery::MODEL_DISCOVERY_TIMEOUT,
                    )
                    .await;
                match probe_res {
                    crate::plane_discovery::AgyAcpProbeResult::Authenticated {
                        account_label,
                        models,
                        slash_commands,
                    } => {
                        if let Some(cache) = shared
                            .discovery_cache
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone()
                        {
                            cache.set_auth_state(&spec.id, PlaneAuthState::Authenticated);
                            cache.set_account_label(&spec.id, account_label.clone());
                            if !models.is_empty() {
                                cache.set_models(&spec.id, models);
                            }
                            if !slash_commands.is_empty() {
                                cache.set_slash_commands(&spec.id, slash_commands);
                            }
                        }
                        match session_result {
                            Some(val) => parse_antigravity_acp_meta_usage(&spec.id, &val, now),
                            None => isolated_acp_tier_fallback(
                                &spec.id,
                                account_label.or(prev_plan_label),
                                Some(now),
                            ),
                        }
                    }
                    crate::plane_discovery::AgyAcpProbeResult::AuthRequired { reason } => {
                        if let Some(cache) = shared
                            .discovery_cache
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone()
                        {
                            cache.set_auth_state(&spec.id, PlaneAuthState::AuthRequired);
                        }
                        PlaneUsageSnapshotDto {
                            plane_id: spec.id.clone(),
                            status: PlaneUsageStatus::AuthRequired,
                            groups: Vec::new(),
                            credits_label: None,
                            plan_label: None,
                            updated_at_epoch_secs: Some(now),
                            note: Some(reason.unwrap_or_else(|| {
                                "Run `agy acp --login` to view quota".to_owned()
                            })),
                        }
                    }
                    crate::plane_discovery::AgyAcpProbeResult::TimedOut(_) => {
                        if cached_before
                            .as_ref()
                            .is_some_and(|e| e.auth_state == PlaneAuthState::Authenticated)
                        {
                            isolated_acp_tier_fallback(&spec.id, known_plan_label, Some(now))
                        } else {
                            PlaneUsageSnapshotDto {
                                plane_id: spec.id.clone(),
                                status: PlaneUsageStatus::Unavailable,
                                groups: Vec::new(),
                                credits_label: None,
                                plan_label: None,
                                updated_at_epoch_secs: Some(now),
                                note: Some("Usage check timed out".to_owned()),
                            }
                        }
                    }
                    crate::plane_discovery::AgyAcpProbeResult::ProtocolUnavailable { reason } => {
                        if cached_before
                            .as_ref()
                            .is_some_and(|e| e.auth_state == PlaneAuthState::Authenticated)
                        {
                            isolated_acp_tier_fallback(&spec.id, known_plan_label, Some(now))
                        } else {
                            PlaneUsageSnapshotDto {
                                plane_id: spec.id.clone(),
                                status: PlaneUsageStatus::Error,
                                groups: Vec::new(),
                                credits_label: None,
                                plan_label: None,
                                updated_at_epoch_secs: Some(now),
                                note: Some(
                                    reason.unwrap_or_else(|| "Usage probe failed".to_owned()),
                                ),
                            }
                        }
                    }
                }
            }
        } else {
            let (_, merged_env) = resolve_acp_launch_args_and_env(&spec, None, &[]);
            let raw_snapshot =
                run_agy_usage_cli_probe(&spec.id, &executable, &cwd, &merged_env, now).await;
            guard_authenticated_usage_snapshot(&shared, &spec.id, raw_snapshot)
        };

        {
            let mut usage = shared.usage.lock().unwrap_or_else(|p| p.into_inner());
            usage.in_flight = false;
            usage.last_probed_at = Some(std::time::Instant::now());
            usage.last_source_fingerprint = probed_source_fp;
            usage.last_snapshot = Some(snapshot.clone());
        }
        log.record(FrontendEvent::PlaneUsageUpdated { snapshot }, None);
    });
}
