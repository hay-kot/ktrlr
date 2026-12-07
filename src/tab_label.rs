//! The name a tab shows in a tab bar, computed once so the mods never copy the rule.

use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// What the tab's lead pane tells: its published pane JSON (`display`, `title`, `terminal`, `program`).
pub struct Lead<'a> {
    pub display: Option<&'a str>,
    pub title: &'a str,
    pub terminal: Option<&'a str>,
    pub program_name: Option<&'a str>,
    pub program_key: Option<&'a str>,
    pub agent: bool,
}

impl<'a> Lead<'a> {
    pub fn of(pane: &'a Value) -> Self {
        let text = |v: &'a Value, key: &str| v.get(key).and_then(Value::as_str);
        let program = &pane["program"];
        Lead {
            display: text(pane, "display"),
            title: text(pane, "title").unwrap_or_default(),
            terminal: text(pane, "terminal"),
            program_name: text(program, "name"),
            program_key: text(program, "key"),
            agent: program
                .get("agent")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }
}

/// The lead of a tab: its first agent, else its first pane.
pub fn lead_of<'a>(panes: &'a [Value], tab: &str) -> Option<&'a Value> {
    let mut in_tab = panes.iter().filter(|p| p["tab"] == tab);
    let first = in_tab.next()?;
    let agent = |p: &&Value| p["program"]["agent"] == true;
    Some(
        std::iter::once(first)
            .chain(in_tab)
            .find(agent)
            .unwrap_or(first),
    )
}

static LEADING_GLYPHS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[^\p{L}\p{N}\p{Ps}\p{Pi}]+").unwrap());
static STATUS_BRACKET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[ [!.] \] ").unwrap());
static GLYPHS_BEFORE_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[^\p{L}\p{N}~/]+").unwrap());
static PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[~/]|^[A-Za-z]:\\").unwrap());

/// Drops a leading status glyph, keeps a leading bracket or quote.
pub fn clean(title: &str) -> String {
    let no_glyph = LEADING_GLYPHS.replace(title, "");
    STATUS_BRACKET.replace(&no_glyph, "").trim().to_owned()
}

/// A tab someone named shows its name. Otherwise it shows its lead pane's display name, else the
/// program's name, else "Terminal". An agent's live title replaces that when the tab is unnamed or
/// carries its program's name, as the agents list does.
pub fn label(named: bool, name: &str, lead: Option<&Lead>) -> String {
    let program = lead.and_then(|l| l.program_name);
    let base = if named {
        name
    } else {
        lead.and_then(|l| l.display)
            .or(program)
            .unwrap_or("Terminal")
    };
    let Some(lead) = lead.filter(|l| l.agent) else {
        return base.to_owned();
    };
    let live = clean(lead.title);
    // clean() would strip a path's leading ~ or /: test the title with only its status glyph gone.
    let path = PATH.is_match(&GLYPHS_BEFORE_PATH.replace(lead.title, ""));
    let telling = !live.is_empty()
        && Some(live.as_str()) != lead.terminal
        && Some(live.as_str()) != program
        && !path
        && !live.contains('@')
        && Some(live.to_lowercase().as_str()) != lead.program_key;
    if (Some(name) == program || !named) && telling {
        live
    } else {
        base.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn claude(title: &str) -> Value {
        json!({ "tab": "c1", "terminal": "t2", "title": title, "program": { "name": "Claude Code", "key": "claude", "agent": true } })
    }

    fn shown(named: bool, name: &str, pane: Option<&Value>) -> String {
        label(named, name, pane.map(Lead::of).as_ref())
    }

    #[test]
    fn clean_drops_a_status_glyph_and_keeps_a_leading_bracket() {
        assert_eq!(clean("✦ [web] login"), "[web] login");
        assert_eq!(clean("[ ! ] build"), "build");
        assert_eq!(clean("  plain  "), "plain");
    }

    #[test]
    fn a_tab_named_after_its_agent_follows_the_agents_session_title() {
        let pane = claude("my-task");
        assert_eq!(shown(true, "Claude Code", Some(&pane)), "my-task");
        assert_eq!(shown(false, "", Some(&pane)), "my-task");
        assert_eq!(
            shown(false, "", Some(&claude("✦ [web] login"))),
            "[web] login"
        );
        assert_eq!(
            shown(true, "Claude Code", Some(&claude("renamed-task"))),
            "renamed-task"
        );
    }

    #[test]
    fn an_empty_osc_title_published_as_the_terminal_address_keeps_the_program_label() {
        for terminal in ["t2", "remote/t2"] {
            let mut pane = claude(terminal);
            pane["terminal"] = json!(terminal);
            assert_eq!(shown(false, "2", Some(&pane)), "Claude Code");
            assert_eq!(shown(true, "Claude Code", Some(&pane)), "Claude Code");
            assert_eq!(shown(true, "fix login", Some(&pane)), "fix login");
            pane["title"] = json!("renamed-task");
            assert_eq!(shown(false, "2", Some(&pane)), "renamed-task");
        }
    }

    #[test]
    fn a_name_the_person_gave_stays() {
        assert_eq!(
            shown(true, "fix login", Some(&claude("my-task"))),
            "fix login"
        );
    }

    #[test]
    fn a_title_that_says_nothing_new_keeps_the_tabs_own_name() {
        assert_eq!(
            shown(true, "Claude Code", Some(&claude("Claude Code"))),
            "Claude Code"
        );
        assert_eq!(
            shown(true, "Claude Code", Some(&claude("me@build-box"))),
            "Claude Code"
        );
        assert_eq!(shown(false, "", Some(&claude(""))), "Claude Code");
        assert_eq!(shown(false, "", Some(&claude("~/src/api"))), "Claude Code");
        assert_eq!(shown(false, "", Some(&claude("✦ /tmp"))), "Claude Code");
        assert_eq!(shown(false, "", Some(&claude("Claude"))), "Claude Code");
    }

    #[test]
    fn a_shells_title_never_replaces_its_tabs_name() {
        let shell = json!({ "tab": "c1", "title": "vim notes.md", "program": { "name": "zsh", "key": "zsh" } });
        assert_eq!(shown(false, "", Some(&shell)), "zsh");
        assert_eq!(shown(true, "notes", Some(&shell)), "notes");
        assert_eq!(shown(false, "", None), "Terminal");
    }

    #[test]
    fn a_pane_with_a_display_name_gives_an_unnamed_tab_that_name() {
        let pane = json!({ "tab": "c1", "title": "zsh", "display": "api", "program": { "name": "zsh", "key": "zsh" } });
        assert_eq!(shown(false, "2", Some(&pane)), "api");
    }

    #[test]
    fn the_lead_is_the_first_agent_else_the_first_pane() {
        let panes = [
            json!({ "tab": "c1", "pane": "a", "program": { "name": "zsh" } }),
            json!({ "tab": "c2", "pane": "x", "program": { "name": "zsh" } }),
            json!({ "tab": "c1", "pane": "b", "program": { "name": "Claude Code", "agent": true } }),
        ];
        assert_eq!(lead_of(&panes, "c1").unwrap()["pane"], "b");
        assert_eq!(lead_of(&panes, "c2").unwrap()["pane"], "x");
        assert!(lead_of(&panes, "c3").is_none());
    }
}
