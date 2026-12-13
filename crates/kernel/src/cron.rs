//! Cron expressions for workspace schedules and the `cron` workflow source.
//!
//! Hive parses them with robfig/cron's standard parser, so this follows it:
//! five fields, `*` or `?`, lists, ranges, steps, month and weekday names,
//! and the `@yearly`, `@annually`, `@monthly`, `@weekly`, `@daily`,
//! `@midnight` and `@hourly` aliases. `@every` and `TZ=` prefixes parse in
//! Hive, but nothing a manifest should use needs them, so they are rejected
//! here with a message.

use jiff::civil::{DateTime, Weekday};
use jiff::tz::AmbiguousOffset;
use std::time::Duration;

use jiff::{ToSpan, ZonedDateTime};

/// How far past the start the search goes before giving up. An expression
/// like `0 0 29 2 *` can wait eight years across a skipped leap day.
const SEARCH_YEARS: i16 = 12;

/// How far back a schedule tick or a `cron` source poll looks for the
/// newest due time. A longer downtime still sees that one due time, a
/// monthly expression still has one after a fresh load, and the limit
/// bounds the work of a frequent expression.
pub const LOOKBACK: Duration = Duration::from_secs(31 * 24 * 3600);

/// A due time older than this at the tick or poll that sees it came while
/// the daemon was down or asleep: both run every minute.
pub const MISSED_AFTER: Duration = Duration::from_secs(120);

/// How many upcoming due times a schedule or a `cron` source row lists.
pub const NEXT_TIMES: usize = 3;

/// Whether `due` came while the daemon was down or asleep, as `now` sees it.
pub fn missed(due: &ZonedDateTime, now: &ZonedDateTime) -> bool {
    let late = now.timestamp().as_second() - due.timestamp().as_second();
    late > i64::try_from(MISSED_AFTER.as_secs()).unwrap_or(i64::MAX)
}

/// A due time as people read it in names and titles: `2026-12-07 09:00`,
/// in the time's own zone.
pub fn clock_text(at: &ZonedDateTime) -> String {
    let dt = at.datetime();
    format!("{:04}-{:02}-{:02} {:02}:{:02}", dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute())
}

/// When a cron comes due, in words (`Weekdays at 9:00`), for the common shapes: hourly, daily, weekdays, one weekday or one day of
/// the month at a fixed time, and the aliases that are one of those. None for any other expression, which reads best as written.
pub fn describe(expr: &str) -> Option<String> {
    let expr = match expr.trim() {
        "@hourly" => "0 * * * *",
        "@daily" | "@midnight" => "0 0 * * *",
        "@weekly" => "0 0 * * 0",
        "@monthly" => "0 0 1 * *",
        other => other,
    };
    let number =
        |field: &str, max: u32| -> Option<u32> { (!field.is_empty() && field.len() <= 2 && field.bytes().all(|b| b.is_ascii_digit())).then(|| field.parse().ok()).flatten().filter(|n| *n <= max) };
    let fields: Vec<&str> = expr.split_whitespace().collect();
    let [minute, hour, dom, month, dow] = fields[..] else { return None };
    let minute = number(minute, 59)?;
    if (hour, dom, month, dow) == ("*", "*", "*", "*") {
        return Some(if minute == 0 { "Every hour".to_owned() } else { format!("Every hour at :{minute:02}") });
    }
    let at = format!("{}:{minute:02}", number(hour, 23)?);
    match (dom, month, dow) {
        ("*", "*", "*") => Some(format!("Every day at {at}")),
        ("*", "*", "1-5") => Some(format!("Weekdays at {at}")),
        ("*", "*", day) => {
            const DAYS: [&str; 7] = ["Sundays", "Mondays", "Tuesdays", "Wednesdays", "Thursdays", "Fridays", "Saturdays"];
            Some(format!("{} at {at}", DAYS[number(day, 6)? as usize]))
        }
        (day, "*", "*") => {
            let day = number(day, 31).filter(|d| *d >= 1)?;
            let suffix = match (day % 10, day % 100) {
                (_, 11..=13) => "th",
                (1, _) => "st",
                (2, _) => "nd",
                (3, _) => "rd",
                _ => "th",
            };
            Some(format!("Monthly on the {day}{suffix} at {at}"))
        }
        _ => None,
    }
}

/// A parsed 5-field cron expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u32,
    days_of_month: u32,
    months: u16,
    days_of_week: u8,
    /// Whether the field was written with `*` or `?`. cron ANDs the two day
    /// fields when either is a wildcard and ORs them when both are given.
    dom_wildcard: bool,
    dow_wildcard: bool,
}

struct Bounds {
    name: &'static str,
    min: u32,
    max: u32,
    names: &'static [(&'static str, u32)],
}

const MINUTE: Bounds = Bounds { name: "minute", min: 0, max: 59, names: &[] };
const HOUR: Bounds = Bounds { name: "hour", min: 0, max: 23, names: &[] };
const DOM: Bounds = Bounds { name: "day of month", min: 1, max: 31, names: &[] };
const MONTH: Bounds = Bounds {
    name: "month",
    min: 1,
    max: 12,
    names: &[("jan", 1), ("feb", 2), ("mar", 3), ("apr", 4), ("may", 5), ("jun", 6), ("jul", 7), ("aug", 8), ("sep", 9), ("oct", 10), ("nov", 11), ("dec", 12)],
};
const DOW: Bounds = Bounds { name: "day of week", min: 0, max: 6, names: &[("sun", 0), ("mon", 1), ("tue", 2), ("wed", 3), ("thu", 4), ("fri", 5), ("sat", 6)] };

fn bad(expr: &str, why: impl std::fmt::Display) -> String {
    format!("cron {expr:?} is not valid: {why}")
}

impl Cron {
    pub fn parse(expr: &str) -> Result<Cron, String> {
        let trimmed = expr.trim();
        if trimmed.is_empty() {
            return Err("cron is required".to_owned());
        }
        let expanded = match trimmed {
            "@yearly" | "@annually" => "0 0 1 1 *",
            "@monthly" => "0 0 1 * *",
            "@weekly" => "0 0 * * 0",
            "@daily" | "@midnight" => "0 0 * * *",
            "@hourly" => "0 * * * *",
            other if other.starts_with("@every") => {
                return Err(bad(expr, "@every is not supported, use five fields"));
            }
            other if other.starts_with('@') => {
                return Err(bad(expr, format!("unrecognized descriptor {other:?}")));
            }
            other if other.starts_with("TZ=") || other.starts_with("CRON_TZ=") => {
                return Err(bad(expr, "a time zone prefix is not supported"));
            }
            other => other,
        };
        let fields: Vec<&str> = expanded.split_whitespace().collect();
        let [minute, hour, dom, month, dow] = fields[..] else {
            return Err(bad(expr, format!("expected exactly 5 fields, found {}", fields.len())));
        };
        let (minutes, _) = parse_field(expr, minute, &MINUTE)?;
        let (hours, _) = parse_field(expr, hour, &HOUR)?;
        let (days_of_month, dom_wildcard) = parse_field(expr, dom, &DOM)?;
        let (months, _) = parse_field(expr, month, &MONTH)?;
        let (days_of_week, dow_wildcard) = parse_field(expr, dow, &DOW)?;
        Ok(Cron { minutes, hours: hours as u32, days_of_month: days_of_month as u32, months: months as u16, days_of_week: days_of_week as u8, dom_wildcard, dow_wildcard })
    }

    /// The first matching minute strictly after `t`, in `t`'s zone. `None`
    /// when the expression never matches within the search window
    /// (`0 0 30 2 *`).
    ///
    /// A local time that does not exist (the spring-forward gap) is skipped.
    /// A local time that happens twice (the fall-back overlap) fires once, at
    /// its first occurrence, so a daily job does not run twice. The cost is
    /// that a very frequent job skips the repeated hour's second pass.
    pub fn after(&self, t: &ZonedDateTime) -> Option<ZonedDateTime> {
        let zone = t.time_zone();
        let local = t.datetime();
        let start = local.date().at(local.hour(), local.minute(), 0, 0);
        let mut at = start.checked_add(1.minute()).ok()?;
        let last_year = start.year().saturating_add(SEARCH_YEARS);
        while at.year() <= last_year {
            if !self.months_match(at.month() as u32) {
                at = first_of_next_month(at)?;
                continue;
            }
            if !self.day_matches(at) {
                at = start_of_next_day(at)?;
                continue;
            }
            if self.hours & (1 << at.hour()) == 0 {
                at = start_of_next_hour(at)?;
                continue;
            }
            if self.minutes & (1 << at.minute()) == 0 {
                at = at.checked_add(1.minute()).ok()?;
                continue;
            }
            let ambiguous = zone.to_ambiguous_zoned_datetime(at);
            let resolved = match ambiguous.offset() {
                AmbiguousOffset::Gap { .. } => None,
                AmbiguousOffset::Unambiguous { .. } => ambiguous.compatible().ok(),
                AmbiguousOffset::Fold { .. } => ambiguous.earlier().ok(),
            };
            if let Some(found) = resolved
                && found.timestamp() > t.timestamp()
            {
                return Some(found);
            }
            at = at.checked_add(1.minute()).ok()?;
        }
        None
    }

    /// The next `count` matching minutes after `now`, in `now`'s zone.
    pub fn upcoming(&self, now: &ZonedDateTime, count: usize) -> Vec<ZonedDateTime> {
        let mut times = Vec::new();
        let mut cursor = now.clone();
        while times.len() < count {
            let Some(next) = self.after(&cursor) else { break };
            times.push(next.clone());
            cursor = next;
        }
        times
    }

    /// The newest matching minute after `since` (Unix seconds) and at or
    /// before `now`, in `now`'s zone. The walk starts no earlier than
    /// `lookback` before `now`, which bounds the work of a frequent
    /// expression after a long downtime.
    pub fn latest_due(&self, since: i64, now: &ZonedDateTime, lookback: Duration) -> Option<ZonedDateTime> {
        let now_s = now.timestamp().as_second();
        let lookback_s = i64::try_from(lookback.as_secs()).unwrap_or(i64::MAX);
        let from = since.max(now_s.saturating_sub(lookback_s));
        let mut cursor = jiff::Timestamp::from_second(from).ok()?.to_zoned_datetime(now.time_zone().clone());
        let mut latest = None;
        while let Some(next) = self.after(&cursor) {
            if next.timestamp() > now.timestamp() {
                break;
            }
            latest = Some(next.clone());
            cursor = next;
        }
        latest
    }

    fn months_match(&self, month: u32) -> bool {
        self.months & (1 << month) != 0
    }

    fn day_matches(&self, at: DateTime) -> bool {
        let dom = self.days_of_month & (1 << at.day()) != 0;
        let dow = self.days_of_week & (1 << weekday_from_sunday(at.weekday())) != 0;
        if self.dom_wildcard || self.dow_wildcard { dom && dow } else { dom || dow }
    }
}

fn weekday_from_sunday(weekday: Weekday) -> u32 {
    weekday.to_sunday_zero_offset() as u32
}

fn first_of_next_month(at: DateTime) -> Option<DateTime> {
    let first = at.date().first_of_month().checked_add(1.month()).ok()?;
    Some(first.at(0, 0, 0, 0))
}

fn start_of_next_day(at: DateTime) -> Option<DateTime> {
    Some(at.date().tomorrow().ok()?.at(0, 0, 0, 0))
}

fn start_of_next_hour(at: DateTime) -> Option<DateTime> {
    at.date().at(at.hour(), 0, 0, 0).checked_add(1.hour()).ok()
}

/// Returns the bit set for one field and whether it was a wildcard.
fn parse_field(expr: &str, field: &str, bounds: &Bounds) -> Result<(u64, bool), String> {
    let mut bits = 0u64;
    let mut wildcard = false;
    for part in field.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, Some(step)),
            None => (part, None),
        };
        let (start, end, star) = if range == "*" || range == "?" {
            (bounds.min, bounds.max, true)
        } else if let Some((low, high)) = range.split_once('-') {
            (value(expr, low, bounds)?, value(expr, high, bounds)?, false)
        } else {
            let single = value(expr, range, bounds)?;
            // "5/15" runs from 5 to the field's maximum.
            (single, if step.is_some() { bounds.max } else { single }, false)
        };
        wildcard |= star;
        if start > end {
            return Err(bad(expr, format!("beginning of {} range ({start}) beyond end ({end})", bounds.name)));
        }
        let step = match step {
            None => 1,
            Some(text) => match text.parse::<u32>() {
                Ok(0) | Err(_) => {
                    return Err(bad(expr, format!("step {text:?} must be a positive number")));
                }
                Ok(step) => step,
            },
        };
        let mut v = start;
        while v <= end {
            bits |= 1 << v;
            v += step;
        }
    }
    Ok((bits, wildcard))
}

fn value(expr: &str, text: &str, bounds: &Bounds) -> Result<u32, String> {
    let lowered = text.to_ascii_lowercase();
    let parsed = bounds.names.iter().find(|(name, _)| *name == lowered).map(|(_, v)| *v).or_else(|| text.parse::<u32>().ok());
    let Some(parsed) = parsed else {
        return Err(bad(expr, format!("failed to parse {text:?} as {}", bounds.name)));
    };
    if parsed < bounds.min || parsed > bounds.max {
        return Err(bad(expr, format!("{} {parsed} is out of range [{}, {}]", bounds.name, bounds.min, bounds.max)));
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(stamp: &str) -> ZonedDateTime {
        stamp.parse().unwrap()
    }

    fn next(expr: &str, from: &str) -> String {
        Cron::parse(expr).unwrap().after(&at(from)).map(|z| z.to_string()).unwrap_or_else(|| "none".into())
    }

    const CHI: &str = "[America/Chicago]";

    #[test]
    fn matches_the_next_minute_strictly_after() {
        let from = format!("2026-03-02T08:00:00-06:00{CHI}");
        assert_eq!(next("0 8 * * *", &from), "2026-03-03T08:00:00-06:00[America/Chicago]");
        assert_eq!(next("* * * * *", &from), "2026-03-02T08:01:00-06:00[America/Chicago]");
        let from = format!("2026-03-02T07:59:59.5-06:00{CHI}");
        assert_eq!(next("0 8 * * *", &from), "2026-03-02T08:00:00-06:00[America/Chicago]");
    }

    #[test]
    fn lists_ranges_and_steps() {
        let from = format!("2026-03-02T08:00:00-06:00{CHI}");
        assert_eq!(next("*/15 * * * *", &from), "2026-03-02T08:15:00-06:00[America/Chicago]");
        assert_eq!(next("5,40 9-10 * * *", &from), "2026-03-02T09:05:00-06:00[America/Chicago]");
        assert_eq!(next("10-20/5 8 * * *", &from), "2026-03-02T08:10:00-06:00[America/Chicago]");
        assert_eq!(next("50/5 8 * * *", &from), "2026-03-02T08:50:00-06:00[America/Chicago]");
    }

    #[test]
    fn weekday_expressions_follow_hayden_s_manifest() {
        // 2026-03-02 is a Monday; "30 8 * * 1" is the ha-audit schedule.
        let from = format!("2026-03-02T08:30:00-06:00{CHI}");
        // The clocks changed on Mar 8, so the same wall time has a new offset.
        assert_eq!(next("30 8 * * 1", &from), "2026-03-09T08:30:00-05:00[America/Chicago]");
        assert_eq!(next("30 8 * * mon", &from), "2026-03-09T08:30:00-05:00[America/Chicago]");
        assert_eq!(next("0 0 * jan-feb sun", &from), "2027-01-03T00:00:00-06:00[America/Chicago]");
    }

    #[test]
    fn day_of_month_and_week_or_when_both_are_given() {
        let from = format!("2026-03-02T00:00:00-06:00{CHI}");
        // The 13th or any Friday: the first Friday (Mar 6) comes before the 13th.
        assert_eq!(next("0 0 13 * 5", &from), "2026-03-06T00:00:00-06:00[America/Chicago]");
        // A wildcard in either day field switches to AND: Friday the 13th.
        assert_eq!(next("0 0 13 * *", &from), "2026-03-13T00:00:00-05:00[America/Chicago]");
        // "*/2" counts as a wildcard too: odd days that are also Fridays.
        assert_eq!(next("0 0 */2 * 5", &from), "2026-03-13T00:00:00-05:00[America/Chicago]");
    }

    #[test]
    fn aliases_expand() {
        let from = format!("2026-03-02T08:30:00-06:00{CHI}");
        assert_eq!(next("@hourly", &from), "2026-03-02T09:00:00-06:00[America/Chicago]");
        assert_eq!(next("@daily", &from), "2026-03-03T00:00:00-06:00[America/Chicago]");
        assert_eq!(next("@midnight", &from), "2026-03-03T00:00:00-06:00[America/Chicago]");
        assert_eq!(next("@weekly", &from), "2026-03-08T00:00:00-06:00[America/Chicago]");
        assert_eq!(next("@monthly", &from), "2026-04-01T00:00:00-05:00[America/Chicago]");
        assert_eq!(next("@yearly", &from), "2027-01-01T00:00:00-06:00[America/Chicago]");
    }

    #[test]
    fn rejects_what_hive_rejects() {
        for expr in ["", "   ", "* * * *", "* * * * * *", "60 * * * *", "* 24 * * *", "* * 0 * *", "* * * 13 *", "* * * * 7", "*/0 * * * *", "5-1 * * * *", "a * * * *", "@sometimes", "* * 1,,2 * *"] {
            assert!(Cron::parse(expr).is_err(), "{expr:?}");
        }
        for expr in ["@every 5m", "TZ=UTC 0 8 * * *", "CRON_TZ=UTC 0 8 * * *"] {
            assert!(Cron::parse(expr).is_err(), "{expr:?}");
        }
    }

    #[test]
    fn an_impossible_date_has_no_next_time() {
        let from = format!("2026-03-02T00:00:00-06:00{CHI}");
        assert_eq!(next("0 0 30 2 *", &from), "none");
    }

    #[test]
    fn leap_day_waits_for_the_next_leap_year() {
        let from = format!("2026-03-02T00:00:00-06:00{CHI}");
        assert_eq!(next("0 0 29 2 *", &from), "2028-02-29T00:00:00-06:00[America/Chicago]");
    }

    #[test]
    fn a_time_in_the_spring_forward_gap_is_skipped() {
        // 2026-03-08: clocks jump from 02:00 to 03:00 in Chicago.
        let from = format!("2026-03-07T02:30:00-06:00{CHI}");
        assert_eq!(next("30 2 * * *", &from), "2026-03-09T02:30:00-05:00[America/Chicago]");
        let from = format!("2026-03-08T01:59:00-06:00{CHI}");
        assert_eq!(next("* * * * *", &from), "2026-03-08T03:00:00-05:00[America/Chicago]");
        assert_eq!(next("0 3 * * *", &from), "2026-03-08T03:00:00-05:00[America/Chicago]");
    }

    #[test]
    fn a_repeated_time_in_the_fall_back_overlap_fires_once() {
        // 2026-11-01: 02:00 CDT becomes 01:00 CST, so 01:30 happens twice.
        let from = format!("2026-10-31T01:30:00-05:00{CHI}");
        let first = Cron::parse("30 1 * * *").unwrap().after(&from.parse().unwrap()).unwrap();
        assert_eq!(first.to_string(), "2026-11-01T01:30:00-05:00[America/Chicago]");
        let second = Cron::parse("30 1 * * *").unwrap().after(&first).unwrap();
        assert_eq!(second.to_string(), "2026-11-02T01:30:00-06:00[America/Chicago]");
    }

    #[test]
    fn a_walk_through_the_overlap_never_goes_backwards() {
        let cron = Cron::parse("*/30 * * * *").unwrap();
        let mut t: ZonedDateTime = format!("2026-11-01T00:00:00-05:00{CHI}").parse().unwrap();
        for _ in 0..12 {
            let next = cron.after(&t).unwrap();
            assert!(next.timestamp() > t.timestamp(), "{t} -> {next}");
            t = next;
        }
    }

    #[test]
    fn results_stay_in_the_start_zone() {
        let from = at("2026-03-02T08:00:00+09:00[Asia/Tokyo]");
        assert_eq!(next("0 9 * * *", &from.to_string()), "2026-03-02T09:00:00+09:00[Asia/Tokyo]");
    }
    #[test]
    fn common_shapes_read_as_words_and_the_rest_does_not() {
        assert_eq!(describe("0 9 * * 1-5").as_deref(), Some("Weekdays at 9:00"));
        assert_eq!(describe(" 30  2 * * * ").as_deref(), Some("Every day at 2:30"));
        assert_eq!(describe("0 18 * * 0").as_deref(), Some("Sundays at 18:00"));
        assert_eq!(describe("0 * * * *").as_deref(), Some("Every hour"));
        assert_eq!(describe("5 * * * *").as_deref(), Some("Every hour at :05"));
        assert_eq!(describe("0 9 22 * *").as_deref(), Some("Monthly on the 22nd at 9:00"));
        assert_eq!(describe("0 9 11 * *").as_deref(), Some("Monthly on the 11th at 9:00"));
        assert_eq!(describe("@daily").as_deref(), Some("Every day at 0:00"));
        for expr in ["*/5 * * * *", "0 9 * * MON", "0 9 * 1 *", "0 9 1 * 1", "0 24 * * *", "0 9 * *", ""] {
            assert_eq!(describe(expr), None, "{expr:?}");
        }
    }
}
