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

/// The words of `line` as a POSIX shell splits them, quotes and backslashes removed. Nothing is expanded.
pub fn split_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => words.extend(word.take()),
            '\'' => word.get_or_insert_default().extend(chars.by_ref().take_while(|c| *c != '\'')),
            '"' => {
                let text = word.get_or_insert_default();
                while let Some(c) = chars.next().filter(|c| *c != '"') {
                    match (c, chars.peek()) {
                        ('\\', Some('"' | '\\' | '$' | '`')) => text.extend(chars.next()),
                        _ => text.push(c),
                    }
                }
            }
            '\\' => word.get_or_insert_default().extend(chars.next()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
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

    #[test]
    fn split_words_unquotes_like_a_shell() {
        assert_eq!(split_words(r#"a 'b c' "d \"e\" $f" g\ h '' i'j'k"#), ["a", "b c", "d \"e\" $f", "g h", "", "ijk"]);
        assert_eq!(split_words("-- 'it'\\''s'"), ["--", "it's"]);
        assert_eq!(split_words("   "), Vec::<String>::new());
    }
}
