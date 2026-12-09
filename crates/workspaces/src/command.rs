//! Which program an agent command line runs. The daemon's terminal names (`agent_sessions::agent_name`) and the
//! workspace rules (claude's folder trust, pi's reopen rule) split the line here, so `FOO=1 claude` is claude in both.

use std::path::Path;

/// The first word of a command line that is not a `NAME=value` assignment. A quoted value (`K='a b' pi`) is one word.
pub fn program_word(command: &str) -> Option<&str> {
    let mut rest = command.trim_start();
    while !rest.is_empty() {
        let mut quote = None;
        let end = rest
            .char_indices()
            .find(|(_, c)| match quote {
                Some(q) => {
                    if *c == q {
                        quote = None;
                    }
                    false
                }
                None if *c == '\'' || *c == '"' => {
                    quote = Some(*c);
                    false
                }
                None => c.is_whitespace(),
            })
            .map_or(rest.len(), |(i, _)| i);
        let (word, tail) = rest.split_at(end);
        let assignment = word.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        if !assignment {
            return Some(word);
        }
        rest = tail.trim_start();
    }
    None
}

/// The agent `command` runs: its program's file name, lowercased. Empty when the line names no program.
pub fn program(command: &str) -> String {
    let Some(word) = program_word(command) else { return String::new() };
    let word = word.replace(['\'', '"'], "");
    let word = word.as_str();
    Path::new(word).file_name().and_then(|s| s.to_str()).unwrap_or(word).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_skips_assignments_and_paths_and_lowercases() {
        assert_eq!(program("claude --x"), "claude");
        assert_eq!(program("FOO=1 /usr/local/bin/Claude --x"), "claude");
        assert_eq!(program("K='a b' A=\"x y\" pi --fast"), "pi");
        assert_eq!(program("  codex"), "codex");
        assert_eq!(program(""), "");
        assert_eq!(program("A=1"), "");
        assert_eq!(program("\"/opt/My Tools/claude\" --x"), "claude", "a quoted program word");
    }
}
