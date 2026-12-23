//! What each running app last told this daemon: when the person used it, and which sessions it shows (`input.active`).

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use ktrlr_kernel::Timestamp;

/// How long a report of the shown sessions holds. An app repeats it well inside this, so it ends only for an app that closed or lost its link.
const SHOWN_LEASE: Duration = Duration::from_secs(600);

struct Report {
    input_at: Option<Timestamp>,
    seen: Instant,
    /// This machine's sessions the app shows, by bare id. None from an app that does not say.
    sessions: Option<BTreeSet<String>>,
}

#[derive(Default)]
pub(crate) struct Apps {
    reports: BTreeMap<String, Report>,
    /// When the person last used any app, on the push clock.
    last_input_ms: Option<i64>,
}

impl Apps {
    /// Records a report, and answers whether it puts a session on screen that no app showed before. `input`: the person used the app just now.
    pub(crate) fn report(&mut self, app: &str, input: bool, sessions: Option<BTreeSet<String>>) -> bool {
        let opened = sessions.iter().flatten().any(|id| !self.shows(id));
        let input_at = if input { Some(Timestamp::now()) } else { self.reports.get(app).and_then(|known| known.input_at) };
        self.reports.insert(app.to_owned(), Report { input_at, seen: Instant::now(), sessions });
        opened
    }

    pub(crate) fn input_seen(&mut self, now_ms: i64) {
        self.last_input_ms = Some(now_ms);
    }

    pub(crate) fn last_input_ms(&self) -> Option<i64> {
        self.last_input_ms
    }

    /// The app with the newest input, or None before any.
    pub(crate) fn most_recent(&self) -> Option<String> {
        self.reports.iter().filter(|(_, report)| report.input_at.is_some()).max_by_key(|(_, report)| report.input_at).map(|(app, _)| app.clone())
    }

    /// Whether an app may show `session`. An app that does not say which sessions it shows may show any.
    pub(crate) fn shows(&self, session: &str) -> bool {
        self.reports.values().filter(|report| report.seen.elapsed() < SHOWN_LEASE).any(|report| report.sessions.as_ref().is_none_or(|shown| shown.contains(session)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(ids: &[&str]) -> Option<BTreeSet<String>> {
        Some(ids.iter().map(|id| (*id).to_owned()).collect())
    }

    #[test]
    fn a_session_is_on_screen_while_one_app_shows_it() {
        let mut apps = Apps::default();
        assert!(!apps.shows("s-1"), "no app, nobody looks");
        assert!(apps.report("app-a", true, ids(&["s-1"])), "it comes on screen");
        assert!(!apps.report("app-b", true, ids(&["s-1"])), "another app shows it already");
        assert!(!apps.report("app-a", true, ids(&[])));
        assert!(apps.shows("s-1"), "app-b still does");
        apps.report("app-b", true, ids(&["s-2"]));
        assert!(!apps.shows("s-1") && apps.shows("s-2"));
    }

    #[test]
    fn an_app_that_does_not_say_what_it_shows_may_show_any_session() {
        let mut apps = Apps::default();
        apps.report("app-new", true, ids(&[]));
        assert!(!apps.report("app-old", true, None));
        assert!(apps.shows("s-1"));
    }

    #[test]
    fn a_report_that_is_not_renewed_ends() {
        let mut apps = Apps::default();
        apps.report("app-a", true, ids(&["s-1"]));
        let Some(long_ago) = Instant::now().checked_sub(SHOWN_LEASE) else { return };
        apps.reports.get_mut("app-a").unwrap().seen = long_ago;
        assert!(!apps.shows("s-1"));
        assert_eq!(apps.most_recent().as_deref(), Some("app-a"), "where the person last was does not end");
    }

    #[test]
    fn a_report_without_input_does_not_move_the_person() {
        let mut apps = Apps::default();
        apps.report("app-b", false, ids(&["s-1"]));
        assert_eq!(apps.most_recent(), None);
        apps.report("app-a", true, ids(&[]));
        apps.report("app-b", false, ids(&["s-2"]));
        assert_eq!(apps.most_recent().as_deref(), Some("app-a"));
        apps.report("app-a", false, ids(&["s-3"]));
        assert_eq!(apps.most_recent().as_deref(), Some("app-a"), "its own earlier input stays");
    }
}
