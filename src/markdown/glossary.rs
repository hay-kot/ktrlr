//! The inline `glossary` fence (alias `ktrlr-glossary`): terms a Markdown body defines for itself
//! (design doc `2026-12-06-drive-glossary.md`, phase 0). The fence draws as a compact definition
//! list, and each term's first use in each section of the same body is marked, with the term's
//! short definition as its tooltip. The terms stay with the body: nothing is indexed or sent to
//! the daemon. The app only reads the fences of the text it draws, as it does for `ktrlr-tree`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{AppContext as _, HighlightStyle, SharedString, UnderlineStyle, px};
use gpui_base::TextView;
use gpui_base::markdown_ast::Node;
use serde::Deserialize;

use crate::settings::color as c;
use crate::ui;

pub const LANGS: [&str; 2] = ["glossary", "ktrlr-glossary"];
pub const TERM_CHARS: usize = 60;
pub const DEF_CHARS: usize = 600;
/// The short form of a definition: its first sentence, cut to this.
pub const SHORT_CHARS: usize = 160;
/// The URL scheme of a marked term: `ktrlr-term:<index>`, the entry's index among the body's terms.
const SCHEME: &str = "ktrlr-term:";

/// One term of a glossary fence. Unknown keys are ignored, as in the other fences.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Entry {
    pub term: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub def: String,
    #[serde(default)]
    pub avoid: Vec<String>,
    #[serde(default)]
    pub code: Vec<String>,
    #[serde(default)]
    pub see: Vec<String>,
}

/// A fence's good entries and why each bad one was left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Glossary {
    pub entries: Vec<Entry>,
    pub errors: Vec<String>,
}

/// A fence body: a YAML list of entries. A body that is not a list is an error for the whole
/// fence; an entry that breaks a rule is left out with its error, and the rest still count.
pub fn parse(body: &str) -> Result<Glossary, String> {
    let items: Vec<serde_yaml::Value> = serde_yaml::from_str(body).map_err(|e| e.to_string())?;
    let mut glossary = Glossary::default();
    let mut seen = HashSet::new();
    for (n, item) in items.into_iter().enumerate() {
        let at = n + 1;
        let entry = match serde_yaml::from_value::<Entry>(item) {
            Ok(entry) => entry,
            Err(e) => {
                glossary.errors.push(format!("entry {at}: {e}"));
                continue;
            }
        };
        let term = entry.term.trim();
        let problem = if term.is_empty() {
            Some("term is empty".to_owned())
        } else if term.chars().count() > TERM_CHARS {
            Some(format!("term is longer than {TERM_CHARS} characters"))
        } else if term.contains(['[', ']', '\n']) {
            Some("term has a bracket or a line break".to_owned())
        } else if entry.def.trim().is_empty() {
            Some("def is empty".to_owned())
        } else if entry.def.chars().count() > DEF_CHARS {
            Some(format!("def is longer than {DEF_CHARS} characters"))
        } else if !seen.insert(term.to_lowercase()) {
            Some(format!("\"{term}\" is defined twice; the first one counts"))
        } else {
            None
        };
        match problem {
            Some(problem) => glossary.errors.push(format!("entry {at}: {problem}")),
            None => glossary.entries.push(Entry { term: term.to_owned(), def: entry.def.trim().to_owned(), ..entry }),
        }
    }
    Ok(glossary)
}

/// A definition's first sentence, at most `SHORT_CHARS` characters: what a tooltip shows.
pub fn short(def: &str) -> String {
    let def = def.trim();
    let end = def.char_indices().find(|&(i, ch)| matches!(ch, '.' | '!' | '?') && def[i + ch.len_utf8()..].starts_with(char::is_whitespace)).map_or(def.len(), |(i, ch)| i + ch.len_utf8());
    let sentence = &def[..end];
    if sentence.chars().count() <= SHORT_CHARS {
        return sentence.to_owned();
    }
    let cut: String = sentence.chars().take(SHORT_CHARS - 1).collect();
    format!("{}\u{2026}", cut.trim_end())
}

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
    let root = markdown::to_mdast(markdown, &parse_options()).ok()?;
    let Node::Root(root) = root else { return None };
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
    let names = names(&entries);
    let mut marks: Vec<(usize, usize, usize)> = Vec::new();
    let mut used: HashSet<usize> = HashSet::new();
    for node in &root.children {
        if matches!(node, Node::Heading(_)) {
            used.clear();
            continue;
        }
        walk(node, markdown, &names, &mut used, &mut marks);
    }
    let mut source = String::with_capacity(markdown.len() + marks.len() * 24);
    let mut at = 0;
    marks.sort_by_key(|m| m.0);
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

/// The renderer's own parse options (`MarkdownExtensions::parse_options`), so positions and node
/// kinds here are the ones it draws from.
fn parse_options() -> markdown::ParseOptions {
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    options
}

fn url(entry: usize) -> String {
    format!("{SCHEME}{entry}")
}

pub fn is_term_url(url: &str) -> bool {
    url.starts_with(SCHEME)
}

/// A name a term matches by (the term or an alias), longest first so "gate session" wins over
/// "gate", and whether it matches only in its own case.
struct Name {
    text: String,
    entry: usize,
    exact: bool,
}

fn names(entries: &[Entry]) -> Vec<Name> {
    let mut names: Vec<Name> = entries
        .iter()
        .enumerate()
        .flat_map(|(entry, e)| std::iter::once(&e.term).chain(&e.aliases).map(move |text| (entry, text.trim())))
        .filter(|(_, text)| !text.is_empty())
        .map(|(entry, text)| Name { text: text.to_owned(), entry, exact: exact_case(text) })
        .collect();
    names.sort_by_key(|n| std::cmp::Reverse(n.text.len()));
    names
}

/// All-caps words ("CI") and code-like names (`just build`, `drive.read`) match only as written;
/// a term with lower case matches in any case.
fn exact_case(text: &str) -> bool {
    !text.chars().any(char::is_lowercase) || text.contains(['_', '.', '/', ':', '`'])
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
    let wikilinks = wikilink_spans(slice);
    let mut taken: Vec<(usize, usize)> = Vec::new();
    for name in names {
        if used.contains(&name.entry) {
            continue;
        }
        let found = find_word(slice, &name.text, name.exact).find(|&(s, e)| !wikilinks.iter().chain(&taken).any(|&(ws, we)| s < we && ws < e));
        if let Some((s, e)) = found {
            used.insert(name.entry);
            taken.push((s, e));
            marks.push((start + s, start + e, name.entry));
        }
    }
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

/// Each whole-word occurrence of `word` in `text`, as byte ranges.
fn find_word<'a>(text: &'a str, word: &'a str, exact: bool) -> impl Iterator<Item = (usize, usize)> + 'a {
    text.char_indices().filter_map(move |(i, _)| {
        let candidate = text.get(i..i + word.len())?;
        let same = if exact { candidate == word } else { candidate.to_lowercase() == word.to_lowercase() };
        let before = text[..i].chars().next_back().is_none_or(|ch| !is_word(ch));
        let after = text[i + word.len()..].chars().next().is_none_or(|ch| !is_word(ch));
        (same && before && after).then_some((i, i + word.len()))
    })
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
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
                cx.open_url(url);
            }
        })
}

#[cfg(test)]
mod tests {
    use super::{exact_case, mark, parse, short};

    #[test]
    fn a_fence_keeps_its_good_entries_and_says_why_it_left_the_others_out() {
        let body = "- term: gate session\n  aliases: [the gate]\n  def: The one session that runs the full build.\n  avoid: [CI]\n  extra: ignored\n- term: trim\n- term: gate session\n  def: again\n- term: ''\n  def: x\n";
        let g = parse(body).unwrap();
        assert_eq!(g.entries.iter().map(|e| e.term.as_str()).collect::<Vec<_>>(), ["gate session"]);
        assert_eq!(g.entries[0].aliases, ["the gate"]);
        assert_eq!(g.errors.len(), 3, "{:?}", g.errors);
        assert!(g.errors[0].starts_with("entry 2:") && g.errors[0].contains("def"), "{:?}", g.errors);
        assert!(g.errors[1].contains("defined twice"));
        assert!(g.errors[2].contains("term is empty"));
        assert!(parse("term: not a list").is_err(), "a body that is not a list is the fence's error");
        let long = format!("- term: {}\n  def: x\n- term: y\n  def: {}\n", "t".repeat(61), "d".repeat(601));
        let g = parse(&long).unwrap();
        assert!(g.entries.is_empty() && g.errors.len() == 2, "{:?}", g.errors);
    }

    #[test]
    fn the_short_form_is_the_first_sentence_cut_to_its_limit() {
        assert_eq!(short("The one session. It also cuts releases."), "The one session.");
        assert_eq!(short("No stop at v1.2 here"), "No stop at v1.2 here");
        let long = format!("{} end.", "word ".repeat(60));
        let s = short(&long);
        assert_eq!(s.chars().count(), super::SHORT_CHARS);
        assert!(s.ends_with('\u{2026}'));
    }

    #[test]
    fn all_caps_and_code_like_terms_match_only_as_written() {
        assert!(exact_case("CI") && exact_case("drive.read") && exact_case("just_build"));
        assert!(!exact_case("gate session") && !exact_case("Chats page"));
    }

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
        assert_eq!(mark(&format!("- item\n\n  {}", FENCE.replace('\n', "\n  "))), None, "a fence inside a list is code, as for the other fences");
    }
}
