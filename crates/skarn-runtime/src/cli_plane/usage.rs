//! Claude Agent `stream-json` `rate_limit_event` usage parser.

use serde_json::Value;
use skarn_protocol::{
    PlaneId, PlaneUsageSnapshotDto, PlaneUsageStatus, UsageGroupDto, UsageWindowDto,
    UsageWindowKind,
};

use crate::plane_usage::{
    classify_window_name, parse_timestamp_epoch_secs, window_short_label, window_sort_rank,
};

/// Parse a Claude Agent `stream-json` `rate_limit_event` frame.
///
/// Prefers `rate_limit_info.unifiedWindows.{five_hour, seven_day}` (fixing Claude CLI 2.1.x+
/// missing flat utilization) and falls back to legacy top-level `rateLimitType` + `utilization`.
pub fn parse_claude_rate_limit_event(
    plane_id: &PlaneId,
    val: &Value,
    updated_at_epoch_secs: i64,
) -> Option<PlaneUsageSnapshotDto> {
    let info = val
        .get("rate_limit_info")
        .or_else(|| val.get("rateLimitInfo"))
        .and_then(Value::as_object)
        .or_else(|| val.as_object())?;

    let top_status = info
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut windows = Vec::new();

    if let Some(unified) = info
        .get("unifiedWindows")
        .or_else(|| info.get("unified_windows"))
        .and_then(Value::as_object)
    {
        for (key, kind) in [
            ("five_hour", UsageWindowKind::FiveHour),
            ("seven_day", UsageWindowKind::Weekly),
        ] {
            let Some(win_obj) = unified.get(key).and_then(Value::as_object) else {
                continue;
            };
            let Some(utilization) = win_obj
                .get("utilization")
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite())
            else {
                continue;
            };
            let remaining_percent = ((1.0 - utilization as f32) * 100.0).clamp(0.0, 100.0);
            let resets_at = win_obj
                .get("resetsAt")
                .or_else(|| win_obj.get("resets_at"))
                .and_then(parse_timestamp_epoch_secs);
            let status = win_obj
                .get("status")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| top_status.clone());
            windows.push(UsageWindowDto::new(
                kind,
                window_short_label(kind),
                remaining_percent,
                resets_at,
                status,
            ));
        }
    }

    // Legacy fallback when `unifiedWindows` is absent or empty.
    if windows.is_empty() {
        let raw_type = info
            .get("rateLimitType")
            .or_else(|| info.get("rate_limit_type"))
            .and_then(Value::as_str);
        let utilization = info
            .get("utilization")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite());
        if let (Some(rate_type), Some(util)) = (raw_type, utilization) {
            let kind = classify_window_name(rate_type, None);
            let remaining_percent = ((1.0 - util as f32) * 100.0).clamp(0.0, 100.0);
            let resets_at = info
                .get("resetsAt")
                .or_else(|| info.get("resets_at"))
                .and_then(parse_timestamp_epoch_secs);
            windows.push(UsageWindowDto::new(
                kind,
                window_short_label(kind),
                remaining_percent,
                resets_at,
                top_status,
            ));
        }
    }

    if windows.is_empty() {
        return None;
    }

    windows.sort_by_key(|w| window_sort_rank(w.kind));
    Some(PlaneUsageSnapshotDto {
        plane_id: plane_id.clone(),
        status: PlaneUsageStatus::Available,
        groups: vec![UsageGroupDto {
            name: None,
            windows,
        }],
        credits_label: None,
        plan_label: None,
        updated_at_epoch_secs: Some(updated_at_epoch_secs),
        note: Some("Updates on next turn".to_owned()),
    })
}
