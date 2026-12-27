//! CME trading calendar (America/Chicago, 17:00 session roll, US DST rules).

use chrono::{Datelike, Duration, NaiveDate, TimeZone, Utc, Weekday};

const NS_PER_SEC: i64 = 1_000_000_000;
const NS_PER_DAY: i64 = 86_400 * NS_PER_SEC;
const CHICAGO_STD_OFFSET_SECS: i64 = -6 * 3600;
const CHICAGO_DST_OFFSET_SECS: i64 = -5 * 3600;

/// UTC timestamp of the DST start for a given year: second Sunday of March at
/// 02:00 America/Chicago standard time = 08:00 UTC.
fn dst_start_utc(year: i32) -> i64 {
    let mut d = NaiveDate::from_ymd_opt(year, 3, 1).unwrap();
    let mut sundays = 0;
    while sundays < 2 {
        if d.weekday() == Weekday::Sun {
            sundays += 1;
            if sundays == 2 {
                break;
            }
        }
        d += Duration::days(1);
    }
    Utc.with_ymd_and_hms(year, 3, d.day(), 8, 0, 0)
        .unwrap()
        .timestamp()
}

/// UTC timestamp of the DST end for a given year: first Sunday of November at
/// 02:00 America/Chicago daylight time = 07:00 UTC.
fn dst_end_utc(year: i32) -> i64 {
    let mut d = NaiveDate::from_ymd_opt(year, 11, 1).unwrap();
    while d.weekday() != Weekday::Sun {
        d += Duration::days(1);
    }
    Utc.with_ymd_and_hms(year, 11, d.day(), 7, 0, 0)
        .unwrap()
        .timestamp()
}

/// UTC offset in seconds for America/Chicago at a Unix timestamp in seconds.
pub fn chicago_offset_secs(utc_secs: i64) -> i64 {
    let year = Utc
        .timestamp_opt(utc_secs, 0)
        .single()
        .map(|d| d.year())
        .unwrap_or(1970);
    let start = dst_start_utc(year);
    let end = dst_end_utc(year);
    if utc_secs >= start && utc_secs < end {
        CHICAGO_DST_OFFSET_SECS
    } else {
        CHICAGO_STD_OFFSET_SECS
    }
}

/// CME trading day for a Unix-ns timestamp: Chicago local time with the
/// 17:00 session roll (times >= 17:00 belong to the next calendar day; Sunday
/// 18:00 belongs to Monday).
pub fn trading_day(ts_ns: i64) -> NaiveDate {
    let utc_secs = ts_ns.div_euclid(NS_PER_SEC);
    let local_secs = utc_secs + chicago_offset_secs(utc_secs);
    let shifted = local_secs + 7 * 3600;
    let days = shifted.div_euclid(86_400);
    NaiveDate::from_num_days_from_ce_opt(719_163 + days as i32)
        .unwrap_or(NaiveDate::from_ymd_opt(1970, 1, 1).unwrap())
}

/// Days since 1970-01-01 for the CME trading day of `ts_ns`.
pub fn trading_day_id(ts_ns: i64) -> i32 {
    let d = trading_day(ts_ns);
    (d - NaiveDate::from_ymd_opt(1970, 1, 1).unwrap()).num_days() as i32
}

/// Minute of day (0..1439) in America/Chicago local time.
pub fn chicago_minute_of_day(ts_ns: i64) -> i64 {
    let utc_secs = ts_ns.div_euclid(NS_PER_SEC);
    let local_secs = utc_secs + chicago_offset_secs(utc_secs);
    local_secs.rem_euclid(86_400) / 60
}

/// Vector form of `trading_day_id`.
pub fn trading_day_ids(ts_ns: &[i64]) -> Vec<i32> {
    ts_ns.iter().map(|&t| trading_day_id(t)).collect()
}

/// Start timestamp (ns) of a CME trading day: 17:00 America/Chicago on the
/// previous calendar day, handling DST.
pub fn trading_day_start_ns(day: NaiveDate) -> i64 {
    // 17:00 local on `day` minus one calendar day (session opens previous 17:00).
    let session_prev = day - Duration::days(1);
    let y = session_prev.year();
    let m = session_prev.month();
    let d = session_prev.day();
    // Try standard offset first, then DST; validate round-trip through trading_day.
    for off in [CHICAGO_STD_OFFSET_SECS, CHICAGO_DST_OFFSET_SECS] {
        let utc = Utc.with_ymd_and_hms(y, m, d, 17, 0, 0).unwrap().timestamp() - off;
        if chicago_offset_secs(utc) == off {
            return utc * NS_PER_SEC;
        }
    }
    Utc.with_ymd_and_hms(y, m, d, 17, 0, 0)
        .unwrap()
        .timestamp()
        .saturating_mul(NS_PER_SEC)
        - CHICAGO_STD_OFFSET_SECS * NS_PER_SEC
}

/// Group bar timestamps by CME trading day; returns `(day_id, start_idx, end_idx)`
/// triplets for contiguous runs.
pub fn day_runs(ts_ns: &[i64]) -> Vec<(i32, usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < ts_ns.len() {
        let id = trading_day_id(ts_ns[i]);
        let mut j = i + 1;
        while j < ts_ns.len() && trading_day_id(ts_ns[j]) == id {
            j += 1;
        }
        out.push((id, i, j));
        i = j;
    }
    out
}

/// Day-end indices (last bar index of each trading day) and day ids.
pub fn day_end_indices(ts_ns: &[i64]) -> Vec<usize> {
    day_runs(ts_ns)
        .into_iter()
        .map(|(_, _, end)| end - 1)
        .collect()
}

/// Seconds in a trading day constant helper (used by tests).
pub fn day_len_ns() -> i64 {
    NS_PER_DAY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dst_offsets_and_roll() {
        // 2024-07-01 16:00 UTC = 11:00 CDT (offset -5)
        let summer = Utc
            .with_ymd_and_hms(2024, 7, 1, 16, 0, 0)
            .unwrap()
            .timestamp();
        assert_eq!(chicago_offset_secs(summer), -5 * 3600);
        // 2024-01-15 16:00 UTC = 10:00 CST (offset -6)
        let winter = Utc
            .with_ymd_and_hms(2024, 1, 15, 16, 0, 0)
            .unwrap()
            .timestamp();
        assert_eq!(chicago_offset_secs(winter), -6 * 3600);
        // Sunday 18:00 CDT (23:00 UTC Sunday) belongs to Monday trading day.
        let sun = Utc
            .with_ymd_and_hms(2024, 7, 7, 23, 0, 0)
            .unwrap()
            .timestamp()
            * NS_PER_SEC;
        assert_eq!(
            trading_day(sun),
            NaiveDate::from_ymd_opt(2024, 7, 8).unwrap()
        );
        // Monday 16:59 CDT still Monday; Monday 17:00 CDT -> Tuesday.
        let before_roll = Utc
            .with_ymd_and_hms(2024, 7, 8, 21, 59, 0)
            .unwrap()
            .timestamp()
            * NS_PER_SEC;
        let at_roll = Utc
            .with_ymd_and_hms(2024, 7, 8, 22, 0, 0)
            .unwrap()
            .timestamp()
            * NS_PER_SEC;
        assert_eq!(
            trading_day(before_roll),
            NaiveDate::from_ymd_opt(2024, 7, 8).unwrap()
        );
        assert_eq!(
            trading_day(at_roll),
            NaiveDate::from_ymd_opt(2024, 7, 9).unwrap()
        );
        let day = NaiveDate::from_ymd_opt(2024, 7, 9).unwrap();
        let start = trading_day_start_ns(day);
        assert_eq!(trading_day(start), day);
    }
}
