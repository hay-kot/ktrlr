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

use crate::error::Error;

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
    If {
        cond: Field,
        then: Vec<Node>,
        otherwise: Vec<Node>,
    },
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
    command
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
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
    let text = if trim_start {
        text.trim_start_matches(is_space)
    } else {
        text
    };
    if !text.is_empty() {
        items.push(Item::Text(text.to_owned()));
    }
}

enum Frame {
    Root,
    If {
        cond: Field,
        then: Vec<Node>,
        in_else: bool,
    },
}

struct Parser {
    frames: Vec<(Frame, Vec<Node>)>,
}

impl Parser {
    fn push(&mut self, node: Node) {
        self.frames
            .last_mut()
            .expect("the root frame is never popped")
            .1
            .push(node);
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
                self.frames.push((
                    Frame::If {
                        cond,
                        then: Vec::new(),
                        in_else: false,
                    },
                    Vec::new(),
                ));
            }
            "else" => {
                if words.len() != 1 {
                    return Err(unsupported(format!("construct {:?}", body)));
                }
                let (frame, nodes) = self
                    .frames
                    .pop()
                    .expect("the root frame is never popped");
                match frame {
                    Frame::If {
                        cond,
                        in_else: false,
                        ..
                    } => self.frames.push((
                        Frame::If {
                            cond,
                            then: nodes,
                            in_else: true,
                        },
                        Vec::new(),
                    )),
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
                let (frame, nodes) = self
                    .frames
                    .pop()
                    .expect("the root frame is never popped");
                let Frame::If {
                    cond,
                    then,
                    in_else,
                } = frame
                else {
                    unreachable!("only the root frame is not an if");
                };
                let (then, otherwise) = if in_else {
                    (then, nodes)
                } else {
                    (nodes, Vec::new())
                };
                self.push(Node::If {
                    cond,
                    then,
                    otherwise,
                });
            }
            "shq" => {
                let [_, operand] = words[..] else {
                    return Err(unsupported(format!("call {:?}", body)));
                };
                self.push(quoted_field(operand)?);
            }
            word if word.starts_with('.') => match words[1..] {
                [] => self.push(Node::Field {
                    field: Field::parse(word)?,
                    quoted: false,
                }),
                ["|", "shq"] => self.push(quoted_field(word)?),
                _ => return Err(unsupported(format!("pipeline {:?}", body))),
            },
            word => {
                let name = word.trim_start_matches(['/', '*']);
                let what = if matches!(name, "range" | "with" | "define" | "template" | "block"
                    | "break" | "continue")
                {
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
    Ok(Node::Field {
        field,
        quoted: true,
    })
}

/// Parses `src` after folding it onto one line, as Hive does.
pub fn parse(src: &str) -> Result<Template, Error> {
    let items = lex(&join_lines(src))?;
    let mut parser = Parser {
        frames: vec![(Frame::Root, Vec::new())],
    };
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
    Ok(Template {
        source: src.to_owned(),
        nodes,
    })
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
            Node::If {
                cond,
                then,
                otherwise,
            } => {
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
        Vars {
            dir: PROBE_DIR,
            mcp_config: PROBE_MCP_CONFIG,
            session_id,
            ..Vars::default()
        }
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
        let resumed = self.render(&Vars {
            resume: true,
            ..fresh_vars
        });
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
        let prompted = self.render(&Vars {
            prompt: PROBE,
            ..bare_vars
        });
        bare != prompted && prompted.contains(&shq(PROBE))
    }

    /// Whether the template renders to something. An empty line would end in
    /// a bare `&&` once the launcher prefixes its `cd`.
    pub fn renders_empty(&self) -> bool {
        self.render(&Self::probe_vars("probe-session")).is_empty()
    }
}

/// Hive derives the agent from the basename of the command's first word,
/// lowercased.
fn agent_for(command: &str) -> String {
    let word = command.trim().split(' ').next().unwrap_or_default();
    word.rsplit('/').next().unwrap_or_default().to_lowercase()
}

fn agent_reopens_by_session_id(command: &str) -> bool {
    agent_for(command) == "pi"
}

/// A starter command the workspace editor offers. Picking one copies the
/// text into the manifest, where the user owns it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub command: &'static str,
}

macro_rules! prompt_tail {
    () => {
        " {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}"
    };
}

macro_rules! claude_tail {
    () => {
        concat!(
            " --strict-mcp-config --mcp-config {{ .MCPConfig | shq }}",
            " {{ if .Resume }}--resume{{ else }}--session-id{{ end }} {{ .SessionID }}",
            prompt_tail!()
        )
    };
}

macro_rules! pi_tail {
    () => {
        concat!(" --approve --session-id {{ .SessionID }}", prompt_tail!())
    };
}

static PRESETS: [Preset; 7] = [
    Preset {
        id: "claude-ask",
        label: "Ask",
        command: concat!("claude", claude_tail!()),
    },
    Preset {
        id: "claude-auto",
        label: "Auto",
        command: concat!("claude --permission-mode acceptEdits", claude_tail!()),
    },
    Preset {
        id: "claude-full",
        label: "Full",
        command: concat!("claude --dangerously-skip-permissions", claude_tail!()),
    },
    Preset {
        id: "codex-ask",
        label: "Ask",
        command: concat!("codex", prompt_tail!()),
    },
    Preset {
        id: "codex-auto",
        label: "Auto",
        command: concat!(
            "codex --ask-for-approval on-request --sandbox workspace-write",
            prompt_tail!()
        ),
    },
    Preset {
        id: "codex-full",
        label: "Full",
        command: concat!(
            "codex --dangerously-bypass-approvals-and-sandbox",
            prompt_tail!()
        ),
    },
    Preset {
        id: "pi",
        label: "pi",
        command: concat!("pi", pi_tail!()),
    },
];

/// The shipped presets, in Hive's order. "Custom" is the editor's own entry.
pub fn presets() -> &'static [Preset] {
    &PRESETS
}

#[cfg(test)]
mod tests {
    use super::*;

    const HAYDEN: &str = "claude --dangerously-skip-permissions --strict-mcp-config --mcp-config {{ .MCPConfig | shq }} {{ if .Resume }}--resume{{ else }}--session-id{{ end }} {{ .SessionID }} {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}";

    fn vars<'a>(resume: bool, prompt: &'a str) -> Vars<'a> {
        Vars {
            dir: "/w/home lab",
            mcp_config: "/w/home lab/.mcp.json",
            session_id: "abc-123",
            resume,
            prompt,
        }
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
            let template = parse(preset.command).unwrap_or_else(|e| panic!("{}: {e}", preset.id));
            assert!(template.supports_prompt(), "{}", preset.id);
            assert!(ids.insert(preset.id), "duplicate {}", preset.id);
        }
        assert_eq!(presets().len(), 7);
    }

    #[test]
    fn presets_match_hives_text() {
        let by_id = |id: &str| presets().iter().find(|p| p.id == id).unwrap().command;
        assert_eq!(by_id("claude-ask"), HAYDEN.replace(" --dangerously-skip-permissions", ""));
        assert_eq!(by_id("claude-full"), HAYDEN);
        assert_eq!(
            by_id("codex-ask"),
            "codex {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}"
        );
        assert_eq!(
            by_id("pi"),
            "pi --approve --session-id {{ .SessionID }} {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}"
        );
    }

    #[test]
    fn claude_presets_support_resume_and_codex_does_not() {
        for preset in presets() {
            let resume = parse(preset.command).unwrap().supports_resume();
            let want = preset.id.starts_with("claude") || preset.id == "pi";
            assert_eq!(resume, want, "{}", preset.id);
        }
    }

    #[test]
    fn haydens_command_renders_fresh_without_a_prompt() {
        assert_eq!(
            render(HAYDEN, false, ""),
            "claude --dangerously-skip-permissions --strict-mcp-config --mcp-config '/w/home lab/.mcp.json' --session-id abc-123"
        );
    }

    #[test]
    fn haydens_command_renders_a_resume_with_a_prompt() {
        assert_eq!(
            render(HAYDEN, true, "Do the thing"),
            "claude --dangerously-skip-permissions --strict-mcp-config --mcp-config '/w/home lab/.mcp.json' --resume abc-123 -- 'Do the thing'"
        );
    }

    #[test]
    fn single_quotes_in_a_prompt_are_closed_escaped_and_reopened() {
        let prompt = if cfg!(windows) { "'it''s a ''test'''" } else { "'it'\\''s a '\\''test'\\'''" };
        assert_eq!(
            render(HAYDEN, false, "it's a 'test'"),
            format!("claude --dangerously-skip-permissions --strict-mcp-config --mcp-config '/w/home lab/.mcp.json' --session-id abc-123 -- {prompt}")
        );
        assert_eq!(shq(""), "''");
    }

    #[test]
    fn haydens_command_supports_resume_and_prompt() {
        let template = parse(HAYDEN).unwrap();
        assert!(template.supports_resume());
        assert!(template.supports_prompt());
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
        assert_eq!(
            render("{{ .Dir }}|{{ .SessionID }}|{{ .Resume }}|{{ .Dir | shq }}", false, ""),
            "/w/home lab|abc-123|false|'/w/home lab'"
        );
    }

    #[test]
    fn trim_markers_remove_whitespace_like_go() {
        assert_eq!(render("a  {{- .SessionID -}}  b", false, ""), "aabc-123b");
        assert_eq!(render("a {{- .SessionID }} b", false, ""), "aabc-123 b");
        assert_eq!(render("a {{ .SessionID -}} b", false, ""), "a abc-123b");
        assert_eq!(
            render("x {{- if .Resume -}} y {{- else -}} n {{- end -}} z", false, ""),
            "xnz"
        );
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
            assert!(
                message.contains("unsupported") && message.contains(needle),
                "{src}: {message}"
            );
        }
    }

    #[test]
    fn broken_structure_is_a_syntax_error() {
        for src in [
            "{{ if .Resume }}x",
            "x{{ end }}",
            "{{ else }}",
            "{{ if .Resume }}a{{ else }}b{{ else }}c{{ end }}",
            "{{ .Dir",
            "{{ }}",
            "{{ .Resume | shq }}",
        ] {
            assert!(parse(src).is_err(), "{src}");
        }
    }

    #[test]
    fn an_empty_render_is_detected() {
        assert!(parse("{{ if .Prompt }}x{{ end }}").unwrap().renders_empty());
        assert!(!parse("claude").unwrap().renders_empty());
    }
}
