//! The one place an agent's command line is put together.

use std::collections::BTreeMap;

use super::{Driver, Variant, expand, holds};
use crate::command::{program, program_word, split_words};
use crate::error::Error;

/// Which conversation the line picks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Conversation<'a> {
    /// ktrlr picks none: the line stays as the person wrote it, their own selectors included.
    #[default]
    Unset,
    /// A new conversation whose id the agent or its protocol names: the person's selectors go, and nothing is added.
    Fresh,
    /// A new conversation under this id (`session.new`).
    New(&'a str),
    /// The conversation with this id, which the agent has kept (`session.resume`).
    Resume(&'a str),
}

/// What a plain session gets of ktrl's own: its MCP server and the shipped skills. The files the arguments name are the
/// caller's to write.
#[derive(Debug, Clone, Copy, Default)]
pub struct Wiring<'a> {
    pub mcp: bool,
    pub skills: bool,
    /// The folder of the plugin that carries the server and the skills, for a driver that takes one.
    pub plugin_dir: &'a str,
    /// One folder per skill, for a driver that takes each on its own.
    pub skill_dirs: &'a [String],
    /// The `ktrl` binary.
    pub ktrl: &'a str,
}

/// A start in the agent's own terminal.
#[derive(Debug, Clone, Copy, Default)]
pub struct InTerminal<'a> {
    /// The folder of the integration's hooks, which the caller wrote. None: the terminal starts without them.
    pub hooks_dir: Option<&'a str>,
}

/// Everything a start decides. `build` adds each part in a fixed order:
/// env, the command, the terminal's own arguments, `flags`, variant flags, the permission level, the workspace's MCP file, the
/// session wiring, `extras`, the conversation, `mode_args`, and the prompt last.
#[derive(Debug, Clone, Default)]
pub struct Launch<'a> {
    /// The command as the person wrote it, in place of the driver's: a program with any arguments, env assignments
    /// and quoting of their own. It reaches the shell as written.
    pub line: Option<&'a str>,
    pub env: BTreeMap<String, String>,
    pub terminal: Option<InTerminal<'a>>,
    /// The person's flags for this agent.
    pub flags: &'a [String],
    /// A level of `permissions::LEVELS`. The driver must have it.
    pub permission: Option<&'a str>,
    /// The workspace's generated MCP file, when the agent should read it.
    pub mcp_file: Option<&'a str>,
    /// The workspace folder.
    pub dir: &'a str,
    pub wiring: Wiring<'a>,
    /// The workspace's arguments for this agent.
    pub extras: &'a [String],
    pub conversation: Conversation<'a>,
    /// What the integration adds for the way it runs the agent (a structured mode).
    pub mode_args: &'a [String],
    pub prompt: Option<&'a str>,
}

/// One piece of a built command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Word {
    /// Shell text the person wrote, kept byte for byte.
    Raw(String),
    /// One argument, quoted when the command becomes a line.
    Arg(String),
}

/// A command ready to run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Built {
    pub env: BTreeMap<String, String>,
    pub words: Vec<Word>,
}

impl Built {
    /// The command as one line for a shell. `quote` makes one shell word of an argument.
    pub fn line(&self, quote: impl Fn(&str) -> String) -> String {
        let env = self.env.iter().map(|(key, value)| format!("{key}={}", quote(value)));
        let words = self.words.iter().map(|word| match word {
            Word::Raw(text) => text.clone(),
            Word::Arg(arg) => quote(arg),
        });
        env.chain(words).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
    }

    /// The arguments as a POSIX shell splits them, the program first. Text the person wrote is split and unquoted,
    /// never expanded: a `$VAR` in it stays as written, and env assignments before the program stay in front.
    pub fn argv(&self) -> Vec<String> {
        self.words
            .iter()
            .flat_map(|word| match word {
                Word::Raw(text) => split_words(text),
                Word::Arg(arg) => vec![arg.clone()],
            })
            .collect()
    }
}

impl Launch<'_> {
    pub fn build(&self, driver: &Driver) -> Result<Built, Error> {
        self.build_variant(driver, None)
    }

    pub fn build_variant(&self, driver: &Driver, variant: Option<&Variant>) -> Result<Built, Error> {
        let mut words = if let Some(line) = self.line.map(str::trim) {
            let line = if self.conversation == Conversation::Unset { line.to_owned() } else { driver.without_selectors(line) };
            let lead = self.terminal.map(|terminal| terminal_args(driver, &line, terminal)).unwrap_or_default();
            match after_program(&line, &driver.command).filter(|_| !lead.is_empty()) {
                Some((program, rest)) => std::iter::once(Word::Raw(program.to_owned())).chain(lead.into_iter().map(Word::Arg)).chain([Word::Raw(rest.trim().to_owned())]).collect(),
                None => vec![Word::Raw(line)],
            }
        } else {
            let lead = self.terminal.map(|terminal| terminal_args(driver, "", terminal)).unwrap_or_default();
            std::iter::once(Word::Arg(driver.command.clone())).chain(lead.into_iter().map(Word::Arg)).collect()
        };
        let mut add = |group: Vec<String>| words.extend(group.into_iter().map(Word::Arg));

        add(self.flags.to_vec());
        if let Some(variant) = variant {
            add(variant.flags.clone());
        }
        if let Some(level) = self.permission {
            let Some(flags) = driver.permission(level) else {
                let has: Vec<&str> = driver.permissions.keys().map(String::as_str).collect();
                let has = if has.is_empty() { "no permission levels".to_owned() } else { format!("only {}", has.join(", ")) };
                return Err(Error::invalid(format!("agent {} has no permission level {level:?}: its driver has {has}", driver.name)));
            };
            add(flags.to_vec());
        }
        if let Some(file) = self.mcp_file {
            add(fill(&driver.mcp.args, &[("mcp_file", file), ("dir", self.dir)]));
        }
        add(self.wired(driver));
        add(self.extras.to_vec());
        match self.conversation {
            Conversation::Unset | Conversation::Fresh => {}
            Conversation::New(id) => add(fill(&driver.session.new, &[("session_id", id)])),
            Conversation::Resume(id) => add(fill(&driver.session.resume, &[("session_id", id)])),
        }
        add(self.mode_args.to_vec());
        if let Some(prompt) = self.prompt.filter(|prompt| !prompt.is_empty()) {
            add(fill(&driver.session.prompt, &[("prompt", prompt)]));
        }
        let env = driver.env.iter().chain(&self.env).map(|(key, value)| (key.clone(), value.clone())).collect();
        Ok(Built { env, words })
    }

    /// The session wiring's arguments. The server and the skills can ride on one argument group (claude's plugin
    /// folder), which then goes on the line once.
    fn wired(&self, driver: &Driver) -> Vec<String> {
        let wiring = &self.wiring;
        let ktrl_json = serde_json::to_string(wiring.ktrl).expect("a string is JSON");
        let mut groups: Vec<Vec<String>> = Vec::new();
        if wiring.mcp && !driver.mcp.session_args.is_empty() {
            groups.push(fill(&driver.mcp.session_args, &[("plugin_dir", wiring.plugin_dir), ("ktrl_json", &ktrl_json)]));
        }
        if wiring.skills && !driver.skills.session_args.is_empty() {
            if holds(&driver.skills.session_args, "skill_dir") {
                groups.extend(wiring.skill_dirs.iter().map(|dir| fill(&driver.skills.session_args, &[("plugin_dir", wiring.plugin_dir), ("skill_dir", dir)])));
            } else {
                groups.push(fill(&driver.skills.session_args, &[("plugin_dir", wiring.plugin_dir)]));
            }
        }
        let mut seen: Vec<&Vec<String>> = Vec::new();
        groups
            .iter()
            .filter(|group| {
                if seen.contains(group) {
                    false
                } else {
                    seen.push(group);
                    true
                }
            })
            .flatten()
            .cloned()
            .collect()
    }
}

fn fill(group: &[String], values: &[(&str, &str)]) -> Vec<String> {
    group.iter().map(|word| expand(word, values)).collect()
}

/// What goes right after the program word, before any subcommand: the driver's terminal flags the line lacks, then
/// the hooks.
fn terminal_args(driver: &Driver, line: &str, terminal: InTerminal) -> Vec<String> {
    let missing = driver.terminal.args.iter().filter(|flag| !line.split_whitespace().any(|word| word == *flag)).cloned();
    let hooks = terminal.hooks_dir.map(|dir| fill(&driver.terminal.hooks_args, &[("hooks_dir", dir)])).unwrap_or_default();
    missing.chain(hooks).collect()
}

/// A person's line split behind the word that runs the agent. That is the program word, or the agent's own name later
/// on the line when the program is a wrapper (`srt pi`), which would take the agent's flags for its own. A program that
/// names the agent nowhere is the agent under another name.
fn after_program<'a>(line: &'a str, command: &str) -> Option<(&'a str, &'a str)> {
    let mut rest = line;
    let mut words = std::iter::from_fn(|| {
        let word = program_word(rest)?;
        rest = &rest[word.as_ptr() as usize - rest.as_ptr() as usize + word.len()..];
        Some(word)
    });
    let word = words.find(|word| program(word) == command).or_else(|| program_word(line))?;
    let end = word.as_ptr() as usize - line.as_ptr() as usize + word.len();
    Some(line.split_at(end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::built_in;

    fn quote(word: &str) -> String {
        if word.chars().all(|c| c.is_ascii_alphanumeric() || "_=:,./-".contains(c)) && !word.is_empty() { word.to_owned() } else { format!("'{}'", word.replace('\'', "'\\''")) }
    }

    fn strings(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn the_parts_go_on_the_line_in_one_order() {
        let (flags, extras, mode) = (strings(&["--model", "opus"]), strings(&["--settings", "hooks.json"]), strings(&["-p"]));
        let launch = Launch {
            env: [("A".to_owned(), "x y".to_owned())].into(),
            flags: &flags,
            permission: Some("auto"),
            mcp_file: Some("/w/.mcp.json"),
            wiring: Wiring { mcp: true, skills: true, plugin_dir: "/d/claude", skill_dirs: &[], ktrl: "/k" },
            extras: &extras,
            conversation: Conversation::Resume("c-1"),
            mode_args: &mode,
            prompt: Some("fix it"),
            ..Launch::default()
        };
        let built = launch.build(built_in("claude").unwrap()).unwrap();
        assert_eq!(built.line(quote), "A='x y' claude --model opus --permission-mode acceptEdits --mcp-config /w/.mcp.json --plugin-dir /d/claude --settings hooks.json --resume c-1 -p -- 'fix it'");
        assert_eq!(built.argv().last().map(String::as_str), Some("fix it"));
    }

    #[test]
    fn a_persons_line_stays_as_written_and_splits_into_argv() {
        let launch = Launch { line: Some("  FOO='a b' \"/opt/My Tools/claude\" --add-dir $HOME  "), conversation: Conversation::New("n-1"), ..Launch::default() };
        let built = launch.build(built_in("claude").unwrap()).unwrap();
        assert_eq!(built.line(quote), "FOO='a b' \"/opt/My Tools/claude\" --add-dir $HOME --session-id n-1");
        assert_eq!(built.argv(), ["FOO=a b", "/opt/My Tools/claude", "--add-dir", "$HOME", "--session-id", "n-1"]);
    }

    #[test]
    fn a_level_the_driver_lacks_is_an_error_that_names_what_it_has() {
        let level = |agent: &str, level: &'static str| Launch { permission: Some(level), ..Launch::default() }.build(built_in(agent).unwrap()).map(|b| b.argv());
        assert_eq!(level("codex", "full").unwrap(), ["codex", "--dangerously-bypass-approvals-and-sandbox"]);
        assert_eq!(level("pi", "full").unwrap_err().to_string(), "agent pi has no permission level \"full\": its driver has no permission levels");
    }

    #[test]
    fn session_wiring_follows_each_drivers_groups() {
        let dirs = strings(&["/d/pi/skills/ktrl-tasks", "/d/pi/skills/ktrl-drive"]);
        let wired = |agent: &str, mcp: bool, skills: bool| {
            let wiring = Wiring { mcp, skills, plugin_dir: "/d/claude", skill_dirs: &dirs, ktrl: "/opt/k trl" };
            Launch { wiring, ..Launch::default() }.build(built_in(agent).unwrap()).unwrap().argv()
        };
        assert_eq!(wired("claude", true, true), ["claude", "--plugin-dir", "/d/claude"], "one plugin carries both");
        assert_eq!(wired("claude", false, true), ["claude", "--plugin-dir", "/d/claude"]);
        assert_eq!(wired("claude", false, false), ["claude"]);
        assert_eq!(
            wired("codex", true, true),
            ["codex", "-c", "mcp_servers.ktrl.command=\"/opt/k trl\"", "-c", "mcp_servers.ktrl.args=[\"mcp\"]", "-c", "mcp_servers.ktrl.env_vars=[\"KTRLR_SESSION\",\"KTRLR_TOKEN\",\"KTRLR_AGENT\"]"]
        );
        assert_eq!(wired("pi", true, true), ["pi", "--skill", "/d/pi/skills/ktrl-tasks", "--skill", "/d/pi/skills/ktrl-drive"]);
        assert_eq!(wired("pi", true, false), ["pi"]);
    }

    #[test]
    fn an_agent_that_names_its_own_conversation_starts_a_new_one_with_no_id() {
        let codex = built_in("codex").unwrap();
        assert_eq!(Launch { conversation: Conversation::New("made-up"), ..Launch::default() }.build(codex).unwrap().argv(), ["codex"]);
        assert_eq!(Launch { conversation: Conversation::Resume("t-9"), ..Launch::default() }.build(codex).unwrap().argv(), ["codex", "resume", "t-9"]);
    }

    #[test]
    fn a_terminal_start_puts_its_arguments_right_after_the_program() {
        let start = |agent: &str, line: &'static str, hooks_dir: Option<&'static str>| {
            Launch { line: Some(line), terminal: Some(InTerminal { hooks_dir }), ..Launch::default() }.build(built_in(agent).unwrap()).unwrap().line(quote)
        };
        assert_eq!(start("codex", "codex", None), "codex --no-daemon --config=check_for_update_on_startup=false");
        assert_eq!(start("codex", "FOO='a b' /opt/bin/codex -c k=v resume --last", None), "FOO='a b' /opt/bin/codex --no-daemon --config=check_for_update_on_startup=false -c k=v resume --last");
        assert_eq!(
            start("codex", "codex --no-daemon --yolo", Some("/h")),
            "codex --config=check_for_update_on_startup=false --no-daemon --yolo",
            "a line that has the flag keeps it once, and codex has no hooks"
        );
        assert_eq!(
            start("codex", "codex -c check_for_update_on_startup=true", None),
            "codex --no-daemon --config=check_for_update_on_startup=false -c check_for_update_on_startup=true",
            "codex takes the last value, so the person's own wins"
        );
        assert_eq!(start("claude", "/opt/claude --resume c-1", Some("/d/claude session")), "/opt/claude --plugin-dir '/d/claude session' --resume c-1");
        assert_eq!(start("claude", "claude --x", None), "claude --x");
        assert_eq!(start("pi", "srt pi --fast", Some("/h")), "srt pi --extension /h/ktrlr-session.ts --fast");
        assert_eq!(start("pi", "pi", None), "pi");
    }

    #[test]
    fn picking_a_conversation_drops_the_persons_own_selectors() {
        let on = |agent: &str, line: &'static str, conversation| Launch { line: Some(line), conversation, ..Launch::default() }.build(built_in(agent).unwrap()).unwrap().line(quote);
        assert_eq!(on("claude", "claude --continue --x", Conversation::New("id1")), "claude --x --session-id id1");
        assert_eq!(on("claude", "claude --continue --x", Conversation::Unset), "claude --continue --x");
        assert_eq!(on("codex", "codex resume --last -c k=v", Conversation::Fresh), "codex -c k=v");
        assert_eq!(on("codex", "codex resume --last -c k=v", Conversation::Resume("t-1")), "codex -c k=v resume t-1");
        assert_eq!(on("pi", "pi --continue", Conversation::Resume("c1")), "pi --session-id c1");
    }

    #[test]
    fn after_program_splits_behind_the_program_word() {
        assert_eq!(after_program("A=1 /opt/codex -c k=v resume", "codex"), Some(("A=1 /opt/codex", " -c k=v resume")));
        assert_eq!(after_program("A=1", "codex"), None);
        assert_eq!(after_program("srt --settings 's 1.json' /opt/pi --fast", "pi"), Some(("srt --settings 's 1.json' /opt/pi", " --fast")), "a wrapper does not take the agent's flags");
        assert_eq!(after_program("my-pi --fast", "pi"), Some(("my-pi", " --fast")), "a renamed agent");
    }
}
