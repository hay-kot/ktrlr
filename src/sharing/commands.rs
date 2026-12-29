//! Who answers the agent of a share: the command level the host picks in the People pane, and the words the host's and the guests'
//! screens show for it. The daemon decides everything; these are only its words for people.

use serde::Deserialize;

/// A share's command level, as `ShareView.level` and `share.joined` word it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    OnlyMe,
    Editors,
    Skip,
    /// A level a newer daemon wrote: read as Only me, the one that lets guests answer nothing.
    #[serde(other)]
    Other,
}

impl Level {
    pub fn word(self) -> &'static str {
        match self {
            Level::OnlyMe | Level::Other => "only_me",
            Level::Editors => "editors",
            Level::Skip => "skip",
        }
    }

    pub fn from_word(word: &str) -> Option<Level> {
        match word {
            "only_me" => Some(Level::OnlyMe),
            "editors" => Some(Level::Editors),
            "skip" => Some(Level::Skip),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Level::OnlyMe | Level::Other => "Only me",
            Level::Editors => "Me and Editors",
            Level::Skip => "Skip all permissions",
        }
    }

    /// The line under the level in its list. `skip_mode` is the agent's own name for the mode that never asks.
    pub fn detail(self, skip_mode: Option<&str>) -> String {
        match self {
            Level::OnlyMe | Level::Other => "Only you answer the agent's questions and command approvals.".to_owned(),
            Level::Editors => "You and the Editors you made answer the agent.".to_owned(),
            Level::Skip => format!("The agent runs in {} and asks nobody before it acts.", skip_mode.unwrap_or("its mode that never asks")),
        }
    }

    /// Whether Editors answer the agent at this level.
    pub fn editors_answer(self) -> bool {
        matches!(self, Level::Editors | Level::Skip)
    }
}

/// Where the switch to or from the skip mode stands, as `ShareView.skip_state` words it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipState {
    Starting,
    On,
    Refused,
    Finishing,
    Stuck,
    #[serde(other)]
    Other,
}

impl SkipState {
    /// The agent may still act without asking while the level no longer says Skip: the host gets a way to stop it.
    pub fn owes_restore(self) -> bool {
        matches!(self, SkipState::Finishing | SkipState::Stuck)
    }
}

/// The question before Skip all permissions, asked each time a person picks it.
pub fn skip_question(agent: &str, skip_mode: Option<&str>) -> (String, String) {
    let mode = skip_mode.unwrap_or("its mode that never asks");
    (
        "Skip all permissions?".to_owned(),
        format!(
            "{agent} switches to {mode} for as long as this level holds. It runs commands, changes files and reads any file it can on this computer without asking, also for what your Editors send. Your earlier mode comes back when you pick another level or the share ends."
        ),
    )
}

/// Who answers an ask a guest cannot answer, for the faded card.
pub fn who_answers(host: &str, level: Option<Level>) -> String {
    match level {
        Some(level) if level.editors_answer() => format!("{host} and Editors {host} made can answer."),
        _ => format!("Only {host} can answer."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_reads_its_word_and_a_newer_one_reads_as_only_me() {
        for level in [Level::OnlyMe, Level::Editors, Level::Skip] {
            assert_eq!(Level::from_word(level.word()), Some(level));
        }
        let newer: Level = serde_json::from_value(serde_json::json!("everyone")).unwrap();
        assert_eq!((newer, newer.editors_answer(), newer.label()), (Level::Other, false, "Only me"));
    }

    #[test]
    fn the_faded_card_names_who_can_answer() {
        assert_eq!(who_answers("Priya", Some(Level::OnlyMe)), "Only Priya can answer.");
        assert_eq!(who_answers("Priya", None), "Only Priya can answer.");
        assert_eq!(who_answers("Priya", Some(Level::Skip)), "Priya and Editors Priya made can answer.");
    }
}
