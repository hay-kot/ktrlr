//! The `cron` source: a node that emits one message per due time of a cron expression.
//!
//! It holds no state. Each poll emits the newest due time at or before now, keyed by that time, so the nodes after it see the same
//! message until the next due time and dedupe on its `id` as they do for any source.

use std::time::Duration;

use jiff::ZonedDateTime;
use ktrlr_kernel::cron::Cron;
use serde_json::{Value, json};

/// How often a cron source polls: a due time is a minute, so a poll each minute sees every one.
pub const INTERVAL: Duration = Duration::from_secs(60);
/// How far back a poll looks for the newest due time. A monthly expression still has a due time to show after a fresh load.
pub const LOOKBACK: Duration = Duration::from_secs(31 * 24 * 3600);
/// A due time older than this at the poll that sees it came while the daemon was down or asleep: a poll runs every minute.
pub const MISSED_AFTER: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq)]
pub struct CronSource {
    /// The expression as written, which the message carries: a cron expression, or `$inputs.<key>`.
    pub schedule: String,
    /// The parsed expression. None while `schedule` is `$inputs.<key>` and the daemon has not filled in the input of this machine.
    pub cron: Option<Cron>,
    pub missed: Missed,
}

/// The prefix of a schedule that is a plugin input.
pub const INPUT_REF: &str = "$inputs.";

/// What a due time the daemon slept through does: emit it at the next poll, or wait for the next due time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missed {
    Run,
    Skip,
}


impl CronSource {
    /// The input key of a `$inputs.<key>` schedule.
    pub fn input(&self) -> Option<&str> {
        self.schedule.strip_prefix(INPUT_REF)
    }

    /// The message of the newest due time at or before `now`, or none when there is none in `LOOKBACK`, or when it is missed and
    /// `missed` is skip. `node` names the source node, for the title.
    pub fn message(&self, node: &str, now: &ZonedDateTime) -> Option<Value> {
        let due = self.cron.as_ref()?.latest_due(i64::MIN, now, LOOKBACK)?;
        let late = now.timestamp().as_second() - due.timestamp().as_second();
        if self.missed == Missed::Skip && late > MISSED_AFTER.as_secs() as i64 {
            return None;
        }
        let stamp = due.timestamp().to_string();
        let dt = due.datetime();
        let clock = format!("{:04}-{:02}-{:02} {:02}:{:02}", dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute());
        Some(json!({
            "id": stamp,
            "title": format!("{node} {clock}"),
            "due": stamp,
            "updatedAt": stamp,
            "schedule": self.schedule,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(expr: &str, missed: Missed) -> CronSource {
        CronSource { schedule: expr.to_owned(), cron: Some(Cron::parse(expr).unwrap()), missed }
    }

    fn at(stamp: &str) -> ZonedDateTime {
        stamp.parse().unwrap()
    }

    #[test]
    fn a_poll_emits_the_newest_due_time_keyed_by_that_time() {
        let daily = source("0 9 * * *", Missed::Run);
        let message = daily.message("morning", &at("2026-12-07T09:00:30-06:00[America/Chicago]")).unwrap();
        assert_eq!(message["id"], "2026-12-07T15:00:00Z");
        assert_eq!(message["due"], message["id"]);
        assert_eq!(message["title"], "morning 2026-12-07 09:00");
        assert_eq!(message["schedule"], "0 9 * * *");
        let later = daily.message("morning", &at("2026-12-07T17:00:00-06:00[America/Chicago]")).unwrap();
        assert_eq!(later["id"], message["id"], "the same due time until the next one, so a re-poll starts nothing new");
        let next_day = daily.message("morning", &at("2026-12-08T09:01:00-06:00[America/Chicago]")).unwrap();
        assert_eq!(next_day["id"], "2026-12-08T15:00:00Z");
    }

    #[test]
    fn skip_drops_a_due_time_the_daemon_slept_through_and_run_keeps_it() {
        let now = at("2026-12-07T13:00:00-06:00[America/Chicago]");
        assert!(source("0 9 * * *", Missed::Skip).message("n", &now).is_none());
        assert!(source("0 9 * * *", Missed::Run).message("n", &now).is_some());
        let on_time = at("2026-12-07T09:01:00-06:00[America/Chicago]");
        assert!(source("0 9 * * *", Missed::Skip).message("n", &on_time).is_some());
    }

    #[test]
    fn nothing_due_in_the_lookback_emits_nothing() {
        let leap_day = source("0 0 29 2 *", Missed::Run);
        assert!(leap_day.message("n", &at("2026-12-07T09:00:00-06:00[America/Chicago]")).is_none());
    }
}
