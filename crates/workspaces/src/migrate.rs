//! What a version 6 manifest's `command` says in version 7's terms.
//!
//! A v6 workspace names its agent's whole command line as a Go template. A v7 workspace names no agent: it gives a
//! permission level and, per agent, the arguments only that agent takes. The conversion renders the template, takes
//! out every word the driver's builder adds on its own (the conversation, the MCP file, the prompt, the level's
//! flags) and keeps the rest as that agent's extra arguments. A command it cannot split that way is refused, not
//! guessed at: the workspace then says why and its file stays as it is.

use crate::command::{program_word, split_words};
use crate::driver::{self, Driver, expand};
use crate::error::Error;
use crate::permissions::LEVELS;
use crate::template::{self, Vars};

const DIR: &str = "/ktrlr-v6-dir";
const MCP_FILE: &str = "/ktrlr-v6-dir/.mcp.json";
const SESSION_ID: &str = "ktrlr-v6-session";
const PROMPT: &str = "ktrlr-v6-prompt";

/// Flags a v6 command may carry that no v7 workspace passes. claude's `--strict-mcp-config` hid the servers a person
/// set up for claude; a workspace's servers add to those now (Hayden, approval #313).
const RETIRED: [&str; 1] = ["--strict-mcp-config"];

/// A v6 command as a v7 workspace holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Converted {
    /// The built-in driver the command ran. v7 keeps it only as the key of `extras`: a workspace does not pick its agent.
    pub driver: String,
    /// The permission level the command's flags gave, `ask` when it had none. None for an agent with no levels.
    pub permission: Option<&'static str>,
    /// The arguments left over, in order: `agent.extras.<driver>.args`.
    pub extras: Vec<String>,
}

fn refused(command: &str, why: impl std::fmt::Display) -> Error {
    Error::invalid(format!("the command cannot become a version 7 workspace: {why}. Rewrite the workspace by hand; its command was: {command}"))
}

/// Takes the first run of `group` out of `words`. An empty group is never there.
fn take(words: &mut Vec<String>, group: &[String]) -> bool {
    if group.is_empty() || group.len() > words.len() {
        return false;
    }
    let Some(at) = (0..=words.len() - group.len()).find(|at| words[*at..*at + group.len()] == *group) else { return false };
    words.drain(at..at + group.len());
    true
}

fn filled(group: &[String]) -> Vec<String> {
    group.iter().map(|word| expand(word, &[("session_id", SESSION_ID), ("mcp_file", MCP_FILE), ("dir", DIR), ("prompt", PROMPT)])).collect()
}

/// The words of one rendering that the builder does not add, and the level its flags gave.
fn leftover(driver: &Driver, mut words: Vec<String>, resume: bool) -> (Vec<String>, Option<&'static str>) {
    words.remove(0);
    take(&mut words, &filled(&driver.session.prompt));
    let (first, second) = if resume { (&driver.session.resume, &driver.session.new) } else { (&driver.session.new, &driver.session.resume) };
    if !take(&mut words, &filled(first)) {
        // A command that cannot resume starts the same line again.
        take(&mut words, &filled(second));
    }
    take(&mut words, &filled(&driver.mcp.args));
    words.retain(|word| !RETIRED.contains(&word.as_str()));
    let level = LEVELS.iter().rev().copied().find(|level| driver.permission(level).is_some_and(|flags| take(&mut words, flags)));
    (words, level.or_else(|| (!driver.permissions.is_empty()).then_some("ask")))
}

/// Converts a v6 `command`. Fails for a program with no built-in driver, a line with variables or another program in
/// front of the agent, and a template whose leftover words depend on the conversation, the prompt or the folder.
pub fn convert_command(command: &str) -> Result<Converted, Error> {
    let template = template::parse(command).map_err(|e| refused(command, e))?;
    let render = |resume: bool, prompt: &str| split_words(&template.render(&Vars { dir: DIR, mcp_config: MCP_FILE, session_id: SESSION_ID, resume, prompt }));
    let plain = template.render(&Vars { dir: DIR, mcp_config: MCP_FILE, session_id: SESSION_ID, resume: false, prompt: "" });
    let Some(driver) = driver::for_command(&plain) else {
        return Err(refused(command, format!("{:?} is no agent ktrlr has a driver for", crate::command::program(&plain))));
    };
    if plain.split_whitespace().next() != program_word(&plain) {
        return Err(refused(command, "it sets variables in front of the agent, which a version 7 workspace has no place for"));
    }
    // A path or another name is this machine's way to run the agent, which is a profile's to say (agents.profiles).
    if program_word(&plain) != Some(driver.command.as_str()) {
        let program = program_word(&plain).unwrap_or_default();
        return Err(refused(command, format!("it runs {} as {program}, which a workspace cannot say; set agents.profiles.{}.command on this machine", driver.name, driver.name)));
    }
    let (extras, permission) = leftover(driver, render(false, ""), false);
    for (resume, prompt) in [(true, ""), (false, PROMPT), (true, PROMPT)] {
        if leftover(driver, render(resume, prompt), resume) != (extras.clone(), permission) {
            return Err(refused(command, "its arguments change with the conversation or the prompt in a way the agent's driver does not"));
        }
    }
    if extras.iter().any(|word| [DIR, SESSION_ID, PROMPT].iter().any(|probe| word.contains(probe))) {
        return Err(refused(command, "it passes the folder, the MCP file or the conversation id where the agent's driver does not"));
    }
    Ok(Converted { driver: driver.name.clone(), permission, extras })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAIL: &str = "{{ if .Resume }}--resume{{ else }}--session-id{{ end }} {{ .SessionID }} {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}";

    fn converted(command: &str) -> (String, Option<&'static str>, Vec<String>) {
        let c = convert_command(command).unwrap_or_else(|e| panic!("{command}: {e}"));
        (c.driver, c.permission, c.extras)
    }

    fn claude(level: &'static str, extras: &[&str]) -> (String, Option<&'static str>, Vec<String>) {
        ("claude".to_owned(), Some(level), extras.iter().map(|s| (*s).to_owned()).collect())
    }

    /// The commands of Hayden's workspaces on 2026-12-14, one per shape.
    #[test]
    fn haydens_commands_become_a_level_and_extras() {
        let strict = format!("--strict-mcp-config --mcp-config {{{{ .MCPConfig | shq }}}} {TAIL}");
        // orchestration: the one with a flag of its own.
        assert_eq!(converted(&format!("claude --dangerously-skip-permissions --settings claude-hooks.json {strict}")), claude("full", &["--settings", "claude-hooks.json"]));
        // homelab, 3d-printing, ktrlr: the claude-full preset.
        assert_eq!(converted(&format!("claude --dangerously-skip-permissions {strict}")), claude("full", &[]));
        // grafana's ktrlr: the claude-ask preset.
        assert_eq!(converted(&format!("claude {strict}")), claude("ask", &[]));
        // daily-work, on-call: never strict.
        assert_eq!(converted(&format!("claude --dangerously-skip-permissions --mcp-config {{{{ .MCPConfig | shq }}}} {TAIL}")), claude("full", &[]));
        // grafana-research: auto, and no prompt clause.
        let no_prompt = "claude --permission-mode acceptEdits --strict-mcp-config --mcp-config {{ .MCPConfig | shq }} {{ if .Resume }}--resume{{ else }}--session-id{{ end }} {{ .SessionID }}";
        assert_eq!(converted(no_prompt), claude("auto", &[]));
    }

    #[test]
    fn the_manifests_hive_wrote_convert() {
        for (file, want) in [(include_str!("../testdata/hive-manifests/homelab.yaml"), None), (include_str!("../testdata/hive-manifests/orchestrator.yaml"), Some("claude-hooks.json"))] {
            let command = serde_yaml::from_str::<serde_yaml::Value>(file).unwrap()["command"].as_str().unwrap().to_owned();
            let (driver, level, extras) = converted(&command);
            assert_eq!((driver.as_str(), level), ("claude", Some("full")), "{command}");
            assert_eq!(extras.iter().any(|word| Some(word.as_str()) == want), want.is_some(), "{extras:?}");
        }
    }

    #[test]
    fn every_preset_converts_to_its_own_level_with_no_extras() {
        for preset in template::presets() {
            let (driver, level, extras) = converted(&preset.command);
            let want = preset.id.split_once('-').map(|(_, level)| level);
            assert_eq!((preset.id.starts_with(&driver), level, extras), (true, want, Vec::new()), "{}", preset.id);
        }
    }

    #[test]
    fn a_bare_program_and_its_own_flags_convert() {
        assert_eq!(converted("claude"), claude("ask", &[]));
        assert_eq!(converted("claude --model 'opus 4' --verbose {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}"), claude("ask", &["--model", "opus 4", "--verbose"]));
        assert_eq!(converted("pi -e pi/orchestrator.ts --approve --session-id {{ .SessionID }}"), ("pi".to_owned(), None, vec!["-e".to_owned(), "pi/orchestrator.ts".to_owned()]));
        assert_eq!(converted("codex --dangerously-bypass-approvals-and-sandbox -m o9"), ("codex".to_owned(), Some("full"), vec!["-m".to_owned(), "o9".to_owned()]));
    }

    #[test]
    fn a_command_that_does_not_split_is_refused_with_its_text() {
        for (command, needle) in [
            ("aider --yes", "no agent ktrlr has a driver for"),
            ("srt claude --x", "no agent ktrlr has a driver for"),
            ("FOO=1 claude", "sets variables"),
            ("/opt/bin/claude --verbose", "set agents.profiles.claude.command"),
            ("claude --add-dir {{ .Dir | shq }}", "passes the folder"),
            ("claude {{ if .Resume }}--verbose{{ end }}", "change with the conversation"),
            ("claude {{ range .Dir }}x{{ end }}", "unsupported"),
        ] {
            let err = convert_command(command).unwrap_err().to_string();
            assert!(err.contains(needle) && err.contains(command), "{command}: {err}");
        }
    }
}
