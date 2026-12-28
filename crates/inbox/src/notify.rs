//! The rules of a `notify` node, with no store and no clock of their own: the notifications it composes, which messages are new to a node
//! and which of those raise a notification.
//!
//! A message is new to a node by its occurrence, `"{id}:{state}:{updatedAt}"`, so an item that changes state or is updated again
//! counts as new, whatever the source. A node's first poll only records occurrences (the baseline), so an inbox that fills for the
//! first time stays quiet.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::Value;

use crate::template;
use crate::workflow::Notify;

/// More firings than this in one poll raise one summary notification instead.
pub const MAX_SEPARATE: usize = 3;

/// The item a message is about and the occurrence of it this message stands for. None when it has no id.
pub fn occurrence(message: &Value) -> Option<(String, String)> {
    let id = message.get("id")?.as_str().filter(|id| !id.is_empty())?;
    let field = |name: &str| message.get(name).and_then(Value::as_str).unwrap_or_default();
    Some((id.to_owned(), format!("{id}:{}:{}", field("state"), field("updatedAt"))))
}

/// What a node recorded before, for the items of one poll.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct History {
    /// The node has had its first poll.
    pub baselined: bool,
    /// (item, occurrence) pairs recorded.
    pub seen: HashSet<(String, String)>,
    /// When the node last raised a notification for an item, in milliseconds.
    pub last_fired: HashMap<String, i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub item: String,
    pub occurrence: String,
    pub fired: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Decision {
    /// Indexes into the poll's messages, in message order.
    pub fire: Vec<usize>,
    /// Every occurrence of the poll, once each. The store keeps what it had and adds what is new.
    pub records: Vec<Record>,
}

/// Decides which `messages` of one poll raise a notification. An occurrence recorded before never does. A new occurrence of an item
/// the node raised for less than `cooldown` before is recorded and stays quiet.
pub fn decide(history: &History, messages: &[Value], now: i64, cooldown: Duration) -> Decision {
    let cooldown = i64::try_from(cooldown.as_millis()).unwrap_or(i64::MAX);
    let mut last_fired = history.last_fired.clone();
    let mut done: HashSet<(String, String)> = HashSet::new();
    let mut decision = Decision::default();
    for (index, message) in messages.iter().enumerate() {
        let Some((item, occurrence)) = occurrence(message) else { continue };
        if !done.insert((item.clone(), occurrence.clone())) {
            continue;
        }
        let new = !history.seen.contains(&(item.clone(), occurrence.clone()));
        let cooled = last_fired.get(&item).is_none_or(|at| now.saturating_sub(*at) >= cooldown);
        let fired = new && history.baselined && cooled;
        if fired {
            last_fired.insert(item.clone(), now);
            decision.fire.push(index);
        }
        decision.records.push(Record { item, occurrence, fired });
    }
    decision
}

/// A notification to raise, before its level and source are added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raise {
    pub title: String,
    pub body: Option<String>,
    /// The page a click opens: the message's own `url`. A summary stands for several messages and has none.
    pub url: Option<String>,
}

/// The message's top-level `url` when it is an http or https address. Anything else (a `javascript:` or `file:` string, a number) is
/// not a page to open from a notification.
pub fn message_url(message: &Value) -> Option<String> {
    http_url(message.get("url")?.as_str()?)
}

/// `text` trimmed, when it is an http or https address with a host and no spaces.
pub fn http_url(text: &str) -> Option<String> {
    let url = text.trim();
    let scheme_end = url.find("://")?;
    let scheme = &url[..scheme_end];
    let has_host = url.len() > scheme_end + 3 && !url[scheme_end + 3..].starts_with('/');
    ((scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) && has_host && !url.contains(char::is_whitespace)).then(|| url.to_owned())
}

/// The characters of a card's body its notification shows.
const CARD_BODY_CHARS: usize = 200;

/// What the notification of a card says of its body, a Markdown text: the first line in plain words, since no notification draws Markdown.
pub fn card_body(body: &str) -> Option<String> {
    ktrlr_card::first_plain_line(body, CARD_BODY_CHARS)
}

/// The notifications for the messages that fired: one each, or one summary when there are more than `MAX_SEPARATE`. A title that
/// renders blank falls back to the message's `id`. A template that fails to render still raises, with the error as its body, so
/// the person sees the mistake in the workflow instead of losing the notification. The body goes out in plain words, as a card's does
/// (`card_body`); the error keeps its characters.
pub fn compose(node: &Notify, workflow_name: &str, fired: &[&Value]) -> Vec<Raise> {
    let id_of = |message: &Value| message.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
    let title_of = |message: &Value| match template::render(&node.title, message) {
        Ok(title) if !title.trim().is_empty() => Ok(title.trim().to_owned()),
        Ok(_) => Ok(id_of(message)),
        Err(error) => Err(format!("title template: {error}")),
    };
    if fired.len() > MAX_SEPARATE {
        let first: Vec<String> = fired.iter().take(MAX_SEPARATE).map(|message| title_of(message).unwrap_or_else(|_| id_of(message))).collect();
        return vec![Raise { title: format!("{} new in {workflow_name}", fired.len()), body: Some(first.join("\n")), url: None }];
    }
    fired
        .iter()
        .map(|message| {
            let (title, title_error) = match title_of(message) {
                Ok(title) => (title, None),
                Err(error) => (id_of(message), Some(error)),
            };
            let body = match node.body.as_ref().map(|body| template::render(body, message)) {
                Some(Ok(body)) => Some(ktrlr_card::plain_lines(&body)).filter(|body| !body.is_empty()),
                Some(Err(error)) => Some(format!("body template: {error}")),
                None => None,
            };
            Raise { title, body: title_error.or(body), url: message_url(message) }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::workflow::NotifyLevel;

    const MINUTE: Duration = Duration::from_secs(60);

    fn message(id: &str, updated: &str) -> Value {
        json!({"id": id, "title": format!("T {id}"), "state": "open", "updatedAt": updated})
    }

    fn node(title: &str, body: Option<&str>) -> Notify {
        Notify { title: title.to_owned(), body: body.map(str::to_owned), level: NotifyLevel::Info, cooldown: 5 * MINUTE }
    }

    #[test]
    fn an_occurrence_names_the_item_state_and_update_time() {
        assert_eq!(occurrence(&message("a#1", "t1")), Some(("a#1".into(), "a#1:open:t1".into())));
        assert_eq!(occurrence(&json!({"id": "x"})), Some(("x".into(), "x::".into())));
        assert_eq!(occurrence(&json!({"title": "x"})), None);
        assert_eq!(occurrence(&json!({"id": 5})), None);
    }

    fn seen_of(messages: &[Value]) -> HashSet<(String, String)> {
        messages.iter().filter_map(occurrence).collect()
    }

    #[test]
    fn the_first_poll_records_everything_and_fires_nothing() {
        let messages = [message("a", "1"), message("b", "1")];
        let decision = decide(&History::default(), &messages, 1000, MINUTE);
        assert!(decision.fire.is_empty());
        assert_eq!(decision.records.len(), 2);
        assert!(decision.records.iter().all(|record| !record.fired));
    }

    #[test]
    fn a_later_poll_fires_only_for_an_occurrence_it_has_not_recorded() {
        let before = [message("a", "1")];
        let history = History { baselined: true, seen: seen_of(&before), last_fired: HashMap::new() };
        let messages = [message("a", "1"), message("b", "1")];
        let decision = decide(&history, &messages, 1000, MINUTE);
        assert_eq!(decision.fire, [1]);
        assert_eq!(decision.records.iter().map(|r| (r.item.as_str(), r.fired)).collect::<Vec<_>>(), [("a", false), ("b", true)]);
        assert!(decide(&History { seen: seen_of(&messages), ..history }, &messages, 2000, MINUTE).fire.is_empty());
    }

    #[test]
    fn a_new_occurrence_inside_the_cooldown_is_recorded_without_firing() {
        let history = History { baselined: true, seen: seen_of(&[message("a", "1")]), last_fired: HashMap::from([("a".to_owned(), 1_000_000)]) };
        let updated = [message("a", "2")];
        let inside = decide(&history, &updated, 1_000_000 + 299_999, 5 * MINUTE);
        assert!(inside.fire.is_empty());
        assert_eq!(inside.records, [Record { item: "a".into(), occurrence: "a:open:2".into(), fired: false }]);
        assert_eq!(decide(&history, &updated, 1_000_000 + 300_000, 5 * MINUTE).fire, [0]);
        assert_eq!(decide(&history, &updated, 1_000_001, Duration::ZERO).fire, [0]);
    }

    #[test]
    fn one_item_fires_once_per_poll_and_a_message_without_an_id_is_ignored() {
        let history = History { baselined: true, ..History::default() };
        let messages = [message("a", "1"), message("a", "2"), message("a", "1"), json!({"title": "no id"})];
        let decision = decide(&history, &messages, 5000, 5 * MINUTE);
        assert_eq!(decision.fire, [0]);
        assert_eq!(decision.records.len(), 2);
    }

    #[test]
    fn up_to_three_firings_raise_one_notification_each_and_more_raise_a_summary() {
        let messages: Vec<Value> = (1..=5).map(|n| json!({"id": format!("i{n}"), "title": format!("Title {n}"), "repo": "acme/app"})).collect();
        let refs: Vec<&Value> = messages.iter().collect();
        let separate = compose(&node("{{title}}", Some("{{repo}}")), "Work", &refs[..3]);
        assert_eq!(separate, [("Title 1", "acme/app"), ("Title 2", "acme/app"), ("Title 3", "acme/app")].map(|(title, body)| Raise { title: title.into(), body: Some(body.into()), url: None }));
        let summary = compose(&node("{{title}}", Some("{{repo}}")), "Work", &refs);
        assert_eq!(summary, [Raise { title: "5 new in Work".into(), body: Some("Title 1\nTitle 2\nTitle 3".into()), url: None }]);
        assert!(compose(&node("{{title}}", None), "Work", &[]).is_empty());
    }

    #[test]
    fn a_blank_title_falls_back_to_the_id_and_a_blank_body_is_none() {
        let message = json!({"id": "x#1", "title": " ", "repo": ""});
        assert_eq!(compose(&node("{{title}}", Some("{{repo}}")), "W", &[&message]), [Raise { title: "x#1".into(), body: None, url: None }]);
        let untitled = json!({"id": "x#2"});
        assert_eq!(compose(&node(crate::workflow::DEFAULT_NOTIFY_TITLE, None), "W", &[&untitled])[0].title, "x#2");
    }

    #[test]
    fn a_message_body_reads_in_plain_words_on_its_own_lines() {
        let message = json!({"id": "x#1", "title": "T", "repo": "acme/my_app", "num": 4, "body": "**212 GB** in `/var/my_app`\n\n- see [the log](https://x/1)"});
        let [raised] = &compose(&node("{{title}}", Some("{{repo}} #{{num}}\n{{body}}")), "W", &[&message])[..] else { panic!() };
        assert_eq!(raised.body.as_deref(), Some("acme/my_app #4\n212 GB in /var/my_app\nsee the log"));
        let table = json!({"id": "x#2", "title": "T", "body": "| a |\n| - |"});
        assert_eq!(compose(&node("{{title}}", Some("{{body}}")), "W", &[&table])[0].body, None, "nothing left to say");
    }

    #[test]
    fn a_cards_notification_says_its_first_line_cut_at_a_word() {
        assert_eq!(card_body("\n**/srv** has 1 GB left.\nMore.").as_deref(), Some("/srv has 1 GB left."));
        let long = card_body(&"word ".repeat(100)).unwrap();
        assert!(long.ends_with("word\u{2026}") && long.chars().count() <= CARD_BODY_CHARS + 1, "{long}");
        assert_eq!(card_body(""), None);
    }

    #[test]
    fn a_template_that_fails_still_raises_with_the_error_as_its_body() {
        let message = json!({"id": "x#1", "title": "T"});
        let [raised] = &compose(&node("{{ titel }}", Some("{{title}}")), "W", &[&message])[..] else { panic!() };
        assert_eq!(raised.title, "x#1");
        assert!(raised.body.as_deref().is_some_and(|body| body.starts_with("title template:") && body.contains("titel")), "{raised:?}");
        let [raised] = &compose(&node("{{title}}", Some("{{ rpo }}")), "W", &[&message])[..] else { panic!() };
        assert_eq!(raised.title, "T");
        assert!(raised.body.as_deref().is_some_and(|body| body.starts_with("body template:") && body.contains("rpo")), "{raised:?}");
    }

    #[test]
    fn a_single_notification_carries_the_messages_url_and_a_summary_carries_none() {
        let with_url = |n: usize| json!({"id": format!("i{n}"), "title": "T", "url": format!("https://example.com/pr/{n}")});
        let messages: Vec<Value> = (1..=5).map(with_url).collect();
        let refs: Vec<&Value> = messages.iter().collect();
        let single = compose(&node("{{title}}", None), "Work", &refs[..2]);
        assert_eq!(single.iter().map(|raise| raise.url.as_deref()).collect::<Vec<_>>(), [Some("https://example.com/pr/1"), Some("https://example.com/pr/2")]);
        assert_eq!(compose(&node("{{title}}", None), "Work", &refs)[0].url, None);
    }

    #[test]
    fn only_an_http_or_https_url_is_kept() {
        let url = |value: Value| message_url(&json!({"id": "a", "url": value}));
        assert_eq!(url(json!("http://example.com/a?b=1")).as_deref(), Some("http://example.com/a?b=1"));
        assert_eq!(url(json!(" HTTPS://example.com ")).as_deref(), Some("HTTPS://example.com"));
        for refused in [
            json!("javascript:alert(1)"),
            json!("file:///etc/passwd"),
            json!("ftp://example.com"),
            json!("example.com"),
            json!("https://"),
            json!("https:///x"),
            json!("https://a b"),
            json!(7),
            json!(null),
        ] {
            assert_eq!(url(refused.clone()), None, "{refused}");
        }
        assert_eq!(message_url(&json!({"id": "a"})), None);
        assert_eq!(message_url(&json!({"id": "a", "links": {"url": "https://example.com"}})), None, "only the top-level url counts");
    }
}
