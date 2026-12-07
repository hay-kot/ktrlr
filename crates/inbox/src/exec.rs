//! What an `exec` source's command prints: a JSON array of objects, or JSON lines (one object per line), each with a unique `id`.
//! Each object is one message for the workflow's graph, as the source made it. A run that prints anything else fails whole, and
//! nothing of it is applied.

use std::collections::HashSet;

use serde_json::Value;

/// The most stdout a run may print.
pub const MAX_OUTPUT: usize = 1 << 20;
/// The most stderr an error carries.
pub const MAX_STDERR_EXCERPT: usize = 2 << 10;

/// Reads a run's stdout. Output whose first character is `[` is one array; anything else is JSON lines, blank lines skipped. A
/// number `id` becomes the string of that number in the message, because an item's key is text.
pub fn parse_output(stdout: &str) -> Result<Vec<Value>, String> {
    let text = stdout.trim();
    if text.is_empty() {
        return Err("the command printed nothing: print a JSON array or one JSON object per line, [] for no items".into());
    }
    let elements = if text.starts_with('[') {
        let value: Value = serde_json::from_str(text).map_err(|e| format!("the output is not JSON: {e}"))?;
        let Value::Array(elements) = value else { return Err("the output is not a JSON array".into()) };
        elements
    } else {
        text.lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty())
            .map(|(index, line)| serde_json::from_str(line).map_err(|e| format!("line {} is not JSON: {e}", index + 1)))
            .collect::<Result<Vec<Value>, String>>()?
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut messages = Vec::with_capacity(elements.len());
    for (index, element) in elements.into_iter().enumerate() {
        let Value::Object(mut object) = element else { return Err(format!("item {index} is not an object")) };
        let id = match object.get("id") {
            Some(Value::String(id)) if !id.is_empty() => id.clone(),
            Some(Value::Number(id)) => id.to_string(),
            Some(_) => return Err(format!("item {index}: id is a non-empty string or a number")),
            None => return Err(format!("item {index} has no id")),
        };
        if !seen.insert(id.clone()) {
            return Err(format!("item {index}: id {id:?} is used twice"));
        }
        object.insert("id".to_owned(), Value::String(id));
        messages.push(Value::Object(object));
    }
    Ok(messages)
}

/// What a complete answer says of the items the source held and the answer leaves out, by item id: `Some("resolved")` for one the
/// answer no longer lists, and `None` for one the answer lists but a script node kept from every inbox (it leaves the inbox without
/// ending). `held` is each such item's id and key, and `answered` the keys of the messages the command printed.
pub fn absence_verdicts(held: &[(String, String)], answered: &[String]) -> Vec<(String, Option<String>)> {
    held.iter().map(|(id, key)| (id.clone(), if answered.contains(key) { None } else { Some("resolved".to_owned()) })).collect()
}

/// The start of `stderr` as a one-piece excerpt for an error, at most `MAX_STDERR_EXCERPT` bytes. Empty when it printed nothing.
pub fn stderr_excerpt(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(&stderr[..stderr.len().min(MAX_STDERR_EXCERPT)]);
    let text = text.trim();
    if stderr.len() > MAX_STDERR_EXCERPT { format!("{text}...") } else { text.to_owned() }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_good_array_is_the_messages_with_number_ids_as_text() {
        let messages = parse_output(r#" [{"id": "a", "title": "A", "extra": {"n": 1}}, {"id": 7}, {"id": 1.5, "state": "Done"}] "#).unwrap();
        assert_eq!(messages, [json!({"id": "a", "title": "A", "extra": {"n": 1}}), json!({"id": "7"}), json!({"id": "1.5", "state": "Done"})]);
        assert_eq!(parse_output("[]").unwrap(), Vec::<Value>::new());
    }

    #[test]
    fn json_lines_read_like_an_array_and_skip_blank_lines() {
        let lines = parse_output("{\"id\": \"a\", \"title\": \"A\"}\n\n  {\"id\": 7}  \r\n").unwrap();
        assert_eq!(lines, [json!({"id": "a", "title": "A"}), json!({"id": "7"})]);
        assert_eq!(lines, parse_output("[{\"id\": \"a\", \"title\": \"A\"}, {\"id\": 7}]").unwrap());
    }

    #[test]
    fn each_kind_of_bad_output_fails_the_run() {
        for (text, expect) in [
            ("", "nothing"),
            (" \n", "nothing"),
            ("null", "item 0 is not an object"),
            ("\"a\"", "item 0 is not an object"),
            ("[{\"id\": \"a\"}", "not JSON"),
            ("not json", "line 1 is not JSON"),
            ("{\"id\": \"a\"}\n{\"id\": ", "line 2 is not JSON"),
            ("{\"id\": \"a\"} {\"id\": \"b\"}", "line 1 is not JSON"),
            ("[{\"id\": \"a\"}, 3]", "item 1 is not an object"),
            ("[{\"id\": \"a\"}, null]", "item 1 is not an object"),
            ("{\"id\": \"a\"}\n[1]", "item 1 is not an object"),
            ("[{\"title\": \"a\"}]", "item 0 has no id"),
            ("{\"title\": \"a\"}", "item 0 has no id"),
            ("[{\"id\": \"\"}]", "id is"),
            ("[{\"id\": true}]", "id is"),
            ("[{\"id\": [1]}]", "id is"),
            ("[{\"id\": null}]", "id is"),
            ("[{\"id\": \"a\"}, {\"id\": \"a\"}]", "used twice"),
            ("[{\"id\": 5}, {\"id\": \"5\"}]", "used twice"),
            ("{\"id\": \"a\"}\n{\"id\": \"a\"}", "used twice"),
        ] {
            let error = parse_output(text).unwrap_err();
            assert!(error.contains(expect), "{text:?} gave {error:?}, wanted {expect:?}");
        }
    }

    #[test]
    fn an_item_a_complete_answer_leaves_out_is_resolved() {
        let held = [("i1".to_owned(), "a".to_owned()), ("i2".to_owned(), "b".to_owned())];
        assert_eq!(absence_verdicts(&held, &["b".to_owned()]), [("i1".to_owned(), Some("resolved".to_owned())), ("i2".to_owned(), None)]);
        assert!(absence_verdicts(&[], &[]).is_empty());
    }

    #[test]
    fn stderr_is_trimmed_and_cut_at_the_excerpt_size() {
        assert_eq!(stderr_excerpt(b"  boom\n"), "boom");
        assert_eq!(stderr_excerpt(b""), "");
        let long = vec![b'x'; MAX_STDERR_EXCERPT + 50];
        assert_eq!(stderr_excerpt(&long).len(), MAX_STDERR_EXCERPT + 3);
    }
}
