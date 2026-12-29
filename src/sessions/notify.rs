//! How a notification reaches the person: which of sound, toast, desktop and
//! Dock bounce fire for one history row. Pure, so the window only gathers the
//! facts (the row, the item it came from, the clock, where the person is).
//! The row stays in the daemon's history whatever this says; muting only stops delivery.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Where a daemon session keeps its mode: a client prop, so it follows the
/// session to every machine.
pub const SESSION_PROP: &str = "ktrlr.notify";

/// Shared state for a plain space (no daemon session): space id -> mode.
pub const SESSION_FLAGS: &str = "session.notify";

/// Shared state for one agent: `agent_key` -> mode.
pub const AGENT_FLAGS: &str = "agent.notify";

/// The key of an agent in `AGENT_FLAGS`: its session and its name in the session, so the flag outlives the agent's terminal (a switch to the
/// conversation view and back) and two sessions' agents of one name stay apart.
pub fn agent_key(session: &str, agent: &str) -> String {
    format!("{session}/{agent}")
}

/// What one session or agent asks for, on top of the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Default,
    /// Desktop notifications even while the app is in front (but not while looking at the item).
    Always,
    /// Nothing is delivered for it.
    Mute,
}

impl Mode {
    pub fn parse(name: &str) -> Option<Mode> {
        match name {
            "default" => Some(Mode::Default),
            "always" => Some(Mode::Always),
            "mute" => Some(Mode::Mute),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::Default => "default",
            Mode::Always => "always",
            Mode::Mute => "mute",
        }
    }

    /// A stored flag. `true` is what the on/off flag wrote before modes existed; it meant "always".
    pub fn from_stored(value: &Value) -> Mode {
        match value {
            Value::Bool(true) => Mode::Always,
            Value::String(name) => Mode::parse(name).unwrap_or_default(),
            _ => Mode::Default,
        }
    }

    /// What is stored: nothing for the default.
    pub fn to_stored(self) -> Option<&'static str> {
        (self != Mode::Default).then(|| self.name())
    }
}

/// A daemon session answers from its props alone; a plain space from the shared flags.
pub fn session_mode(daemon_props: Option<&Value>, shared_flags: Option<&Value>, id: &str) -> Mode {
    match daemon_props {
        Some(props) => Mode::from_stored(&props[SESSION_PROP]),
        None => shared_flags.map_or(Mode::Default, |f| Mode::from_stored(&f[id])),
    }
}

/// An agent's own mode wins over its session's; the default defers to the session.
pub fn agent_mode(agent_flags: Option<&Value>, key: &str, session: Mode) -> Mode {
    match agent_flags.map_or(Mode::Default, |f| Mode::from_stored(&f[key])) {
        Mode::Default => session,
        own => own,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Desktop {
    /// While the app is not the active window, or for an item set to Always.
    Background,
    /// Whenever the person is not looking at the item.
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    NeedsYou,
    Finished,
    Stopped,
    /// Raised by a mod or `ktrl notify`: the `events` setting always allows it.
    #[serde(skip)]
    Raised,
}

impl Event {
    /// From the history row's `event`.
    pub fn from_row(name: &str) -> Event {
        match name {
            "needs_you" => Event::NeedsYou,
            "finished" => Event::Finished,
            "stopped" => Event::Stopped,
            _ => Event::Raised,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Code,
    Chat,
    Terminal,
    Remote,
}

/// `from` and `to` as `HH:MM` on this computer's clock. A range may cross midnight.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuietHours {
    pub from: String,
    pub to: String,
}

impl QuietHours {
    pub fn problem(&self) -> Option<String> {
        [("from", &self.from), ("to", &self.to)].into_iter().find(|(_, time)| minutes_of(time).is_none()).map(|(key, time)| format!("notifications.quiet_hours.{key} {time:?} is not HH:MM"))
    }

    fn contains(&self, now: u32) -> bool {
        let (Some(from), Some(to)) = (minutes_of(&self.from), minutes_of(&self.to)) else { return false };
        match from.cmp(&to) {
            std::cmp::Ordering::Equal => false,
            std::cmp::Ordering::Less => (from..to).contains(&now),
            std::cmp::Ordering::Greater => now >= from || now < to,
        }
    }
}

fn minutes_of(time: &str) -> Option<u32> {
    let bytes = time.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' || ![0, 1, 3, 4].iter().all(|&i| bytes[i].is_ascii_digit()) {
        return None;
    }
    let (h, m) = (time[..2].parse::<u32>().ok()?, time[3..].parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// settings.json `notifications`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Notifications {
    pub desktop: Desktop,
    pub dock_bounce: bool,
    /// The unread count on the bell in the page bar.
    pub badge: bool,
    /// Keep the Needs you button in the page bar when nothing waits. Not written while off: a build before v0.1.362 refuses a
    /// settings.json that has the key.
    #[serde(skip_serializing_if = "is_false")]
    pub always_show_needs_you: bool,
    pub events: Vec<Event>,
    pub kinds: Vec<Kind>,
    pub do_not_disturb: bool,
    pub quiet_hours: Option<QuietHours>,
    pub mute_tags: Vec<String>,
    pub toasts: Toasts,
}

/// settings.json `notifications.toasts`: how many toasts show at once, how long they stay, and how old a row may be
/// and still toast. Hayden (t-6p61pzhr): thirty toasts at once covered the screen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Toasts {
    /// The most toasts on screen. A new one pushes the oldest out, and a "+N more" row counts what went.
    pub limit: u32,
    /// How long an info toast stays. One that needs the person, a warning or an error stays twice as long.
    pub seconds: u32,
    /// A row older than this when it reaches the app (after a reconnect, or a sync from another machine) only goes
    /// to the notifications list.
    pub stale_seconds: u32,
}

impl Default for Toasts {
    fn default() -> Self {
        Toasts { limit: 3, seconds: 8, stale_seconds: 60 }
    }
}

impl Toasts {
    /// At least one toast shows, or none would ever say "+N more".
    pub fn limit(&self) -> usize {
        self.limit.max(1) as usize
    }

    /// How long a toast of `level` stays, in milliseconds.
    pub fn millis(&self, level: Option<&str>) -> u64 {
        let base = u64::from(self.seconds.max(1)) * 1000;
        match level {
            Some("needs" | "error" | "warning") => base * 2,
            _ => base,
        }
    }

    /// Whether a row made at `at_ms` is too old to toast at `now_ms` (both Unix milliseconds). A row with no time, or
    /// one from a clock ahead of this one, is not.
    pub fn stale(&self, at_ms: Option<i64>, now_ms: i64) -> bool {
        at_ms.is_some_and(|at| now_ms - at > i64::from(self.stale_seconds) * 1000)
    }
}

impl Default for Notifications {
    fn default() -> Self {
        Notifications {
            desktop: Desktop::Background,
            dock_bounce: true,
            badge: true,
            always_show_needs_you: false,
            events: vec![Event::NeedsYou, Event::Finished, Event::Stopped],
            kinds: vec![Kind::Code, Kind::Chat, Kind::Terminal, Kind::Remote],
            do_not_disturb: false,
            quiet_hours: None,
            mute_tags: Vec::new(),
            toasts: Toasts::default(),
        }
    }
}

/// The events an old `notify_on` list ("blocked", "done") asked for.
pub fn events_from_notify_on(names: &[String]) -> Vec<Event> {
    let mut events = Vec::new();
    if names.iter().any(|n| n == "blocked") {
        events.push(Event::NeedsYou);
    }
    if names.iter().any(|n| n == "done") {
        events.extend([Event::Finished, Event::Stopped]);
    }
    events
}

/// A history row and the item it is about.
pub struct Row<'a> {
    pub event: Event,
    /// The row's level is `needs`.
    pub needs: bool,
    /// None when the row names nothing the kind filter knows (a mod's note with no target).
    pub kind: Option<Kind>,
    pub mode: Mode,
    pub tags: &'a [String],
}

/// Where the person is, and what the clock says.
pub struct Moment {
    /// Minutes since local midnight.
    pub minutes: u32,
    pub window_active: bool,
    /// The item is on screen in the active window.
    pub looking: bool,
    /// settings.json `sounds.enabled`.
    pub sounds: bool,
    /// The row is older than `toasts.stale_seconds`: it reached the app late.
    pub stale: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Delivery {
    pub sound: bool,
    pub toast: bool,
    pub desktop: bool,
    pub bounce: bool,
}

impl Delivery {
    pub fn is_silent(&self) -> bool {
        *self == Delivery::default()
    }
}

/// Whether the settings and the item's own mode let the row tell the person at all, whatever the clock and the
/// window say. The bell counts only these rows.
pub fn wanted(n: &Notifications, row: &Row) -> bool {
    // An item's own mode beats the global filters both ways (t-x272ej8t): Mute silences it whatever they allow, and
    // Always opts it back in whatever they leave out. Quiet hours, do not disturb and the desktop setting still apply.
    match row.mode {
        Mode::Mute => false,
        Mode::Always => true,
        Mode::Default => {
            (row.event == Event::Raised || n.events.contains(&row.event))
                && row.kind.is_none_or(|k| n.kinds.contains(&k))
                && !row.tags.iter().any(|t| n.mute_tags.iter().any(|m| m.eq_ignore_ascii_case(t)))
        }
    }
}

pub fn delivery(n: &Notifications, row: &Row, at: &Moment) -> Delivery {
    // A late row is history, not news: it waits in the notifications list, unread, with nothing to tell.
    if !wanted(n, row) || at.stale {
        return Delivery::default();
    }
    let toast = !at.looking;
    let quiet = n.do_not_disturb || n.quiet_hours.as_ref().is_some_and(|q| q.contains(at.minutes));
    if quiet {
        return Delivery { toast, ..Delivery::default() };
    }
    let desktop = !at.looking
        && match n.desktop {
            Desktop::Never => false,
            Desktop::Background => !at.window_active || row.mode == Mode::Always,
            Desktop::Always => true,
        };
    Delivery {
        // Finishing in front of the person is not news; needing them always is.
        sound: at.sounds && (row.event == Event::NeedsYou || !at.looking),
        toast,
        desktop,
        // Away from the app the Dock may be all the person sees of a row that needs them.
        bounce: n.dock_bounce && row.needs && !at.window_active,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOON: u32 = 12 * 60;

    fn row(event: Event) -> Row<'static> {
        Row { event, needs: event == Event::NeedsYou, kind: Some(Kind::Code), mode: Mode::Default, tags: &[] }
    }

    fn away() -> Moment {
        Moment { minutes: NOON, window_active: false, looking: false, sounds: true, stale: false }
    }

    fn front() -> Moment {
        Moment { window_active: true, ..away() }
    }

    fn all() -> Delivery {
        Delivery { sound: true, toast: true, desktop: true, bounce: true }
    }

    #[test]
    fn a_stored_true_means_always() {
        assert_eq!(Mode::from_stored(&json!(true)), Mode::Always);
        assert_eq!(Mode::from_stored(&json!("always")), Mode::Always);
        assert_eq!(Mode::from_stored(&json!("mute")), Mode::Mute);
        assert_eq!(Mode::from_stored(&json!(false)), Mode::Default);
        assert_eq!(Mode::from_stored(&json!("bogus")), Mode::Default);
        assert_eq!(Mode::from_stored(&Value::Null), Mode::Default);
        assert_eq!(Mode::Default.to_stored(), None);
        assert_eq!(Mode::Mute.to_stored(), Some("mute"));
    }

    #[test]
    fn a_daemon_session_answers_from_its_props() {
        let props = json!({ "props": {} });
        let on = json!({ SESSION_PROP: "mute" });
        let shared = json!({ "s1": "always" });
        assert_eq!(session_mode(Some(&on), None, "s1"), Mode::Mute);
        assert_eq!(session_mode(Some(&props), Some(&shared), "s1"), Mode::Default, "a daemon session ignores the shared flag");
    }

    #[test]
    fn a_plain_space_answers_from_shared_flags() {
        let shared = json!({ "s1": "mute", "s3": true });
        assert_eq!(session_mode(None, Some(&shared), "s1"), Mode::Mute);
        assert_eq!(session_mode(None, Some(&shared), "s3"), Mode::Always);
        assert_eq!(session_mode(None, Some(&shared), "s2"), Mode::Default);
        assert_eq!(session_mode(None, None, "s1"), Mode::Default);
    }

    #[test]
    fn an_agents_own_mode_wins_over_its_sessions() {
        let flags = json!({ "s-1/claude": "mute", "s-1/pi": "always", "s-1/codex": "default" });
        let key = |agent| agent_key("s-1", agent);
        assert_eq!(agent_mode(Some(&flags), &key("claude"), Mode::Always), Mode::Mute);
        assert_eq!(agent_mode(Some(&flags), &key("pi"), Mode::Mute), Mode::Always);
        assert_eq!(agent_mode(Some(&flags), &key("codex"), Mode::Mute), Mode::Mute);
        assert_eq!(agent_mode(Some(&flags), &agent_key("s-2", "claude"), Mode::Always), Mode::Always, "another session's agent of the same name is another agent");
        assert_eq!(agent_mode(None, &key("claude"), Mode::Always), Mode::Always);
    }

    #[test]
    fn by_default_the_app_in_the_back_gets_everything() {
        let n = Notifications::default();
        assert_eq!(delivery(&n, &row(Event::NeedsYou), &away()), all());
        let finished = delivery(&n, &row(Event::Finished), &away());
        assert_eq!(finished, Delivery { bounce: false, ..all() });
    }

    #[test]
    fn the_app_in_front_shows_a_toast_and_no_desktop_notification() {
        let n = Notifications::default();
        let d = delivery(&n, &row(Event::Finished), &front());
        assert_eq!(d, Delivery { sound: true, toast: true, desktop: false, bounce: false });
        assert!(!delivery(&n, &row(Event::NeedsYou), &front()).bounce, "the Dock only bounces for the app in the back");
    }

    #[test]
    fn looking_at_the_item_shows_no_toast_and_a_blocked_one_still_sounds() {
        let n = Notifications::default();
        let looking = Moment { looking: true, ..front() };
        assert_eq!(delivery(&n, &row(Event::Finished), &looking), Delivery::default());
        assert_eq!(delivery(&n, &row(Event::NeedsYou), &looking), Delivery { sound: true, ..Delivery::default() });
    }

    #[test]
    fn sounds_follow_the_sounds_setting_and_a_raised_row_has_one() {
        let n = Notifications::default();
        let silent = Moment { sounds: false, ..away() };
        assert!(!delivery(&n, &row(Event::NeedsYou), &silent).sound);
        assert!(delivery(&n, &row(Event::Raised), &away()).sound, "one sound for every notification");
    }

    #[test]
    fn desktop_modes() {
        let mut n = Notifications::default();
        let always = Row { mode: Mode::Always, ..row(Event::Finished) };
        n.desktop = Desktop::Background;
        assert!(delivery(&n, &row(Event::Finished), &away()).desktop);
        assert!(!delivery(&n, &row(Event::Finished), &front()).desktop);
        assert!(delivery(&n, &always, &front()).desktop, "an item set to Always notifies the desktop with the app in front");
        n.desktop = Desktop::Always;
        assert!(delivery(&n, &row(Event::Finished), &front()).desktop);
        let looking = Moment { looking: true, ..front() };
        assert!(!delivery(&n, &always, &looking).desktop, "never for what the person is looking at");
        n.desktop = Desktop::Never;
        assert!(!delivery(&n, &row(Event::Finished), &away()).desktop);
        assert!(!delivery(&n, &always, &away()).desktop);
        assert!(delivery(&n, &row(Event::Finished), &away()).toast, "a toast does not depend on the desktop setting");
    }

    #[test]
    fn the_dock_bounce_has_its_own_switch() {
        let n = Notifications { dock_bounce: false, ..Notifications::default() };
        let d = delivery(&n, &row(Event::NeedsYou), &away());
        assert!(!d.bounce && d.desktop && d.sound);
    }

    #[test]
    fn an_item_set_to_always_alerts_with_every_global_filter_off_and_a_default_one_stays_silent() {
        let off = Notifications { events: vec![], kinds: vec![], mute_tags: vec!["quiet".into()], ..Notifications::default() };
        let tags = ["quiet".to_owned()];
        for event in [Event::NeedsYou, Event::Finished, Event::Stopped] {
            let always = Row { mode: Mode::Always, kind: Some(Kind::Chat), tags: &tags, ..row(event) };
            let d = delivery(&off, &always, &front());
            assert!(d.toast && d.sound && d.desktop, "{event:?}: toast, sound and desktop, the app in front too: {d:?}");
            let default = Row { mode: Mode::Default, ..always };
            assert!(delivery(&off, &default, &away()).is_silent(), "{event:?}: a default item follows the settings");
        }
        let quiet = Notifications { do_not_disturb: true, ..off };
        let always = Row { mode: Mode::Always, kind: Some(Kind::Chat), ..row(Event::NeedsYou) };
        assert_eq!(delivery(&quiet, &always, &away()), Delivery { toast: true, ..Delivery::default() }, "quiet still means a toast only");
    }

    #[test]
    fn a_muted_item_delivers_nothing() {
        let muted = Row { mode: Mode::Mute, ..row(Event::NeedsYou) };
        assert!(delivery(&Notifications::default(), &muted, &away()).is_silent());
    }

    #[test]
    fn events_filter_agent_rows_but_not_raised_ones() {
        let n = Notifications { events: vec![Event::NeedsYou], ..Notifications::default() };
        assert!(!delivery(&n, &row(Event::NeedsYou), &away()).is_silent());
        assert!(delivery(&n, &row(Event::Finished), &away()).is_silent());
        assert!(delivery(&n, &row(Event::Stopped), &away()).is_silent());
        let none = Notifications { events: vec![], ..Notifications::default() };
        assert!(!delivery(&none, &row(Event::Raised), &away()).is_silent());
    }

    #[test]
    fn kinds_filter_rows_that_have_one() {
        let n = Notifications { kinds: vec![Kind::Code], ..Notifications::default() };
        let of = |kind| Row { kind, ..row(Event::NeedsYou) };
        assert!(!delivery(&n, &of(Some(Kind::Code)), &away()).is_silent());
        for kind in [Kind::Chat, Kind::Terminal, Kind::Remote] {
            assert!(delivery(&n, &of(Some(kind)), &away()).is_silent(), "{kind:?}");
        }
        assert!(!delivery(&n, &of(None), &away()).is_silent(), "a row about nothing in particular is not filtered");
    }

    #[test]
    fn a_muted_tag_silences_its_items_whatever_the_case() {
        let n = Notifications { mute_tags: vec!["Noisy".into()], ..Notifications::default() };
        let tags = vec!["a".to_owned(), "noisy".to_owned()];
        assert!(delivery(&n, &Row { tags: &tags, ..row(Event::NeedsYou) }, &away()).is_silent());
        let other = vec!["a".to_owned()];
        assert!(!delivery(&n, &Row { tags: &other, ..row(Event::NeedsYou) }, &away()).is_silent());
    }

    #[test]
    fn do_not_disturb_and_quiet_hours_leave_the_toast_only() {
        let toast_only = Delivery { toast: true, ..Delivery::default() };
        let dnd = Notifications { do_not_disturb: true, ..Notifications::default() };
        assert_eq!(delivery(&dnd, &row(Event::NeedsYou), &away()), toast_only);
        let looking = Moment { looking: true, ..front() };
        assert!(delivery(&dnd, &row(Event::NeedsYou), &looking).is_silent(), "no toast for what the person is looking at");
        let quiet = Notifications { quiet_hours: Some(QuietHours { from: "09:00".into(), to: "17:00".into() }), ..Notifications::default() };
        assert_eq!(delivery(&quiet, &row(Event::NeedsYou), &away()), toast_only);
        let after = Moment { minutes: 17 * 60, ..away() };
        assert_eq!(delivery(&quiet, &row(Event::NeedsYou), &after), all(), "the end is outside the range");
    }

    #[test]
    fn quiet_hours_cross_midnight() {
        let quiet = QuietHours { from: "22:00".into(), to: "08:00".into() };
        let at = |h: u32, m: u32| quiet.contains(h * 60 + m);
        assert!(at(22, 0) && at(23, 59) && at(0, 0) && at(7, 59));
        assert!(!at(8, 0) && !at(12, 0) && !at(21, 59));
        let empty = QuietHours { from: "10:00".into(), to: "10:00".into() };
        assert!(!empty.contains(10 * 60), "equal times name no hours");
    }

    #[test]
    fn quiet_hours_must_be_clock_times() {
        let ok = QuietHours { from: "00:00".into(), to: "23:59".into() };
        assert_eq!(ok.problem(), None);
        for bad in ["24:00", "9:00", "12:60", "noon", "12-00", ""] {
            let q = QuietHours { from: bad.into(), to: "08:00".into() };
            assert!(q.problem().is_some(), "{bad:?}");
        }
    }

    #[test]
    fn notify_on_maps_to_events() {
        let names = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(events_from_notify_on(&names(&["blocked", "done"])), vec![Event::NeedsYou, Event::Finished, Event::Stopped]);
        assert_eq!(events_from_notify_on(&names(&["blocked"])), vec![Event::NeedsYou]);
        assert_eq!(events_from_notify_on(&names(&["done"])), vec![Event::Finished, Event::Stopped]);
        assert!(events_from_notify_on(&names(&["bogus"])).is_empty());
    }

    /// t-6p61pzhr: a row that reached the app late tells nobody, but it still counts on the bell (`wanted`), because it
    /// is unread in the list.
    #[test]
    fn a_late_row_is_silent_and_still_counts() {
        let n = Notifications::default();
        let late = Moment { stale: true, ..away() };
        assert!(delivery(&n, &row(Event::NeedsYou), &late).is_silent());
        assert!(wanted(&n, &row(Event::NeedsYou)));
        let always = Row { mode: Mode::Always, ..row(Event::NeedsYou) };
        assert!(delivery(&n, &always, &late).is_silent(), "an item set to Always doesn't toast a late row either");
    }

    #[test]
    fn toasts_default_to_three_eight_seconds_and_a_minute() {
        let toasts = Toasts::default();
        assert_eq!((toasts.limit(), toasts.millis(Some("info")), toasts.millis(None)), (3, 8000, 8000));
        assert_eq!((toasts.millis(Some("needs")), toasts.millis(Some("error")), toasts.millis(Some("warning"))), (16000, 16000, 16000), "an answer waits longer");
        let now = 1_800_000_000_000;
        assert!(!toasts.stale(Some(now - 60_000), now), "a minute old still toasts");
        assert!(toasts.stale(Some(now - 61_000), now));
        assert!(!toasts.stale(None, now) && !toasts.stale(Some(now + 5_000), now), "no time, or a clock ahead: not late");
        assert_eq!(Toasts { limit: 0, seconds: 0, stale_seconds: 0 }.limit(), 1, "one toast at least");
        assert_eq!(Toasts { limit: 0, seconds: 0, stale_seconds: 0 }.millis(None), 1000);
    }

    #[test]
    fn toast_settings_read_from_settings_json_and_refuse_unknown_keys() {
        let n: Notifications = serde_json::from_value(json!({ "toasts": { "limit": 5 } })).unwrap();
        assert_eq!(n.toasts, Toasts { limit: 5, ..Toasts::default() }, "unset keys keep their defaults");
        assert!(serde_json::from_value::<Notifications>(json!({ "toasts": { "max": 5 } })).is_err());
    }
}
