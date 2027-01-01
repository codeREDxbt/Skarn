use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use skarn_protocol::{
    FrontendEvent, PlaneId, PlaneUsageSnapshotDto, PlaneUsageStatus, ProtocolErrorDto, SessionId,
    UsageGroupDto, UsageWindowDto,
};
use tokio::io::BufReader;

use crate::cli_process::{
    canonical_cwd_path, canonical_cwd_string, looks_like_auth_error, parse_jsonrpc_frame,
    read_bounded_line, sanitize_diagnostic_text, spawn_stderr_drain, write_json_line, BoundedLine,
    JsonRpcFrame, ManagedChild, StderrRing, MAX_STDIO_LINE_BYTES,
};
use crate::plane_usage::{
    classify_window_kind, format_credits_label, now_epoch_secs, parse_timestamp_epoch_secs,
    window_short_label, window_sort_rank, USAGE_CACHE_TTL, USAGE_PROBE_TIMEOUT,
};

use super::conn::wait_rpc_response;
use super::protocol::codex_error_dto;
use super::{CodexAppServerSpec, CodexSessionConn, CodexShared};

pub(super) fn record_codex_usage(
    shared: &CodexShared,
    plane_id: &PlaneId,
    log: &crate::state::EventLog,
    params: &Value,
) {
    if let Some(snapshot) = parse_codex_rate_limits(plane_id, params, now_epoch_secs()) {
        *shared.last_usage.lock().unwrap_or_else(|p| p.into_inner()) = Some(snapshot.clone());
        *shared
            .last_refresh_at
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
        log.record(FrontendEvent::PlaneUsageUpdated { snapshot }, None);
    }
}

/// Parse Codex `account/rateLimits/updated` notification or `account/rateLimits/read` result.
///
/// Classifies `primary` and `secondary` strictly by `windowDurationMins` (`300` -> `FiveHour`,
/// `10080` -> `Weekly`, fallback `Other`). Never assumes `primary == 5h`.
pub fn parse_codex_rate_limits(
    plane_id: &PlaneId,
    params: &Value,
    updated_at_epoch_secs: i64,
) -> Option<PlaneUsageSnapshotDto> {
    let root = params.get("rateLimits").unwrap_or(params);
    let obj = root.as_object()?;

    let mut windows = Vec::new();
    for key in ["primary", "secondary"] {
        let Some(win_obj) = obj.get(key).and_then(Value::as_object) else {
            continue;
        };
        let duration_mins = win_obj
            .get("windowDurationMins")
            .or_else(|| win_obj.get("window_duration_mins"))
            .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)))
            .map(|m| m.min(u32::MAX as u64) as u32);
        let used_percent = win_obj
            .get("usedPercent")
            .or_else(|| win_obj.get("used_percent"))
            .and_then(Value::as_f64);
        let Some(used) = used_percent.filter(|n| n.is_finite()) else {
            continue;
        };
        let kind = classify_window_kind(duration_mins.unwrap_or(0));
        let label = window_short_label(kind);
        let remaining_percent = (100.0 - used as f32).clamp(0.0, 100.0);
        let resets_at = win_obj
            .get("resetsAt")
            .or_else(|| win_obj.get("resets_at"))
            .and_then(parse_timestamp_epoch_secs);
        windows.push(UsageWindowDto::new(
            kind,
            label,
            remaining_percent,
            resets_at,
            None,
        ));
    }

    windows.sort_by_key(|w| window_sort_rank(w.kind));

    let credits_label = obj.get("credits").and_then(format_credits_label);
    let plan_label = obj
        .get("planType")
        .or_else(|| obj.get("plan_type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if windows.is_empty() && credits_label.is_none() && plan_label.is_none() {
        return None;
    }

    let groups = if windows.is_empty() {
        Vec::new()
    } else {
        vec![UsageGroupDto {
            name: None,
            windows,
        }]
    };

    Some(PlaneUsageSnapshotDto {
        plane_id: plane_id.clone(),
        status: PlaneUsageStatus::Available,
        groups,
        credits_label,
        plan_label,
        updated_at_epoch_secs: Some(updated_at_epoch_secs),
        note: None,
    })
}

pub(super) fn take_idle_codex_session<T>(
    sessions: &Mutex<BTreeMap<SessionId, T>>,
) -> Option<(SessionId, T)> {
    sessions
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .pop_first()
}

pub(super) fn spawn_codex_usage_refresh(
    spec: CodexAppServerSpec,
    shared: Arc<CodexShared>,
    log: Arc<crate::state::EventLog>,
    force: bool,
    workspace_root: Option<PathBuf>,
) {
    if !force {
        let fresh = shared
            .last_refresh_at
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some_and(|at| at.elapsed() < USAGE_CACHE_TTL);
        if fresh {
            let snapshot = shared
                .last_usage
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
                .unwrap_or_else(|| {
                    PlaneUsageSnapshotDto::unavailable(
                        spec.id.clone(),
                        "No usage data yet · click Refresh",
                    )
                });
            log.record(FrontendEvent::PlaneUsageUpdated { snapshot }, None);
            return;
        }
    }

    // If a Codex turn is actively running, avoid spawning a duplicate app-server;
    // the live turn already listens passively to `account/rateLimits/updated`.
    let turn_active = !shared
        .cancels
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .is_empty();
    if turn_active {
        let snapshot = shared
            .last_usage
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .unwrap_or_else(|| {
                PlaneUsageSnapshotDto::unavailable(
                    spec.id.clone(),
                    "No usage data yet · click Refresh",
                )
            });
        log.record(FrontendEvent::PlaneUsageUpdated { snapshot }, None);
        return;
    }

    {
        let mut in_flight = shared
            .refresh_in_flight
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if *in_flight {
            return;
        }
        *in_flight = true;
    }

    let idle_conn = take_idle_codex_session(&shared.sessions);

    crate::async_rt::spawn(async move {
        let outcome = probe_codex_rate_limits(&spec, &shared, idle_conn, workspace_root).await;
        *shared
            .refresh_in_flight
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = false;

        if let Some((sid, conn)) = outcome.reusable_conn {
            let mut sessions = shared.sessions.lock().unwrap_or_else(|p| p.into_inner());
            sessions.entry(sid).or_insert(conn);
        }

        let snapshot = match outcome.snapshot {
            Some(snap) => {
                *shared.last_usage.lock().unwrap_or_else(|p| p.into_inner()) = Some(snap.clone());
                *shared
                    .last_refresh_at
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
                snap
            }
            None => {
                *shared
                    .last_refresh_at
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
                outcome.error_snapshot.unwrap_or_else(|| {
                    shared
                        .last_usage
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .clone()
                        .unwrap_or_else(|| {
                            PlaneUsageSnapshotDto::unavailable(
                                spec.id.clone(),
                                "Rate limits unavailable",
                            )
                        })
                })
            }
        };
        log.record(FrontendEvent::PlaneUsageUpdated { snapshot }, None);
    });
}

struct CodexProbeOutcome {
    snapshot: Option<PlaneUsageSnapshotDto>,
    error_snapshot: Option<PlaneUsageSnapshotDto>,
    reusable_conn: Option<(SessionId, CodexSessionConn)>,
}

async fn read_rate_limits_from_conn(
    conn: &mut CodexSessionConn,
    spec: &CodexAppServerSpec,
    buf: &mut Vec<u8>,
) -> Result<Option<PlaneUsageSnapshotDto>, ProtocolErrorDto> {
    let rpc_id = conn.next_id();
    let req = json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "method": "account/rateLimits/read",
        "params": {}
    });
    write_json_line(&mut conn.stdin, &req)
        .await
        .map_err(|err| {
            ProtocolErrorDto::new(
                "codex_io_error",
                format!("Failed sending account/rateLimits/read: {err}"),
                false,
            )
        })?;

    let deadline = tokio::time::Instant::now() + USAGE_PROBE_TIMEOUT;
    let mut notif_snapshot: Option<PlaneUsageSnapshotDto> = None;

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(notif_snapshot);
        }
        let line_res = tokio::time::timeout(
            remaining,
            read_bounded_line(&mut conn.stdout, buf, MAX_STDIO_LINE_BYTES),
        )
        .await;
        match line_res {
            Err(_) => return Ok(notif_snapshot),
            Ok(Ok(BoundedLine::Eof)) => {
                let stderr = conn.stderr_ring.snapshot_sanitized();
                if looks_like_auth_error(&stderr) {
                    return Err(codex_error_dto(spec, -32000, &stderr));
                }
                return Ok(notif_snapshot);
            }
            Ok(Ok(BoundedLine::TooLong(_))) => continue,
            Ok(Ok(BoundedLine::Line(line))) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(frame) = parse_jsonrpc_frame(trimmed) else {
                    continue;
                };
                match frame {
                    JsonRpcFrame::Notification { method, params } => {
                        if method == "account/rateLimits/updated" {
                            if let Some(snap) =
                                parse_codex_rate_limits(&spec.id, &params, now_epoch_secs())
                            {
                                notif_snapshot = Some(snap);
                            }
                        }
                    }
                    JsonRpcFrame::Response { id, result, error } if id.as_u64() == Some(rpc_id) => {
                        if let Some(err) = error {
                            if err.code == -32601 {
                                return Ok(notif_snapshot);
                            }
                            return Err(codex_error_dto(spec, err.code, &err.message));
                        }
                        if let Some(res) = result {
                            if let Some(snap) =
                                parse_codex_rate_limits(&spec.id, &res, now_epoch_secs())
                            {
                                return Ok(Some(snap));
                            }
                        }
                        return Ok(notif_snapshot);
                    }
                    _ => {}
                }
            }
            Ok(Err(err)) => {
                return Err(ProtocolErrorDto::new(
                    "codex_io_error",
                    format!("Error reading Codex rate limits: {err}"),
                    false,
                ));
            }
        }
    }
}

async fn probe_codex_rate_limits(
    spec: &CodexAppServerSpec,
    _shared: &CodexShared,
    idle_conn: Option<(SessionId, CodexSessionConn)>,
    workspace_root: Option<PathBuf>,
) -> CodexProbeOutcome {
    let mut buf = Vec::new();
    // 1. Reuse an idle live app-server connection if healthy.
    if let Some((sid, mut conn)) = idle_conn {
        let healthy = matches!(conn.child.try_wait(), Ok(None));
        if healthy {
            match read_rate_limits_from_conn(&mut conn, spec, &mut buf).await {
                Ok(snap) => {
                    return CodexProbeOutcome {
                        snapshot: snap,
                        error_snapshot: None,
                        reusable_conn: Some((sid, conn)),
                    };
                }
                Err(err) => {
                    let is_auth = err.is_auth_error;
                    conn.close().await;
                    if is_auth {
                        return CodexProbeOutcome {
                            snapshot: None,
                            error_snapshot: Some(PlaneUsageSnapshotDto {
                                plane_id: spec.id.clone(),
                                status: PlaneUsageStatus::AuthRequired,
                                groups: Vec::new(),
                                credits_label: None,
                                plan_label: None,
                                updated_at_epoch_secs: Some(now_epoch_secs()),
                                note: Some("Run `codex login` to view quota".to_owned()),
                            }),
                            reusable_conn: None,
                        };
                    }
                }
            }
        } else {
            conn.close().await;
        }
    }

    // 2. Otherwise run a bounded short-lived probe: initialize -> initialized -> account/rateLimits/read.
    let Some(executable) = spec.resolve_executable() else {
        return CodexProbeOutcome {
            snapshot: None,
            error_snapshot: Some(PlaneUsageSnapshotDto::unavailable(
                spec.id.clone(),
                "Codex CLI not found on PATH",
            )),
            reusable_conn: None,
        };
    };
    let cwd = workspace_root
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let env_refs: Vec<(&str, &str)> = spec
        .fixed_env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut child = match ManagedChild::spawn(
        &executable,
        &spec.base_args,
        &canonical_cwd_path(&cwd),
        &env_refs,
        true,
    ) {
        Ok(c) => c,
        Err(err) => {
            return CodexProbeOutcome {
                snapshot: None,
                error_snapshot: Some(PlaneUsageSnapshotDto {
                    plane_id: spec.id.clone(),
                    status: PlaneUsageStatus::Error,
                    groups: Vec::new(),
                    credits_label: None,
                    plan_label: None,
                    updated_at_epoch_secs: Some(now_epoch_secs()),
                    note: Some(sanitize_diagnostic_text(&format!(
                        "Failed to start Codex probe: {err}"
                    ))),
                }),
                reusable_conn: None,
            };
        }
    };
    let (Some(stdin), Some(stdout)) = (child.take_stdin(), child.take_stdout()) else {
        child.terminate_tree().await;
        return CodexProbeOutcome {
            snapshot: None,
            error_snapshot: Some(PlaneUsageSnapshotDto::unavailable(
                spec.id.clone(),
                "Codex stdio pipes unavailable",
            )),
            reusable_conn: None,
        };
    };
    let (stderr_ring, stderr_task) = match child.take_stderr() {
        Some(stderr) => spawn_stderr_drain(stderr),
        None => (StderrRing::new(), tokio::spawn(async {})),
    };
    let mut conn = CodexSessionConn {
        child,
        stdin,
        stdout: BufReader::new(stdout),
        stderr_ring,
        stderr_task,
        thread_id: String::new(),
        cwd: canonical_cwd_string(&cwd),
        next_rpc_id: 1,
        pending_rate_limits_ids: BTreeSet::new(),
    };

    let init_id = conn.next_id();
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": init_id,
        "method": "initialize",
        "params": {
            "clientInfo": {
                "name": "skarn",
                "title": "Skarn",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }
    });
    if write_json_line(&mut conn.stdin, &init_req).await.is_err() {
        conn.close().await;
        return CodexProbeOutcome {
            snapshot: None,
            error_snapshot: None,
            reusable_conn: None,
        };
    }
    let init_res = tokio::time::timeout(
        USAGE_PROBE_TIMEOUT,
        wait_rpc_response(&mut conn, spec, init_id, &mut buf, None, None),
    )
    .await;
    if !matches!(init_res, Ok(Ok(_))) {
        let is_auth = matches!(init_res, Ok(Err(ref e)) if e.is_auth_error);
        conn.close().await;
        return CodexProbeOutcome {
            snapshot: None,
            error_snapshot: if is_auth {
                Some(PlaneUsageSnapshotDto {
                    plane_id: spec.id.clone(),
                    status: PlaneUsageStatus::AuthRequired,
                    groups: Vec::new(),
                    credits_label: None,
                    plan_label: None,
                    updated_at_epoch_secs: Some(now_epoch_secs()),
                    note: Some("Run `codex login` to view quota".to_owned()),
                })
            } else {
                None
            },
            reusable_conn: None,
        };
    }
    let _ = write_json_line(
        &mut conn.stdin,
        &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
    )
    .await;

    let res = read_rate_limits_from_conn(&mut conn, spec, &mut buf).await;
    conn.close().await;
    match res {
        Ok(snap) => CodexProbeOutcome {
            snapshot: snap,
            error_snapshot: None,
            reusable_conn: None,
        },
        Err(err) if err.is_auth_error => CodexProbeOutcome {
            snapshot: None,
            error_snapshot: Some(PlaneUsageSnapshotDto {
                plane_id: spec.id.clone(),
                status: PlaneUsageStatus::AuthRequired,
                groups: Vec::new(),
                credits_label: None,
                plan_label: None,
                updated_at_epoch_secs: Some(now_epoch_secs()),
                note: Some("Run `codex login` to view quota".to_owned()),
            }),
            reusable_conn: None,
        },
        Err(_) => CodexProbeOutcome {
            snapshot: None,
            error_snapshot: None,
            reusable_conn: None,
        },
    }
}
