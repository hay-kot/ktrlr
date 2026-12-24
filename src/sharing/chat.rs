//! Chat between the people of a share: the line as the daemons send it, the words that go with it, and where each line sits in a
//! conversation. The agent never reads chat, so nothing here reaches a conversation op: a line is drawn between the rows and that is all.

use std::collections::HashMap;

use serde::Deserialize;

use super::state::{cleaned, shown_name};

/// The longest line, in bytes. The daemon refuses a longer one, so the composers hold the send first.
pub const MAX_BYTES: usize = 1000;

/// What a role's `can` lists when it may write chat.
pub const CAN: &str = "chat";

/// What the line under a composer says when a line is over `MAX_BYTES`.
pub const TOO_LONG: &str = "That line is over 1000 bytes";

/// The tooltip of the Chat switch of a role that cannot chat.
pub const CANNOT: &str = "Your role cannot chat";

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
    /// The name every screen shows for the sender.
    pub fn shown_name(&self) -> String {
        shown_name(&self.name)
    }

    /// The text with the characters a screen must not draw taken out. A line break stays.
    pub fn shown_text(&self) -> String {
        self.text.lines().map(|line| cleaned(line, MAX_BYTES)).collect::<Vec<_>>().join("\n").trim().to_owned()
    }
}

/// The quiet mark every line carries, so nobody reads chat as something the agent got.
pub fn not_sent_words(agent: &str) -> String {
    format!("Not sent to {agent}")
}

/// The composer's placeholder while Chat is on.
pub fn placeholder(agent: &str) -> String {
    format!("Message the people here. {agent} does not see it.")
}

/// Where each chat line sits among the rows. The app keeps it in memory, per view: the daemon holds no place for a line, because a
/// line has nothing to do with the conversation. A line sits after the row that was last when the app first saw it.
#[derive(Debug, Default)]
pub struct Anchors {
    by_line: HashMap<String, Option<String>>,
}

impl Anchors {
    /// Takes the lines now held, by key. A new line is anchored on `last_row` (none when the conversation has no row yet) and a line
    /// that went (its share ended) is forgotten. Answers the anchors of every row whose lines changed, so the view measures them again.
    pub fn follow(&mut self, keys: &[String], last_row: Option<&str>) -> Vec<Option<String>> {
        let mut touched = Vec::new();
        self.by_line.retain(|key, anchor| {
            let kept = keys.contains(key);
            if !kept {
                touched.push(anchor.clone());
            }
            kept
        });
        for key in keys {
            if !self.by_line.contains_key(key) {
                let anchor = last_row.map(str::to_owned);
                touched.push(anchor.clone());
                self.by_line.insert(key.clone(), anchor);
            }
        }
        touched.sort();
        touched.dedup();
        touched
    }

    pub fn is_empty(&self) -> bool {
        self.by_line.is_empty()
    }

    /// The row line `key` sits after: none for a line seen before any row.
    pub fn anchor(&self, key: &str) -> Option<&Option<String>> {
        self.by_line.get(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|k| (*k).to_owned()).collect()
    }

    #[test]
    fn a_new_line_takes_the_row_that_was_last_and_keeps_it() {
        let mut anchors = Anchors::default();
        assert_eq!(anchors.follow(&keys(&["a"]), Some("m1")), [Some("m1".to_owned())]);
        assert!(anchors.follow(&keys(&["a", "b"]), Some("m3")).contains(&Some("m3".to_owned())));
        assert_eq!(anchors.anchor("a"), Some(&Some("m1".to_owned())), "a later row does not move the first line");
        assert_eq!(anchors.anchor("b"), Some(&Some("m3".to_owned())));
        assert!(anchors.follow(&keys(&["a", "b"]), Some("m4")).is_empty(), "nothing new, nothing to measure again");
    }

    #[test]
    fn a_line_seen_before_any_row_has_no_anchor_and_an_ended_share_forgets_its_lines() {
        let mut anchors = Anchors::default();
        assert_eq!(anchors.follow(&keys(&["a"]), None), [None]);
        assert_eq!(anchors.anchor("a"), Some(&None));
        assert_eq!(anchors.follow(&[], Some("m1")), [None], "the row the line was on is measured again when it goes");
        assert!(anchors.is_empty());
    }

    #[test]
    fn shown_text_keeps_line_breaks_and_drops_hidden_characters() {
        let line = ChatLine { id: "c1".into(), from: 0, name: "\u{202e}".into(), text: "one\u{200b}\ntwo\u{202e}".into(), at: 1 };
        assert_eq!(line.shown_text(), "one\ntwo");
        assert_eq!(line.shown_name(), "A guest");
    }
}
