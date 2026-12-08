//! `AGENTS.gen.md`, the import line in `AGENTS.md`, and `CLAUDE.md`.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::error::Error;
use crate::fsx::{exists_lstat, file_mode, write_atomic, write_if_different};
use crate::gocompat::go_quote;

pub(crate) const AGENTS_FILE: &str = "AGENTS.md";
const AGENTS_GEN_FILE: &str = "AGENTS.gen.md";
const CLAUDE_FILE: &str = "CLAUDE.md";
const AGENTS_GEN_IMPORT: &str = "@AGENTS.gen.md";

/// Matches a whitespace-delimited `@AGENTS.gen.md` or `@./AGENTS.gen.md`
/// token on one line. The whitespace class is spelled out: Go's `\s` has no
/// vertical tab, and Rust's ASCII `\s` does.
static AGENTS_GEN_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(^|[\t\n\x0c\r ])@(\./)?AGENTS\.gen\.md([\t\n\x0c\r ]|$)")
        .expect("the import token pattern is valid")
});

/// Renders `AGENTS.gen.md`: the framing, then the manifest's context at the
/// end. The context is plain text, never a template, so a `{{` typed into it
/// is written as is.
fn render_agents_gen(name: &str, context: &str) -> String {
    let mut out = format!(
        "<!-- ktrlr writes this file every time the workspace opens. Edits here are replaced: change AGENTS.md, or the workspace's context in ktrlr, instead. -->\n\
         \n\
         ## About this workspace\n\
         \n\
         This is the {} agent workspace: a directory ktrlr\n\
         pre-configures with the MCP servers and skills chosen for its purpose. Prefer\n\
         the tools this workspace declares over ad-hoc alternatives, and keep anything\n\
         worth keeping under this directory; docs/ persists between sessions.\n",
        go_quote(name)
    );
    let context = trim_context(context);
    if !context.is_empty() {
        out.push_str("\n## Context\n\n");
        out.push_str(context);
        out.push('\n');
    }
    out
}

/// Writes `AGENTS.gen.md`, makes `AGENTS.md` import it, and derives
/// `CLAUDE.md` from `AGENTS.md`. The import line is the only edit made to
/// the authored `AGENTS.md`. When that edit fails, the import goes on the end
/// of `CLAUDE.md` instead, so Claude still reaches the context. A missing
/// `AGENTS.md` is not recreated and leaves `CLAUDE.md` as the bare import,
/// unless `AGENTS.md` is only evicted to an iCloud placeholder: replacing
/// `CLAUDE.md` then would turn a recoverable state into data loss the user
/// cannot see, so this reports a problem and leaves `CLAUDE.md` as it is.
pub(crate) fn generate_agents_files(
    dir: &Path,
    name: &str,
    context: &str,
) -> Result<Option<String>, Error> {
    write_if_different(
        &dir.join(AGENTS_GEN_FILE),
        render_agents_gen(name, context).as_bytes(),
    )?;

    let agents_path = dir.join(AGENTS_FILE);
    let claude_path = dir.join(CLAUDE_FILE);
    match fs::read(&agents_path) {
        Ok(mut agents) => {
            let mut problem = None;
            if !imports_agents_gen(&agents) {
                let mut with_import = insert_agents_gen_import(&agents);
                if let Err(e) = write_authored_file(&agents_path, &with_import) {
                    problem = Some(format!(
                        "could not add {AGENTS_GEN_IMPORT} to AGENTS.md ({e}); only Claude reads this workspace's context"
                    ));
                    with_import = append_agents_gen_import(&agents);
                }
                agents = with_import;
            }
            write_if_different(&claude_path, &agents)?;
            Ok(problem)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let placeholder = dir.join(format!(".{AGENTS_FILE}.icloud"));
            let evicted = exists_lstat(&placeholder)
                .map_err(|e| Error::io(format!("stat .{AGENTS_FILE}.icloud"), e))?;
            if evicted {
                return Ok(Some(
                    "AGENTS.md is evicted to iCloud and cannot be read; CLAUDE.md was left untouched"
                        .to_owned(),
                ));
            }
            write_if_different(&claude_path, format!("{AGENTS_GEN_IMPORT}\n").as_bytes())?;
            Ok(None)
        }
        Err(e) => Err(Error::io(format!("read {AGENTS_FILE}"), e)),
    }
}

/// Replaces an authored file atomically and keeps its mode.
fn write_authored_file(path: &Path, data: &[u8]) -> io::Result<()> {
    let mode = file_mode(path)?;
    write_atomic(path, data, mode)
}

/// Whether `agents` has the import where Claude Code resolves it: outside
/// fenced code blocks.
fn imports_agents_gen(agents: &[u8]) -> bool {
    let mut in_fence = false;
    for line in agents.split(|&b| b == b'\n') {
        let line = String::from_utf8_lossy(line);
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence && AGENTS_GEN_TOKEN.is_match(&line) {
            return true;
        }
    }
    false
}

/// Puts the import under the file's title when its first line is one, and at
/// the top otherwise.
fn insert_agents_gen_import(agents: &[u8]) -> Vec<u8> {
    let (first, rest) = match agents.iter().position(|&b| b == b'\n') {
        Some(i) => (&agents[..i], &agents[i + 1..]),
        None => (agents, &agents[agents.len()..]),
    };
    if first.starts_with(b"# ") {
        let mut out = first.to_vec();
        out.extend_from_slice(format!("\n\n{AGENTS_GEN_IMPORT}\n").as_bytes());
        let start = rest.iter().position(|&b| b != b'\n').unwrap_or(rest.len());
        let rest = &rest[start..];
        if !rest.is_empty() {
            out.push(b'\n');
            out.extend_from_slice(rest);
        }
        return out;
    }
    let blank = std::str::from_utf8(agents).is_ok_and(|text| text.trim().is_empty());
    if blank {
        return format!("{AGENTS_GEN_IMPORT}\n").into_bytes();
    }
    let mut out = format!("{AGENTS_GEN_IMPORT}\n\n").into_bytes();
    out.extend_from_slice(agents);
    out
}

fn append_agents_gen_import(agents: &[u8]) -> Vec<u8> {
    let end = agents
        .iter()
        .rposition(|&b| b != b'\n')
        .map_or(0, |i| i + 1);
    let mut out = agents[..end].to_vec();
    if !out.is_empty() {
        out.extend_from_slice(b"\n\n");
    }
    out.extend_from_slice(format!("{AGENTS_GEN_IMPORT}\n").as_bytes());
    out
}

/// Drops trailing whitespace and leading blank lines but keeps the first
/// line's indentation, which can carry Markdown meaning (a code block).
fn trim_context(context: &str) -> &str {
    let mut context = context.trim_end_matches([' ', '\t', '\r', '\n']);
    while let Some((line, rest)) = context.split_once('\n') {
        if !line.trim().is_empty() {
            break;
        }
        context = rest;
    }
    context
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_without_context_ends_after_the_last_sentence() {
        let got = render_agents_gen("Demo", "");
        assert!(got.starts_with("<!-- ktrlr writes this file every time the workspace opens."));
        assert!(
            got.contains("This is the \"Demo\" agent workspace: a directory ktrlr\npre-configures")
        );
        assert!(got.ends_with("docs/ persists between sessions.\n"));
        assert!(!got.contains("## Context"));
    }

    #[test]
    fn context_comes_last_trimmed_and_is_never_a_template() {
        let got = render_agents_gen("Demo", "\nUse the team glossary.\nLinks: {{ .Name }}\n\n");
        assert!(
            got.ends_with(
                "sessions.\n\n## Context\n\nUse the team glossary.\nLinks: {{ .Name }}\n"
            ),
            "{got:?}"
        );
    }

    #[test]
    fn context_keeps_the_first_lines_indent() {
        let got = render_agents_gen("Demo", "\n\n    make test\n\nThen ship.  \n");
        assert!(
            got.ends_with("## Context\n\n    make test\n\nThen ship.\n"),
            "{got:?}"
        );
    }

    #[test]
    fn a_whitespace_only_context_is_no_context() {
        assert!(!render_agents_gen("Demo", " \n\t\n").contains("## Context"));
        assert_eq!(trim_context("\u{a0}\n  a"), "  a");
    }

    #[test]
    fn the_name_goes_through_go_quote() {
        let got = render_agents_gen("a \"b\"\t\u{e9}", "");
        assert!(
            got.contains("This is the \"a \\\"b\\\"\\t\u{e9}\" agent workspace"),
            "{got}"
        );
    }

    #[test]
    fn import_token_matches_whole_whitespace_delimited_tokens() {
        for yes in [
            "@AGENTS.gen.md",
            "@./AGENTS.gen.md",
            "See @./AGENTS.gen.md for the framing.",
            "x @AGENTS.gen.md\r",
            "\t@AGENTS.gen.md\t",
        ] {
            assert!(AGENTS_GEN_TOKEN.is_match(yes), "{yes:?}");
        }
        for no in [
            "@AGENTS.gen.mdx",
            "a@AGENTS.gen.md",
            "@AGENTS-gen.md",
            "@AGENTSxgen.md",
            "@../AGENTS.gen.md",
            "\x0b@AGENTS.gen.md",
        ] {
            assert!(!AGENTS_GEN_TOKEN.is_match(no), "{no:?}");
        }
    }

    #[test]
    fn import_inside_a_fence_does_not_count() {
        assert!(imports_agents_gen(b"# T\n@AGENTS.gen.md\n"));
        assert!(!imports_agents_gen(b"# T\n```md\n@AGENTS.gen.md\n```\n"));
        assert!(!imports_agents_gen(b"~~~\n@AGENTS.gen.md\n~~~\n"));
        assert!(imports_agents_gen(b"```\ncode\n```\n@AGENTS.gen.md\n"));
        assert!(!imports_agents_gen(b""));
    }

    fn insert(text: &str) -> String {
        String::from_utf8(insert_agents_gen_import(text.as_bytes())).unwrap()
    }

    #[test]
    fn import_goes_under_the_title() {
        assert_eq!(
            insert("# Original\n\nBody.\n"),
            "# Original\n\n@AGENTS.gen.md\n\nBody.\n"
        );
        assert_eq!(
            insert("# Only a title"),
            "# Only a title\n\n@AGENTS.gen.md\n"
        );
        assert_eq!(insert("# T\n\n\n\nBody"), "# T\n\n@AGENTS.gen.md\n\nBody");
    }

    #[test]
    fn import_goes_at_the_top_without_a_title() {
        assert_eq!(insert("No title.\n"), "@AGENTS.gen.md\n\nNo title.\n");
        assert_eq!(insert("#NotATitle\n"), "@AGENTS.gen.md\n\n#NotATitle\n");
        assert_eq!(insert(""), "@AGENTS.gen.md\n");
        assert_eq!(insert(" \n\n"), "@AGENTS.gen.md\n");
    }

    #[test]
    fn import_survives_bytes_that_are_not_utf8() {
        let out = insert_agents_gen_import(b"x\xff\n");
        assert_eq!(out, b"@AGENTS.gen.md\n\nx\xff\n");
    }

    #[test]
    fn append_puts_the_import_after_the_content() {
        let append =
            |text: &str| String::from_utf8(append_agents_gen_import(text.as_bytes())).unwrap();
        assert_eq!(append("# Demo\n"), "# Demo\n\n@AGENTS.gen.md\n");
        assert_eq!(append("# Demo\n\n\n"), "# Demo\n\n@AGENTS.gen.md\n");
        assert_eq!(append(""), "@AGENTS.gen.md\n");
        assert_eq!(append("\n\n"), "@AGENTS.gen.md\n");
    }
}
