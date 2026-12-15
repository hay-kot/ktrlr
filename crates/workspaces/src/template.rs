//! The Go `text/template` subset a workspace `command` uses.
//!
//! Hive renders the command with Go's engine. Every real manifest uses the
//! same few constructs, so this module parses exactly those and rejects the
//! rest at load: a command that uses something else is a workspace problem
//! the list can explain, not a launch failure.
//!
//! Supported: `{{ .Dir }}`, `{{ .MCPConfig }}`, `{{ .SessionID }}`,
//! `{{ .Resume }}`, `{{ .Prompt }}`, the `shq` filter (`| shq` or `shq .X`),
//! `{{ if .X }}...{{ else }}...{{ end }}` (nested), and the `{{-` and `-}}`
//! trim markers.

#[cfg(test)]
use std::sync::LazyLock;

use crate::driver::{self, Driver, IdSource};
use crate::error::Error;
#[cfg(test)]
use crate::permissions::LEVELS;

/// The values a command renders against. Mirrors Hive's `LaunchData`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Vars<'a> {
    pub dir: &'a str,
    pub mcp_config: &'a str,
    pub session_id: &'a str,
    pub resume: bool,
    pub prompt: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Dir,
    McpConfig,
    SessionId,
    Resume,
    Prompt,
}

impl Field {
    fn parse(token: &str) -> Result<Field, Error> {
        match token {
            ".Dir" => Ok(Field::Dir),
            ".MCPConfig" => Ok(Field::McpConfig),
            ".SessionID" => Ok(Field::SessionId),
            ".Resume" => Ok(Field::Resume),
            ".Prompt" => Ok(Field::Prompt),
            other if other.starts_with('.') => Err(unsupported(format!("field {other}"))),
            other => Err(unsupported(format!("operand {other}"))),
        }
    }

    fn text(self, vars: &Vars) -> String {
        match self {
            Field::Dir => vars.dir.to_owned(),
            Field::McpConfig => vars.mcp_config.to_owned(),
            Field::SessionId => vars.session_id.to_owned(),
            Field::Prompt => vars.prompt.to_owned(),
            Field::Resume => vars.resume.to_string(),
        }
    }

    fn truthy(self, vars: &Vars) -> bool {
        match self {
            Field::Dir => !vars.dir.is_empty(),
            Field::McpConfig => !vars.mcp_config.is_empty(),
            Field::SessionId => !vars.session_id.is_empty(),
            Field::Prompt => !vars.prompt.is_empty(),
            Field::Resume => vars.resume,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Text(String),
    Field { field: Field, quoted: bool },
    If { cond: Field, then: Vec<Node>, otherwise: Vec<Node> },
}

/// A parsed command template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    source: String,
    nodes: Vec<Node>,
}

fn unsupported(what: impl std::fmt::Display) -> Error {
    Error::invalid(format!("command template: unsupported {what}"))
}

fn syntax(what: impl std::fmt::Display) -> Error {
    Error::invalid(format!("command template: {what}"))
}

/// POSIX single quoting, as Hive's `shq`: each `'` becomes `'\''`. On Windows the daemon runs the line in PowerShell,
/// which reads a single-quoted string the same way except that a `'` inside is doubled.
pub fn shq(text: &str) -> String {
    let escaped = if cfg!(windows) { "''" } else { r"'\''" };
    format!("'{}'", text.replace('\'', escaped))
}

/// Go's `isSpace` for template delimiters.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// Folds an authored template onto one line, as Hive does before parsing: a
/// manifest can break a long invocation across lines. It runs on the source,
/// never on rendered output, so a newline inside a quoted value survives.
fn join_lines(command: &str) -> String {
    command.split('\n').map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" ")
}

enum Item {
    Text(String),
    Action(String),
}

/// Splits the source into text and action items, applying `{{-` and `-}}`.
/// Go only treats the dash as a marker when a space follows `{{-` or
/// precedes `-}}`; otherwise it belongs to the action.
fn lex(src: &str) -> Result<Vec<Item>, Error> {
    let mut items = Vec::new();
    let mut rest = src;
    let mut trim_next_text = false;
    loop {
        let Some(open) = rest.find("{{") else {
            push_text(&mut items, rest, trim_next_text);
            return Ok(items);
        };
        let mut text = &rest[..open];
        if trim_next_text {
            text = text.trim_start_matches(is_space);
        }
        let after_open = &rest[open + 2..];
        let (trim_left, body_start) = match after_open.strip_prefix('-') {
            Some(tail) if tail.starts_with(is_space) => (true, &tail[1..]),
            _ => (false, after_open),
        };
        if trim_left {
            text = text.trim_end_matches(is_space);
        }
        if !text.is_empty() {
            items.push(Item::Text(text.to_owned()));
        }
        let Some(close) = body_start.find("}}") else {
            return Err(syntax("unclosed action"));
        };
        let mut body = &body_start[..close];
        trim_next_text = false;
        if let Some(head) = body.strip_suffix('-')
            && head.ends_with(is_space)
        {
            body = head;
            trim_next_text = true;
        }
        items.push(Item::Action(body.trim_matches(is_space).to_owned()));
        rest = &body_start[close + 2..];
    }
}

fn push_text(items: &mut Vec<Item>, text: &str, trim_start: bool) {
    let text = if trim_start { text.trim_start_matches(is_space) } else { text };
    if !text.is_empty() {
        items.push(Item::Text(text.to_owned()));
    }
}

enum Frame {
    Root,
    If { cond: Field, then: Vec<Node>, in_else: bool },
}

struct Parser {
    frames: Vec<(Frame, Vec<Node>)>,
}

impl Parser {
    fn push(&mut self, node: Node) {
        self.frames.last_mut().expect("the root frame is never popped").1.push(node);
    }

    fn action(&mut self, body: &str) -> Result<(), Error> {
        let words: Vec<&str> = body.split_whitespace().collect();
        let Some(&first) = words.first() else {
            return Err(syntax("missing value for command"));
        };
        match first {
            "if" => {
                let [_, operand] = words[..] else {
                    return Err(unsupported(format!("condition {:?}", body)));
                };
                let cond = Field::parse(operand)?;
                self.frames.push((Frame::If { cond, then: Vec::new(), in_else: false }, Vec::new()));
            }
            "else" => {
                if words.len() != 1 {
                    return Err(unsupported(format!("construct {:?}", body)));
                }
                let (frame, nodes) = self.frames.pop().expect("the root frame is never popped");
                match frame {
                    Frame::If { cond, in_else: false, .. } => self.frames.push((Frame::If { cond, then: nodes, in_else: true }, Vec::new())),
                    Frame::If { .. } => return Err(syntax("unexpected {{else}} in if")),
                    Frame::Root => return Err(syntax("unexpected {{else}}")),
                }
            }
            "end" => {
                if words.len() != 1 {
                    return Err(unsupported(format!("construct {:?}", body)));
                }
                if self.frames.len() == 1 {
                    return Err(syntax("unexpected {{end}}"));
                }
                let (frame, nodes) = self.frames.pop().expect("the root frame is never popped");
                let Frame::If { cond, then, in_else } = frame else {
                    unreachable!("only the root frame is not an if");
                };
                let (then, otherwise) = if in_else { (then, nodes) } else { (nodes, Vec::new()) };
                self.push(Node::If { cond, then, otherwise });
            }
            "shq" => {
                let [_, operand] = words[..] else {
                    return Err(unsupported(format!("call {:?}", body)));
                };
                self.push(quoted_field(operand)?);
            }
            word if word.starts_with('.') => match words[1..] {
                [] => self.push(Node::Field { field: Field::parse(word)?, quoted: false }),
                ["|", "shq"] => self.push(quoted_field(word)?),
                _ => return Err(unsupported(format!("pipeline {:?}", body))),
            },
            word => {
                let name = word.trim_start_matches(['/', '*']);
                let what = if matches!(name, "range" | "with" | "define" | "template" | "block" | "break" | "continue") {
                    format!("action {name:?}")
                } else if word.starts_with("/*") {
                    "comment".to_owned()
                } else {
                    format!("construct {word:?}")
                };
                return Err(unsupported(what));
            }
        }
        Ok(())
    }
}

/// `shq` takes a string, so Go refuses `.Resume | shq` at execution. Refusing
/// it at parse keeps that out of the launch path.
fn quoted_field(operand: &str) -> Result<Node, Error> {
    let field = Field::parse(operand)?;
    if field == Field::Resume {
        return Err(syntax("shq needs a string, but .Resume is a bool"));
    }
    Ok(Node::Field { field, quoted: true })
}

/// Parses `src` after folding it onto one line, as Hive does.
pub fn parse(src: &str) -> Result<Template, Error> {
    let items = lex(&join_lines(src))?;
    let mut parser = Parser { frames: vec![(Frame::Root, Vec::new())] };
    for item in items {
        match item {
            Item::Text(text) => parser.push(Node::Text(text)),
            Item::Action(body) => parser.action(&body)?,
        }
    }
    if parser.frames.len() != 1 {
        return Err(syntax("unexpected EOF: missing {{end}}"));
    }
    let (_, nodes) = parser.frames.pop().expect("the root frame is present");
    Ok(Template { source: src.to_owned(), nodes })
}

fn render_nodes(nodes: &[Node], vars: &Vars, out: &mut String) {
    for node in nodes {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Field { field, quoted } => {
                let text = field.text(vars);
                if *quoted {
                    out.push_str(&shq(&text));
                } else {
                    out.push_str(&text);
                }
            }
            Node::If { cond, then, otherwise } => {
                let branch = if cond.truthy(vars) { then } else { otherwise };
                render_nodes(branch, vars, out);
            }
        }
    }
}

const PROBE_DIR: &str = "/probe";
const PROBE_MCP_CONFIG: &str = "/probe/.mcp.json";

impl Template {
    /// The rendered line, with surrounding whitespace trimmed as Hive does.
    pub fn render(&self, vars: &Vars) -> String {
        let mut out = String::new();
        render_nodes(&self.nodes, vars, &mut out);
        out.trim().to_owned()
    }

    fn probe_vars(session_id: &'static str) -> Vars<'static> {
        Vars { dir: PROBE_DIR, mcp_config: PROBE_MCP_CONFIG, session_id, ..Vars::default() }
    }

    /// Whether a launch can differ between a fresh start and a resume. It
    /// renders both ways and compares, as Hive does, because a template that
    /// names `.Resume` without changing its output would relaunch the same
    /// line. An agent whose session flag opens or creates the conversation
    /// (pi) resumes with the same line.
    pub fn supports_resume(&self) -> bool {
        const PROBE_ID: &str = "resume-probe";
        let fresh_vars = Self::probe_vars(PROBE_ID);
        let fresh = self.render(&fresh_vars);
        let resumed = self.render(&Vars { resume: true, ..fresh_vars });
        if fresh == resumed {
            return agent_reopens_by_session_id(&self.source) && fresh.contains(PROBE_ID);
        }
        true
    }

    /// Whether the template carries a shell-quoted prompt into the launch.
    /// Unquoted interpolation would let prompt text become shell syntax, so
    /// only the quoted form counts.
    pub fn supports_prompt(&self) -> bool {
        const PROBE: &str = "prompt-probe'; exit 91\nsecond line";
        let bare_vars = Self::probe_vars("probe-session");
        let bare = self.render(&bare_vars);
        let prompted = self.render(&Vars { prompt: PROBE, ..bare_vars });
        bare != prompted && prompted.contains(&shq(PROBE))
    }

    /// Whether the template renders to something. An empty line would end in
    /// a bare `&&` once the launcher prefixes its `cd`.
    pub fn renders_empty(&self) -> bool {
        self.render(&Self::probe_vars("probe-session")).is_empty()
    }
}

fn agent_reopens_by_session_id(command: &str) -> bool {
    driver::for_command(command).is_some_and(Driver::reopens_by_id)
}

/// Hive's starter command for one driver and level. v6 manifests hold copies of these texts, so the tests keep them to
/// prove the drivers still render and convert them.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub id: String,
    pub label: String,
    pub command: String,
}

fn if_else(cond: &str, then: &str, otherwise: Option<&str>) -> String {
    let otherwise = otherwise.map(|text| format!("{{{{ else }}}}{text}")).unwrap_or_default();
    format!("{{{{ if {cond} }}}}{then}{otherwise}{{{{ end }}}}")
}

/// One driver argument as template text. The built-in drivers' literal words need no quoting.
fn template_word(word: &String) -> String {
    driver::expand(word, &[("mcp_file", "{{ .MCPConfig | shq }}"), ("dir", "{{ .Dir | shq }}"), ("session_id", "{{ .SessionID }}"), ("prompt", "{{ .Prompt | shq }}")])
}

/// What `driver::Launch` builds for a workspace start at `level`, as a command template: the program, the level's
/// flags, the MCP file, the conversation and the prompt. A resume that differs from a new start in single words
/// branches on those words only, which is the text Hive ships.
#[cfg(test)]
fn command_template(driver: &Driver, level: Option<&str>) -> String {
    launch_template(driver, driver.command.clone(), level, &[])
}

/// A literal argument as template text: shell-quoted, with nothing in it the template would read as an action.
fn literal_word(word: &str) -> Result<String, Error> {
    if word.contains("{{") {
        return Err(Error::invalid(format!("an argument cannot hold {{{{: {word}")));
    }
    let plain = !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    Ok(if plain { word.to_owned() } else { shq(word) })
}

/// The command template a version 7 workspace's chat runs with one agent: the agent's own line (`head`, a profile's
/// command with its flags), the workspace's permission level, the MCP file, the workspace's extra arguments for that
/// agent, then the conversation and the prompt. `driver` is None for a program ktrlr has no driver for, which gets
/// its line and the extras and nothing else. A level the agent has no flags for is an error, but an agent with no
/// levels at all (pi) ignores the workspace's.
pub fn workspace_command(head: &str, driver: Option<&Driver>, level: &str, extras: &[String]) -> Result<String, Error> {
    let extras = extras.iter().map(|word| literal_word(word)).collect::<Result<Vec<_>, _>>()?;
    let Some(driver) = driver else { return Ok(std::iter::once(head.to_owned()).chain(extras).collect::<Vec<_>>().join(" ")) };
    let level = (!level.is_empty() && !driver.permissions.is_empty()).then_some(level);
    if let Some(level) = level.filter(|level| driver.permission(level).is_none()) {
        return Err(Error::invalid(format!("{} has no permission level {level}", driver.name)));
    }
    let mut head = head.to_owned();
    if level.is_some() {
        // The workspace's level replaces the one the agent's own line carries.
        for flags in driver.permissions.values().filter(|flags| !flags.is_empty()) {
            let (words, mut drop) = (driver::shell_word_ranges(&head), Vec::new());
            let texts: Vec<&str> = words.iter().map(|range| &head[range.clone()]).collect();
            drop.resize(words.len(), false);
            if let Some(at) = (0..texts.len().saturating_sub(flags.len() - 1)).find(|at| texts[*at..*at + flags.len()].iter().zip(flags).all(|(have, want)| have == want)) {
                drop[at..at + flags.len()].fill(true);
                head = driver::cut_words(&head, &words, &drop);
            }
        }
    }
    Ok(launch_template(driver, head, level, &extras))
}

fn launch_template(driver: &Driver, head: String, level: Option<&str>, extras: &[String]) -> String {
    let join = |words: &[String]| words.iter().map(template_word).collect::<Vec<_>>().join(" ");
    let mut parts = vec![head];
    parts.extend(level.and_then(|level| driver.permission(level)).into_iter().flatten().map(template_word));
    parts.extend(driver.mcp.args.iter().map(template_word));
    parts.extend(extras.iter().cloned());
    let (new, resume) = (&driver.session.new, &driver.session.resume);
    if driver.session.id == IdSource::Ktrlr && new.len() == resume.len() {
        parts.extend(new.iter().zip(resume).map(|(new, resume)| if new == resume { template_word(new) } else { if_else(".Resume", &template_word(resume), Some(&template_word(new))) }));
    } else if driver.session.id == IdSource::Ktrlr {
        parts.push(if_else(".Resume", &join(resume), Some(&join(new))));
    }
    if !driver.session.prompt.is_empty() {
        parts.push(if_else(".Prompt", &join(&driver.session.prompt), None));
    }
    parts.join(" ")
}

/// The drivers Hive shipped presets for.
#[cfg(test)]
fn hive_drivers() -> impl Iterator<Item = &'static Driver> {
    ["claude", "codex", "pi"].into_iter().map(|name| driver::built_in(name).expect("a Hive driver ships"))
}

#[cfg(test)]
static PRESETS: LazyLock<Vec<Preset>> = LazyLock::new(|| {
    let mut presets = Vec::new();
    for driver in hive_drivers() {
        let levels = LEVELS.iter().filter(|level| driver.permission(level).is_some());
        presets.extend(levels.map(|level| {
            let label = level[..1].to_uppercase() + &level[1..];
            Preset { id: format!("{}-{level}", driver.name), label, command: command_template(driver, Some(level)) }
        }));
        if driver.permissions.is_empty() {
            presets.push(Preset { id: driver.name.clone(), label: driver.name.clone(), command: command_template(driver, None) });
        }
    }
    presets
});

/// Each built-in driver at each permission level it has, in Hive's order.
#[cfg(test)]
pub fn presets() -> &'static [Preset] {
    &PRESETS
}

#[cfg(test)]
mod tests {
    use super::*;

    const HAYDEN: &str = "claude --dangerously-skip-permissions --strict-mcp-config --mcp-config {{ .MCPConfig | shq }} {{ if .Resume }}--resume{{ else }}--session-id{{ end }} {{ .SessionID }} {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}";

    fn vars<'a>(resume: bool, prompt: &'a str) -> Vars<'a> {
        Vars { dir: "/w/home lab", mcp_config: "/w/home lab/.mcp.json", session_id: "abc-123", resume, prompt }
    }

    fn render(src: &str, resume: bool, prompt: &str) -> String {
        parse(src).unwrap().render(&vars(resume, prompt))
    }

    fn rejection(src: &str) -> String {
        parse(src).unwrap_err().to_string()
    }

    #[test]
    fn every_preset_parses_and_has_a_unique_id() {
        let mut ids = std::collections::HashSet::new();
        for preset in presets() {
            let template = parse(&preset.command).unwrap_or_else(|e| panic!("{}: {e}", preset.id));
            assert!(template.supports_prompt(), "{}", preset.id);
            assert!(ids.insert(preset.id.as_str()), "duplicate {}", preset.id);
        }
        assert_eq!(presets().len(), 7);
    }

    /// The texts Hive ships, which manifests hold copies of. The drivers produce them, but for claude's
    /// `--strict-mcp-config`, which ktrlr never passes.
    #[test]
    fn presets_match_hives_text() {
        const PROMPT: &str = "{{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}";
        // Hive's claude text loads only the workspace's servers. ktrlr's adds them to the person's own.
        let full = HAYDEN.replace(" --strict-mcp-config", "");
        let got: Vec<(&str, &str, &str)> = presets().iter().map(|p| (p.id.as_str(), p.label.as_str(), p.command.as_str())).collect();
        let want = [
            ("claude-ask", "Ask", full.replace(" --dangerously-skip-permissions", "")),
            ("claude-auto", "Auto", full.replace("--dangerously-skip-permissions", "--permission-mode acceptEdits")),
            ("claude-full", "Full", full.clone()),
            ("codex-ask", "Ask", format!("codex {PROMPT}")),
            ("codex-auto", "Auto", format!("codex --ask-for-approval on-request --sandbox workspace-write {PROMPT}")),
            ("codex-full", "Full", format!("codex --dangerously-bypass-approvals-and-sandbox {PROMPT}")),
            ("pi", "pi", format!("pi --approve --session-id {{{{ .SessionID }}}} {PROMPT}")),
        ];
        assert_eq!(got, want.iter().map(|(id, label, command)| (*id, *label, command.as_str())).collect::<Vec<_>>());
    }

    // shq writes PowerShell quoting on Windows, which `split_words` does not read.
    #[cfg(not(windows))]
    #[test]
    fn the_builder_gives_the_argv_each_preset_renders() {
        use crate::command::split_words;
        use crate::driver::{Conversation, Launch};

        let mut checked = 0;
        for driver in hive_drivers() {
            let levels: Vec<Option<&str>> = if driver.permissions.is_empty() { vec![None] } else { LEVELS.iter().copied().map(Some).collect() };
            for level in levels {
                let id = level.map_or(driver.name.clone(), |level| format!("{}-{level}", driver.name));
                let template = parse(&presets().iter().find(|p| p.id == id).unwrap_or_else(|| panic!("no preset {id}")).command).unwrap();
                for (resume, prompt) in [(false, ""), (true, ""), (false, "it's a 'test'\nsecond line"), (true, "Do the thing")] {
                    let conversation = match (driver.session.id, resume) {
                        (IdSource::Agent, _) => Conversation::Unset,
                        (IdSource::Ktrlr, true) => Conversation::Resume("abc-123"),
                        (IdSource::Ktrlr, false) => Conversation::New("abc-123"),
                    };
                    let launch = Launch { permission: level, mcp_file: Some("/w/home lab/.mcp.json"), dir: "/w/home lab", conversation, prompt: Some(prompt), ..Launch::default() };
                    assert_eq!(launch.build(driver).unwrap().argv(), split_words(&template.render(&vars(resume, prompt))), "{id}, resume {resume}, prompt {prompt:?}");
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 7 * 4);
    }

    /// A version 7 workspace with a level and no extras runs what the preset of that level ran.
    #[test]
    fn a_workspace_command_is_the_agents_line_the_level_the_extras_and_what_the_driver_adds() {
        for preset in presets() {
            let (name, level) = preset.id.split_once('-').unwrap_or((&preset.id, ""));
            let driver = driver::built_in(name).unwrap();
            assert_eq!(workspace_command(&driver.command, Some(driver), level, &[]).unwrap(), preset.command, "{}", preset.id);
        }
        let claude = driver::built_in("claude");
        let extras = ["--settings".to_owned(), "my hooks.json".to_owned()];
        let line = workspace_command("claude-nightly --model opus --dangerously-skip-permissions", claude, "auto", &extras).unwrap();
        assert_eq!(render(&line, true, "go"), "claude-nightly --model opus --permission-mode acceptEdits --mcp-config '/w/home lab/.mcp.json' --settings 'my hooks.json' --resume abc-123 -- 'go'");
        let kept = workspace_command("claude --dangerously-skip-permissions", claude, "", &[]).unwrap();
        assert!(kept.starts_with("claude --dangerously-skip-permissions --mcp-config"), "no level in the workspace leaves the agent's own: {kept}");
        let pi = workspace_command("pi", driver::built_in("pi"), "full", &[]).unwrap();
        assert_eq!(pi, presets().iter().find(|p| p.id == "pi").unwrap().command, "pi has no levels and ignores the workspace's");
        assert_eq!(workspace_command("aider --yes", None, "full", &["-x".to_owned()]).unwrap(), "aider --yes -x");
        assert!(workspace_command("claude", claude, "auto", &["{{ .Dir }}".to_owned()]).is_err());
    }

    #[test]
    fn claude_presets_support_resume_and_codex_does_not() {
        for preset in presets() {
            let resume = parse(&preset.command).unwrap().supports_resume();
            let want = preset.id.starts_with("claude") || preset.id == "pi";
            assert_eq!(resume, want, "{}", preset.id);
        }
    }

    #[test]
    fn haydens_command_renders_each_resume_and_prompt_case() {
        let quoted = if cfg!(windows) { "'it''s a ''test'''" } else { "'it'\\''s a '\\''test'\\'''" };
        for (resume, prompt, tail) in [
            (false, "", "--session-id abc-123".to_string()),
            (true, "Do the thing", "--resume abc-123 -- 'Do the thing'".to_string()),
            (false, "it's a 'test'", format!("--session-id abc-123 -- {quoted}")),
        ] {
            assert_eq!(
                render(HAYDEN, resume, prompt),
                format!("claude --dangerously-skip-permissions --strict-mcp-config --mcp-config '/w/home lab/.mcp.json' {tail}"),
                "resume {resume}, prompt {prompt:?}"
            );
        }
        assert_eq!(shq(""), "''");
    }

    #[test]
    fn prompt_and_resume_need_their_placeholders() {
        let plain = parse("claude").unwrap();
        assert!(!plain.supports_resume());
        assert!(!plain.supports_prompt());
        assert!(!parse("claude {{ .Prompt }}").unwrap().supports_prompt());
        assert!(parse("claude {{ shq .Prompt }}").unwrap().supports_prompt());
    }

    #[test]
    fn pi_resumes_with_the_same_line() {
        assert!(parse("pi --session-id {{ .SessionID }}").unwrap().supports_resume());
        assert!(!parse("pi").unwrap().supports_resume());
        assert!(parse("/usr/bin/Pi --session-id {{ .SessionID }}").unwrap().supports_resume());
        assert!(parse("PI_HOME=/x pi --session-id {{ .SessionID }}").unwrap().supports_resume(), "an env prefix still names pi");
    }

    #[test]
    fn nested_conditions_choose_branches() {
        let src = "a {{ if .Resume }}r{{ if .Prompt }}p{{ else }}q{{ end }}{{ else }}f{{ end }} z";
        assert_eq!(render(src, true, "x"), "a rp z");
        assert_eq!(render(src, true, ""), "a rq z");
        assert_eq!(render(src, false, "x"), "a f z");
    }

    #[test]
    fn plain_fields_render_and_resume_prints_like_go() {
        assert_eq!(render("{{ .Dir }}|{{ .SessionID }}|{{ .Resume }}|{{ .Dir | shq }}", false, ""), "/w/home lab|abc-123|false|'/w/home lab'");
    }

    #[test]
    fn trim_markers_remove_whitespace_like_go() {
        assert_eq!(render("a  {{- .SessionID -}}  b", false, ""), "aabc-123b");
        assert_eq!(render("a {{- .SessionID }} b", false, ""), "aabc-123 b");
        assert_eq!(render("a {{ .SessionID -}} b", false, ""), "a abc-123b");
        assert_eq!(render("x {{- if .Resume -}} y {{- else -}} n {{- end -}} z", false, ""), "xnz");
    }

    #[test]
    fn a_dash_without_a_space_is_not_a_trim_marker() {
        assert!(parse("a {{-.SessionID}}").is_err());
        assert!(parse("a {{.SessionID-}}").is_err());
    }

    #[test]
    fn multi_line_commands_fold_onto_one_line() {
        let src = "claude\n  --flag\n\n  {{ if .Resume }}--resume{{ else }}--new{{ end }}\n";
        assert_eq!(render(src, true, ""), "claude --flag --resume");
    }

    #[test]
    fn unsupported_constructs_are_named() {
        for (src, needle) in [
            ("{{ range .Dir }}x{{ end }}", "range"),
            ("{{ with .Dir }}x{{ end }}", "with"),
            ("{{ .Unknown }}", ".Unknown"),
            ("{{ $x := .Dir }}", "$x"),
            ("{{ join .Dir }}", "join"),
            ("{{ \"lit\" }}", "lit"),
            ("{{ /* note */ }}", "comment"),
            ("{{ if not .Resume }}x{{ end }}", "condition"),
            ("{{ .Dir | upper }}", "pipeline"),
            ("{{ else if .Resume }}", "construct"),
        ] {
            let message = rejection(src);
            assert!(message.contains("unsupported") && message.contains(needle), "{src}: {message}");
        }
    }

    #[test]
    fn broken_structure_is_a_syntax_error() {
        for src in ["{{ if .Resume }}x", "x{{ end }}", "{{ else }}", "{{ if .Resume }}a{{ else }}b{{ else }}c{{ end }}", "{{ .Dir", "{{ }}", "{{ .Resume | shq }}"] {
            assert!(parse(src).is_err(), "{src}");
        }
    }

    #[test]
    fn an_empty_render_is_detected() {
        assert!(parse("{{ if .Prompt }}x{{ end }}").unwrap().renders_empty());
        assert!(!parse("claude").unwrap().renders_empty());
    }
}
