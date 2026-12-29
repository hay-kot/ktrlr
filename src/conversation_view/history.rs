//! Up and Down in the composer walk the messages the person sent in this conversation, as a shell or the agent's own
//! TUI does (Hayden, t-aovpu2ah). The history is read from the transcript each time, so it survives reopening.

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Older,
    Newer,
}

impl Dir {
    pub fn of(key: &str) -> Option<Dir> {
        match key {
            "up" => Some(Dir::Older),
            "down" => Some(Dir::Newer),
            _ => None,
        }
    }
}

/// What an arrow does to the composer.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Put this text in the composer.
    Show(String),
    /// Take the key and change nothing: Up on the oldest message.
    Stay,
    /// The key is not history's; the composer moves its caret.
    Pass,
}

/// The messages the person sent, oldest first: their replies and their `!` commands. A message sent twice in a row
/// shows once, as in a shell. A late answer is the daemon's text, not one they typed.
pub fn sent_messages(items: &[Value]) -> Vec<String> {
    let mut sent: Vec<String> = Vec::new();
    for item in items {
        let text = match item["kind"].as_str() {
            Some("user") if item["text"].as_str().is_some_and(|text| ktrlr_card::late_answer(text).is_some()) => continue,
            Some("user") => super::without_image_tokens(item["text"].as_str().unwrap_or_default()).trim().to_owned(),
            Some("tool") if super::is_person_shell(item) => match item["tool"]["input"]["command"].as_str() {
                Some(command) => format!("!{}", command.trim()),
                None => continue,
            },
            _ => continue,
        };
        if !text.is_empty() && sent.last() != Some(&text) {
            sent.push(text);
        }
    }
    sent
}

/// Whether the caret may leave the text for history: Up from the first line, Down from the last, with nothing
/// selected. Anywhere else the arrow moves the caret, so a message of several lines stays editable.
pub fn caret_allows(text: &str, cursor: usize, selection_empty: bool, dir: Dir) -> bool {
    let cursor = cursor.min(text.len());
    selection_empty
        && match dir {
            Dir::Older => !text[..cursor].contains('\n'),
            Dir::Newer => !text[cursor..].contains('\n'),
        }
}

/// Where the person is in the history, and the draft to come back to past the newest message.
#[derive(Default)]
pub struct History {
    browsing: Option<Browse>,
}

struct Browse {
    /// 0 is the newest sent message.
    back: usize,
    draft: String,
    shown: String,
}

impl History {
    /// Forgets the place in the history: the composer's text was sent.
    pub fn reset(&mut self) {
        self.browsing = None;
    }

    /// What the person has not sent, given the composer's text: while the composer shows a recalled message, that is the
    /// draft they left for it, not the message they sent already.
    pub fn unsent<'a>(&'a self, text: &'a str) -> &'a str {
        match &self.browsing {
            Some(b) if b.shown == text => &b.draft,
            _ => text,
        }
    }

    #[cfg(test)]
    pub fn browsing(&self) -> bool {
        self.browsing.is_some()
    }

    /// The arrow's effect, given the sent messages and the composer's text. A recalled message the person edited
    /// becomes the draft, so an arrow never throws away what they typed.
    pub fn step(&mut self, sent: &[String], text: &str, dir: Dir) -> Step {
        let browse = self.browsing.take().filter(|b| b.shown == text && b.back < sent.len());
        let (back, draft) = match (browse, dir) {
            (None, Dir::Newer) => return Step::Pass,
            (None, Dir::Older) if sent.is_empty() => return Step::Pass,
            (None, Dir::Older) => (0, text.to_owned()),
            (Some(b), Dir::Older) if b.back + 1 >= sent.len() => {
                self.browsing = Some(b);
                return Step::Stay;
            }
            (Some(b), Dir::Older) => (b.back + 1, b.draft),
            (Some(b), Dir::Newer) if b.back == 0 => return Step::Show(b.draft),
            (Some(b), Dir::Newer) => (b.back - 1, b.draft),
        };
        let shown = sent[sent.len() - 1 - back].clone();
        self.browsing = Some(Browse { back, draft, shown: shown.clone() });
        Step::Show(shown)
    }
}

#[cfg(test)]
mod tests {
    use super::{Dir, History, Step, caret_allows, sent_messages};
    use serde_json::json;

    fn sent() -> Vec<String> {
        vec!["first".to_owned(), "second".to_owned(), "third".to_owned()]
    }

    fn show(text: &str) -> Step {
        Step::Show(text.to_owned())
    }

    #[test]
    fn up_recalls_older_messages_and_stays_on_the_oldest() {
        let (mut history, sent) = (History::default(), sent());
        assert_eq!(history.step(&sent, "", Dir::Older), show("third"));
        assert_eq!(history.step(&sent, "third", Dir::Older), show("second"));
        assert_eq!(history.step(&sent, "second", Dir::Older), show("first"));
        assert_eq!(history.step(&sent, "first", Dir::Older), Step::Stay, "the oldest keeps the key and the text");
        assert_eq!(history.step(&sent, "first", Dir::Newer), show("second"));
    }

    #[test]
    fn down_past_the_newest_returns_to_the_draft() {
        let (mut history, sent) = (History::default(), sent());
        assert_eq!(history.step(&sent, "half a tho", Dir::Older), show("third"));
        assert_eq!(history.step(&sent, "third", Dir::Older), show("second"));
        assert_eq!(history.step(&sent, "second", Dir::Newer), show("third"));
        assert_eq!(history.step(&sent, "third", Dir::Newer), show("half a tho"), "the draft comes back as it was");
        assert!(!history.browsing());
        assert_eq!(history.step(&sent, "half a tho", Dir::Newer), Step::Pass, "Down on the draft moves the caret");
    }

    #[test]
    fn a_shown_recall_is_not_unsent_but_an_edited_one_is() {
        let (mut history, sent) = (History::default(), sent());
        assert_eq!(history.unsent("half"), "half");
        history.step(&sent, "half", Dir::Older);
        assert_eq!(history.unsent("third"), "half", "the recalled message went already; the draft is what is unsent");
        assert_eq!(history.unsent("third, edited"), "third, edited");
    }

    #[test]
    fn nothing_sent_leaves_the_arrows_to_the_caret() {
        assert_eq!(History::default().step(&[], "", Dir::Older), Step::Pass);
        assert_eq!(History::default().step(&sent(), "", Dir::Newer), Step::Pass);
    }

    #[test]
    fn an_edited_recall_becomes_the_draft() {
        let (mut history, sent) = (History::default(), sent());
        history.step(&sent, "", Dir::Older);
        history.step(&sent, "third", Dir::Older);
        assert_eq!(history.step(&sent, "second, edited", Dir::Older), show("third"), "browsing starts again from the newest");
        assert_eq!(history.step(&sent, "third", Dir::Newer), show("second, edited"), "and the edit is the draft");
    }

    #[test]
    fn up_leaves_only_the_first_line_and_down_only_the_last() {
        let text = "one\ntwo\nthree";
        assert!(caret_allows(text, 2, true, Dir::Older));
        assert!(!caret_allows(text, 5, true, Dir::Older), "Up on the second line moves the caret");
        assert!(!caret_allows(text, 2, true, Dir::Newer), "Down on the first line moves the caret");
        assert!(caret_allows(text, text.len(), true, Dir::Newer));
        assert!(caret_allows("", 0, true, Dir::Older) && caret_allows("", 0, true, Dir::Newer));
        assert!(!caret_allows("one", 1, false, Dir::Older), "a selection keeps the arrows");
    }

    #[test]
    fn the_history_is_what_the_person_sent_with_repeats_once() {
        let items = [
            json!({"id": "u1", "kind": "user", "text": "fix the test"}),
            json!({"id": "a1", "kind": "assistant", "text": "Done."}),
            json!({"id": "u2", "kind": "user", "text": "fix the test"}),
            json!({"id": "t1", "kind": "tool", "tool": {"name": "!", "input": {"command": "git status"}}}),
            json!({"id": "t2", "kind": "tool", "tool": {"name": "Bash", "input": {"command": "cargo test"}}}),
            json!({"id": "u3", "kind": "user", "text": "[Image #1] look at this "}),
        ];
        assert_eq!(sent_messages(&items), ["fix the test", "!git status", "look at this"]);
    }
}
