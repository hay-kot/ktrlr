//! The inline `glossary` fence (alias `ktrlr-glossary`): terms a Markdown body defines for itself
//! (design doc `2026-12-06-drive-glossary.md`, phase 0). The fence draws as a compact definition
//! list, and each term's first use in each section of the same body is marked, with the term's
//! short definition as its tooltip. The terms stay with the body: nothing is indexed or sent to
//! the daemon. The app only reads the fences of the text it draws, as it does for `ktrlr-tree`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use gpui::{AppContext as _, HighlightStyle, SharedString, UnderlineStyle, px};
use gpui_base::TextView;
use gpui_base::markdown_ast::Node;
use ktrlr_proto::glossary::{Entry, LANGS, Name, first_uses, names, parse, short};

use crate::settings::color as c;
use crate::ui;

pub use ktrlr_proto::glossary::Glossary;

/// A term a document's `use:` fence can list: its name, aliases and short definition.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listed {
    pub term: String,
    pub aliases: Vec<String>,
    pub short: String,
}

/// The terms a view knows for the document it shows, for its `use:` fences: the ones the
/// document uses, then any it names that it does not use. Empty where no daemon answers, such
/// as a task body: the fence then says it has none.
#[derive(Clone, Default)]
pub struct Known(Arc<Mutex<Vec<Listed>>>);

impl Known {
    pub fn set(&self, terms: Vec<Listed>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = terms;
    }

    /// What a `use:` fence lists: every known term for `auto`, else each named one in order,
    /// matched by its term or an alias in any case, or None where nothing defines it.
    pub fn listed(&self, wanted: &ktrlr_proto::glossary::Use) -> Vec<(String, Option<Listed>)> {
        let known = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match wanted {
            ktrlr_proto::glossary::Use::Auto => known.iter().map(|t| (t.term.clone(), Some(t.clone()))).collect(),
            ktrlr_proto::glossary::Use::Named(names) => names
                .iter()
                .map(|name| {
                    let lower = name.to_lowercase();
                    let found = known.iter().find(|t| t.term.to_lowercase() == lower || t.aliases.iter().any(|a| a.to_lowercase() == lower)).cloned();
                    (name.clone(), found)
                })
                .collect(),
        }
    }
}

/// The URL scheme of a marked term: `ktrlr-term:<index>`, the entry's index among the body's terms.
const SCHEME: &str = "ktrlr-term:";

/// A body with its glossary terms marked: the Markdown to draw, and each mark's tooltip by URL.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marked {
    pub source: String,
    pub tips: HashMap<String, String>,
}

/// The body's top-level glossary fences' terms, and the body with the first use of each term in
/// each section (between headings) made a `ktrlr-term:` link. Text in code, links, headings,
/// wikilinks and the fences themselves stays as it is. None when the body defines no terms.
pub fn mark(markdown: &str) -> Option<Marked> {
    if !markdown.contains("glossary") {
        return None;
    }
    let Node::Root(root) = tree(markdown)? else { return None };
    let entries: Vec<Entry> = root
        .children
        .iter()
        .filter_map(|node| match node {
            Node::Code(code) if code.lang.as_deref().is_some_and(|l| LANGS.contains(&l)) && code.position.as_ref().is_some_and(|p| p.start.column == 1) => parse(&code.value).ok(),
            _ => None,
        })
        .flat_map(|g| g.entries)
        .collect();
    if entries.is_empty() {
        return None;
    }
    let marks = source_marks(markdown, &entries);
    let mut source = String::with_capacity(markdown.len() + marks.len() * 24);
    let mut at = 0;
    for (start, end, entry) in &marks {
        source.push_str(&markdown[at..*start]);
        source.push('[');
        source.push_str(&markdown[*start..*end]);
        source.push_str("](");
        source.push_str(&url(*entry));
        source.push(')');
        at = *end;
    }
    source.push_str(&markdown[at..]);
    let tips = entries.iter().enumerate().map(|(n, e)| (url(n), format!("{}: {}", e.term, short(&e.def)))).collect();
    Some(Marked { source, tips })
}

/// Where the first use of each of `entries` in each section (between headings) of `markdown`
/// sits, as byte ranges with the entry's index, in source order. Text in code, links, headings,
/// HTML and wikilinks is skipped, so a range is always plain text of the source.
pub fn source_marks(markdown: &str, entries: &[Entry]) -> Vec<(usize, usize, usize)> {
    let Some(Node::Root(root)) = tree(markdown) else { return Vec::new() };
    let names = names(entries);
    let mut marks: Vec<(usize, usize, usize)> = Vec::new();
    let mut used: HashSet<usize> = HashSet::new();
    for node in &root.children {
        if matches!(node, Node::Heading(_)) {
            used.clear();
            continue;
        }
        walk(node, markdown, &names, &mut used, &mut marks);
    }
    marks.sort_by_key(|m| m.0);
    marks
}

/// The tree the renderer draws from, or None for a text too big or too deep to read while a view renders.
fn tree(markdown: &str) -> Option<Node> {
    gpui_base::text::markdown_tree(markdown, &parse_options(), gpui_base::text::MarkdownBudget::RENDER)
}

/// The renderer's own parse options (`MarkdownExtensions::parse_options`), so positions and node
/// kinds here are the ones it draws from.
fn parse_options() -> markdown::ParseOptions {
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    options
}

pub fn url(entry: usize) -> String {
    format!("{SCHEME}{entry}")
}

pub fn is_term_url(url: &str) -> bool {
    url.starts_with(SCHEME)
}

fn walk(node: &Node, source: &str, names: &[Name], used: &mut HashSet<usize>, marks: &mut Vec<(usize, usize, usize)>) {
    match node {
        Node::Text(text) => {
            if let Some(p) = &text.position {
                mark_text(source, p.start.offset, p.end.offset, names, used, marks);
            }
        }
        Node::Code(_) | Node::InlineCode(_) | Node::Link(_) | Node::LinkReference(_) | Node::Image(_) | Node::ImageReference(_) | Node::Heading(_) | Node::Html(_) | Node::Definition(_) => {}
        _ => {
            for child in node.children().into_iter().flatten() {
                walk(child, source, names, used, marks);
            }
        }
    }
}

fn mark_text(source: &str, start: usize, end: usize, names: &[Name], used: &mut HashSet<usize>, marks: &mut Vec<(usize, usize, usize)>) {
    let Some(slice) = source.get(start..end) else { return };
    marks.extend(first_uses(slice, names, used, &wikilink_spans(slice)).into_iter().map(|(s, e, entry)| (start + s, start + e, entry)));
}

/// Where `[[...]]` sits in a text: gpui-base turns it into a link after this, so no mark goes inside.
fn wikilink_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut from = 0;
    while let Some(open) = text[from..].find("[[").map(|i| from + i) {
        let Some(close) = text[open..].find("]]").map(|i| open + i + 2) else { break };
        spans.push((open, close));
        from = close;
    }
    spans
}

/// A marked term reads as text with a quiet underline, not as a link.
fn term_style() -> HighlightStyle {
    HighlightStyle { color: Some(c("foreground")), underline: Some(UnderlineStyle { thickness: px(1.0), color: Some(c("dim")), wavy: false }), ..Default::default() }
}

/// Draws a marked body's terms: the quiet underline, the short definition on hover, and no
/// action on a click. Every other link keeps the view's usual look and opens as before.
pub fn wire(view: TextView, tips: HashMap<String, String>) -> TextView {
    let tips = Arc::new(tips);
    view.link(|link, _| Some(if is_term_url(&link.url) { link.clone().highlight(term_style()) } else { link.clone() }))
        .link_tooltip(move |url: &SharedString, _, cx| {
            let text = tips.get(url.as_ref()).cloned().unwrap_or_else(|| url.to_string());
            cx.new(|_| ui::Tip(text.into())).into()
        })
        .on_link_click(|url, _, _, cx| {
            if !is_term_url(url) {
                crate::links::open_url_from(url, None, cx);
            }
        })
}

#[cfg(test)]
mod tests {
    use super::mark;

    const FENCE: &str = "```glossary\n- term: gate session\n  aliases: [the gate]\n  def: The session that runs the full build. It also releases.\n- term: CI\n  def: Not used here.\n```\n";

    fn marked(body: &str) -> String {
        mark(&format!("{body}\n\n{FENCE}")).expect("terms").source
    }

    #[test]
    fn the_first_use_of_each_term_in_each_section_is_marked() {
        let out = marked("The Gate Session runs. The gate session again.\n\n## Next\n\nThe gate session here.");
        assert!(out.starts_with("The [Gate Session](ktrlr-term:0) runs. The gate session again."), "{out}");
        assert!(out.contains("The [gate session](ktrlr-term:0) here."), "a new section marks it again: {out}");
        assert!(out.contains("## Next\n"), "a heading is not marked");
        let m = mark(&format!("x\n\n{FENCE}")).unwrap();
        assert_eq!(m.tips["ktrlr-term:0"], "gate session: The session that runs the full build.");
    }

    #[test]
    fn aliases_whole_words_and_case_rules_decide_a_match() {
        assert!(marked("Ask the gate first.").starts_with("Ask [the gate](ktrlr-term:0) first."));
        assert!(marked("gatekeeper sessions").starts_with("gatekeeper sessions"), "only whole words");
        assert!(marked("ci and CI").starts_with("ci and [CI](ktrlr-term:1)"), "all caps match as written");
    }

    #[test]
    fn code_links_wikilinks_and_the_fence_stay_unmarked() {
        let out = marked("`gate session` and [gate session](https://x) and [[gate session]] and ```CI``` here");
        assert!(out.starts_with("`gate session` and [gate session](https://x) and [[gate session]] and ```CI``` here"), "{out}");
        let out = marked("```sh\ngate session\n```");
        assert!(out.starts_with("```sh\ngate session\n```"), "{out}");
        assert!(out.ends_with(FENCE), "the fence's own text is not marked: {out}");
    }

    #[test]
    fn a_body_without_a_top_level_fence_has_no_terms() {
        assert_eq!(mark("the gate session, no glossary"), None);
        let long = format!("the gate session\n\n{FENCE}\n{}", "word\n".repeat(60_000));
        assert_eq!(mark(&long), None, "a view asks for the marks while it draws, so a big document has none");
        assert!(mark(&format!("the gate session\n\n{FENCE}\n{}", "word\n\n".repeat(2_000))).is_some());
        assert_eq!(mark(&format!("- item\n\n  {}", FENCE.replace('\n', "\n  "))), None, "a fence inside a list is code, as for the other fences");
    }
}
