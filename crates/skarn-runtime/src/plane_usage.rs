//! Shared helpers for secret-free, ToS-compliant plane usage window collection
//! and local persistence (Claude last-seen snapshot cache).
//!
//! Compliance invariants:
//! - Never reads, inspects, or caches vendor credentials, OAuth tokens, or API keys.
//! - Stores only normalized percentages, reset timestamps, plan/credits labels,
//!   and status strings.
//! - Uses atomic temp-file write + rename for local cache persistence.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use skarn_protocol::{PlaneId, PlaneUsageSnapshotDto, PlaneUsageStatus, UsageWindowKind};

/// Minimum TTL cache window for post-turn usage probes (e.g. `agy usage --json`).
pub const USAGE_CACHE_TTL: Duration = Duration::from_secs(60);

/// Wall-clock timeout for short-lived explicit/post-turn usage probes.
pub const USAGE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum stdout bytes accepted from a short-lived usage probe (256 KiB).
pub const MAX_USAGE_PROBE_BYTES: usize = 256 * 1024;

/// Current Unix epoch time in seconds.
pub fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Strictly classify a quota window by its duration in minutes.
/// Never assume `primary == 5h`.
pub fn classify_window_kind(duration_mins: u32) -> UsageWindowKind {
    match duration_mins {
        300 => UsageWindowKind::FiveHour,
        10_080 => UsageWindowKind::Weekly,
        other => UsageWindowKind::Other {
            duration_mins: other,
        },
    }
}

/// Classify a string window identifier (`"five_hour"`, `"weekly"`, `"seven_day"`, etc.).
pub fn classify_window_name(raw: &str, duration_mins: Option<u32>) -> UsageWindowKind {
    if let Some(mins) = duration_mins {
        if mins > 0 {
            return classify_window_kind(mins);
        }
    }
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "five_hour" | "fivehour" | "5h" | "5_hour" | "session" | "rolling_5h" => {
            UsageWindowKind::FiveHour
        }
        "weekly" | "seven_day" | "sevenday" | "7d" | "7_day" | "week" => UsageWindowKind::Weekly,
        _ => {
            if lower.contains("five_hour") || lower.contains("5h") {
                UsageWindowKind::FiveHour
            } else if lower.contains("seven_day")
                || lower.contains("weekly")
                || lower.contains("7d")
            {
                UsageWindowKind::Weekly
            } else {
                UsageWindowKind::Other {
                    duration_mins: duration_mins.unwrap_or(0),
                }
            }
        }
    }
}

/// Concise monospace label for a quota window kind.
pub fn window_short_label(kind: UsageWindowKind) -> String {
    match kind {
        UsageWindowKind::FiveHour => "5h".to_owned(),
        UsageWindowKind::Weekly => "7d".to_owned(),
        UsageWindowKind::Other { duration_mins } => {
            if duration_mins == 0 {
                "quota".to_owned()
            } else if duration_mins % 1_440 == 0 {
                format!("{}d", duration_mins / 1_440)
            } else if duration_mins % 60 == 0 {
                format!("{}h", duration_mins / 60)
            } else {
                format!("{duration_mins}m")
            }
        }
    }
}

/// Sort key placing `FiveHour` first, `Weekly` second, and `Other` after.
pub fn window_sort_rank(kind: UsageWindowKind) -> (u8, u32) {
    match kind {
        UsageWindowKind::FiveHour => (0, 300),
        UsageWindowKind::Weekly => (1, 10_080),
        UsageWindowKind::Other { duration_mins } => (2, duration_mins),
    }
}

/// Parse a Unix epoch timestamp (seconds or milliseconds) or RFC3339/ISO-8601
/// UTC/offset string into epoch seconds without external date dependencies.
pub fn parse_timestamp_epoch_secs(val: &Value) -> Option<i64> {
    if let Some(secs) = val.as_i64() {
        return Some(if secs.abs() > 10_000_000_000 {
            secs / 1000
        } else {
            secs
        });
    }
    if let Some(secs) = val.as_f64().filter(|n| n.is_finite()) {
        let int_secs = secs.trunc() as i64;
        return Some(if int_secs.abs() > 10_000_000_000 {
            int_secs / 1000
        } else {
            int_secs
        });
    }
    let text = val.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(parsed) = text.parse::<i64>() {
        return Some(if parsed.abs() > 10_000_000_000 {
            parsed / 1000
        } else {
            parsed
        });
    }
    parse_rfc3339_epoch_secs(text)
}

/// Minimal pure-Rust RFC3339 timestamp parser using Howard Hinnant's civil-to-days formula.
fn parse_rfc3339_epoch_secs(input: &str) -> Option<i64> {
    // Expected prefix: YYYY-MM-DD[T ]HH:MM:SS[(.frac)](Z|+HH:MM|-HH:MM)
    let bytes = input.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b't' && bytes[10] != b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = input.get(0..4)?.parse().ok()?;
    let month: u32 = input.get(5..7)?.parse().ok()?;
    let day: u32 = input.get(8..10)?.parse().ok()?;
    let hour: i64 = input.get(11..13)?.parse().ok()?;
    let minute: i64 = input.get(14..16)?.parse().ok()?;
    let second: i64 = input.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }

    let mut rest = &input[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        rest = &after_dot[digits..];
    }

    let offset_secs: i64 = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else {
        let sign_rest = rest.strip_prefix('+').or_else(|| rest.strip_prefix('-'))?;
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let oh: i64 = sign_rest.get(0..2)?.parse().ok()?;
        let om: i64 = if sign_rest.len() >= 5 && sign_rest.as_bytes()[2] == b':' {
            sign_rest.get(3..5)?.parse().ok()?
        } else if sign_rest.len() >= 4 {
            sign_rest.get(2..4)?.parse().ok()?
        } else {
            0
        };
        sign * (oh * 3600 + om * 60)
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs;
    Some(secs)
}

/// Days since 1970-01-01 for a proleptic Gregorian calendar date.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400); // [0, 399]
    let m = i64::from(m);
    let d = i64::from(d);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

/// Format an optional credits balance value (`credits` object or scalar) into a concise UI label.
pub fn format_credits_label(val: &Value) -> Option<String> {
    if val.is_null() {
        return None;
    }
    if let Some(obj) = val.as_object() {
        if obj.get("unlimited").and_then(Value::as_bool) == Some(true) {
            return Some("Unlimited".to_owned());
        }
        if let Some(bal) = obj.get("balance").or_else(|| obj.get("remaining")) {
            return format_credits_scalar(bal);
        }
        return None;
    }
    format_credits_scalar(val)
}

fn format_credits_scalar(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(n) = val.as_f64().filter(|n| n.is_finite()) {
        if (n - n.round()).abs() < 0.005 {
            return Some(format!("{:.0}", n.round()));
        }
        return Some(format!("{n:.2}"));
    }
    None
}

/// Path of Skarn's secret-free local cache file for Claude Agent's last observed `rate_limit_event`.
pub fn claude_usage_cache_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("plane-usage-claude.json")
}

/// Load a cached usage snapshot if present, valid JSON, and matching `expected_plane_id`.
pub fn load_cached_usage(
    cache_path: &Path,
    expected_plane_id: &PlaneId,
) -> Option<PlaneUsageSnapshotDto> {
    let bytes = std::fs::read(cache_path).ok()?;
    let snap: PlaneUsageSnapshotDto = serde_json::from_slice(&bytes).ok()?;
    if &snap.plane_id != expected_plane_id || snap.status != PlaneUsageStatus::Available {
        return None;
    }
    Some(snap)
}

/// Persist a secret-free usage snapshot atomically using temp file + rename.
pub fn save_cached_usage(
    cache_path: &Path,
    snapshot: &PlaneUsageSnapshotDto,
) -> std::io::Result<()> {
    if let Some(parent) = cache_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let json = serde_json::to_vec_pretty(snapshot)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    let tmp_name = format!(
        "{}.{}.tmp",
        cache_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("plane-usage"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = cache_path.with_file_name(tmp_name);
    std::fs::write(&tmp_path, json)
        .and_then(|()| std::fs::rename(&tmp_path, cache_path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp_path);
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use skarn_protocol::{UsageGroupDto, UsageWindowDto};

    #[test]
    fn window_classification_and_labels_are_strict() {
        assert_eq!(classify_window_kind(300), UsageWindowKind::FiveHour);
        assert_eq!(classify_window_kind(10_080), UsageWindowKind::Weekly);
        assert_eq!(
            classify_window_kind(1_440),
            UsageWindowKind::Other {
                duration_mins: 1_440
            }
        );
        assert_eq!(window_short_label(UsageWindowKind::FiveHour), "5h");
        assert_eq!(window_short_label(UsageWindowKind::Weekly), "7d");
        assert_eq!(
            window_short_label(UsageWindowKind::Other {
                duration_mins: 1_440
            }),
            "1d"
        );
        assert_eq!(
            window_short_label(UsageWindowKind::Other { duration_mins: 120 }),
            "2h"
        );
        assert_eq!(
            window_short_label(UsageWindowKind::Other { duration_mins: 45 }),
            "45m"
        );
    }

    #[test]
    fn timestamp_parser_supports_epoch_millis_and_rfc3339() {
        assert_eq!(
            parse_timestamp_epoch_secs(&serde_json::json!(1_766_920_800)),
            Some(1_766_920_800)
        );
        assert_eq!(
            parse_timestamp_epoch_secs(&serde_json::json!(1_766_920_800_123i64)),
            Some(1_766_920_800)
        );
        assert_eq!(
            parse_timestamp_epoch_secs(&serde_json::json!("1970-01-01T00:01:00Z")),
            Some(60)
        );
        assert_eq!(
            parse_timestamp_epoch_secs(&serde_json::json!("1970-01-01T02:00:00+02:00")),
            Some(0)
        );
    }

    #[test]
    fn failed_cache_replace_removes_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("occupied");
        std::fs::create_dir(&target).unwrap();
        let snapshot = PlaneUsageSnapshotDto::unsupported(PlaneId::claude_agent_cli(), "test");
        assert!(save_cached_usage(&target, &snapshot).is_err());
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
        assert!(target.is_dir());
    }

    #[test]
    fn cache_round_trip_persists_secret_free_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = claude_usage_cache_path(dir.path());
        let snap = PlaneUsageSnapshotDto {
            plane_id: PlaneId::claude_agent_cli(),
            status: PlaneUsageStatus::Available,
            groups: vec![UsageGroupDto {
                name: None,
                windows: vec![UsageWindowDto::new(
                    UsageWindowKind::FiveHour,
                    "5h",
                    72.5,
                    Some(1_766_920_800),
                    Some("allowed".into()),
                )],
            }],
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: Some(1_766_910_000),
            note: Some("Updates on next turn".into()),
        };
        save_cached_usage(&path, &snap).unwrap();
        let loaded = load_cached_usage(&path, &PlaneId::claude_agent_cli()).unwrap();
        assert_eq!(loaded, snap);
        assert!(load_cached_usage(&path, &PlaneId::codex_app_server()).is_none());
    }
}
