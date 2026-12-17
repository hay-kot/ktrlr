//! Which app the person uses and which sessions it shows. Each running app has an id, reports its input and its shown sessions to its
//! daemon, and shows only the notifications that daemon addressed to it (`input.active`, `deliver_to`).

use std::collections::BTreeSet;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::Value;

/// How often an app reports input at most.
const REPORT_EVERY: Duration = Duration::from_secs(30);

/// How often an app repeats the sessions it shows: well inside the 10 minutes its daemon trusts a report.
pub const SHOWN_AGAIN: Duration = Duration::from_secs(5 * 60);

/// A person who steps through the sessions with a key held reports the one they stop at.
pub const SHOWN_SETTLES: Duration = Duration::from_millis(100);

/// How old an inbox notification may be and still be shown. An older one came in late, for example after a link came back up.
const INBOX_MAX_AGE_MS: i64 = 10 * 60 * 1000;

/// The id of this app process: `app-` and 8 lowercase letters or digits, made once per start. Nothing keeps it.
pub fn app_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
        // RandomState is seeded by the OS per process, which is all an id that need not be secret asks for.
        let mut bits = RandomState::new().hash_one(std::process::id());
        let tail: String = (0..8)
            .map(|_| {
                let letter = ALPHABET[(bits % ALPHABET.len() as u64) as usize] as char;
                bits /= ALPHABET.len() as u64;
                letter
            })
            .collect();
        format!("app-{tail}")
    })
}

/// Decides when the window tells the daemon about input.
#[derive(Default)]
pub struct Reporter {
    last: Option<Instant>,
}

impl Reporter {
    /// True when a report is due at `now`, and counts it as sent.
    pub fn due(&mut self, now: Instant) -> bool {
        if self.last.is_some_and(|last| now.duration_since(last) < REPORT_EVERY) {
            return false;
        }
        self.last = Some(now);
        true
    }
}

#[cfg(test)]
thread_local! {
    /// The reports a test's window made.
    pub static REPORTS: std::cell::RefCell<Vec<Value>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Tells the daemon which `sessions` this app shows and, with `input`, that the person is using it. Off the UI thread. A failure only costs
/// a notification showing elsewhere or a session's git counts up to a minute late.
pub fn report(sessions: &BTreeSet<String>, input: bool) {
    let params = serde_json::json!({ "app": app_id(), "sessions": sessions, "no_input": !input });
    #[cfg(test)]
    REPORTS.with_borrow_mut(|reports| reports.push(params));
    #[cfg(not(test))]
    std::thread::spawn(move || {
        if let Err(e) = crate::daemon::call("input.active", params) {
            tracing::debug!("input.active: {}", ktrlr_proto::log::redact(&e.message));
        }
    });
}

/// Whether this app shows a notification row (sound, desktop notification and toast). A hidden row stays in the history, unread.
/// `now_ms` is Unix milliseconds on this computer's clock.
pub fn shows_here(row: &Value, own_app: &str, now_ms: i64) -> bool {
    if row["deliver_to"].as_str().is_some_and(|app| app != own_app) {
        return false;
    }
    if row["kind"].as_str() == Some("inbox") {
        let age = row["at"].as_str().and_then(crate::ui::time::unix_millis).map(|at| now_ms - at);
        return age.is_none_or(|age| age <= INBOX_MAX_AGE_MS);
    }
    true
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    fn stamp(age_ms: i64) -> String {
        crate::ui::time::stamp(NOW - age_ms)
    }

    #[test]
    fn an_id_has_the_shape_the_daemon_accepts() {
        let id = app_id();
        assert_eq!(id.len(), 12, "{id}");
        assert!(id.strip_prefix("app-").is_some_and(|tail| tail.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())), "{id}");
        assert_eq!(id, app_id(), "one id for the whole process");
    }

    #[test]
    fn input_is_reported_at_most_every_thirty_seconds() {
        let start = Instant::now();
        let mut reporter = Reporter::default();
        assert!(reporter.due(start));
        assert!(!reporter.due(start + Duration::from_secs(29)));
        assert!(reporter.due(start + Duration::from_secs(30)));
        assert!(!reporter.due(start + Duration::from_secs(59)));
    }

    #[test]
    fn a_row_for_another_app_is_hidden_and_one_for_this_app_or_for_none_shows() {
        let row = |deliver_to: Value| json!({ "kind": "inbox", "at": stamp(1000), "deliver_to": deliver_to });
        assert!(!shows_here(&row(json!("app-other")), "app-mine", NOW));
        assert!(shows_here(&row(json!("app-mine")), "app-mine", NOW));
        assert!(shows_here(&row(Value::Null), "app-mine", NOW));
        assert!(shows_here(&json!({ "kind": "inbox", "at": stamp(1000) }), "app-mine", NOW));
    }

    #[test]
    fn an_inbox_row_older_than_ten_minutes_is_hidden() {
        let inbox = |age_ms: i64| json!({ "kind": "inbox", "at": stamp(age_ms), "deliver_to": "app-mine" });
        assert!(shows_here(&inbox(9 * 60 * 1000), "app-mine", NOW));
        assert!(!shows_here(&inbox(11 * 60 * 1000), "app-mine", NOW));
    }

    #[test]
    fn an_agent_row_ignores_age() {
        let agent = json!({ "kind": "agent", "at": stamp(3 * 60 * 60 * 1000) });
        assert!(shows_here(&agent, "app-mine", NOW));
    }
}
