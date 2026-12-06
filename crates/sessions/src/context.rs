//! An agent's context use, read from the bottom of its screen. Agents do not
//! report it over OSC 7501, so this reads what their status lines print.
//! Ported from orc's panes.go: each parser is tried on every screen, whatever
//! the agent, and one that does not match gives nothing. A new agent means a
//! new parser, not a branch on the program's name.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How much of its context window an agent has used.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ContextUse {
    /// Tokens used, when the screen says. None for an agent that shows only a percent.
    pub used: Option<u64>,
    /// The context window in tokens, when the screen says.
    pub window: Option<u64>,
    /// Percent of the window used, 0 to 100.
    pub percent: u8,
    /// Which reading found it: `status-bar` (`117k/1m 12%` in a `·`-separated line, as a Claude Code status line prints it) or `context-left` (Codex's `73% context left` or `Context 73% left`).
    pub source: String,
}

/// The bottom lines a status line can sit in, below the prompt.
const BOTTOM_LINES: usize = 12;

/// The context use the screen shows, None when no reading matches.
pub fn read(screen: &str) -> Option<ContextUse> {
    let lines: Vec<&str> = screen.trim_end().lines().collect();
    let bottom = &lines[lines.len().saturating_sub(BOTTOM_LINES)..];
    let parsers: [fn(&str) -> Option<ContextUse>; 2] = [status_bar, context_left];
    parsers.iter().find_map(|parse| bottom.iter().rev().find_map(|line| parse(line)))
}

/// `used/window` in one field of a `·`-separated line. Field by field, because a branch name in the same line holds slashes too.
fn status_bar(line: &str) -> Option<ContextUse> {
    if !line.contains('·') {
        return None;
    }
    line.split('·').find_map(|field| {
        let mut words = field.split_whitespace();
        let ratio = words.next()?;
        // The field is `117k/1m` or `117k/1m 12%`, maybe with spaces around the slash.
        let rest: Vec<&str> = words.collect();
        let (ratio, percent_word) = match rest.as_slice() {
            [] => (ratio.to_owned(), None),
            [p] if p.ends_with('%') => (ratio.to_owned(), Some(*p)),
            ["/", w] => (format!("{ratio}/{w}"), None),
            ["/", w, p] if p.ends_with('%') => (format!("{ratio}/{w}"), Some(*p)),
            _ => return None,
        };
        if percent_word.is_some_and(|p| p.trim_end_matches('%').parse::<u8>().is_err()) {
            return None;
        }
        let (used, window) = ratio.split_once('/')?;
        let (used, window) = (tokens(used)?, tokens(window)?);
        if window == 0 {
            return None;
        }
        let percent = (used as f64 / window as f64 * 100.0).round_ties_even().min(100.0) as u8;
        Some(ContextUse { used: Some(used), window: Some(window), percent, source: "status-bar".into() })
    })
}

/// `73% context left`, or `Context 73% left` as newer Codex prints it; case-insensitive.
fn context_left(line: &str) -> Option<ContextUse> {
    let lower = line.to_lowercase();
    let digits: String = if let Some(at) = lower.find("% context left") {
        lower[..at].chars().rev().take_while(char::is_ascii_digit).collect::<Vec<_>>().into_iter().rev().collect()
    } else {
        let start = lower.find("context ")? + "context ".len();
        let rest = &lower[start..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if !rest[digits.len()..].starts_with("% left") {
            return None;
        }
        digits
    };
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    let left: u8 = digits.parse::<u16>().ok()?.min(100) as u8;
    Some(ContextUse { used: None, window: None, percent: 100 - left, source: "context-left".into() })
}

/// `117k`, `1m`, `1.5m` or `900` as a token count.
fn tokens(text: &str) -> Option<u64> {
    let text = text.trim().to_ascii_lowercase();
    let (number, scale) = match text.strip_suffix('k') {
        Some(n) => (n, 1_000.0),
        None => match text.strip_suffix('m') {
            Some(n) => (n, 1_000_000.0),
            None => (text.as_str(), 1.0),
        },
    };
    if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    Some((number.parse::<f64>().ok()? * scale).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(used: u64, window: u64, percent: u8) -> Option<ContextUse> {
        Some(ContextUse { used: Some(used), window: Some(window), percent, source: "status-bar".into() })
    }

    #[test]
    fn a_status_bar_ratio_gives_tokens_and_the_window() {
        let screen = "● Done.\n\n────────\n❯\u{a0}\n────────\n  main · opus · 117k/1m 12% · $1.20\n";
        assert_eq!(read(screen), bar(117_000, 1_000_000, 12));
        assert_eq!(read("x · 212k / 1m\n"), bar(212_000, 1_000_000, 21));
        assert_eq!(read("x · 1.5m/2m 75%\n"), bar(1_500_000, 2_000_000, 75));
    }

    #[test]
    fn a_branch_with_slashes_is_not_a_ratio() {
        assert_eq!(read("hay-kot/fix-menu · sonnet\n"), None);
        assert_eq!(read("feat/a · 50k/200k\n"), bar(50_000, 200_000, 25));
    }

    #[test]
    fn codex_shows_what_is_left() {
        let screen = "› \n\n  73% context left · ? for shortcuts\n";
        assert_eq!(read(screen), Some(ContextUse { used: None, window: None, percent: 27, source: "context-left".into() }));
        assert_eq!(read("  GPT-6.2-Sol default · Context 98% left · ~/demo · main · 5h 100% left\n").map(|c| c.percent), Some(2));
        assert_eq!(read("  5h 100% left\n"), None, "a rate limit is not the context");
    }

    #[test]
    fn only_the_bottom_of_the_screen_counts_and_the_newest_line_wins() {
        let mut screen = String::from("old · 10k/100k\n");
        screen.push_str(&"line\n".repeat(BOTTOM_LINES));
        assert_eq!(read(&screen), None, "a ratio printed in the conversation above is not the status line");
        assert_eq!(read("a · 10k/100k\nb · 20k/100k\n"), bar(20_000, 100_000, 20));
        assert_eq!(read(""), None);
    }
}
