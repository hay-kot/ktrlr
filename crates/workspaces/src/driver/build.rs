//! The one place an agent's command line is put together.

use std::collections::BTreeMap;

use super::{Driver, expand, holds};
use crate::command::{program_word, split_words};
use crate::error::Error;

/// Which conversation the line picks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Conversation<'a> {
    /// The line picks none: the agent starts whatever it starts by default.
    #[default]
    Unset,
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

/// Everything a start decides. `build` adds each part in a fixed order:
/// env, the command, `flags`, the permission level, the workspace's MCP file, the session wiring, `extras`, the
/// conversation, `mode_args`, and the prompt last.
#[derive(Debug, Clone, Default)]
pub struct Launch<'a> {
    /// The command as the person wrote it, in place of the driver's: a program with any arguments, env assignments
    /// and quoting of their own. It reaches the shell as written.
    pub line: Option<&'a str>,
    pub env: BTreeMap<String, String>,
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
        let mut words = vec![Word::Raw(self.line.unwrap_or(&driver.command).trim().to_owned())];
        let mut add = |group: Vec<String>| words.extend(group.into_iter().map(Word::Arg));

        add(self.flags.to_vec());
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
            Conversation::Unset => {}
            Conversation::New(id) => add(fill(&driver.session.new, &[("session_id", id)])),
            Conversation::Resume(id) => add(fill(&driver.session.resume, &[("session_id", id)])),
        }
        add(self.mode_args.to_vec());
        if let Some(prompt) = self.prompt.filter(|prompt| !prompt.is_empty()) {
            add(fill(&driver.session.prompt, &[("prompt", prompt)]));
        }
        Ok(Built { env: self.env.clone(), words })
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

/// The program word of a person's line and what follows it, for a caller that puts arguments right after the program.
pub fn after_program(line: &str) -> Option<(&str, &str)> {
    let word = program_word(line)?;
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
        assert_eq!(
            built.line(quote),
            "A='x y' claude --model opus --permission-mode acceptEdits --strict-mcp-config --mcp-config /w/.mcp.json --plugin-dir /d/claude --settings hooks.json --resume c-1 -p -- 'fix it'"
        );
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
            ["codex", "-c", "mcp_servers.ktrl.command=\"/opt/k trl\"", "-c", "mcp_servers.ktrl.args=[\"mcp\"]", "-c", "mcp_servers.ktrl.env_vars=[\"KTRLR_SESSION\",\"KTRLR_TOKEN\"]"]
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
    fn after_program_splits_behind_the_program_word() {
        assert_eq!(after_program("A=1 /opt/codex -c k=v resume"), Some(("A=1 /opt/codex", " -c k=v resume")));
        assert_eq!(after_program("A=1"), None);
    }
}
