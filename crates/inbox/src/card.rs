//! The card: what every item of an inbox shows, whoever sent it. An agent posts one with `inbox_item.post` and a workflow delivers one as a
//! message, a flat JSON object that scripts and action templates read.

use serde_json::{Map, Value, json};

use crate::classify::is_over;
use crate::github_client::ItemRef;

/// What happened. It sets the card's word and colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Level {
    #[default]
    Info,
    Success,
    Error,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Success => "success",
            Level::Error => "error",
        }
    }

    pub fn parse(word: &str) -> Option<Level> {
        [Level::Info, Level::Success, Level::Error].into_iter().find(|level| level.as_str() == word)
    }
}

/// How the card is drawn, and what its `data` holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    /// The title and body. `data` holds whatever else the source of a workflow sent.
    #[default]
    Note,
    /// `version` and up to `MAX_HIGHLIGHTS` `highlights`. The full notes are the body.
    Release,
    /// What GitHub says of the pull request: `repo`, `num`, `author`, `branch`, `ci`, `review`, `additions`, `deletions`, `labels`.
    Pr,
    /// A `ktrlr-chart`.
    Chart,
    /// `media_type`, `width`, `height`, `size`, `digest` and `alt`. The store keeps the bytes beside the card.
    Image,
    /// A GitHub issue. Only a workflow's GitHub source delivers one.
    Issue,
    /// A question an agent asked: `data.ask` is the ask's id, and the card shows what the ask holds. Only the daemon makes one.
    Question,
}

impl Kind {
    const ALL: [Kind; 7] = [Kind::Note, Kind::Release, Kind::Pr, Kind::Chart, Kind::Image, Kind::Issue, Kind::Question];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Note => "note",
            Kind::Release => "release",
            Kind::Pr => "pr",
            Kind::Chart => "chart",
            Kind::Image => "image",
            Kind::Issue => "issue",
            Kind::Question => "question",
        }
    }

    pub fn parse(word: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.as_str() == word)
    }
}

/// The highlights a release card shows: more belong in the body.
pub const MAX_HIGHLIGHTS: usize = 3;
const MAX_VERSION: usize = 100;
const MAX_HIGHLIGHT: usize = 200;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Card {
    pub title: String,
    /// The link the card opens, or empty.
    pub url: String,
    /// Markdown, or empty.
    pub body: String,
    pub level: Level,
    /// Worth an interruption.
    pub urgent: bool,
    pub kind: Kind,
    /// What the source says of the thing, lowercase: `open`, `merged`, `resolved`. Empty for a card nobody follows.
    pub state: String,
    pub data: Map<String, Value>,
}

impl Card {
    /// The card a workflow's message stands for. A release or chart brings its `data` under that name. Every other field the card has no
    /// place for goes in `data` as it is. A `kind` that is no card kind, or whose data does not fit, makes a note that keeps the word,
    /// so filters and actions still find it.
    pub fn from_message(message: &Value) -> Card {
        let mut rest = message.as_object().cloned().unwrap_or_default();
        rest.remove("id");
        let title = take_text(&mut rest, "title");
        let url = take_text(&mut rest, "url");
        let body = take_text(&mut rest, "body");
        let state = match take_text(&mut rest, "state") {
            state if state.is_empty() => "open".to_owned(),
            state => state.to_lowercase(),
        };
        let level = rest.get("level").and_then(Value::as_str).and_then(Level::parse);
        if level.is_some() {
            rest.remove("level");
        }
        let urgent = rest.get("urgent").and_then(Value::as_bool);
        if urgent.is_some() {
            rest.remove("urgent");
        }
        let word = take_text(&mut rest, "kind");
        let own_data = rest.get("data").and_then(Value::as_object);
        let (kind, data) = match (Kind::parse(&word), own_data) {
            (Some(kind @ (Kind::Release | Kind::Chart)), Some(data)) if check_data(kind, data).is_ok() => (kind, data.clone()),
            (Some(kind @ (Kind::Note | Kind::Pr | Kind::Issue)), _) => (kind, rest),
            _ => {
                if !word.is_empty() {
                    rest.insert("kind".to_owned(), Value::String(word));
                }
                (Kind::Note, rest)
            }
        };
        Card { title, url, body, level: level.unwrap_or_default(), urgent: urgent.unwrap_or_default(), kind, state, data }
    }

    /// The card as one flat object, as a workflow's message has it, for action templates and scripts.
    pub fn to_message(&self, id: &str) -> Value {
        let mut message = Map::new();
        if matches!(self.kind, Kind::Release | Kind::Chart | Kind::Image) {
            message.insert("data".to_owned(), Value::Object(self.data.clone()));
        }
        let card = json!({
            "id": id, "title": self.title, "url": self.url, "body": self.body, "level": self.level.as_str(), "urgent": self.urgent, "kind": self.kind.as_str(), "state": self.state,
        });
        message.extend(card.as_object().cloned().unwrap_or_default());
        if !message.contains_key("data") {
            message.extend(self.data.clone());
        }
        Value::Object(message)
    }
}

/// Takes a text field out of `fields`. A value that is no text stays where it is.
fn take_text(fields: &mut Map<String, Value>, name: &str) -> String {
    match fields.remove(name) {
        Some(Value::String(text)) => text,
        Some(other) => {
            fields.insert(name.to_owned(), other);
            String::new()
        }
        None => String::new(),
    }
}

/// Whether `data` is what a card of `kind` brings. The daemon fills in a pull request's and an image's itself, so neither brings any here.
pub fn check_data(kind: Kind, data: &Map<String, Value>) -> Result<(), String> {
    match kind {
        Kind::Release => check_release(data),
        Kind::Chart => ktrlr_chart::from_json(&Value::Object(data.clone())).map(drop),
        Kind::Note | Kind::Pr | Kind::Image | Kind::Issue if data.is_empty() => Ok(()),
        Kind::Note | Kind::Pr | Kind::Image | Kind::Issue => Err(format!("a {} card takes no data", kind.as_str())),
        Kind::Question => Err("only ask.create makes a question card".to_owned()),
    }
}

fn check_release(data: &Map<String, Value>) -> Result<(), String> {
    if let Some(unknown) = data.keys().find(|key| !["version", "highlights"].contains(&key.as_str())) {
        return Err(format!("a release has version and highlights, not {unknown:?}"));
    }
    let line = |value: &Value, limit: usize| value.as_str().is_some_and(|text| !text.trim().is_empty() && !text.contains('\n') && text.chars().count() <= limit);
    if !data.get("version").is_some_and(|version| line(version, MAX_VERSION)) {
        return Err(format!("a release needs a version: one line of at most {MAX_VERSION} characters"));
    }
    let Some(highlights) = data.get("highlights") else { return Ok(()) };
    let Some(highlights) = highlights.as_array().filter(|list| list.len() <= MAX_HIGHLIGHTS) else {
        return Err(format!("highlights is a list of at most {MAX_HIGHLIGHTS}: put the full notes in the body"));
    };
    if highlights.iter().all(|highlight| line(highlight, MAX_HIGHLIGHT)) { Ok(()) } else { Err(format!("a highlight is one line of at most {MAX_HIGHLIGHT} characters")) }
}

/// The host and pull request a link names: `https://github.com/acme/app/pull/7`, with or without a tab after the number.
pub fn pull_of_url(url: &str) -> Option<(String, ItemRef)> {
    let rest = url.trim().strip_prefix("https://")?;
    let path = rest.split(['?', '#']).next()?;
    let mut parts = path.split('/');
    let (host, owner, name, pull, number) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let named = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    (pull == "pull" && named(host) && named(owner) && named(name)).then_some(())?;
    Some((host.to_ascii_lowercase(), ItemRef { owner: owner.to_owned(), name: name.to_owned(), number: number.parse().ok()? }))
}

/// Which cards of a feed notify.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FeedNotify {
    Every,
    #[default]
    Urgent,
    Muted,
}

impl FeedNotify {
    pub fn as_str(self) -> &'static str {
        match self {
            FeedNotify::Every => "every",
            FeedNotify::Urgent => "urgent",
            FeedNotify::Muted => "muted",
        }
    }

    pub fn parse(word: &str) -> Option<FeedNotify> {
        [FeedNotify::Every, FeedNotify::Urgent, FeedNotify::Muted].into_iter().find(|notify| notify.as_str() == word)
    }

    /// Whether the change from `before` (None: a new card) to `now` notifies. An update does so only when the card turns urgent, when it
    /// turns into an error, or when what was urgent worked out, so a card that is posted again every minute interrupts when the trouble
    /// starts and when it is over. A card whose trouble had ended and that comes back counts as new.
    pub fn alerts(self, before: Option<&Card>, now: &Card) -> bool {
        let before = before.filter(|before| is_over(&now.state) || !is_over(&before.state));
        let over = before.is_some_and(|before| before.urgent && before.level != Level::Success && now.level == Level::Success);
        let started = before.is_none_or(|before| (now.urgent && !before.urgent) || (now.level == Level::Error && before.level != Level::Error));
        match self {
            FeedNotify::Every => started || over,
            FeedNotify::Urgent => (started && now.urgent) || over,
            FeedNotify::Muted => false,
        }
    }
}

/// How much of a card a feed's list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FeedCards {
    #[default]
    Full,
    Short,
}

impl FeedCards {
    pub fn as_str(self) -> &'static str {
        match self {
            FeedCards::Full => "full",
            FeedCards::Short => "short",
        }
    }

    pub fn parse(word: &str) -> Option<FeedCards> {
        [FeedCards::Full, FeedCards::Short].into_iter().find(|cards| cards.as_str() == word)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn a_message_becomes_a_card_and_the_same_message_again() {
        let message = json!({"id": "acme/app#7", "kind": "pr", "title": "T", "url": "u", "body": "b", "state": "OPEN", "repo": "acme/app", "num": 7, "labels": ["bug"]});
        let card = Card::from_message(&message);
        assert_eq!((card.kind, card.title.as_str(), card.state.as_str(), card.level, card.urgent), (Kind::Pr, "T", "open", Level::Info, false));
        assert_eq!(card.data, data(json!({"repo": "acme/app", "num": 7, "labels": ["bug"]})));
        let again = card.to_message("acme/app#7");
        assert_eq!(
            again,
            json!({"id": "acme/app#7", "kind": "pr", "title": "T", "url": "u", "body": "b", "state": "open", "level": "info", "urgent": false, "repo": "acme/app", "num": 7, "labels": ["bug"]})
        );
        assert_eq!(Card::from_message(&again), card);
    }

    #[test]
    fn a_kind_that_is_no_card_kind_is_a_note_that_keeps_the_word() {
        let card = Card::from_message(&json!({"id": "a", "title": "Disk full", "kind": "alert", "level": "error", "urgent": true, "severity": 2}));
        assert_eq!((card.kind, card.level, card.urgent), (Kind::Note, Level::Error, true));
        assert_eq!(card.data, data(json!({"kind": "alert", "severity": 2})));
        assert_eq!(card.to_message("a")["kind"], "alert");
        assert_eq!(Card::from_message(&json!({"id": "a", "kind": "image", "data": {"base64": "x"}})).kind, Kind::Note, "a workflow cannot send bytes");
        assert_eq!(Card::from_message(&json!({"id": "a", "kind": "release"})).kind, Kind::Note, "a release with no version");
    }

    #[test]
    fn a_field_of_the_wrong_type_stays_in_the_data() {
        let card = Card::from_message(&json!({"id": "a", "title": 5, "level": "loud", "urgent": "yes"}));
        assert_eq!((card.title.as_str(), card.level, card.urgent), ("", Level::Info, false));
        assert_eq!(card.data, data(json!({"title": 5, "level": "loud", "urgent": "yes"})));
    }

    #[test]
    fn a_workflow_sends_a_release_or_chart_with_its_data() {
        let release = Card::from_message(&json!({"id": "a", "title": "T", "kind": "release", "data": {"version": "v2"}}));
        assert_eq!((release.kind, &release.data), (Kind::Release, &data(json!({"version": "v2"}))));
        let chart = json!({"title": "p95", "kind": "bar", "categories": ["a"], "series": [{"name": "s", "values": [1]}]});
        let card = Card::from_message(&json!({"id": "a", "title": "T", "kind": "chart", "data": chart}));
        assert_eq!((card.kind, card.title.as_str(), &card.data), (Kind::Chart, "T", &data(chart.clone())));
        assert_eq!((card.to_message("a")["kind"].as_str(), &card.to_message("a")["data"]), (Some("chart"), &chart), "the chart's own kind and title stay apart from the card's");
    }

    #[test]
    fn each_kind_says_what_is_wrong_with_its_data() {
        let check = |kind, value| check_data(kind, &data(value));
        assert!(check(Kind::Release, json!({"version": "v2.14.0", "highlights": ["a", "b", "c"]})).is_ok());
        assert!(check(Kind::Release, json!({})).unwrap_err().contains("version"));
        assert!(check(Kind::Release, json!({"version": "two\nlines"})).is_err());
        assert!(check(Kind::Release, json!({"version": "v2", "highlights": ["a", "b", "c", "d"]})).unwrap_err().contains("at most 3"));
        assert!(check(Kind::Release, json!({"version": "v2", "highlights": [1]})).is_err());
        assert!(check(Kind::Release, json!({"version": "v2", "notes": "x"})).unwrap_err().contains("notes"));
        assert!(check(Kind::Chart, json!({"title": "T"})).unwrap_err().contains("series"));
        assert!(check(Kind::Pr, json!({"ci": "passing"})).unwrap_err().contains("no data"), "an agent cannot claim that CI passes");
        assert!(check(Kind::Note, json!({})).is_ok());
    }

    #[test]
    fn a_pull_request_link_names_its_host_repository_and_number() {
        let of = |url: &str| pull_of_url(url).map(|(host, item)| format!("{host} {}/{}#{}", item.owner, item.name, item.number));
        assert_eq!(of("https://github.com/acme/app/pull/7").as_deref(), Some("github.com acme/app#7"));
        assert_eq!(of(" https://GitHub.com/acme/app/pull/7/files?w=1#diff ").as_deref(), Some("github.com acme/app#7"));
        for url in
            ["https://github.com/acme/app/issues/7", "https://github.com/acme/app", "https://github.com/acme/app/pull/x", "http://github.com/acme/app/pull/7", "https://github.com/a b/app/pull/7", ""]
        {
            assert_eq!(of(url), None, "{url}");
        }
    }

    #[test]
    fn a_feed_notifies_for_a_new_card_when_the_trouble_starts_and_when_it_is_over() {
        let card = |level, urgent| Card { level, urgent, ..Card::default() };
        let (calm, urgent, broken, fixed) = (card(Level::Info, false), card(Level::Info, true), card(Level::Error, true), card(Level::Success, false));
        // (before, now, every, urgent only)
        let cases = [
            (None, &calm, true, false),
            (None, &urgent, true, true),
            (Some(&calm), &calm, false, false),
            (Some(&calm), &urgent, true, true),
            (Some(&calm), &card(Level::Error, false), true, false),
            (Some(&urgent), &broken, true, true),
            (Some(&broken), &broken, false, false),
            (Some(&broken), &fixed, true, true),
            (Some(&broken), &card(Level::Success, true), true, true),
            (Some(&calm), &fixed, false, false),
            (Some(&fixed), &fixed, false, false),
        ];
        for (index, (before, now, every, urgent)) in cases.into_iter().enumerate() {
            assert_eq!((FeedNotify::Every.alerts(before, now), FeedNotify::Urgent.alerts(before, now), FeedNotify::Muted.alerts(before, now)), (every, urgent, false), "case {index}");
        }
    }

    #[test]
    fn an_alert_that_ended_and_fires_again_notifies_again() {
        let alert = |state: &str| Card { level: Level::Error, urgent: true, state: state.into(), ..Card::default() };
        assert!(FeedNotify::Urgent.alerts(Some(&alert("resolved")), &alert("open")));
        assert!(!FeedNotify::Urgent.alerts(Some(&alert("open")), &alert("open")));
        assert!(!FeedNotify::Every.alerts(Some(&alert("open")), &alert("resolved")), "that it ended is no news of its own");
        assert!(!FeedNotify::Every.alerts(Some(&alert("resolved")), &alert("resolved")));
    }
}
