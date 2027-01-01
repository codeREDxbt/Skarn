//! Wall-clock timestamps and local calendar date formatting for session prompts.

use std::time::{SystemTime, UNIX_EPOCH};

/// Wall-clock milliseconds since the Unix epoch (the store's timestamp unit).
pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// Howard Hinnant's `civil_from_days`: `(year, month, day)` from days since `1970-01-01`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}

/// Inverse of [`civil_from_days`]: days since `1970-01-01` for a proleptic Gregorian date.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Format a single-line runtime context header with date-only granularity so
/// provider prompt caches stay warm across turns on the same local calendar day:
/// `Current local date: YYYY-MM-DD (Weekday), UTC+HH:MM`.
pub fn format_local_date_line(utc_secs: i64, utc_offset_minutes: i32) -> String {
    const WEEKDAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    let local_secs = utc_secs.saturating_add(i64::from(utc_offset_minutes) * 60);
    let days = local_secs.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    // 1970-01-01 was a Thursday (index 4).
    let weekday = WEEKDAYS[(days + 4).rem_euclid(7) as usize];
    let sign = if utc_offset_minutes >= 0 { '+' } else { '-' };
    let abs_mins = utc_offset_minutes.unsigned_abs();
    let offset_hours = abs_mins / 60;
    let offset_mins = abs_mins % 60;
    format!(
        "Current local date: {year:04}-{month:02}-{day:02} ({weekday}), UTC{sign}{offset_hours:02}:{offset_mins:02}"
    )
}

/// Current local calendar date + UTC offset line (`Current local date: YYYY-MM-DD (Weekday), UTC±HH:MM`).
pub fn current_local_date_line(utc_offset_minutes: Option<i32>) -> String {
    let utc_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    format_local_date_line(utc_secs, utc_offset_minutes.unwrap_or(0))
}
