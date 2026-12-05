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

fn now() -> i64 {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_read_as_unix_seconds() {
        assert_eq!(unix_seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_seconds("2026-12-05T02:21:49.170000000Z"), Some(1_796_437_309));
        assert_eq!(unix_seconds("2000-02-29T12:00:00Z"), Some(951_825_600));
        assert_eq!(unix_seconds("garbage"), None);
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
    }
}
