//! Chat between the people of a share: the line as the daemons send it, the words that go with it, and how many lines the person has not
//! seen. The agent never reads chat, so nothing here reaches a conversation op.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::json;

use super::state::{cleaned, shown_name};
use super::{Joined, Shares};
use crate::daemon;

/// The longest line, in bytes. The daemon refuses a longer one, so the composers hold the send first.
pub const MAX_BYTES: usize = 1000;

/// What a role's `can` lists when it may write chat.
pub const CAN: &str = "chat";

/// What the line under a composer says when a line is over `MAX_BYTES`.
pub const TOO_LONG: &str = "That line is over 1000 bytes";

/// shared.json: the last chat line the person saw, by share.
const SEEN: &str = "share.chat_seen";

/// One line of chat, as `ShareView.chat` and `JoinedView.chat` have it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ChatLine {
    pub id: String,
    /// The sender's place in the share: 0 is the host.
    #[serde(default)]
    pub from: u8,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub at: u64,
}

impl ChatLine {
    /// A line's id is unique for its sender only.
    pub fn key(&self) -> String {
        format!("{}/{}", self.from, self.id)
    }

    /// The name every screen shows for the sender.
    pub fn shown_name(&self) -> String {
        shown_name(&self.name)
    }

    /// The text with the characters a screen must not draw taken out. A line break stays.
    pub fn shown_text(&self) -> String {
        self.text.lines().map(|line| cleaned(line, MAX_BYTES)).collect::<Vec<_>>().join("\n").trim().to_owned()
    }
}

/// What the Chat pane says at its top, so nobody takes chat for something the agent gets.
pub fn not_read_words(agent: &str) -> String {
    format!("{agent} does not read this")
}

/// The tooltip of the chat button.
pub fn button_tip(agent: &str) -> String {
    format!("Chat with the people here. {agent} does not see it.")
}

/// The last line of each share the person saw, by `ChatLine::key`. It goes by the place in the list and not by the time: another computer's
/// clock stamps the lines, and it can step back or be far off.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen(BTreeMap<String, String>);

impl Seen {
    pub fn load() -> Self {
        Seen(crate::mods::shared(SEEN).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default())
    }

    /// The lines of others that came after the last one the person saw. `me` is the person's own place in the share.
    pub fn unread(&self, share: &str, lines: &[ChatLine], me: Option<u8>) -> usize {
        let after = self.0.get(share).and_then(|seen| lines.iter().rposition(|line| line.key() == *seen)).map_or(0, |at| at + 1);
        lines[after..].iter().filter(|line| Some(line.from) != me).count()
    }

    /// Whether this moved the share's mark.
    fn mark(&mut self, share: &str, line: String) -> bool {
        let moved = self.0.get(share) != Some(&line);
        if moved {
            self.0.insert(share.to_owned(), line);
        }
        moved
    }
}

/// How many lines of the share the person has not seen.
pub fn unread_of(share: &str) -> usize {
    let seen = Seen::load();
    daemon::with_sharing(|shares, joined| unread_in(&seen, shares, joined, share))
}

/// `unread_of` for a caller that holds the shares already: the daemon state's lock is not reentrant.
pub fn unread_in(seen: &Seen, shares: &Shares, joined: &Joined, share: &str) -> usize {
    match shares.get(share) {
        Some(hosted) => seen.unread(share, &hosted.chat, Some(0)),
        None => joined.get(share).map_or(0, |view| seen.unread(share, &view.chat, view.you)),
    }
}

/// The person has every line of this share on screen. Whether that was news. Shares that are gone are forgotten.
pub fn mark_seen(share: &str) -> bool {
    let newest = |lines: &[ChatLine]| lines.last().map(ChatLine::key);
    let line = daemon::with_sharing(|shares, joined| shares.get(share).map_or_else(|| joined.get(share).and_then(|view| newest(&view.chat)), |hosted| newest(&hosted.chat)));
    let Some(line) = line else { return false };
    let mut seen = Seen::load();
    if !seen.mark(share, line) {
        return false;
    }
    daemon::with_sharing(|shares, joined| seen.0.retain(|id, _| !super::is_gone(shares, joined, id)));
    crate::mods::set_shared(SEEN.to_owned(), json!(seen.0));
    true
}

#[cfg(test)]
mod tests {
    use super::{ChatLine, Seen};

    fn line(from: u8, at: u64) -> ChatLine {
        ChatLine { id: format!("c{at}"), from, name: "Mia".into(), text: "hi".into(), at }
    }

    #[test]
    fn unread_counts_what_others_wrote_after_the_last_line_seen() {
        let lines = [line(1, 10), line(0, 20), line(2, 30)];
        let mut seen = Seen::default();
        assert_eq!(seen.unread("local/sh-1", &lines, Some(0)), 2, "the person's own line is never unread");
        assert!(seen.mark("local/sh-1", lines[0].key()) && !seen.mark("local/sh-1", lines[0].key()));
        assert_eq!(seen.unread("local/sh-1", &lines, Some(0)), 1);
        assert_eq!(seen.unread("local/sh-2", &lines, None), 3, "each share has its own mark");
        assert_eq!(seen.unread("local/sh-1", &lines[1..], Some(0)), 1, "the line seen last went from the kept ones: all that is left came after it");
    }

    #[test]
    fn a_clock_that_is_far_off_or_steps_back_hides_no_line() {
        let mut lines = vec![line(1, u64::MAX)];
        let mut seen = Seen::default();
        seen.mark("local/sj-1", lines[0].key());
        lines.push(line(2, 5));
        assert_eq!(seen.unread("local/sj-1", &lines, Some(3)), 1);
    }

    #[test]
    fn shown_text_keeps_line_breaks_and_drops_hidden_characters() {
        let line = ChatLine { id: "c1".into(), from: 0, name: "\u{202e}".into(), text: "one\u{200b}\ntwo\u{202e}".into(), at: 1 };
        assert_eq!(line.shown_text(), "one\ntwo");
        assert_eq!(line.shown_name(), "A guest");
    }
}
