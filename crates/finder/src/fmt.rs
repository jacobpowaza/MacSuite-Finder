//! Date and number formatting in Finder's style.

/// Broken-down local time.
#[derive(Clone, Copy, Debug)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub yday: i32,
}

pub fn local_time(unix_secs: i64) -> Option<LocalTime> {
    let t: libc::time_t = unix_secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: localtime_r writes into `tm` which we own; `t` is a valid time_t.
    let r = unsafe { libc::localtime_r(&t, &mut tm) };
    if r.is_null() {
        return None;
    }
    Some(LocalTime {
        year: tm.tm_year + 1900,
        month: (tm.tm_mon + 1) as u32,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        yday: tm.tm_yday,
    })
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTHS_LONG: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn clock(t: &LocalTime) -> String {
    let (h, ampm) = match t.hour {
        0 => (12, "AM"),
        1..=11 => (t.hour, "AM"),
        12 => (12, "PM"),
        _ => (t.hour - 12, "PM"),
    };
    format!("{h}:{:02}\u{202f}{ampm}", t.minute)
}

/// Finder's date groups: Today, Yesterday, Previous 7 Days, Previous 30 Days, then months of
/// this year and earlier years. Returns (rank, title); lower ranks are more recent.
pub fn date_group(nanos: i64) -> (i64, String) {
    let secs = nanos.div_euclid(1_000_000_000);
    let now = now_secs();
    let (Some(t), Some(n)) = (local_time(secs), local_time(now)) else { return (i64::MAX, "Unknown".into()) };
    let days = |lt: &LocalTime| lt.year as i64 * 366 + lt.yday as i64;
    let age = days(&n) - days(&t);
    // Day differences across a year boundary: fall back to elapsed seconds.
    let age = if t.year == n.year { age } else { (now - secs).div_euclid(86400) + 1 };
    match age {
        i64::MIN..=0 => (0, "Today".into()),
        1 => (1, "Yesterday".into()),
        2..=7 => (2, "Previous 7 Days".into()),
        8..=30 => (3, "Previous 30 Days".into()),
        _ if t.year == n.year => (100 + (12 - t.month as i64), MONTHS_LONG[(t.month - 1) as usize].to_string()),
        _ => (1000 + (n.year - t.year) as i64, t.year.to_string()),
    }
}

/// Finder's size groups (largest first); folders have no size.
pub fn size_group(e: &fsx::Entry) -> (i64, &'static str) {
    if e.is_dir() {
        return (9, "Folders");
    }
    const KB: u64 = 1000;
    match e.size {
        s if s >= KB * KB * KB => (0, "More than 1 GB"),
        s if s >= 100 * KB * KB => (1, "100 MB to 1 GB"),
        s if s >= KB * KB => (2, "1 MB to 100 MB"),
        s if s >= 100 * KB => (3, "100 KB to 1 MB"),
        s if s > 0 => (4, "Less than 100 KB"),
        _ => (5, "Zero bytes"),
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// List-view date: "Today at 10:51 PM", "Yesterday at 9:02 AM", "Aug 12, 2026 at 10:51 PM".
pub fn list_date(nanos: i64) -> String {
    let secs = nanos.div_euclid(1_000_000_000);
    let Some(t) = local_time(secs) else { return "--".into() };
    let Some(now) = local_time(now_secs()) else { return "--".into() };
    if t.year == now.year && t.yday == now.yday {
        return format!("Today at {}", clock(&t));
    }
    if let Some(y) = local_time(now_secs() - 86400)
        && t.year == y.year
        && t.yday == y.yday
    {
        return format!("Yesterday at {}", clock(&t));
    }
    format!("{} {}, {} at {}", MONTHS[(t.month - 1) as usize], t.day, t.year, clock(&t))
}

/// Get Info style long date: "Wednesday, August 12, 2026 at 10:51 PM" (weekday omitted).
pub fn long_date(nanos: i64) -> String {
    let secs = nanos.div_euclid(1_000_000_000);
    let Some(t) = local_time(secs) else { return "--".into() };
    format!("{} {}, {} at {}", MONTHS_LONG[(t.month - 1) as usize], t.day, t.year, clock(&t))
}

/// Thousands separators: 1234567 -> "1,234,567".
pub fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grouping() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(1234567), "1,234,567");
    }
}
