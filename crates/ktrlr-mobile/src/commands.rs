//! The composer's command menu: `/` as the start of a message lists the agent's own commands and skills, as the
//! conversation view's `commands` lists them (claude `initialize`, codex `skills/list`, pi `get_commands`, an ACP
//! agent's `available_commands`), the ones the desktop composer completes. The phone's text field has no cursor to ask,
//! so the menu follows the whole draft: it is open while the draft is one word that starts with the mark.
//!
//! Unlike the desktop, `/` also lists codex's `$` skills: a phone has no Tab to find out that codex names skills with
//! another mark, and the row inserts the skill's own `$name`.

use ktrlr_proto::fuzzy;
use serde_json::Value;

/// The most rows the menu offers, as on the desktop.
pub const MAX_ROWS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ChatCommandKind {
    Command,
    Skill,
    /// Only the agent's own terminal runs it (`/login`): picking it moves the session to its terminal and sends it there.
    Terminal,
}

/// One command the agent offers.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ChatCommand {
    /// The name as the agent lists it, without its mark (`compact`, `skill:review`).
    pub name: String,
    /// The text that runs it, in the agent's own syntax: `/compact`, `$review`.
    pub insert: String,
    /// One line under the name: what it takes (`[PR_NUMBER]`) and what it does.
    pub detail: String,
    pub kind: ChatCommandKind,
}

/// The menu over the composer: its rows best first, or a note in their place when the agent has listed nothing.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ChatCommandMenu {
    pub rows: Vec<ChatCommand>,
    pub note: Option<String>,
}

/// The `commands` of a `conversation.show` answer, in the agent's order.
pub fn commands_of(meta: &Value) -> Vec<ChatCommand> {
    meta["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let insert = c["insert"].as_str().filter(|s| !s.is_empty())?.to_owned();
            let name = c["name"].as_str().filter(|s| !s.is_empty()).map_or_else(|| insert.chars().skip(1).collect(), str::to_owned);
            let kind = match c["kind"].as_str() {
                Some("skill") => ChatCommandKind::Skill,
                Some("terminal") => ChatCommandKind::Terminal,
                _ => ChatCommandKind::Command,
            };
            let terminal = (kind == ChatCommandKind::Terminal).then_some("Opens the terminal");
            let detail = [c["hint"].as_str(), c["description"].as_str(), terminal].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            Some(ChatCommand { name, insert, detail, kind })
        })
        .collect()
}

/// The menu for `draft`, or None when it is closed: the draft is not one word, does not start with `/` (or `$` for an
/// agent with `$` commands), names a path (`/Users/me`), or matches nothing the agent listed. With no commands listed,
/// `/` opens the menu with a note that says so, since an agent fills the list only once its process has started.
#[uniffi::export]
pub fn command_menu(draft: String, agent: String, commands: Vec<ChatCommand>) -> Option<ChatCommandMenu> {
    let word = draft.trim_start();
    if word.contains(char::is_whitespace) {
        return None;
    }
    let mut chars = word.chars();
    let mark = chars.next()?;
    let query = chars.as_str();
    if query.contains('/') {
        return None;
    }
    let listed: Vec<ChatCommand> = match mark {
        '/' => commands,
        '$' if commands.iter().any(|c| c.insert.starts_with('$')) => commands.into_iter().filter(|c| c.insert.starts_with('$')).collect(),
        _ => return None,
    };
    if listed.is_empty() {
        let who = if agent.is_empty() { "The agent" } else { agent.as_str() };
        return Some(ChatCommandMenu { rows: Vec::new(), note: Some(format!("{who} has listed no commands yet.")) });
    }
    let mut rows = fuzzy::rank(listed, query, |c| c.name.as_str());
    rows.truncate(MAX_ROWS);
    (!rows.is_empty()).then_some(ChatCommandMenu { rows, note: None })
}

/// The draft after picking `command`: its text and one space, so the cursor waits for what it takes.
#[uniffi::export]
pub fn command_draft(command: ChatCommand) -> String {
    format!("{} ", command.insert)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn claude() -> Vec<ChatCommand> {
        commands_of(&json!({"commands": [
            {"name": "compact", "description": "Clear history but keep a summary", "hint": "<instructions>", "kind": "command", "insert": "/compact"},
            {"name": "clear", "description": "Start over", "kind": "command", "insert": "/clear"},
            {"name": "review", "description": "Review a PR", "kind": "skill", "insert": "/review"},
            {"name": "login", "description": "Sign in", "kind": "terminal", "insert": "/login"},
        ]}))
    }

    fn codex() -> Vec<ChatCommand> {
        commands_of(&json!({"commands": [
            {"name": "deploy", "description": "Ship it", "kind": "skill", "insert": "$deploy"},
            {"name": "review", "kind": "skill", "insert": "$review"},
            {"name": "login", "description": "Sign in", "kind": "terminal", "insert": "/login"},
        ]}))
    }

    fn labels(menu: Option<ChatCommandMenu>) -> Option<Vec<String>> {
        menu.map(|m| m.rows.into_iter().map(|r| r.insert).collect())
    }

    #[test]
    fn the_view_lists_each_command_with_its_kind_and_one_line_of_detail() {
        let cases = [
            (0, ("compact", "/compact", "<instructions> · Clear history but keep a summary", ChatCommandKind::Command)),
            (2, ("review", "/review", "Review a PR", ChatCommandKind::Skill)),
            (3, ("login", "/login", "Sign in · Opens the terminal", ChatCommandKind::Terminal)),
        ];
        let listed = claude();
        for (at, (name, insert, detail, kind)) in cases {
            let c = &listed[at];
            assert_eq!((c.name.as_str(), c.insert.as_str(), c.detail.as_str(), c.kind), (name, insert, detail, kind));
        }
        assert!(commands_of(&json!({})).is_empty(), "an older daemon or an agent that has not listed yet");
        assert_eq!(commands_of(&json!({"commands": [{"insert": "/x"}, {"name": "no insert"}]})).len(), 1);
    }

    #[test]
    fn the_draft_opens_and_filters_the_menu() {
        let cases: [(&str, Option<&[&str]>); 10] = [
            ("/", Some(&["/compact", "/clear", "/review", "/login"])),
            ("  /", Some(&["/compact", "/clear", "/review", "/login"])),
            ("/rev", Some(&["/review"])),
            ("/cle", Some(&["/clear"])),
            ("/CL", Some(&["/clear"])),
            ("/zzz", None),
            ("/compact now", None),
            ("/Users/me", None),
            ("hello /", None),
            ("", None),
        ];
        for (draft, want) in cases {
            let got = labels(command_menu(draft.into(), "claude".into(), claude()));
            assert_eq!(got, want.map(|w| w.iter().map(|s| s.to_string()).collect()), "{draft:?}");
        }
    }

    #[test]
    fn codex_lists_its_dollar_skills_under_slash_and_dollar_narrows_to_them() {
        let cases: [(&str, Option<&[&str]>); 4] = [("/", Some(&["$deploy", "$review", "/login"])), ("/dep", Some(&["$deploy"])), ("$", Some(&["$deploy", "$review"])), ("$rev", Some(&["$review"]))];
        for (draft, want) in cases {
            let got = labels(command_menu(draft.into(), "codex".into(), codex()));
            assert_eq!(got, want.map(|w| w.iter().map(|s| s.to_string()).collect()), "{draft:?}");
        }
        assert_eq!(command_menu("$5".into(), "claude".into(), claude()), None, "a $ means nothing to an agent without $ commands");
    }

    #[test]
    fn an_agent_with_no_list_gets_a_note_not_an_error() {
        let menu = command_menu("/".into(), "pi".into(), Vec::new()).unwrap();
        assert!(menu.rows.is_empty());
        assert_eq!(menu.note.as_deref(), Some("pi has listed no commands yet."));
        assert_eq!(command_menu("/".into(), String::new(), Vec::new()).unwrap().note.as_deref(), Some("The agent has listed no commands yet."));
        assert_eq!(command_menu("$".into(), "pi".into(), Vec::new()), None);
    }

    #[test]
    fn picking_a_command_leaves_the_cursor_after_its_name() {
        assert_eq!(command_draft(claude()[0].clone()), "/compact ");
        assert_eq!(command_draft(codex()[0].clone()), "$deploy ");
    }

    #[test]
    fn the_menu_offers_at_most_max_rows() {
        let many: Vec<ChatCommand> = (0..80).map(|i| ChatCommand { name: format!("c{i}"), insert: format!("/c{i}"), detail: String::new(), kind: ChatCommandKind::Command }).collect();
        assert_eq!(command_menu("/".into(), "claude".into(), many).unwrap().rows.len(), MAX_ROWS);
    }
}
