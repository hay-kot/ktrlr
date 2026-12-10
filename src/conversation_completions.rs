//! What the conversation composer completes while the person types: `@` names a file or folder of the session's
//! folder (from `conversation.files`), and `/` (or a codex skill's `$`) names one of the agent's own commands and
//! skills (the conversation view's `commands`). Pure functions, so the view keeps only state and drawing.

use std::ops::Range;

use serde_json::Value;

/// The most rows the popup offers.
pub const MAX_ROWS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Files,
    /// Commands whose `insert` starts with this character.
    Commands(char),
}

/// The word at the cursor that asks for completions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub kind: Kind,
    /// The whole word, its mark included, which an accepted row replaces.
    pub range: Range<usize>,
    /// What follows the mark, up to the cursor.
    pub query: String,
}

/// One row of the popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    /// A dim line after the label: a command's description and argument hint.
    pub detail: String,
    /// A short tag at the right: "Skill", "Command", "Terminal", "Folder", "Changed".
    pub tag: &'static str,
    /// The text an accepted row puts in place of the word.
    pub insert: String,
    /// Accepting leaves the word open for more (a folder): no space after it, and the popup stays.
    pub open: bool,
}

/// The trigger at `cursor` (a byte offset) in `text`, if the word there starts with `@` anywhere, or with `/` or
/// `$` as the message's first word. A word is cut by whitespace.
pub fn trigger(text: &str, cursor: usize) -> Option<Trigger> {
    let cursor = cursor.min(text.len());
    if !text.is_char_boundary(cursor) {
        return None;
    }
    let start = text[..cursor].rfind(char::is_whitespace).map_or(0, |i| i + text[i..].chars().next().map_or(1, char::len_utf8));
    let end = text[cursor..].find(char::is_whitespace).map_or(text.len(), |i| cursor + i);
    let word = &text[start..cursor];
    let mark = word.chars().next()?;
    let first_word = text[..start].trim().is_empty();
    let kind = match mark {
        '@' => Kind::Files,
        '/' if first_word => Kind::Commands('/'),
        '$' => Kind::Commands('$'),
        _ => return None,
    };
    Some(Trigger { kind, range: start..end, query: word[mark.len_utf8()..].to_owned() })
}

/// The commands of a conversation view (`commands`) that run with `mark` and match `query`, best first.
pub fn command_rows(commands: &Value, mark: char, query: &str) -> Vec<Row> {
    let mut scored: Vec<(f32, usize, Row)> = commands
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(order, c)| {
            let insert = c["insert"].as_str()?;
            if !insert.starts_with(mark) {
                return None;
            }
            let name = c["name"].as_str().unwrap_or_default();
            let score = if query.is_empty() { 0.0 } else { crate::ui::select::fuzzy_score(query, name)? };
            let description = c["description"].as_str().unwrap_or_default();
            let detail = match c["hint"].as_str() {
                Some(hint) if description.is_empty() => hint.to_owned(),
                Some(hint) => format!("{hint}  {description}"),
                None => description.to_owned(),
            };
            let terminal = c["kind"] == "terminal";
            let detail = if terminal { [detail.as_str(), "Opens the terminal"].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" · ") } else { detail };
            let tag = match c["kind"].as_str() {
                Some("skill") => "Skill",
                Some("terminal") => "Terminal",
                _ => "Command",
            };
            Some((score, order, Row { label: insert.to_owned(), detail, tag, insert: insert.to_owned(), open: false }))
        })
        .collect();
    scored.sort_by(|(a, x, _), (b, y, _)| b.total_cmp(a).then(x.cmp(y)));
    scored.into_iter().take(MAX_ROWS).map(|(_, _, row)| row).collect()
}

/// The command `message` runs when it is one only the agent's terminal runs (kind `terminal`), as the view lists it.
pub fn terminal_command(commands: &Value, message: &str) -> Option<String> {
    let message = message.trim();
    commands.as_array()?.iter().find(|c| c["kind"] == "terminal" && c["insert"] == message).map(|_| message.to_owned())
}

/// The `/name` that starts `message` when the agent lists no such command. Only a word shaped like a command counts
/// (`/Users/me/notes` is a path), and only once the agent has listed its commands. The agent would get the text as a
/// message and answer it, and the person would think the command ran (t-pchklviz).
pub fn unknown_command(commands: &Value, message: &str) -> Option<String> {
    let commands = commands.as_array().filter(|c| !c.is_empty())?;
    let first = message.trim_start().split_whitespace().next()?;
    let name = first.strip_prefix('/')?;
    let shaped = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'));
    (shaped && !commands.iter().any(|c| c["insert"] == first)).then(|| first.to_owned())
}

/// The rows of a `conversation.files` answer, in its order. A path with a space is quoted, as claude's own `@` does.
pub fn file_rows(answer: &Value) -> Vec<Row> {
    answer["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let path = f["path"].as_str()?;
            let dir = f["dir"] == true;
            let insert = if path.contains(' ') { format!("@\"{path}\"") } else { format!("@{path}") };
            let tag = match (dir, f["changed"] == true) {
                (true, _) => "Folder",
                (false, true) => "Changed",
                (false, false) => "",
            };
            Some(Row { label: path.to_owned(), detail: String::new(), tag, insert, open: dir })
        })
        .take(MAX_ROWS)
        .collect()
}

/// `text` with `row` in place of the trigger's word, and the cursor after it. A finished row gets a space after
/// it unless one follows already.
pub fn accept(text: &str, range: &Range<usize>, row: &Row) -> (String, usize) {
    let rest = &text[range.end..];
    let space = if row.open || rest.starts_with(char::is_whitespace) { "" } else { " " };
    let next = format!("{}{}{space}{rest}", &text[..range.start], row.insert);
    let caret = range.start + row.insert.len() + space.len() + usize::from(!row.open && space.is_empty() && !rest.is_empty());
    (next, caret)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_unlisted_command_is_unknown_and_a_path_or_a_listed_one_is_not() {
        let commands = json!([{"insert": "/clear", "kind": "command"}, {"insert": "/review", "kind": "skill"}]);
        assert_eq!(unknown_command(&commands, "/clera"), Some("/clera".into()));
        assert_eq!(unknown_command(&commands, "/clear"), None);
        assert_eq!(unknown_command(&commands, "/review PR 12"), None);
        assert_eq!(unknown_command(&commands, "/Users/me/notes.md is wrong"), None, "a path is no command");
        assert_eq!(unknown_command(&commands, "clear it"), None);
        assert_eq!(unknown_command(&json!([]), "/clera"), None, "before the agent lists its commands nothing is unknown");
    }

    #[test]
    fn at_starts_files_anywhere_and_slash_only_as_the_first_word() {
        let t = trigger("look at @src/ma", 15).unwrap();
        assert_eq!((t.kind, t.range, t.query.as_str()), (Kind::Files, 8..15, "src/ma"));
        assert_eq!(trigger("/comp", 5).map(|t| (t.kind, t.query)), Some((Kind::Commands('/'), "comp".to_owned())));
        assert_eq!(trigger("  /comp", 7).map(|t| t.range), Some(2..7), "leading space is still the first word");
        assert_eq!(trigger("see a/b", 7), None, "a slash inside a word is a path");
        assert_eq!(trigger("then /comp", 10), None, "a later word is not a command");
        assert_eq!(trigger("run $rev", 8).map(|t| t.kind), Some(Kind::Commands('$')), "codex names a skill anywhere");
        assert_eq!(trigger("hello", 5), None);
        assert_eq!(trigger("@a b", 2).map(|t| t.range), Some(0..2));
        assert_eq!(trigger("@ab", 1).map(|t| (t.range, t.query)), Some((0..3, String::new())), "the word past the cursor is replaced too");
    }

    #[test]
    fn commands_match_their_mark_and_the_query_and_keep_the_agents_order_when_empty() {
        let commands = json!([
            {"name": "compact", "description": "Clear history", "hint": "<instructions>", "kind": "command", "insert": "/compact"},
            {"name": "review", "description": "Review a PR", "kind": "skill", "insert": "/review"},
            {"name": "deploy", "kind": "skill", "insert": "$deploy"},
        ]);
        let all = command_rows(&commands, '/', "");
        assert_eq!(all.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), vec!["/compact", "/review"]);
        assert_eq!((all[0].tag, all[0].detail.as_str()), ("Command", "<instructions>  Clear history"));
        assert_eq!(command_rows(&commands, '/', "rev").iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), vec!["/review"]);
        assert_eq!(command_rows(&commands, '$', "").len(), 1);
    }

    #[test]
    fn a_terminal_only_command_says_it_opens_the_terminal_and_is_found_as_a_whole_message() {
        let commands = json!([
            {"name": "login", "description": "Sign in", "kind": "terminal", "insert": "/login"},
            {"name": "compact", "kind": "command", "insert": "/compact"},
        ]);
        let rows = command_rows(&commands, '/', "log");
        assert_eq!((rows[0].tag, rows[0].detail.as_str()), ("Terminal", "Sign in · Opens the terminal"));
        assert_eq!(terminal_command(&commands, " /login "), Some("/login".to_owned()));
        assert_eq!(terminal_command(&commands, "/compact"), None, "a command the conversation runs stays in it");
        assert_eq!(terminal_command(&commands, "/login now"), None, "only the command alone");
    }

    #[test]
    fn a_file_row_inserts_an_at_path_and_a_folder_stays_open() {
        let rows = file_rows(&json!({"files": [{"path": "src/", "dir": true}, {"path": "a b.md", "changed": true}]}));
        assert_eq!((rows[0].insert.as_str(), rows[0].open, rows[0].tag), ("@src/", true, "Folder"));
        assert_eq!((rows[1].insert.as_str(), rows[1].tag), ("@\"a b.md\"", "Changed"));
    }

    #[test]
    fn accepting_replaces_the_word_and_adds_one_space() {
        let row = Row { label: String::new(), detail: String::new(), tag: "", insert: "@src/main.rs".into(), open: false };
        assert_eq!(accept("see @ma", &(4..7), &row), ("see @src/main.rs ".to_owned(), 17));
        assert_eq!(accept("see @ma now", &(4..7), &row), ("see @src/main.rs now".to_owned(), 17), "the space that follows is kept, and the cursor steps over it");
        let folder = Row { insert: "@src/".into(), open: true, ..row };
        assert_eq!(accept("@s", &(0..2), &folder), ("@src/".to_owned(), 5));
    }
}
