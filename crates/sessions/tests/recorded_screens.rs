//! Screens recorded from real agents through a watch-only attach (Claude Code
//! 2.1.337 and Codex 0.174.0, 200x120, in a scratch folder), replayed through
//! the parsers the daemon runs on every agent screen.

use sessions::context::{self, ContextUse};
use sessions::input::{self, InputBox};
use sessions::screen::Screen;

fn recorded(name: &str) -> Screen {
    let path = format!("{}/testdata/screens/{name}.bin", env!("CARGO_MANIFEST_DIR"));
    Screen::from_paint(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")), 200, 120)
}

fn input_of(name: &str) -> Option<(String, bool, String)> {
    input::read(&recorded(name)).map(|InputBox { text, certain, source }| (text, certain, source))
}

fn typed(text: &str, source: &str) -> Option<(String, bool, String)> {
    Some((text.into(), true, source.into()))
}

#[test]
fn claude_codes_prompt_suggestion_is_not_input() {
    assert_eq!(input_of("claude-suggestion"), typed("", "claude-box"));
    let plain = input::read(&Screen::plain(&recorded("claude-suggestion").text())).unwrap();
    assert_eq!((plain.text.as_str(), plain.certain), ("Try \"write a test for <filepath>\"", false), "a plain read cannot tell the suggestion from typing");
}

#[test]
fn claude_codes_typed_text_and_empty_box() {
    assert_eq!(input_of("claude-draft"), typed("fix the menu", "claude-box"));
    assert_eq!(input_of("claude-empty"), typed("", "claude-box"));
}

#[test]
fn codexs_placeholder_is_not_input() {
    assert_eq!(input_of("codex-placeholder"), typed("", "prompt-line"));
    assert_eq!(input_of("codex-after-turn"), typed("", "prompt-line"));
    assert_eq!(input_of("codex-draft"), typed("fix the menu", "prompt-line"));
}

#[test]
fn context_use_from_each_agents_status_line() {
    let bar = |used, percent| Some(ContextUse { used: Some(used), window: Some(1_000_000), percent, source: "status-bar".into() });
    assert_eq!(context::read(&recorded("claude-suggestion").text()), bar(0, 0));
    // The percent comes from the ratio; this status line's own `10%` measures something else.
    assert_eq!(context::read(&recorded("claude-empty").text()), bar(40_000, 4));
    let left = |percent| Some(ContextUse { used: None, window: None, percent, source: "context-left".into() });
    assert_eq!(context::read(&recorded("codex-placeholder").text()), left(0));
    assert_eq!(context::read(&recorded("codex-after-turn").text()), left(2));
}
