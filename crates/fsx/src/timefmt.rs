//! Local-time helpers (trash deletion dates, batch-rename dates, ZIP DOS timestamps).

use std::time::{SystemTime, UNIX_EPOCH};

/// Broken-down local time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

pub(crate) fn now_secs() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(_) => 0,
    }
}

/// Convert Unix seconds to local broken-down time.
pub(crate) fn local(secs: i64) -> LocalTime {
    // SAFETY: `tm` is plain old data; localtime_r is reentrant and only writes into it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t: libc::time_t = secs as libc::time_t;
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    if !ok {
        return LocalTime { year: 1970, month: 1, day: 1, hour: 0, minute: 0, second: 0 };
    }
    LocalTime {
        year: tm.tm_year + 1900,
        month: (tm.tm_mon + 1) as u32,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        second: tm.tm_sec.min(59) as u32,
    }
}

/// Convert local broken-down time to Unix seconds.
pub(crate) fn from_local(t: LocalTime) -> Option<i64> {
    // SAFETY: zeroed tm is valid; mktime normalises the fields and reads the time zone.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = t.year - 1900;
    tm.tm_mon = t.month as i32 - 1;
    tm.tm_mday = t.day as i32;
    tm.tm_hour = t.hour as i32;
    tm.tm_min = t.minute as i32;
    tm.tm_sec = t.second as i32;
    tm.tm_isdst = -1;
    let r = unsafe { libc::mktime(&mut tm) };
    if r == -1 && !(t.year == 1969 || t.year == 1970) {
        return None;
    }
    Some(r as i64)
}

/// `YYYY-MM-DDThh:mm:ss` in local time (freedesktop.org trash `DeletionDate`).
pub(crate) fn format_iso_local(secs: i64) -> String {
    let t = local(secs);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second)
}

/// Parse `YYYY-MM-DDThh:mm:ss` (optionally followed by fractional seconds or a zone suffix, which
/// some implementations write) as local time.
pub(crate) fn parse_iso_local(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<u32> { s.get(r)?.parse().ok() };
    let t = LocalTime {
        year: num(0..4)? as i32,
        month: num(5..7)?,
        day: num(8..10)?,
        hour: num(11..13)?,
        minute: num(14..16)?,
        second: num(17..19)?,
    };
    if !(1..=12).contains(&t.month) || !(1..=31).contains(&t.day) || t.hour > 23 || t.minute > 59 || t.second > 60 {
        return None;
    }
    let rest = &s[19..];
    if rest.ends_with('Z') {
        // UTC: compute directly.
        return Some(days_from_civil(t.year, t.month, t.day) * 86400 + (t.hour * 3600 + t.minute * 60 + t.second) as i64);
    }
    from_local(t)
}

/// Finder's batch-rename date: `YYYY-MM-DD at HH.MM.SS`.
pub(crate) fn format_rename_date(secs: i64) -> String {
    let t = local(secs);
    format!("{:04}-{:02}-{:02} at {:02}.{:02}.{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second)
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
pub(crate) fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y } as i64;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let now = now_secs();
        let s = format_iso_local(now);
        assert_eq!(s.len(), 19);
        assert_eq!(parse_iso_local(&s), Some(now));
        assert_eq!(parse_iso_local("2004-08-31T22:32:08Z"), Some(1093991528));
        assert!(parse_iso_local("garbage").is_none());
        assert!(parse_iso_local("2004-13-31T22:32:08").is_none());
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11017);
        assert!(format_rename_date(now).contains(" at "));
    }
}
