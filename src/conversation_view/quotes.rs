//! Quotes waiting in the composer (Hayden, t-aduul6pd): text the person picked in an agent's reply, each with an
//! optional comment, sent ahead of what they typed so the agent reads what they point at and what they say about it.

use gpui_base::TextViewSelection;

/// The quote a settled selection in a reply makes: the reply's Markdown under the selection, so code and lists keep
/// their marks, else the text as drawn. None when nothing but space is selected.
pub fn picked(markdown: &str, selection: &TextViewSelection) -> Option<String> {
    let source = selection.source_range.clone().and_then(|range| markdown.get(range));
    let text = source.unwrap_or(&selection.text).trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// `text` as a Markdown block quote: every line behind `> `, a blank one behind `>` so the quote stays one block.
pub fn block_quote(text: &str) -> String {
    text.lines().map(|line| if line.trim().is_empty() { ">".to_owned() } else { format!("> {line}") }).collect::<Vec<_>>().join("\n")
}

/// The message the agent gets: each quote with its comment under it, then what the person typed.
pub fn message(quotes: &[(String, String)], typed: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (text, comment) in quotes {
        let comment = comment.trim();
        parts.push(if comment.is_empty() { block_quote(text) } else { format!("{}\n\n{comment}", block_quote(text)) });
    }
    let typed = typed.trim();
    if !typed.is_empty() {
        parts.push(typed.to_owned());
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::{block_quote, message, picked};
    use gpui_base::TextViewSelection;

    fn selection(text: &str, range: Option<std::ops::Range<usize>>) -> TextViewSelection {
        TextViewSelection { text: text.to_owned(), source_range: range, position: None, anchor: None }
    }

    #[test]
    fn a_quote_keeps_the_replys_markdown_when_the_range_maps_onto_it() {
        let reply = "Run `cargo test` first.\n\n- then **ship**";
        assert_eq!(picked(reply, &selection("cargo test first.", Some(4..23))).as_deref(), Some("`cargo test` first."));
        assert_eq!(picked(reply, &selection(" then ship ", None)).as_deref(), Some("then ship"), "without a range, the drawn text");
        assert_eq!(picked(reply, &selection("x", Some(4..400))).as_deref(), Some("x"), "a range past the reply falls back too");
        assert_eq!(picked(reply, &selection("  ", None)), None);
    }

    #[test]
    fn a_block_quote_stays_one_block_across_blank_lines() {
        assert_eq!(block_quote("one\n\n  two"), "> one\n>\n>   two");
    }

    #[test]
    fn each_quote_carries_its_comment_and_the_typed_text_comes_last() {
        let quotes = [("the cache is stale".to_owned(), " Why? ".to_owned()), ("line a\nline b".to_owned(), String::new())];
        assert_eq!(message(&quotes, " Fix both. "), "> the cache is stale\n\nWhy?\n\n> line a\n> line b\n\nFix both.");
        assert_eq!(message(&quotes[..1], ""), "> the cache is stale\n\nWhy?", "a quote alone is a message");
        assert_eq!(message(&[], "just text"), "just text");
    }
}
