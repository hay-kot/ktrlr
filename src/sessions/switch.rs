//! Switching a coding session's agent: the picker's rows and the notice after a switch. The daemon decides which
//! agents a session can switch to and how the conversation moves (`agent.detect` with `switch_from`, `session.switch`);
//! this only words what it says.

use crate::status::Level;
use serde_json::{Value, json};

/// An agent a session can switch to, as the daemon offered it.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub name: String,
    /// The command line `session.switch` takes as `to`.
    pub command: String,
    /// `transcript` or `handoff`, as the daemon would move the conversation by default.
    pub how: String,
    /// The program's icon path and whether it is a one-colour glyph.
    pub icon: Option<(String, bool)>,
}

impl Target {
    /// What the picker says under the agent's name.
    pub fn hint(&self) -> &'static str {
        if self.how == "handoff" { "sends a summary" } else { "keeps the conversation" }
    }
}

/// The agents `detected` (an `agent.detect` answer made with `switch_from`) offers a switch to and that are installed,
/// in the order of `startable` (`programs::machine_agents`), which names and draws them.
pub fn targets(startable: &[Value], detected: &Value) -> Vec<Target> {
    let offered: Vec<&Value> = detected["agents"].as_array().into_iter().flatten().filter(|a| !a["found"].is_null() && a["switch"].is_string()).collect();
    startable
        .iter()
        .filter_map(|program| {
            let run: Vec<&str> = program["run"].as_array()?.iter().filter_map(Value::as_str).collect();
            let offer = offered.iter().find(|a| a["command"].as_str() == run.first().copied())?;
            Some(Target {
                name: program["name"].as_str().or(program["key"].as_str())?.to_owned(),
                command: program["key"].as_str()?.to_owned(),
                how: offer["switch"].as_str()?.to_owned(),
                icon: program["icon"].as_str().filter(|i| !i.is_empty()).map(|i| (i.to_owned(), program["tint"].as_bool().unwrap_or(true))),
            })
        })
        .collect()
}

/// The sidebar menu's `items` rows for the picker: one per target, each running `session.switch` on `agent`, the session's agent it was opened for.
pub fn picker_rows(session: &str, agent: &str, targets: &[Target]) -> Vec<Value> {
    targets
        .iter()
        .map(|t| {
            let picture = t.icon.as_ref().map(|(path, tint)| json!({ "path": path, "tint": tint }));
            json!({ "label": t.name, "icon": "terminal", "picture": picture, "hint": t.hint(), "command": "session.switch", "args": { "session": session, "agent": agent, "to": t.command } })
        })
        .collect()
}

/// How the app calls the agent a command line starts, as the new session dialog does.
pub fn agent_label(command: &str) -> String {
    let argv: Vec<String> = command.split_whitespace().map(str::to_owned).collect();
    crate::programs::of(None, &argv)["name"].as_str().map(str::to_owned).or_else(|| argv.first().cloned()).unwrap_or_else(|| "the agent".to_owned())
}

/// What a person is told once a switch is done.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub level: Level,
}

/// The notice for a `session.switch` answer: `to` and `from` are the new and the old agent's names. A fallback, the
/// daemon doing less than asked, makes it a warning and is told after what happened.
pub fn notice(answer: &Value, to: &str, from: &str) -> Notice {
    let how = match (answer["how"].as_str(), answer["summary"].as_str()) {
        (Some("handoff"), Some("agent")) => format!("With a summary by {from}."),
        (Some("handoff"), _) => "With a digest of the conversation.".to_owned(),
        _ => "Thinking did not carry over.".to_owned(),
    };
    let fallback = answer["fallback"].as_str().filter(|f| !f.is_empty());
    let body = match fallback {
        Some(fallback) => format!("{how}\n{}", sentence(fallback)),
        None => how,
    };
    Notice { title: format!("Switched to {to}"), body, level: if fallback.is_some() { Level::Warning } else { Level::Success } }
}

/// `text` as one sentence: a capital first and a full stop last.
fn sentence(text: &str) -> String {
    let mut chars = text.trim().chars();
    let Some(first) = chars.next() else { return String::new() };
    let mut sentence: String = first.to_uppercase().chain(chars).collect();
    if !sentence.ends_with(['.', '!', '?']) {
        sentence.push('.');
    }
    sentence
}

#[cfg(test)]
mod tests {
    use super::*;

    fn programs() -> Vec<Value> {
        vec![
            json!({ "key": "claude", "name": "Claude", "icon": "icons/claude.svg", "tint": false, "run": ["claude"] }),
            json!({ "key": "codex", "name": "Codex", "icon": "icons/codex.svg", "tint": true, "run": ["codex"] }),
            json!({ "key": "gemini", "name": "Gemini", "icon": "", "run": ["gemini"] }),
            json!({ "key": "cursor", "name": "Cursor", "run": ["agent"] }),
        ]
    }

    #[test]
    fn the_picker_lists_the_installed_agents_the_daemon_offers_with_how_the_conversation_would_move() {
        let detected = json!({ "agents": [
            { "command": "claude", "found": "/bin/claude" },
            { "command": "codex", "found": "/bin/codex", "switch": "transcript" },
            { "command": "gemini", "found": "/bin/gemini", "switch": "handoff" },
            { "command": "agent", "found": null, "switch": "handoff" },
        ] });
        let found = targets(&programs(), &detected);
        assert_eq!(found.iter().map(|t| (t.name.as_str(), t.command.as_str(), t.hint())).collect::<Vec<_>>(), [("Codex", "codex", "keeps the conversation"), ("Gemini", "gemini", "sends a summary")]);
        assert_eq!(found[0].icon, Some(("icons/codex.svg".to_owned(), true)));
        assert_eq!(found[1].icon, None, "an empty icon is none");
        let rows = picker_rows("box/s-1", "claude", &found);
        assert_eq!(rows[1]["args"], json!({ "session": "box/s-1", "agent": "claude", "to": "gemini" }));
        assert_eq!((rows[1]["command"].as_str(), rows[1]["hint"].as_str()), (Some("session.switch"), Some("sends a summary")));
    }

    #[test]
    fn a_transcript_switch_says_thinking_did_not_carry_over() {
        let said = notice(&json!({ "how": "transcript" }), "Codex", "Claude");
        assert_eq!(said, Notice { title: "Switched to Codex".into(), body: "Thinking did not carry over.".into(), level: Level::Success });
    }

    #[test]
    fn a_handoff_names_who_wrote_the_summary_or_that_it_is_a_digest() {
        let by_agent = notice(&json!({ "how": "handoff", "summary": "agent" }), "Gemini", "Claude");
        assert_eq!((by_agent.title.as_str(), by_agent.body.as_str()), ("Switched to Gemini", "With a summary by Claude."));
        let digest = notice(&json!({ "how": "handoff", "summary": "digest" }), "Gemini", "Claude");
        assert_eq!(digest.body, "With a digest of the conversation.");
        assert_eq!(digest.level, Level::Success);
    }

    #[test]
    fn a_fallback_is_told_after_what_happened_and_makes_the_notice_a_warning() {
        let said = notice(&json!({ "how": "handoff", "summary": "digest", "fallback": "cannot write pi's transcript, so the conversation went as a handoff: no room" }), "Pi", "Claude");
        assert_eq!(said.body, "With a digest of the conversation.\nCannot write pi's transcript, so the conversation went as a handoff: no room.");
        assert_eq!(said.level, Level::Warning);
    }
}
