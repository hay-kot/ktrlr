//! Agent drivers: everything about starting one agent CLI, as data.
//!
//! A driver names the program, the argv groups that pick a conversation, point the agent at a workspace's MCP file,
//! give a session ktrl's own server and skills, and set a permission level. [`Launch`] puts the groups in one fixed
//! order, so a level, a resume or a wiring flag means the same argv wherever an agent starts.
//!
//! The built-in drivers are compiled in, not shipped in a plugin: the daemon needs them on every machine before any
//! plugin syncs, and the generator and the permission table read them where no plugin store exists.

mod build;
mod registry;
mod selectors;
pub mod wrapper;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::Deserialize;

pub use build::{Built, Conversation, InTerminal, Launch, Wiring, Word};
pub use registry::Registry;
pub use selectors::{Selector, SelectorValue, cut_words, shell_word_ranges};

use crate::error::Error;
use crate::permissions::LEVELS;

/// The driver file version this build reads.
pub const VERSION: u32 = 1;

/// The code that reads an agent's protocol and transcripts, chosen by name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Integration {
    Claude,
    Codex,
    Pi,
    Acp,
    /// A terminal only.
    #[default]
    None,
}

/// Who picks a conversation's id.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IdSource {
    /// ktrlr makes the id up front and passes it in `session.new`.
    #[default]
    Ktrlr,
    /// The agent names its own, and ktrlr holds none until the agent reports it.
    Agent,
}

/// The format of the MCP file the generator writes for an agent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum McpFormat {
    ClaudeJson,
    CodexToml,
    #[default]
    None,
}

/// What an agent's MCP file can do with a `${NAME}` reference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EnvRefs {
    /// The agent expands references itself.
    Native,
    /// codex's fields that name a variable: `env_vars`, `env_http_headers`, `bearer_token_env_var`.
    Codex,
    /// pi expands references in a remote server's headers. A stdio server needs the `sh -c` wrapper of `Shell`.
    Pi,
    /// Only what a `sh -c` wrapper around a stdio server can expand.
    #[default]
    Shell,
}

/// The code that marks a folder trusted for the agent before it starts there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trust {
    Claude,
    Codex,
    Pi,
    #[default]
    None,
}

/// How a conversation is picked on the command line. Placeholder: `{session_id}`, and `{prompt}` in `prompt`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Session {
    pub id: IdSource,
    pub new: Vec<String>,
    pub resume: Vec<String>,
    /// The first message, always last on the line.
    pub prompt: Vec<String>,
    /// What a person's own command line may hold that picks a conversation. A start that picks one drops them.
    pub selectors: Vec<Selector>,
}

/// What only a start in the agent's own terminal carries, right after the program word.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TerminalArgs {
    /// Flags the line gets unless it has them already.
    pub args: Vec<String>,
    /// What loads the integration's hooks that report the conversation. Placeholder: `{hooks_dir}`.
    pub hooks_args: Vec<String>,
    /// Optional read-only sign-in check for an agent waiting before its first report.
    pub login: Option<LoginCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginCheck {
    pub args: Vec<String>,
    pub signed_out_exit: u8,
    pub signed_out_line: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Mcp {
    pub format: McpFormat,
    /// The generated file, relative to the workspace folder.
    pub file: String,
    /// Whether the generator owns the file's whole folder and removes anything else in it.
    pub owns_dir: bool,
    pub env_refs: EnvRefs,
    /// What makes the agent read a workspace's generated file. Placeholders: `{mcp_file}`, `{dir}`.
    pub args: Vec<String>,
    /// What gives a plain session the `ktrl` server. Placeholders: `{plugin_dir}`, `{ktrl_json}` (the path of the
    /// `ktrl` binary as a JSON string).
    pub session_args: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Skills {
    /// Where the generator installs a workspace's skills, relative to the workspace folder.
    pub dir: String,
    /// What gives a plain session the shipped skills. Placeholders: `{plugin_dir}`, or `{skill_dir}`, which repeats
    /// the group once per skill.
    pub session_args: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Variant {
    pub flags: Vec<String>,
}

/// One agent CLI. Every argv group holds one argument per element: a `{name}` placeholder is replaced inside its
/// element and never splits it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Driver {
    pub version: u32,
    pub name: String,
    /// The program, as a shell finds it.
    pub command: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub variants: BTreeMap<String, Variant>,
    #[serde(default)]
    pub integration: Integration,
    #[serde(default)]
    pub session: Session,
    #[serde(default)]
    pub terminal: TerminalArgs,
    #[serde(default)]
    pub mcp: Mcp,
    #[serde(default)]
    pub skills: Skills,
    /// The file the agent reads its instructions from, in a workspace folder.
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub trust: Trust,
    /// The flags of each permission level the agent has (`permissions::LEVELS`).
    #[serde(default)]
    pub permissions: BTreeMap<String, Vec<String>>,
    /// Options whose value is the next word, so that word is never read as a flag or a subcommand.
    #[serde(default)]
    pub valued_options: Vec<String>,
}

const NO_PLACEHOLDERS: &[&str] = &[];

impl Driver {
    /// Reads one driver file and checks it.
    pub fn parse(text: &str) -> Result<Driver, Error> {
        let driver: Driver = serde_yaml::from_str(text).map_err(|e| Error::invalid(format!("agent driver: {e}")))?;
        driver.check()?;
        Ok(driver)
    }

    fn check(&self) -> Result<(), Error> {
        let fail = |what: String| Err(Error::invalid(format!("agent driver {}: {what}", self.name)));
        if self.version != VERSION {
            return fail(format!("version {} is not supported; this build reads version {VERSION}", self.version));
        }
        if !valid_name(&self.name) {
            return fail("name must be lowercase letters, digits, - and _".to_owned());
        }
        if self.command.trim().is_empty() {
            return fail("command is empty".to_owned());
        }
        if let Some(login) = &self.terminal.login
            && (login.args.is_empty() || login.signed_out_exit == 0 || login.signed_out_line.trim().is_empty() || login.message.trim().is_empty())
        {
            return fail("terminal.login needs arguments, a nonzero exit code, a signed-out output line and a message".to_owned());
        }
        if (self.mcp.format == McpFormat::None) != self.mcp.file.is_empty() {
            return fail("mcp.format and mcp.file go together".to_owned());
        }
        if let Some(name) = self.variants.keys().find(|name| !valid_name(name)) {
            return fail(format!("invalid variant name {name:?}; use lowercase letters, digits, - and _"));
        }
        if let Some(key) = self.env.keys().find(|key| !valid_env_key(key)) {
            return fail(format!("invalid environment key {key:?}"));
        }
        for (field, path) in [("mcp.file", &self.mcp.file), ("skills.dir", &self.skills.dir), ("instructions", &self.instructions)] {
            if !path.is_empty() && !workspace_relative_path(path) {
                return fail(format!("{field} must be a relative workspace path without parent components"));
            }
        }
        if self.mcp.owns_dir && !self.mcp.file.contains('/') {
            return fail("mcp.owns_dir requires a file inside a dedicated directory".to_owned());
        }
        if let Some(level) = self.permissions.keys().find(|level| !LEVELS.contains(&level.as_str())) {
            return fail(format!("permissions.{level} is not a level; the levels are {}", LEVELS.join(", ")));
        }
        if self.session.selectors.iter().any(|selector| selector.flags.is_empty() && selector.subcommand.is_none()) {
            return fail("a session.selectors entry needs flags or a subcommand".to_owned());
        }
        if self.session.selectors.iter().filter(|selector| selector.subcommand.is_some()).count() > 1 {
            return fail("session.selectors can hold one subcommand".to_owned());
        }
        let groups: [(&str, &[String], &[&str]); 8] = [
            ("terminal.args", &self.terminal.args, NO_PLACEHOLDERS),
            ("terminal.hooks_args", &self.terminal.hooks_args, &["hooks_dir"]),
            ("session.new", &self.session.new, &["session_id"]),
            ("session.resume", &self.session.resume, &["session_id"]),
            ("session.prompt", &self.session.prompt, &["prompt"]),
            ("mcp.args", &self.mcp.args, &["mcp_file", "dir"]),
            ("mcp.session_args", &self.mcp.session_args, &["plugin_dir", "ktrl_json"]),
            ("skills.session_args", &self.skills.session_args, &["plugin_dir", "skill_dir"]),
        ];
        let levels = self.permissions.iter().map(|(level, flags)| (format!("permissions.{level}"), flags.as_slice(), NO_PLACEHOLDERS));
        for (field, words, allowed) in groups.into_iter().map(|(field, words, allowed)| (field.to_owned(), words, allowed)).chain(levels) {
            if let Some(name) = words.iter().flat_map(|word| placeholders(word)).find(|name| !allowed.contains(name)) {
                let known = if allowed.is_empty() { "none".to_owned() } else { allowed.iter().map(|a| format!("{{{a}}}")).collect::<Vec<_>>().join(", ") };
                return fail(format!("{field} cannot hold {{{name}}}; its placeholders: {known}"));
            }
        }
        Ok(())
    }

    /// The flags of permission `level`. None: the agent has no such level.
    pub fn permission(&self, level: &str) -> Option<&[String]> {
        self.permissions.get(level).map(Vec::as_slice)
    }

    /// Whether the session wiring rides on one plugin folder (`{plugin_dir}`), which the caller writes.
    pub fn takes_plugin(&self) -> bool {
        holds(&self.mcp.session_args, "plugin_dir") || holds(&self.skills.session_args, "plugin_dir")
    }

    /// Whether the session wiring names each skill's folder (`{skill_dir}`).
    pub fn takes_each_skill(&self) -> bool {
        holds(&self.skills.session_args, "skill_dir")
    }

    /// Whether a new start and a resume are the same line: the agent opens the conversation with that id or creates it.
    pub fn reopens_by_id(&self) -> bool {
        self.session.id == IdSource::Ktrlr && !self.session.new.is_empty() && self.session.new == self.session.resume
    }
}

/// Whether `name` can name a driver, a variant or a wrapper.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
}

pub fn valid_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    matches!(bytes.next(), Some(c) if c.is_ascii_alphabetic() || c == b'_') && bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn workspace_relative_path(path: &str) -> bool {
    !path.contains(['\\', ':', '\0']) && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// The `{name}` placeholders of one argv element. Braces around anything but a lowercase name are plain text.
fn placeholders(word: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = word;
    while let Some(open) = rest.find('{') {
        rest = &rest[open + 1..];
        if let Some(name) = placeholder_name(rest) {
            names.push(name);
            rest = &rest[name.len() + 1..];
        }
    }
    names
}

/// The name that `after_brace` opens with, when a `}` closes it.
fn placeholder_name(after_brace: &str) -> Option<&str> {
    let close = after_brace.find('}')?;
    let name = &after_brace[..close];
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')).then_some(name)
}

/// `word` with each placeholder `values` names replaced, in one pass: a value that holds braces is never read again.
pub(crate) fn expand(word: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(word.len());
    let mut rest = word;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open + 1..];
        match placeholder_name(rest).and_then(|name| values.iter().find(|(n, _)| *n == name).map(|(_, value)| (name, value))) {
            Some((name, value)) => {
                out.push_str(value);
                rest = &rest[name.len() + 1..];
            }
            None => out.push('{'),
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn holds(words: &[String], placeholder: &str) -> bool {
    words.iter().any(|word| placeholders(word).contains(&placeholder))
}

pub(crate) const BUILT_IN_FILES: [(&str, &str); 18] = [
    ("amp", include_str!("../../drivers/amp.yaml")),
    ("antigravity", include_str!("../../drivers/antigravity.yaml")),
    ("claude", include_str!("../../drivers/claude.yaml")),
    ("codex", include_str!("../../drivers/codex.yaml")),
    ("copilot", include_str!("../../drivers/copilot.yaml")),
    ("crush", include_str!("../../drivers/crush.yaml")),
    ("cursor", include_str!("../../drivers/cursor.yaml")),
    ("dsh-tui", include_str!("../../drivers/dsh-tui.yaml")),
    ("gemini", include_str!("../../drivers/gemini.yaml")),
    ("grok", include_str!("../../drivers/grok.yaml")),
    ("hermes", include_str!("../../drivers/hermes.yaml")),
    ("kimi", include_str!("../../drivers/kimi.yaml")),
    ("kiro", include_str!("../../drivers/kiro.yaml")),
    ("omp", include_str!("../../drivers/omp.yaml")),
    ("opencode", include_str!("../../drivers/opencode.yaml")),
    ("pi", include_str!("../../drivers/pi.yaml")),
    ("pig", include_str!("../../drivers/pig.yaml")),
    ("qoder", include_str!("../../drivers/qoder.yaml")),
];

static BUILT_IN: LazyLock<Vec<Driver>> = LazyLock::new(|| BUILT_IN_FILES.map(|(_, text)| Driver::parse(text).unwrap_or_else(|e| panic!("a built-in driver does not load: {e}"))).into());

static PLAIN: LazyLock<Driver> = LazyLock::new(|| Driver { version: VERSION, ..Driver::default() });

/// The driver of a program ktrlr has none for: its line as the person wrote it, and nothing ktrlr could add.
pub fn plain() -> &'static Driver {
    &PLAIN
}

/// The drivers this build ships, sorted by name.
pub fn built_ins() -> &'static [Driver] {
    &BUILT_IN
}

/// The built-in driver named `name`.
pub fn built_in(name: &str) -> Option<&'static Driver> {
    BUILT_IN.iter().find(|driver| driver.name == name)
}

/// The built-in driver of the program a command line runs (`command::program`).
pub fn for_command(line: &str) -> Option<&'static Driver> {
    built_in(&crate::command::program(line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_drivers_load_sorted_by_name() {
        let names: Vec<&str> = built_ins().iter().map(|d| d.name.as_str()).collect();
        assert!(names.is_sorted() && names.len() == BUILT_IN_FILES.len() && names.contains(&"cursor"), "{names:?}");
        assert!(BUILT_IN_FILES.iter().all(|(file, text)| Driver::parse(text).unwrap().name == *file));
        assert_eq!(built_in("cursor").unwrap().command, "agent");
        assert_eq!(built_in("gemini").unwrap().integration, Integration::Acp);
        assert_eq!(built_in("codex").unwrap().session.id, IdSource::Agent);
        assert!(built_in("pi").unwrap().reopens_by_id() && !built_in("claude").unwrap().reopens_by_id() && !built_in("codex").unwrap().reopens_by_id());
        assert_eq!(for_command("FOO=1 /usr/local/bin/Claude --x").map(|d| d.name.as_str()), Some("claude"));
        assert!(for_command("aider").is_none());
    }

    #[test]
    fn a_driver_file_is_checked_when_it_loads() {
        let base = "version: 1\nname: x\ncommand: x\n";
        assert!(Driver::parse(base).is_ok());
        for (bad, needle) in [
            ("version: 2\nname: x\ncommand: x\n", "version 2"),
            ("version: 1\nname: X y\ncommand: x\n", "name must be"),
            ("version: 1\nname: x\ncommand: ' '\n", "command is empty"),
            ("version: 1\nname: x\ncommand: x\nmcp: { format: claude-json }\n", "go together"),
            ("version: 1\nname: x\ncommand: x\npermissions: { yolo: [] }\n", "permissions.yolo"),
            ("version: 1\nname: x\ncommand: x\nsession: { new: ['{prompt}'] }\n", "session.new cannot hold {prompt}"),
            ("version: 1\nname: x\ncommand: x\npermissions: { full: ['{dir}'] }\n", "its placeholders: none"),
            ("version: 1\nname: x\ncommand: x\nflavour: mint\n", "flavour"),
            ("version: 1\nname: x\ncommand: x\nsession: { selectors: [{ value: required }] }\n", "needs flags or a subcommand"),
            ("version: 1\nname: x\ncommand: x\nterminal: { args: ['{hooks_dir}'] }\n", "terminal.args cannot hold {hooks_dir}"),
        ] {
            let message = Driver::parse(bad).unwrap_err().to_string();
            assert!(message.contains(needle), "{bad}: {message}");
        }
    }

    #[test]
    fn expand_replaces_known_names_once_and_keeps_other_braces() {
        assert_eq!(expand("{a}:{a}/{b}", &[("a", "1"), ("b", "{a}")]), "1:1/{a}");
        assert_eq!(expand("x={\"k\":1} {unknown} {a", &[("a", "1")]), "x={\"k\":1} {unknown} {a");
        assert_eq!(placeholders("k={ktrl_json} {Not} {}"), ["ktrl_json"]);
    }
}
