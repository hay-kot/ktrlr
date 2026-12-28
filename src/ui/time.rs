//! Relative times for RFC 3339 UTC stamps (`2026-12-05T02:21:49.17Z`), the
//! format the daemon writes. No time crate: the app needs only this.

/// Seconds since the Unix epoch, for a `YYYY-MM-DDTHH:MM:SS[.frac]Z` stamp.
pub fn unix_seconds(stamp: &str) -> Option<i64> {
    let num = |range: std::ops::Range<usize>| stamp.get(range)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hh, mm, ss) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// Milliseconds since the Unix epoch, keeping the stamp's fraction.
pub fn unix_millis(stamp: &str) -> Option<i64> {
    let fraction = stamp.get(19..).and_then(|rest| rest.strip_prefix('.')).map_or(0, |rest| {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).take(3).collect();
        format!("{digits:0<3}").parse::<i64>().unwrap_or(0)
    });
    Some(unix_seconds(stamp)? * 1000 + fraction)
}

/// `HH:MM:SS` on this computer's clock, for the times a log line and a run's start show.
pub fn clock(stamp: &str) -> String {
    let Some(seconds) = unix_seconds(stamp) else { return String::new() };
    let local = seconds + local_offset(seconds);
    let day = local.rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", day / 3600, day % 3600 / 60, day % 60)
}

/// `HH:MM` on this computer's clock for a time in milliseconds since the Unix epoch.
pub fn clock_ms(at_ms: i64) -> String {
    let seconds = at_ms.div_euclid(1000);
    let day = (seconds + local_offset(seconds)).rem_euclid(86_400);
    format!("{:02}:{:02}", day / 3600, day % 3600 / 60)
}

/// Minutes since midnight on this computer's clock.
pub fn local_minutes() -> u32 {
    let now = now();
    ((now + local_offset(now)).rem_euclid(86_400) / 60) as u32
}

/// `2026-12-05 14:30` on this computer's clock, for a time that may fall on another day.
pub fn local_date_time(stamp: &str) -> String {
    let Some(seconds) = unix_seconds(stamp) else { return String::new() };
    let local = seconds + local_offset(seconds);
    let (y, m, d) = civil_from_days(local.div_euclid(86_400));
    let day = local.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", day / 3600, day % 3600 / 60)
}

/// Howard Hinnant's civil_from_days: the inverse of the count `unix_seconds` makes.
pub(crate) fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Seconds this computer's zone is ahead of UTC now.
pub fn local_offset_now() -> i64 {
    local_offset(now())
}

/// Seconds this computer's zone is ahead of UTC at `at`. Windows has no `localtime_r` here: it shows UTC.
#[cfg(unix)]
pub fn local_offset(at: i64) -> i64 {
    let when = at as libc::time_t;
    // SAFETY: both pointers name live values of the right type; localtime_r writes only into `parts`.
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&when, &mut parts) }.is_null() {
        return 0;
    }
    parts.tm_gmtoff as i64
}

#[cfg(not(unix))]
pub fn local_offset(_: i64) -> i64 {
    0
}

/// `2.2s`, `1m 03s`, `1h 02m`: how long something took.
pub fn duration(millis: i64) -> String {
    let ms = millis.max(0);
    match ms {
        0..10_000 => format!("{:.1}s", ms as f64 / 1000.0),
        10_000..60_000 => format!("{}s", ms / 1000),
        60_000..3_600_000 => format!("{}m {:02}s", ms / 60_000, ms / 1000 % 60),
        _ => format!("{}h {:02}m", ms / 3_600_000, ms / 60_000 % 60),
    }
}

/// `0:07`, `4:32`, `1:02:03`: a running clock, as a live status line counts a turn.
pub fn running(millis: i64) -> String {
    let s = millis.max(0) / 1000;
    match s {
        0..3600 => format!("{}:{:02}", s / 60, s % 60),
        _ => format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60),
    }
}

/// How long something ran: start to end, or to `now` while it runs.
pub fn elapsed(started: &str, ended: Option<&str>) -> Option<String> {
    let start = unix_millis(started)?;
    let end = match ended {
        Some(ended) => unix_millis(ended)?,
        None => std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64,
    };
    Some(duration(end - start))
}

/// Seconds since the Unix epoch, now.
pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn span(seconds: i64) -> Option<(i64, &'static str)> {
    let s = seconds.max(0);
    match s {
        0..60 => None,
        60..3600 => Some((s / 60, "m")),
        3600..86_400 => Some((s / 3600, "h")),
        86_400..2_592_000 => Some((s / 86_400, "d")),
        2_592_000..31_536_000 => Some((s / 2_592_000, "mo")),
        _ => Some((s / 31_536_000, "y")),
    }
}

fn since(stamp: &str, at: i64) -> Option<Option<(i64, &'static str)>> {
    Some(span(at - unix_seconds(stamp)?))
}

/// `now`, `13m`, `2h`, `3d`: the short form list rows use.
pub fn ago(stamp: &str) -> String {
    short(stamp, now())
}

fn short(stamp: &str, at: i64) -> String {
    match since(stamp, at) {
        Some(Some((n, unit))) => format!("{n}{unit}"),
        Some(None) => "now".into(),
        None => String::new(),
    }
}

/// `now`, `13m`, `2h`, `3d` for a time in milliseconds since the Unix epoch.
pub fn ago_ms(at_ms: i64) -> String {
    short_secs(at_ms.div_euclid(1000), now())
}

/// `now`, `13m`, `2h`, `3d` between two times in seconds.
pub fn ago_at(then: i64, at: i64) -> String {
    short_secs(then, at)
}

fn short_secs(then: i64, at: i64) -> String {
    match span(at - then) {
        Some((n, unit)) => format!("{n}{unit}"),
        None => "now".into(),
    }
}

/// `just now`, `13m ago`: for sentences like "Created 13m ago".
pub fn ago_long(stamp: &str) -> String {
    long(stamp, now())
}

fn long(stamp: &str, at: i64) -> String {
    match since(stamp, at) {
        Some(Some((n, unit))) => format!("{n}{unit} ago"),
        Some(None) => "just now".into(),
        None => String::new(),
    }
}

/// An RFC 3339 UTC stamp for Unix milliseconds `ms`, as the daemon writes them: for tests that build rows.
#[cfg(test)]
pub fn stamp(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since the epoch (Howard Hinnant's civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}000000Z", rest / 3600, rest % 3600 / 60, rest % 60, ms.rem_euclid(1000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_clock_counts_minutes_and_seconds_then_hours() {
        assert_eq!(running(-5), "0:00");
        assert_eq!(running(7_900), "0:07");
        assert_eq!(running(272_000), "4:32");
        assert_eq!(running(3_723_000), "1:02:03");
    }

    #[test]
    fn stamps_read_as_unix_seconds() {
        assert_eq!(unix_seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_seconds("2026-12-05T02:21:49.170000000Z"), Some(1_796_437_309));
        assert_eq!(unix_seconds("2000-02-29T12:00:00Z"), Some(951_825_600));
        assert_eq!(unix_seconds("garbage"), None);
    }

    #[test]
    fn days_map_back_to_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(1_796_437_309 / 86_400), (2026, 12, 5));
        assert_eq!(civil_from_days(951_825_600 / 86_400), (2000, 2, 29));
    }

    #[test]
    fn durations_and_fractions() {
        assert_eq!(unix_millis("2026-12-05T02:21:49.170000000Z"), Some(1_796_437_309_170));
        assert_eq!(unix_millis("2026-12-05T02:21:49Z"), Some(1_796_437_309_000));
        assert_eq!(duration(2_240), "2.2s");
        assert_eq!(duration(42_000), "42s");
        assert_eq!(duration(63_000), "1m 03s");
        assert_eq!(duration(3_720_000), "1h 02m");
        assert_eq!(elapsed("2026-12-05T02:21:49.5Z", Some("2026-12-05T02:21:52Z")).as_deref(), Some("2.5s"));
    }

    #[test]
    fn the_clock_is_hours_minutes_seconds() {
        let shown = clock("2026-12-05T02:21:49Z");
        assert_eq!(shown.len(), 8);
        assert_eq!(shown.matches(':').count(), 2);
    }

    #[test]
    fn spans_round_down_to_one_unit() {
        let at = unix_seconds("2026-12-05T03:00:00Z").unwrap();
        assert_eq!(short("2026-12-05T02:59:30Z", at), "now");
        assert_eq!(short("2026-12-05T02:47:00Z", at), "13m");
        assert_eq!(short("2026-12-05T00:30:00Z", at), "2h");
        assert_eq!(short("2026-12-01T03:00:00Z", at), "4d");
        assert_eq!(long("2026-12-05T02:47:00Z", at), "13m ago");
        assert_eq!(long("2026-12-05T03:00:30Z", at), "just now");
        assert_eq!(short("bad", at), "");
        assert_eq!(short_secs(at - 7200, at), "2h");
        assert_eq!(short_secs(at + 5, at), "now");
    }
}

/// A clock that counts up from `started_at_ms` (Unix ms), as `running` writes it. An animation redraws it once a
/// second while it is drawn, so its owner keeps no timer and nothing else redraws.
pub fn live_clock(id: impl Into<gpui::ElementId>, started_at_ms: u64) -> impl gpui::IntoElement {
    use gpui::{AnimationExt as _, ParentElement as _, Styled as _};
    let started_at = i64::try_from(started_at_ms).unwrap_or(i64::MAX);
    gpui::div().flex_none().with_animation(id, gpui::Animation::new(std::time::Duration::from_secs(1)).repeat().with_max_fps(1.0), move |d, _| {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |n| i64::try_from(n.as_millis()).unwrap_or(i64::MAX));
        d.child(running(now.saturating_sub(started_at)))
    })
}
