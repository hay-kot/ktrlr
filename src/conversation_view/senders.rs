//! Who sent each message, once people share the conversation. The daemon names a guest's message in `from` only for text it sent for
//! that guest; a row without it is the host's. Names, discs and fills are the ones the share chip, the guest rows and the typing line
//! use. A guest's place starts at 1 again in every share, so it colours a guest, or reads as "You", only in the share the viewer is in;
//! a guest of an earlier share shows its name on the neutral disc. A conversation that was never shared and has no guest's message
//! draws its messages as before.

use std::collections::HashMap;

use gpui::*;
use serde_json::Value;

use super::{ConversationView, is_run_item, is_subagents, is_wordless, space};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::sharing::state::{clean_text, initials_of, shown_name};
use crate::ui::guest_avatar::guest_avatar;
use crate::ui::tokens;

/// The person behind a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Sender {
    Host,
    /// A guest, by its place in `share` when the daemon gave one. `share` is the host's bare share id, on the host's screen only.
    Guest {
        id: Option<u8>,
        share: Option<String>,
        name: String,
    },
}

/// Who sent user row `item`: the guest the daemon named, else the host.
pub(super) fn sender_of(item: &Value) -> Sender {
    let from = &item["from"];
    if !from.is_object() {
        return Sender::Host;
    }
    Sender::Guest {
        id: from["guest"].as_u64().and_then(|id| u8::try_from(id).ok()).filter(|id| *id > 0),
        share: from["share"].as_str().map(|share| bare_share(share).to_owned()),
        name: shown_name(from["name"].as_str().unwrap_or_default()),
    }
}

/// A share's id without the machine the app puts in front of it (`box/sh-1`), as the host's daemon names it in `from`.
pub(super) fn bare_share(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

/// The name lines of a conversation's messages, found once per change of the conversation (`Facts`).
#[derive(Debug, Default, PartialEq)]
pub(super) struct Senders {
    /// Each message that starts a run of one person's messages, by item id, with its sender. A message right after another of the same
    /// person's shares that one's line.
    starts: HashMap<String, Sender>,
    /// A guest's message is in the conversation: it shows who sent each message after the share ended too.
    guests_spoke: bool,
}

impl Senders {
    pub(super) fn of(items: &[Value]) -> Self {
        let mut senders = Senders::default();
        let mut last: Option<(usize, Sender)> = None;
        for (ix, item) in items.iter().enumerate() {
            if item["kind"] != "user" || is_subagents(item) {
                continue;
            }
            let sender = sender_of(item);
            senders.guests_spoke |= sender != Sender::Host;
            let follows = last.as_ref().is_some_and(|(at, before)| *before == sender && shown_before(items, ix) == Some(*at));
            if !follows {
                senders.starts.insert(item["id"].as_str().unwrap_or_default().to_owned(), sender.clone());
            }
            last = Some((ix, sender));
        }
        senders
    }

    /// The sender to name above message `id`, when the conversation shows senders and the message starts a run.
    pub(super) fn line(&self, id: &str, shared: bool) -> Option<&Sender> {
        self.shows(shared).then(|| self.starts.get(id)).flatten()
    }

    pub(super) fn shows(&self, shared: bool) -> bool {
        shared || self.guests_spoke
    }

    /// The messages whose name line differs from `before`'s, with the share as it was then and as it is now.
    fn moved(&self, before: &Senders, was_shared: bool, shared: bool) -> Vec<String> {
        let ids = self.starts.keys().chain(before.starts.keys());
        let mut moved: Vec<String> = ids.filter(|id| self.line(id, shared) != before.line(id, was_shared)).cloned().collect();
        moved.sort();
        moved.dedup();
        moved
    }
}

/// The row drawn right above `ix`, as the feed skips rows with nothing to draw.
fn shown_before(items: &[Value], ix: usize) -> Option<usize> {
    items[..ix].iter().rposition(|item| is_run_item(item) || !is_wordless(item))
}

/// Who looks at the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Viewer {
    /// The host, with the bare ids of the conversation's live shares.
    Host { live: Vec<String> },
    /// A guest: the host's name as the share gives it, and this guest's own place when the welcome said it.
    Guest { host: String, you: Option<u8> },
}

/// What a name line shows: the words, the disc's letters and its fill (None: the neutral disc of the host).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Who {
    pub name: String,
    pub initials: String,
    pub guest: Option<u8>,
}

pub(super) fn who(sender: &Sender, viewer: &Viewer) -> Who {
    match (sender, viewer) {
        (Sender::Host, Viewer::Host { .. }) => Who { name: "You".into(), initials: "Y".into(), guest: None },
        (Sender::Host, Viewer::Guest { host, .. }) => Who { name: shown_host(host), initials: initials_of(host), guest: None },
        (Sender::Guest { id, share, name }, viewer) => {
            let place = match viewer {
                Viewer::Host { live } => id.filter(|_| share.as_ref().is_some_and(|share| live.contains(share))),
                // A guest's daemon keeps a place only for a message of the share it is in.
                Viewer::Guest { .. } => *id,
            };
            let you = matches!(viewer, Viewer::Guest { you: Some(you), .. } if place == Some(*you));
            Who { name: if you { "You".into() } else { name.clone() }, initials: initials_of(name), guest: place }
        }
    }
}

fn shown_host(host: &str) -> String {
    let clean = clean_text(host);
    if clean.is_empty() { "The host".to_owned() } else { clean }
}

impl ConversationView {
    /// Whether people share this conversation now: a guest's view always, the host's while a share is live.
    fn is_shared_now(&self) -> bool {
        self.guest.is_some() || !self.live_shares().is_empty()
    }

    /// Takes a share that started or ended in. Whether the name lines moved.
    pub(super) fn sync_shared(&mut self) -> bool {
        let shared = self.is_shared_now();
        if shared == self.shared_now {
            return false;
        }
        let was = std::mem::replace(&mut self.shared_now, shared);
        let senders = std::mem::take(&mut self.facts.senders);
        let moved = self.remeasure_senders(&senders, was);
        self.facts.senders = senders;
        moved
    }

    /// Remeasures the messages whose name line came or went since `before` (with the share then `was_shared`). Whether any did.
    pub(super) fn remeasure_senders(&mut self, before: &Senders, was_shared: bool) -> bool {
        let moved = self.facts.senders.moved(before, was_shared, self.shared_now);
        if moved.is_empty() {
            return false;
        }
        let rows: Vec<usize> = daemon::with_conversation(&self.session, &self.agent, |c| {
            c.map(|c| c.items.iter().enumerate().filter(|(_, item)| item["id"].as_str().is_some_and(|id| moved.iter().any(|m| m == id))).map(|(ix, _)| ix).collect()).unwrap_or_default()
        });
        for ix in rows {
            self.list.remeasure_items(ix..ix + 1);
        }
        true
    }

    pub(super) fn viewer(&self) -> Viewer {
        match &self.guest {
            None => Viewer::Host { live: self.live_shares().iter().map(|share| bare_share(&share.id).to_owned()).collect() },
            Some(host) => {
                let you = self.joined_share().and_then(|id| daemon::with_joined(|joined| joined.get(&id).and_then(|view| view.you)));
                Viewer::Guest { host: host.clone(), you }
            }
        }
    }

    /// The name line over message `id`, or none: the conversation is not shared and has no guest's message, or the message follows
    /// another of the same person's.
    pub(super) fn sender_line(&self, id: &str) -> Option<AnyElement> {
        let sender = self.facts.senders.line(id, self.shared_now || self.guest.is_some())?;
        Some(name_line(id, &who(sender, &self.viewer())))
    }

    /// The name line over a proposal's row at the end of the feed (`key` names it), as its message will draw it once it is a row: none
    /// when the row right above is `sender`'s, one of the proposal rows (`above`) or else the conversation's last message.
    pub(super) fn tail_line(&self, key: &str, sender: &Sender, above: Option<&Sender>) -> Option<AnyElement> {
        let follows = match above {
            Some(above) => above == sender,
            None => daemon::with_conversation(&self.session, &self.agent, |c| {
                c.is_some_and(|c| shown_before(&c.items, c.items.len()).is_some_and(|at| c.items[at]["kind"] == "user" && sender_of(&c.items[at]) == *sender))
            }),
        };
        (!follows).then(|| name_line(&format!("proposal-{key}"), &who(sender, &self.viewer())))
    }
}

fn name_line(id: &str, who: &Who) -> AnyElement {
    let slug = super::proposals::slug(id);
    let selector = format!("conversation-sender-{slug}");
    let name_selector = format!("{selector}-name");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .flex()
        .items_center()
        .justify_end()
        .gap(z(space::STACK))
        .max_w(relative(0.8))
        .child(div().debug_selector(move || name_selector.clone()).min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child(who.name.clone()))
        .child(guest_avatar(who.initials.clone(), who.guest, ("conversation-sender-tile", tile_key(id))))
        .into_any_element()
}

/// The disc at the start of a queued message of a guest's, with the guest's name as its tooltip.
pub(super) fn queued_tile(id: &str, who: &Who) -> AnyElement {
    let selector = format!("conversation-queue-sender-{id}");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .flex_none()
        .tooltip(crate::ui::tip(who.name.clone()))
        .child(guest_avatar(who.initials.clone(), who.guest, ("conversation-queue-tile", tile_key(id))))
        .into_any_element()
}

/// A number for the disc's element id that differs between the rows of one feed.
fn tile_key(id: &str) -> usize {
    id.bytes().fold(0usize, |hash, byte| hash.wrapping_mul(31).wrapping_add(usize::from(byte)))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Sender, Senders, Viewer, Who, sender_of, who};

    fn user(id: &str, from: Option<(u8, &str)>) -> Value {
        match from {
            Some((guest, name)) => json!({"id": id, "kind": "user", "text": "hi", "from": {"guest": guest, "share": "sh-1", "name": name}}),
            None => json!({"id": id, "kind": "user", "text": "hi"}),
        }
    }

    fn guest(id: u8, name: &str) -> Sender {
        Sender::Guest { id: Some(id), share: Some("sh-1".into()), name: name.into() }
    }

    fn host() -> Viewer {
        Viewer::Host { live: vec!["sh-1".into()] }
    }

    fn reply(id: &str) -> Value {
        json!({"id": id, "kind": "assistant", "text": "ok"})
    }

    fn starts(senders: &Senders, shared: bool, ids: &[&str]) -> Vec<Option<Sender>> {
        ids.iter().map(|id| senders.line(id, shared).cloned()).collect()
    }

    #[test]
    fn an_unshared_conversation_with_no_guest_message_names_nobody() {
        let senders = Senders::of(&[user("u1", None), reply("a1"), user("u2", None)]);
        assert_eq!(starts(&senders, false, &["u1", "u2"]), [None, None]);
        assert_eq!(starts(&senders, true, &["u1", "u2"]), [Some(Sender::Host), Some(Sender::Host)], "a live share names the host's messages");
    }

    #[test]
    fn a_guest_message_names_every_message_after_the_share_ended() {
        let alex = guest(2, "Alex");
        let senders = Senders::of(&[user("u1", None), reply("a1"), user("g1", Some((2, "Alex"))), reply("a2")]);
        assert_eq!(starts(&senders, false, &["u1", "g1"]), [Some(Sender::Host), Some(alex)]);
    }

    #[test]
    fn back_to_back_messages_of_one_person_share_a_line_and_a_new_person_gets_one() {
        let items = [user("g1", Some((1, "Alex"))), user("g2", Some((1, "Alex"))), user("s1", Some((3, "Sam"))), reply("a1"), user("s2", Some((3, "Sam")))];
        let senders = Senders::of(&items);
        let shown: Vec<bool> = ["g1", "g2", "s1", "s2"].iter().map(|id| senders.line(id, true).is_some()).collect();
        assert_eq!(shown, [true, false, true, true], "an answer between two messages starts a new run");
    }

    #[test]
    fn rows_with_nothing_to_draw_do_not_break_a_run() {
        let empty = json!({"id": "e", "kind": "assistant", "text": ""});
        let senders = Senders::of(&[user("g1", Some((1, "Alex"))), empty, user("g2", Some((1, "Alex")))]);
        assert!(senders.line("g2", true).is_none());
    }

    #[test]
    fn a_from_with_no_place_is_a_guest_with_no_place_and_a_blank_name_reads_as_a_guest() {
        assert_eq!(sender_of(&json!({"kind": "user"})), Sender::Host);
        assert_eq!(sender_of(&json!({"kind": "user", "from": "Hayden"})), Sender::Host, "only the daemon's object names a guest");
        let earlier = Sender::Guest { id: None, share: None, name: "Sam".into() };
        assert_eq!(sender_of(&json!({"kind": "user", "from": {"name": "Sam"}})), earlier, "a guest of an earlier share, on a guest's screen");
        assert_eq!(sender_of(&json!({"kind": "user", "from": {"guest": 0, "name": "Sam"}})), earlier);
        assert_eq!(
            sender_of(&json!({"kind": "user", "from": {"guest": 4, "share": "box/sh-1", "name": "\u{202e}"}})),
            Sender::Guest { id: Some(4), share: Some("sh-1".into()), name: "A guest".into() }
        );
    }

    #[test]
    fn a_guest_of_an_earlier_share_keeps_its_name_on_the_neutral_disc_and_is_never_you() {
        let old = Sender::Guest { id: Some(2), share: Some("sh-old".into()), name: "Alex Kim".into() };
        assert_eq!(who(&old, &host()), Who { name: "Alex Kim".into(), initials: "AK".into(), guest: None }, "guest 2 of the live share is someone else");
        assert_eq!(who(&old, &Viewer::Host { live: Vec::new() }).guest, None, "no share is live");
        assert_eq!(who(&old, &Viewer::Host { live: vec!["sh-old".into()] }).guest, Some(2), "its own share, still live");
        let on_a_guest = Sender::Guest { id: None, share: None, name: "Alex Kim".into() };
        let sam = Viewer::Guest { host: "Hayden".into(), you: Some(2) };
        assert_eq!(who(&on_a_guest, &sam), Who { name: "Alex Kim".into(), initials: "AK".into(), guest: None }, "Sam is guest 2 now and still not Alex");
        let rows = [user("g1", Some((2, "Alex"))), json!({"id": "g2", "kind": "user", "text": "hi", "from": {"guest": 2, "share": "sh-2", "name": "Sam"}})];
        assert!(Senders::of(&rows).line("g2", true).is_some(), "the same place in two shares is two people");
    }

    #[test]
    fn each_viewer_sees_itself_as_you() {
        let alex = guest(2, "Alex Kim");
        let guest = Viewer::Guest { host: "Hayden".into(), you: Some(2) };
        let other = Viewer::Guest { host: "Hayden".into(), you: Some(3) };
        assert_eq!(who(&Sender::Host, &host()), Who { name: "You".into(), initials: "Y".into(), guest: None });
        assert_eq!(who(&Sender::Host, &guest), Who { name: "Hayden".into(), initials: "H".into(), guest: None });
        assert_eq!(who(&alex, &host()), Who { name: "Alex Kim".into(), initials: "AK".into(), guest: Some(2) });
        assert_eq!(who(&alex, &guest).name, "You");
        assert_eq!((who(&alex, &other).name.as_str(), who(&alex, &other).guest), ("Alex Kim", Some(2)), "the fill is the guest's own on every screen");
    }
}
