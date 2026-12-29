//! Who sent each of the person's messages, once people share the conversation, as the desktop's name line shows it
//! (`src/conversation_view/senders.rs`). The daemon names a guest's message in `from` only for text it sent for that guest; a row without
//! it is the host's, and the phone is always the host's. A guest's place starts at 1 again in every share, so it colours the guest only
//! while that share is live; a guest of an earlier share shows its name on the neutral disc. A conversation that is not shared and has no
//! guest's message, or one from a daemon older than `from`, shows no name lines.

use crate::chat::ChatRole;
use crate::transcript::ChatRow;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

/// The name line over one of the person's messages.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ChatSender {
    /// "You" for the host, else the guest's name: plain text, one line, at most [`NAME_LIMIT`] characters.
    pub name: String,
    /// The disc's one or two letters.
    pub initials: String,
    /// The theme's `chart_<n>` fill of a guest of a live share, 1 to 8 as the desktop picks it; None for the neutral disc.
    pub series: Option<u8>,
    /// The message starts a run of this person's messages and draws the line. One right after another of the same person's has the
    /// sender for VoiceOver and draws no line.
    pub starts: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Sender {
    Host,
    Guest { place: Option<u8>, share: Option<String>, name: String },
}

fn sender_of(item: &Value) -> Sender {
    let from = &item["from"];
    if !from.is_object() {
        return Sender::Host;
    }
    Sender::Guest {
        place: from["guest"].as_u64().and_then(|id| u8::try_from(id).ok()).filter(|id| *id > 0),
        share: from["share"].as_str().map(|share| bare_share(share).to_owned()),
        name: shown_name(from["name"].as_str().unwrap_or_default()),
    }
}

/// A share's id without the machine the hub puts in front of it (`box/sh-1`), as the host's daemon names it in `from`.
fn bare_share(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

/// The senders of a conversation's messages and the shares of it that are live now.
#[derive(Debug, Default)]
pub(crate) struct Senders {
    by_id: HashMap<String, Sender>,
    /// A guest's message is in the conversation: it shows who sent each message after the share ended too.
    guests_spoke: bool,
}

impl Senders {
    /// From the conversation's raw items, all of them and not only the window, so a guest's message out of sight still counts.
    pub(crate) fn of<'a>(items: impl IntoIterator<Item = &'a Value>) -> Self {
        let mut senders = Senders::default();
        for item in items {
            if item["kind"] != "user" {
                continue;
            }
            let sender = sender_of(item);
            senders.guests_spoke |= sender != Sender::Host;
            if let Some(id) = item["id"].as_str() {
                senders.by_id.insert(id.to_owned(), sender);
            }
        }
        senders
    }

    /// Sets the sender of each of the person's messages in `rows`, when the conversation is shared now (`live` holds the bare ids of its
    /// live shares) or has a guest's message. A message right after another of the same person's shares its line.
    pub(crate) fn name(&self, rows: &mut [ChatRow], live: &BTreeSet<String>) {
        if live.is_empty() && !self.guests_spoke {
            return;
        }
        let mut last: Option<&Sender> = None;
        for row in rows {
            let ChatRow::Turn { turn } = row else {
                last = None;
                continue;
            };
            if turn.role != ChatRole::User {
                last = None;
                continue;
            }
            let sender = self.by_id.get(&turn.id).unwrap_or(&Sender::Host);
            turn.sender = Some(shown(sender, live, last != Some(sender)));
            last = Some(sender);
        }
    }
}

fn shown(sender: &Sender, live: &BTreeSet<String>, starts: bool) -> ChatSender {
    match sender {
        Sender::Host => ChatSender { name: "You".into(), initials: "Y".into(), series: None, starts },
        Sender::Guest { place, share, name } => {
            let place = place.filter(|_| share.as_ref().is_some_and(|share| live.contains(share)));
            ChatSender { name: name.clone(), initials: initials_of(name), series: place.map(series_of), starts }
        }
    }
}

/// The desktop's `fill_of`: the theme's eight categorical colours by place, so guests who join one after another differ.
fn series_of(place: u8) -> u8 {
    place.wrapping_sub(1) % 8 + 1
}

/// The bare ids of the live shares of `agent`'s conversation in `session`, from `share.list`'s answer.
pub(crate) fn live_shares(list: &Value, session: &str, agent: &str) -> BTreeSet<String> {
    let mut live = BTreeSet::new();
    for share in list["shares"].as_array().into_iter().flatten() {
        take(&mut live, share, session, agent);
    }
    live
}

/// Takes one share view (of `share.list` or a `share.changed` event) into `live` when it is of this conversation. Whether it was.
pub(crate) fn take(live: &mut BTreeSet<String>, share: &Value, session: &str, agent: &str) -> bool {
    if !is_of(share, session, agent) {
        return false;
    }
    let Some(id) = share["id"].as_str().map(bare_share) else { return false };
    if share["state"] == "ended" { live.remove(id) } else { live.insert(id.to_owned()) }
}

/// Whether a share view is of `agent`'s conversation in `session`.
pub(crate) fn is_of(share: &Value, session: &str, agent: &str) -> bool {
    same_session(share, session) && share["agent"].as_str() == Some(agent)
}

/// The hub names a session `local/s-1` or `box/s-1`; a share names its machine and its session, bare from its own daemon or qualified.
fn same_session(share: &Value, session: &str) -> bool {
    let (machine, id) = session.split_once('/').unwrap_or(("local", session));
    let theirs = share["session"].as_str().unwrap_or_default();
    let (their_machine, their_id) = theirs.split_once('/').unwrap_or((share["machine"].as_str().unwrap_or("local"), theirs));
    !id.is_empty() && their_id == id && their_machine == machine
}

/// The most characters of a guest's name that a line shows, as on the desktop.
pub const NAME_LIMIT: usize = 40;

/// A guest chose its name, so the phone cleans it again whatever the daemon did: no control or invisible characters, at most
/// [`NAME_LIMIT`] characters, trimmed, and "A guest" when nothing is left.
fn shown_name(raw: &str) -> String {
    let clean: String = raw.chars().filter(|c| !c.is_control() && !is_invisible(*c)).take(NAME_LIMIT).collect();
    let clean = clean.trim();
    if clean.is_empty() { "A guest".to_owned() } else { clean.to_owned() }
}

fn initials_of(name: &str) -> String {
    let letters: String = name.split_whitespace().filter_map(|word| word.chars().find(|c| c.is_alphanumeric())).take(2).collect();
    if letters.is_empty() { "?".to_owned() } else { letters.to_uppercase() }
}

/// Characters that draw nothing or turn the text around them, so a name cannot pass for another's. The same set as `is_invisible` in the
/// app's `src/sharing/state.rs`; `the_invisible_set_is_the_desktops` holds the two together.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}' | '\u{0890}'..='\u{0891}' | '\u{08E2}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::turn_of;
    use crate::transcript::rows_of;
    use serde_json::json;

    fn user(id: &str, from: Option<(u8, &str)>) -> Value {
        match from {
            Some((guest, name)) => json!({"id": id, "kind": "user", "text": "hi", "from": {"guest": guest, "share": "sh-1", "name": name}}),
            None => json!({"id": id, "kind": "user", "text": "hi"}),
        }
    }

    fn reply(id: &str) -> Value {
        json!({"id": id, "kind": "assistant", "text": "ok"})
    }

    fn live(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    /// The sender each of the person's messages gets, in order: (name, series, starts).
    fn lines(items: &[Value], live: &BTreeSet<String>) -> Vec<Option<(String, Option<u8>, bool)>> {
        let turns: Vec<_> = items.iter().filter_map(turn_of).collect();
        let mut rows = rows_of(&turns.iter().collect::<Vec<_>>());
        Senders::of(items).name(&mut rows, live);
        rows.iter()
            .filter_map(|row| match row {
                ChatRow::Turn { turn } if turn.role == ChatRole::User => Some(turn.sender.as_ref().map(|s| (s.name.clone(), s.series, s.starts))),
                _ => None,
            })
            .collect()
    }

    fn line(name: &str, series: Option<u8>, starts: bool) -> Option<(String, Option<u8>, bool)> {
        Some((name.to_owned(), series, starts))
    }

    #[test]
    fn an_unshared_conversation_with_no_guest_message_names_nobody() {
        let items = [user("u1", None), reply("a1"), user("u2", None)];
        assert_eq!(lines(&items, &live(&[])), [None, None]);
        assert_eq!(lines(&items, &live(&["sh-1"])), [line("You", None, true), line("You", None, true)], "a live share names the host's messages");
    }

    #[test]
    fn a_daemon_older_than_from_changes_nothing() {
        let items = [json!({"id": "u1", "kind": "user", "text": "<guest name=\"Alex\">hi</guest>"}), reply("a1")];
        assert_eq!(lines(&items, &live(&[])), [None]);
        let turn = turn_of(&items[0]).unwrap();
        assert_eq!((turn.text.as_str(), turn.sender), ("<guest name=\"Alex\">hi</guest>", None), "the text stays as the daemon gave it");
    }

    #[test]
    fn a_guest_message_names_every_message_after_the_share_ended_on_the_neutral_disc() {
        let items = [user("u1", None), reply("a1"), user("g1", Some((2, "Alex Kim"))), reply("a2")];
        assert_eq!(lines(&items, &live(&[])), [line("You", None, true), line("Alex Kim", None, true)]);
        assert_eq!(lines(&items, &live(&["sh-1"])), [line("You", None, true), line("Alex Kim", Some(2), true)], "the guest's colour while its share lives");
        assert_eq!(lines(&items, &live(&["sh-2"])), [line("You", None, true), line("Alex Kim", None, true)], "place 2 of another share is someone else");
    }

    #[test]
    fn back_to_back_messages_of_one_person_share_a_line_and_a_new_person_gets_one() {
        let items = [user("g1", Some((1, "Alex"))), user("g2", Some((1, "Alex"))), user("s1", Some((3, "Sam"))), reply("a1"), user("s2", Some((3, "Sam"))), user("h1", None)];
        let starts: Vec<bool> = lines(&items, &live(&["sh-1"])).into_iter().map(|l| l.unwrap().2).collect();
        assert_eq!(starts, [true, false, true, true, true], "an answer between two messages starts a new run");
    }

    #[test]
    fn a_guest_takes_the_desktops_colour_by_place() {
        assert_eq!([1, 2, 8, 9, 16].map(series_of), [1, 2, 8, 1, 8]);
    }

    #[test]
    fn a_guests_name_is_one_clean_line() {
        assert_eq!(shown_name("Al\nex\u{202e} Kim\u{200b}"), "Alex Kim");
        assert_eq!(shown_name(" \u{202e} "), "A guest");
        assert_eq!(shown_name(&"x".repeat(100)).chars().count(), NAME_LIMIT);
        assert_eq!(shown_name("**[Alex](https://x.y)**"), "**[Alex](https://x.y)**", "the phone draws it as plain text, never Markdown");
        assert_eq!((initials_of("Alex Kim"), initials_of("**"), initials_of("sam")), ("AK".into(), "?".into(), "S".into()));
        let from = |from: Value| sender_of(&json!({"kind": "user", "from": from}));
        assert_eq!(from(json!("Hayden")), Sender::Host, "only the daemon's object names a guest");
        assert_eq!(from(json!({"guest": 0, "name": "Sam"})), Sender::Guest { place: None, share: None, name: "Sam".into() });
        assert_eq!(from(json!({"guest": 4, "share": "box/sh-1", "name": ""})), Sender::Guest { place: Some(4), share: Some("sh-1".into()), name: "A guest".into() });
    }

    #[test]
    fn only_the_live_shares_of_this_conversation_count() {
        let share = |id: &str, machine: &str, session: &str, agent: &str, state: &str| json!({"id": id, "machine": machine, "session": session, "agent": agent, "state": state});
        let list = json!({"shares": [
            share("sh-1", "local", "s-1", "claude", "live"),
            share("sh-2", "local", "s-1", "claude", "pending"),
            share("sh-3", "local", "s-1", "claude", "ended"),
            share("sh-4", "local", "s-1", "codex", "live"),
            share("sh-5", "local", "s-2", "claude", "live"),
            share("box/sh-6", "box", "box/s-1", "claude", "live"),
        ]});
        assert_eq!(live_shares(&list, "local/s-1", "claude"), live(&["sh-1", "sh-2"]));
        assert_eq!(live_shares(&list, "s-1", "claude"), live(&["sh-1", "sh-2"]), "a bare session is the hub's own");
        assert_eq!(live_shares(&list, "box/s-1", "claude"), live(&["sh-6"]));
        let mut now = live(&["sh-1"]);
        assert!(take(&mut now, &share("sh-1", "local", "s-1", "claude", "ended"), "local/s-1", "claude"));
        assert!(now.is_empty());
        assert!(!take(&mut now, &share("sh-7", "box", "s-1", "claude", "live"), "local/s-1", "claude"), "another machine's s-1");
        assert!(take(&mut now, &share("sh-8", "box", "s-1", "claude", "live"), "box/s-1", "claude"), "a remote daemon's bare session");
    }

    #[test]
    fn the_invisible_set_is_the_desktops() {
        fn set(source: &str) -> String {
            let from = source.find("fn is_invisible").expect("the source defines is_invisible");
            let open = from + source[from..].find("matches!(").expect("is_invisible is a matches!") + "matches!".len();
            let mut depth = 0usize;
            let close = source[open..]
                .char_indices()
                .find_map(|(at, c)| {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    (depth == 0).then_some(open + at)
                })
                .expect("the matches! closes");
            source[open..=close].split_whitespace().collect()
        }
        assert_eq!(
            set(include_str!("senders.rs")),
            set(include_str!("../../../src/sharing/state.rs")),
            "is_invisible here and in src/sharing/state.rs must list the same characters: change both together"
        );
    }
}
