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

// ---------------------------------------------------------------------------
// CME product-group holiday / early-close schedule
// ---------------------------------------------------------------------------

pub const CME_PRODUCT_GROUPS: &[&str] = &[
    "equity_index",
    "interest_rates",
    "energy",
    "metals",
    "fx",
    "grains",
    "livestock",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmeCloseStatus {
    Normal,
    Closed,
    EarlyClose(u16),
    EarlyHalt(u16),
    ShortSession(u16),
}

impl CmeCloseStatus {
    pub fn close_minute_ct(self) -> Option<u16> {
        match self {
            CmeCloseStatus::EarlyClose(m)
            | CmeCloseStatus::EarlyHalt(m)
            | CmeCloseStatus::ShortSession(m) => Some(m),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            CmeCloseStatus::Normal => "normal",
            CmeCloseStatus::Closed => "closed",
            CmeCloseStatus::EarlyClose(_) => "early_close",
            CmeCloseStatus::EarlyHalt(_) => "early_halt",
            CmeCloseStatus::ShortSession(_) => "short_session",
        }
    }
}

fn group_close_times(group: &str) -> Result<(u16, u16, u16, u16), String> {
    // Returns (halt_min, christmas_eve_min, black_friday_min, good_friday_min)
    // in minutes of day America/Chicago.
    let hm = |h: u16, m: u16| h * 60 + m;
    match group {
        "equity_index" => Ok((hm(12, 0), hm(12, 15), hm(12, 15), hm(8, 15))),
        "interest_rates" => Ok((hm(12, 0), hm(12, 15), hm(12, 15), hm(10, 15))),
        "energy" | "metals" => Ok((hm(13, 0), hm(12, 45), hm(13, 45), hm(0, 0))),
        "fx" => Ok((hm(12, 0), hm(12, 45), hm(13, 45), hm(10, 15))),
        "grains" | "livestock" => Ok((hm(12, 5), hm(12, 5), hm(12, 5), hm(0, 0))),
        other => Err(format!("unknown CME product group {other:?}")),
    }
}

fn observed_weekday(d: NaiveDate) -> NaiveDate {
    match d.weekday() {
        Weekday::Sat => d - Duration::days(1),
        Weekday::Sun => d + Duration::days(1),
        _ => d,
    }
}

fn nth_weekday(year: i32, month: u32, weekday: Weekday, n: u32) -> NaiveDate {
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
    let first_wd = first.weekday().num_days_from_monday();
    let target = weekday.num_days_from_monday();
    let offset = (target + 7 - first_wd) % 7;
    first + Duration::days((offset + 7 * (n - 1)) as i64)
}

fn last_weekday(year: i32, month: u32, weekday: Weekday) -> NaiveDate {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let mut d = NaiveDate::from_ymd_opt(ny, nm, 1).unwrap() - Duration::days(1);
    while d.weekday() != weekday {
        d -= Duration::days(1);
    }
    d
}

/// Gregorian Easter Sunday (Meeus/Jones/Butcher algorithm).
fn easter_sunday(year: i32) -> NaiveDate {
    let y = year as i64;
    let a = y % 19;
    let b = y / 100;
    let c = y % 100;
    let d = b / 4;
    let e = b % 4;
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let i = c / 4;
    let k = c % 4;
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let month = ((h + l - 7 * m + 114) / 31) as u32;
    let day = (((h + l - 7 * m + 114) % 31) + 1) as u32;
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

/// CME Globex session close status for a calendar date and product group.
///
/// Encodes the CME published 2026 pattern: New Year's/Christmas closed;
/// MLK/Presidents/Memorial/Juneteenth/Independence/Labor/Thanksgiving early
/// halts; day-after-Thanksgiving and Christmas Eve early closes; Good Friday
/// short session for equity/rates/FX (closed for energy/metals/grains/livestock).
/// CME finalizes holiday hours near each date; this is a deterministic rule
/// helper, not a live exchange feed.
pub fn cme_session_status(day: NaiveDate, product_group: &str) -> Result<CmeCloseStatus, String> {
    let group = product_group.trim().to_ascii_lowercase();
    let (halt, xmas_eve, black_friday, good_friday) = group_close_times(&group)?;
    let y = day.year();
    if day == observed_weekday(NaiveDate::from_ymd_opt(y, 1, 1).unwrap())
        || day == observed_weekday(NaiveDate::from_ymd_opt(y, 12, 25).unwrap())
    {
        return Ok(CmeCloseStatus::Closed);
    }
    if day == nth_weekday(y, 1, Weekday::Mon, 3)
        || day == nth_weekday(y, 2, Weekday::Mon, 3)
        || day == last_weekday(y, 5, Weekday::Mon)
        || (y >= 2022 && day == observed_weekday(NaiveDate::from_ymd_opt(y, 6, 19).unwrap()))
        || day == observed_weekday(NaiveDate::from_ymd_opt(y, 7, 4).unwrap())
        || day == nth_weekday(y, 9, Weekday::Mon, 1)
        || day == nth_weekday(y, 11, Weekday::Thu, 4)
    {
        return Ok(CmeCloseStatus::EarlyHalt(halt));
    }
    let good = easter_sunday(y) - Duration::days(2);
    if day == good {
        if matches!(group.as_str(), "energy" | "metals" | "grains" | "livestock") {
            return Ok(CmeCloseStatus::Closed);
        }
        return Ok(CmeCloseStatus::ShortSession(good_friday));
    }
    let thanksgiving = nth_weekday(y, 11, Weekday::Thu, 4);
    if day == thanksgiving + Duration::days(1) {
        return Ok(CmeCloseStatus::EarlyClose(black_friday));
    }
    let xmas_eve_date = NaiveDate::from_ymd_opt(y, 12, 24).unwrap();
    if day == xmas_eve_date
        && xmas_eve_date.weekday() != Weekday::Sat
        && xmas_eve_date.weekday() != Weekday::Sun
    {
        return Ok(CmeCloseStatus::EarlyClose(xmas_eve));
    }
    Ok(CmeCloseStatus::Normal)
}

/// Sorted early-close/short-session dates with close minute (CT) for a year.
pub fn cme_early_close_days(
    year: i32,
    product_group: &str,
) -> Result<Vec<(NaiveDate, u16)>, String> {
    let start = NaiveDate::from_ymd_opt(year, 1, 1).unwrap();
    let end = NaiveDate::from_ymd_opt(year + 1, 1, 1).unwrap();
    let mut out = Vec::new();
    let mut d = start;
    while d < end {
        if let Some(m) = cme_session_status(d, product_group)?.close_minute_ct() {
            out.push((d, m));
        }
        d += Duration::days(1);
    }
    Ok(out)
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

    #[test]
    fn cme_product_half_day_schedule() {
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();
        assert_eq!(
            cme_session_status(d(2026, 1, 1), "equity_index").unwrap(),
            CmeCloseStatus::Closed
        );
        assert_eq!(
            cme_session_status(d(2026, 1, 19), "equity_index").unwrap(),
            CmeCloseStatus::EarlyHalt(720)
        );
        assert_eq!(
            cme_session_status(d(2026, 4, 3), "equity_index").unwrap(),
            CmeCloseStatus::ShortSession(495)
        );
        assert_eq!(
            cme_session_status(d(2026, 6, 19), "equity_index").unwrap(),
            CmeCloseStatus::EarlyHalt(720)
        );
        assert_eq!(
            cme_session_status(d(2026, 7, 3), "equity_index").unwrap(),
            CmeCloseStatus::EarlyHalt(720)
        );
        assert_eq!(
            cme_session_status(d(2026, 11, 27), "equity_index").unwrap(),
            CmeCloseStatus::EarlyClose(735)
        );
        assert_eq!(
            cme_session_status(d(2026, 12, 24), "equity_index").unwrap(),
            CmeCloseStatus::EarlyClose(735)
        );
        assert_eq!(
            cme_session_status(d(2026, 12, 25), "equity_index").unwrap(),
            CmeCloseStatus::Closed
        );
        assert_eq!(
            cme_session_status(d(2026, 12, 31), "equity_index").unwrap(),
            CmeCloseStatus::Normal
        );
        assert_eq!(
            cme_session_status(d(2026, 4, 3), "energy").unwrap(),
            CmeCloseStatus::Closed
        );
        assert_eq!(
            cme_session_status(d(2026, 12, 24), "energy").unwrap(),
            CmeCloseStatus::EarlyClose(765)
        );
        assert_eq!(
            cme_session_status(d(2026, 11, 27), "grains").unwrap(),
            CmeCloseStatus::EarlyClose(725)
        );
        assert!(cme_early_close_days(2026, "equity_index").unwrap().len() >= 9);
        assert!(cme_session_status(d(2026, 1, 1), "bogus").is_err());
    }
}
