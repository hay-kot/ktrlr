//! What the comment script in an HTML page (`comments.js`) and the Drive view say to each other. The script runs in
//! a content world of ktrlr's own, so the page's scripts cannot post here; still, everything it sends is treated as
//! untrusted text: parsed into a few shapes with size limits, never mapped to an op by name.

use serde::Deserialize;
use serde_json::json;

/// The content world and message handler the script uses. The page's own scripts run in the page world and see neither.
pub const WORLD: &str = "ktrlr-comments";
pub const HANDLER: &str = "ktrlrComments";
/// The script, injected at document end into the main frame only.
pub const SCRIPT: &str = include_str!("../../../web/page-comments/comments.js");

/// A message larger than this is dropped whole: no real selection or page needs it.
const MAX_MESSAGE: usize = 256 * 1024;
const MAX_QUOTE: usize = 64 * 1024;
const MAX_SELECTOR: usize = 1024;
/// As `drive.comment` allows: the script sends 32 characters a side.
const MAX_CONTEXT: usize = 64;
const MAX_ID: usize = 128;

#[derive(Clone, Debug, PartialEq)]
pub enum PageMessage {
    /// The script started in a page that (re)loaded: it shows no marks until it is sent them.
    Ready,
    /// What the page has selected now; None when nothing is.
    Selection(Option<PageSelection>),
    /// Where each shown comment's mark is, by its top in page pixels, and the comments the page no longer has.
    Placed { placed: Vec<(String, f32)>, outdated: Vec<String> },
    /// A click on a comment's mark.
    Mark(String),
    /// A click on an element while the page is in pick mode. Pick mode is over.
    Element(PageElement),
    /// Escape in pick mode: the script left it.
    PickEnd,
    /// The `c` key with a selection on the page: the web view has the keyboard, so the script says it.
    CommentKey,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageElement {
    /// What the element says: its text, or its `alt`, `aria-label` or `title` when it is an image or a canvas. May be empty.
    pub quote: String,
    pub selector: String,
    pub tag: String,
    pub rect: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageSelection {
    pub quote: String,
    pub prefix: String,
    pub suffix: String,
    /// A CSS selector of the element that holds the selection; empty when no selector is unique.
    pub selector: String,
    pub tag: String,
    /// Where the Comment button goes, in the web view's own points from its top-left corner.
    pub rect: Rect,
    /// The person dragged upward: the button goes above `rect`.
    pub up: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Wire {
    Ready,
    Selection {
        #[serde(default)]
        quote: String,
        #[serde(default)]
        prefix: String,
        #[serde(default)]
        suffix: String,
        #[serde(default)]
        selector: String,
        #[serde(default)]
        tag: String,
        #[serde(default)]
        rect: Rect,
        #[serde(default)]
        up: bool,
    },
    Placed {
        #[serde(default)]
        placed: Vec<WirePlace>,
        #[serde(default)]
        outdated: Vec<String>,
    },
    Mark {
        id: String,
    },
    Element {
        #[serde(default)]
        quote: String,
        #[serde(default)]
        selector: String,
        #[serde(default)]
        tag: String,
        #[serde(default)]
        rect: Rect,
    },
    #[serde(rename = "pickEnd")]
    PickEnd,
    Key {
        #[serde(default)]
        key: String,
    },
}

#[derive(Deserialize)]
struct WirePlace {
    id: String,
    y: f32,
}

/// Reads one message of the script. None for anything else, or anything too large.
pub fn parse(text: &str) -> Option<PageMessage> {
    // serde reads a tagged enum from an array too; the script only ever sends objects.
    if text.len() > MAX_MESSAGE || !text.trim_start().starts_with('{') {
        return None;
    }
    let message = match serde_json::from_str::<Wire>(text).ok()? {
        Wire::Ready => PageMessage::Ready,
        Wire::Selection { quote, .. } if quote.trim().is_empty() => PageMessage::Selection(None),
        Wire::Selection { quote, prefix, suffix, selector, tag, rect, up } => {
            if quote.len() > MAX_QUOTE || selector.len() > MAX_SELECTOR || ![rect.x, rect.y, rect.w, rect.h].iter().all(|n| n.is_finite()) {
                return None;
            }
            PageMessage::Selection(Some(PageSelection { quote, prefix: cap(prefix, true), suffix: cap(suffix, false), selector, tag: clean_tag(tag), rect, up }))
        }
        Wire::Placed { placed, outdated } => PageMessage::Placed {
            placed: placed.into_iter().filter(|p| p.id.len() <= MAX_ID && p.y.is_finite()).map(|p| (p.id, p.y)).collect(),
            outdated: outdated.into_iter().filter(|id| id.len() <= MAX_ID).collect(),
        },
        Wire::Mark { id } if id.len() <= MAX_ID => PageMessage::Mark(id),
        Wire::Mark { .. } => return None,
        Wire::Element { quote, selector, tag, rect } => {
            if selector.is_empty() || quote.len() > MAX_QUOTE || selector.len() > MAX_SELECTOR || ![rect.x, rect.y, rect.w, rect.h].iter().all(|n| n.is_finite()) {
                return None;
            }
            PageMessage::Element(PageElement { quote, selector, tag: clean_tag(tag), rect })
        }
        Wire::PickEnd => PageMessage::PickEnd,
        Wire::Key { key } if key == "c" => PageMessage::CommentKey,
        Wire::Key { .. } => return None,
    };
    Some(message)
}

/// A tag name in lower case; empty for anything that is not one.
fn clean_tag(tag: String) -> String {
    if tag.len() <= 32 && tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') { tag.to_ascii_lowercase() } else { String::new() }
}

/// Keeps at most `MAX_CONTEXT` characters: the end of a prefix, the start of a suffix, which sit next to the quote.
fn cap(text: String, keep_end: bool) -> String {
    let count = text.chars().count();
    if count <= MAX_CONTEXT {
        return text;
    }
    if keep_end { text.chars().skip(count - MAX_CONTEXT).collect() } else { text.chars().take(MAX_CONTEXT).collect() }
}

/// One comment as the page draws it.
pub struct Shown<'a> {
    pub id: &'a str,
    pub quote: &'a str,
    pub selector: &'a str,
    pub prefix: &'a str,
    pub suffix: &'a str,
    pub active: bool,
}

/// The script call that draws `comments` with the two mark colours (CSS colours).
pub fn show_call(comments: &[Shown], mark: &str, active: &str) -> String {
    let comments: Vec<_> = comments
        .iter()
        .map(|c| json!({ "id": c.id, "quote": c.quote, "active": c.active, "anchor": { "selector": c.selector, "prefix": c.prefix, "suffix": c.suffix } }))
        .collect();
    format!("ktrlrComments.show({})", json!({ "comments": comments, "colors": { "mark": mark, "active": active } }))
}

pub fn scroll_call(id: &str) -> String {
    format!("ktrlrComments.scrollTo({})", json!(id))
}

/// The script call that turns pick mode on or off.
pub fn pick_call(on: bool) -> String {
    format!("ktrlrComments.pick({on})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_reads_with_its_anchor_and_rect() {
        let message = parse(r##"{"type":"selection","quote":"Pro plan","prefix":"Pricing ","suffix":" $20","selector":"#pricing > p","tag":"P","rect":{"x":10,"y":20.5,"w":80,"h":16},"up":true}"##);
        let Some(PageMessage::Selection(Some(s))) = message else { panic!("{message:?}") };
        assert_eq!((s.quote.as_str(), s.selector.as_str(), s.tag.as_str(), s.up), ("Pro plan", "#pricing > p", "p", true));
        assert_eq!(s.rect, Rect { x: 10.0, y: 20.5, w: 80.0, h: 16.0 });
    }

    #[test]
    fn an_empty_selection_is_none_and_junk_is_dropped() {
        assert_eq!(parse(r#"{"type":"selection"}"#), Some(PageMessage::Selection(None)));
        assert_eq!(parse(r#"{"type":"selection","quote":"  "}"#), Some(PageMessage::Selection(None)));
        for junk in [r#"{"type":"drive.delete","path":"x"}"#, "not json", r#"{"type":"mark"}"#, r#"["selection"]"#] {
            assert_eq!(parse(junk), None, "{junk}");
        }
        assert_eq!(parse(&format!(r#"{{"type":"mark","id":"{}"}}"#, "x".repeat(200))), None, "an id longer than any comment's");
        assert_eq!(parse(&format!(r#"{{"type":"selection","quote":"{}"}}"#, "a".repeat(300 * 1024))), None, "too large to be a selection");
    }

    #[test]
    fn a_tag_that_is_not_a_tag_name_is_left_out_and_context_is_capped_next_to_the_quote() {
        let long = "abcdefghij".repeat(10);
        let text = json!({ "type": "selection", "quote": "q", "tag": "p onclick=x", "prefix": long, "suffix": long }).to_string();
        let Some(PageMessage::Selection(Some(s))) = parse(&text) else { panic!() };
        assert_eq!(s.tag, "");
        assert_eq!(s.prefix, long[long.len() - MAX_CONTEXT..], "a prefix keeps its end, next to the quote");
        assert_eq!(s.suffix, long[..MAX_CONTEXT]);
    }

    #[test]
    fn placed_and_mark_read_their_ids() {
        assert_eq!(
            parse(r#"{"type":"placed","placed":[{"id":"rc-1","y":120.5}],"outdated":["rc-2"]}"#),
            Some(PageMessage::Placed { placed: vec![("rc-1".into(), 120.5)], outdated: vec!["rc-2".into()] })
        );
        assert_eq!(parse(r#"{"type":"mark","id":"rc-1"}"#), Some(PageMessage::Mark("rc-1".into())));
        assert_eq!(parse(r#"{"type":"ready"}"#), Some(PageMessage::Ready));
    }

    #[test]
    fn the_show_call_quotes_page_text_as_json() {
        let call = show_call(&[Shown { id: "rc-1", quote: "it's \"quoted\" </script>", selector: "#a", prefix: "", suffix: "", active: true }], "rgba(1,2,3,0.3)", "rgba(1,2,3,0.6)");
        assert!(call.starts_with("ktrlrComments.show({"), "{call}");
        let json: serde_json::Value = serde_json::from_str(call.trim_start_matches("ktrlrComments.show(").trim_end_matches(')')).unwrap();
        assert_eq!(json["comments"][0]["quote"], "it's \"quoted\" </script>");
        assert_eq!(json["comments"][0]["anchor"]["selector"], "#a");
        assert_eq!(json["colors"]["active"], "rgba(1,2,3,0.6)");
        assert_eq!(scroll_call("rc-'1"), "ktrlrComments.scrollTo(\"rc-'1\")");
    }

    #[test]
    fn an_element_pick_reads_with_its_selector_and_rect() {
        let message = parse(r##"{"type":"element","selector":"#hero > img","tag":"IMG","quote":"Logo","rect":{"x":1,"y":2,"w":30,"h":40}}"##);
        let Some(PageMessage::Element(e)) = message else { panic!("{message:?}") };
        assert_eq!((e.quote.as_str(), e.selector.as_str(), e.tag.as_str()), ("Logo", "#hero > img", "img"));
        assert_eq!(e.rect, Rect { x: 1.0, y: 2.0, w: 30.0, h: 40.0 });
        assert!(matches!(parse(r##"{"type":"element","selector":"#a"}"##), Some(PageMessage::Element(e)) if e.quote.is_empty()), "an element with no text still takes a comment");
    }

    #[test]
    fn an_element_pick_without_a_selector_or_with_oversize_fields_is_dropped() {
        assert_eq!(parse(r#"{"type":"element","quote":"x"}"#), None, "nothing to find it by");
        assert_eq!(parse(&format!(r#"{{"type":"element","selector":"{}"}}"#, "a".repeat(MAX_SELECTOR + 1))), None);
        assert_eq!(parse(&format!(r##"{{"type":"element","selector":"#a","quote":"{}"}}"##, "a".repeat(MAX_QUOTE + 1))), None);
        assert_eq!(parse(r##"{"type":"element","selector":"#a","rect":{"x":"far"}}"##), None);
    }

    #[test]
    fn pick_end_and_the_c_key_are_read_and_no_other_key_is() {
        assert_eq!(parse(r#"{"type":"pickEnd"}"#), Some(PageMessage::PickEnd));
        assert_eq!(parse(r#"{"type":"pickend"}"#), None, "the script's spelling only");
        assert_eq!(parse(r#"{"type":"key","key":"c"}"#), Some(PageMessage::CommentKey));
        for key in ["C", "d", "Enter", "cc", ""] {
            assert_eq!(parse(&json!({ "type": "key", "key": key }).to_string()), None, "{key}");
        }
        assert_eq!(parse(r#"{"type":"key"}"#), None);
    }

    #[test]
    fn the_pick_call_says_on_or_off() {
        assert_eq!((pick_call(true).as_str(), pick_call(false).as_str()), ("ktrlrComments.pick(true)", "ktrlrComments.pick(false)"));
    }
}
