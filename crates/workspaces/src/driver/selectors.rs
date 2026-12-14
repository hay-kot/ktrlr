//! The words of a person's command line that pick a conversation (`--continue`, `--resume`, `--session-id`, codex's
//! `resume` subcommand). ktrlr picks the conversation itself, and an agent refuses two selectors ("--session-id cannot
//! be combined with --continue"), so a start drops the person's.

use std::ops::Range;

use serde::Deserialize;

use super::Driver;

/// Where a selector flag's value is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SelectorValue {
    /// The flag is the whole word.
    #[default]
    None,
    /// Only in the flag's own word, after `=`.
    Inline,
    /// After `=`, or in the next word unless that one is a flag.
    Optional,
    /// After `=`, or in the next word.
    Required,
}

/// One way a command line picks a conversation: flags with the same value rule, or a subcommand, whose `flags` and
/// positional arguments then go with it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Selector {
    pub flags: Vec<String>,
    pub value: SelectorValue,
    pub subcommand: Option<String>,
}

/// The words of `line` as a shell splits them: a quoted span with spaces stays inside its word.
pub fn shell_word_ranges(line: &str) -> Vec<Range<usize>> {
    let mut words = Vec::new();
    let mut start = None;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if let Some(q) = quote {
            if c == q && (q == '\'' || !escaped) {
                quote = None;
            }
            escaped = q == '"' && c == '\\' && !escaped;
            continue;
        }
        if escaped {
            escaped = false;
            continue;
        }
        match (c.is_whitespace(), start) {
            (true, Some(s)) => {
                words.push(s..i);
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '\\' => escaped = true,
            _ => {}
        }
    }
    if let Some(s) = start {
        words.push(s..line.len());
    }
    words
}

/// `line` without the `words` that `drop` marks. Everything else stays byte for byte.
pub fn cut_words(line: &str, words: &[Range<usize>], drop: &[bool]) -> String {
    let mut out = String::new();
    let mut kept_end = 0;
    for (range, dropped) in words.iter().zip(drop) {
        if *dropped {
            out.push_str(line[kept_end..range.start].trim_end());
            kept_end = range.end;
        }
    }
    out.push_str(&line[kept_end..]);
    out.trim_end().to_owned()
}

impl Driver {
    /// The words of `line` and which of them pick a conversation. Words after `--` and the values of
    /// `valued_options` are never selectors.
    pub fn selector_words(&self, line: &str) -> (Vec<Range<usize>>, Vec<bool>) {
        let words = shell_word_ranges(line);
        let text = |i: usize| &line[words[i].clone()];
        let mut drop = vec![false; words.len()];
        let subcommand = self.session.selectors.iter().find(|selector| selector.subcommand.is_some());
        let (mut subcommand_seen, mut in_subcommand) = (false, false);
        let mut i = 0;
        while i < words.len() {
            let word = text(i);
            if word == "--" {
                break;
            }
            let (name, has_value) = word.split_once('=').map_or((word, false), |(name, _)| (name, true));
            // A short flag takes no `=value`: `-r=x` is some other word.
            let takes_inline = !has_value || name.starts_with("--");
            let flag = self.session.selectors.iter().filter(|selector| selector.subcommand.is_none()).find(|selector| match selector.value {
                SelectorValue::None => selector.flags.iter().any(|flag| flag == word),
                _ => takes_inline && selector.flags.iter().any(|flag| flag == name),
            });
            if let Some(selector) = flag {
                drop[i] = true;
                let next = (!has_value && i + 1 < words.len()).then(|| text(i + 1));
                let takes_next = match selector.value {
                    SelectorValue::Optional => next.is_some_and(|next| !next.starts_with('-')),
                    SelectorValue::Required => next.is_some(),
                    SelectorValue::None | SelectorValue::Inline => false,
                };
                if takes_next {
                    drop[i + 1] = true;
                    i += 1;
                }
            } else if self.valued_options.iter().any(|option| option == word) {
                i += 1;
            } else if let Some(selector) = subcommand {
                if in_subcommand && selector.flags.iter().any(|flag| flag == word) {
                    drop[i] = true;
                } else if i > 0 && !word.starts_with('-') && !subcommand_seen {
                    subcommand_seen = true;
                    in_subcommand = selector.subcommand.as_deref() == Some(word);
                    drop[i] = in_subcommand;
                } else if in_subcommand && !word.starts_with('-') {
                    drop[i] = true;
                }
            }
            i += 1;
        }
        (words, drop)
    }

    /// `line` without its selectors.
    pub fn without_selectors(&self, line: &str) -> String {
        let (words, drop) = self.selector_words(line);
        cut_words(line, &words, &drop)
    }

    /// The selectors of `line`, as written.
    pub fn selectors_in(&self, line: &str) -> Vec<String> {
        let (words, drop) = self.selector_words(line);
        words.iter().zip(&drop).filter(|(_, dropped)| **dropped).map(|(word, _)| line[word.clone()].to_owned()).collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::driver::built_in;

    #[test]
    fn claude_drops_continue_resume_and_session_id_with_their_values() {
        let claude = built_in("claude").unwrap();
        assert_eq!(claude.without_selectors("claude --continue --model opus -c --x"), "claude --model opus --x");
        assert_eq!(claude.without_selectors("claude --resume abc --x"), "claude --x");
        assert_eq!(claude.without_selectors("claude --resume --x -r"), "claude --x", "the value is optional");
        assert_eq!(claude.without_selectors("claude --resume=abc --session-id=1 --session-id 2 -r=x"), "claude -r=x");
        assert_eq!(claude.without_selectors("claude --model --continue -- --continue"), "claude --model --continue -- --continue", "a value and a prompt are no selectors");
        assert_eq!(claude.without_selectors("K='a b' claude  --add-dir 'x y'   --resume"), "K='a b' claude  --add-dir 'x y'", "the rest stays byte for byte");
        assert_eq!(claude.selectors_in("claude -r abc --verbose"), ["-r", "abc"]);
    }

    #[test]
    fn pi_resume_takes_no_next_word_and_session_is_a_selector() {
        let pi = built_in("pi").unwrap();
        let line = "pi --model x --continue --session abc --session-id=1 --resume -p hi";
        assert_eq!(pi.selectors_in(line), ["--continue", "--session", "abc", "--session-id=1", "--resume"]);
        assert_eq!(pi.without_selectors(line), "pi --model x -p hi");
        assert_eq!(pi.selectors_in("pi --model --continue"), Vec::<String>::new());
    }

    #[test]
    fn codex_drops_the_resume_subcommand_with_its_arguments() {
        let codex = built_in("codex").unwrap();
        assert_eq!(codex.without_selectors("codex resume --last -c k=v"), "codex -c k=v");
        assert_eq!(codex.without_selectors("codex -c k=v resume 0199-abc --yolo"), "codex -c k=v --yolo");
        assert_eq!(codex.without_selectors("codex -m resume exec resume"), "codex -m resume exec resume", "another subcommand's words stay");
        assert_eq!(codex.without_selectors("codex --last"), "codex --last");
    }
}
