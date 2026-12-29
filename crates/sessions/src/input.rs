//! What an agent's input box holds, read from its screen.
//!
//! Claude Code's prompt suggestion and Codex's placeholder print dim in the
//! cells typed text would take. A styled read (`Screen::from_paint`) blanks
//! dim cells first, so what it finds is typed and certain. A plain-text read
//! cannot tell the two apart: an empty box is certain, and text is reported
//! with `certain: false`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::screen::Screen;

/// The text in an agent's input box.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InputBox {
    /// What the box holds, lines joined with `\n`, trailing spaces trimmed. Empty when the box is empty.
    pub text: String,
    /// True when the text cannot be a suggestion or placeholder: a styled read, which drops dim text, or an empty box.
    pub certain: bool,
    /// Which reading found the box: `claude-box` (between Claude Code's two `─` rules) or `prompt-line` (a `›` prompt, as Codex draws it).
    pub source: String,
}

/// How far up from the bottom the box can sit: status lines and menus print below it.
const BOTTOM_LINES: usize = 40;
const PROMPTS: [char; 4] = ['❯', '>', '›', '▌'];

/// The input box the screen shows, None when it shows none (a dialog, a menu, a shell).
pub fn read(screen: &Screen) -> Option<InputBox> {
    let text = screen.undimmed_text();
    let lines: Vec<&str> = text.lines().collect();
    let bottom = &lines[lines.len().saturating_sub(BOTTOM_LINES)..];
    let mut found = claude_box(bottom).or_else(|| prompt_line(bottom))?;
    found.certain |= screen.styled();
    Some(found)
}

fn is_rule(line: &str) -> bool {
    let line = line.trim();
    line.chars().count() >= 10 && line.chars().all(|c| c == '─')
}

/// The text after a prompt character at the start of the line, None when the line starts with none.
fn after_prompt(line: &str, prompts: &[char]) -> Option<String> {
    let rest = line.trim_start();
    let first = rest.chars().next().filter(|c| prompts.contains(c))?;
    let rest = &rest[first.len_utf8()..];
    // Claude Code puts a no-break space after its prompt; a line like `>foo` is no prompt.
    if !(rest.is_empty() || rest.starts_with(char::is_whitespace)) {
        return None;
    }
    Some(rest.trim_start_matches(char::is_whitespace).trim_end().to_owned())
}

/// The first line of Claude Code's box. In shell mode `!` stands in the prompt's place, and Enter runs what is there, so the box is never empty.
fn claude_first_line(line: &str) -> Option<String> {
    let shell = || after_prompt(line, &['!']).map(|command| format!("! {command}").trim_end().to_owned());
    after_prompt(line, &['❯', '>']).or_else(shell)
}

fn found(text: String, source: &str) -> InputBox {
    InputBox { certain: text.is_empty(), text, source: source.into() }
}

/// The last pair of rules with a prompt line right below the upper one.
fn claude_box(lines: &[&str]) -> Option<InputBox> {
    let rules: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| is_rule(l)).map(|(i, _)| i).collect();
    let (top, bottom) = rules.windows(2).rev().map(|w| (w[0], w[1])).find(|(top, bottom)| bottom > &(top + 1) && claude_first_line(lines[top + 1]).is_some())?;
    let first = claude_first_line(lines[top + 1])?;
    let mut text = vec![first];
    text.extend(lines[top + 2..bottom].iter().map(|l| l.trim().to_owned()));
    while text.last().is_some_and(String::is_empty) {
        text.pop();
    }
    Some(found(text.join("\n"), "claude-box"))
}

/// The lowest line that starts with `›` or `▌`, as Codex draws its composer.
fn prompt_line(lines: &[&str]) -> Option<InputBox> {
    lines.iter().rev().find_map(|l| after_prompt(l, &PROMPTS[2..])).map(|text| found(text, "prompt-line"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Option<InputBox> {
        super::read(&Screen::plain(text))
    }

    const RULE: &str = "────────────────────────────────────────";

    fn claude(body: &str) -> String {
        format!("● Done.\n\n{RULE}\n{body}\n{RULE}\n  ⏵⏵ accept edits on · main · 117k/1m 12%\n")
    }

    #[test]
    fn an_empty_claude_box_is_certain() {
        assert_eq!(read(&claude("❯\u{a0}")), Some(InputBox { text: String::new(), certain: true, source: "claude-box".into() }));
        assert_eq!(read(&claude(">")).map(|b| b.certain), Some(true));
    }

    #[test]
    fn text_in_the_box_is_reported_but_never_certain() {
        let found = read(&claude("❯\u{a0}fix the menu\n  and the footer   ")).unwrap();
        assert_eq!((found.text.as_str(), found.certain), ("fix the menu\nand the footer", false));
    }

    #[test]
    fn claudes_shell_mode_is_never_an_empty_box() {
        assert_eq!(read(&claude("!\u{a0}git push")).unwrap().text, "! git push");
        assert_eq!(read(&claude("!\u{a0}")).unwrap().text, "!");
    }

    #[test]
    fn rules_in_the_conversation_above_are_not_the_box() {
        let screen = format!("{RULE}\nnot a prompt\n{RULE}\n{}", claude("❯ draft"));
        assert_eq!(read(&screen).unwrap().text, "draft");
    }

    #[test]
    fn codex_prompt_line() {
        let found = read("• Ran tests\n\n› Explain this codebase\n\n  73% context left · ? for shortcuts\n").unwrap();
        assert_eq!((found.text.as_str(), found.certain, found.source.as_str()), ("Explain this codebase", false, "prompt-line"));
        assert_eq!(read("› \n  73% context left\n").map(|b| b.certain), Some(true));
    }

    #[test]
    fn a_dialog_or_a_shell_has_no_box() {
        assert_eq!(read("Do you want to proceed?\n❯ 1. Yes\n  2. No\n"), None, "a menu's > is not Claude's box: no rules around it");
        assert_eq!(read("$ ls\nfoo bar\n$ "), None);
        assert_eq!(read(">foo\n"), None);
    }
}
