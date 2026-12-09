//! A Drive project's glossary (design doc `2026-12-06-drive-glossary.md`): the terms of its
//! `glossary.md` and `glossary/*.md` files, the machine's `shared` ones, and a document's own
//! `glossary` fences. The index keeps them; this module orders them by scope and matches them.

use std::collections::{HashMap, HashSet};

use ktrlr_proto::glossary::{Entry, first_uses, names, prose, short};

use super::SHARED;

/// One indexed entry and where it was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    pub project: String,
    pub path: String,
    /// The line its fence opens on.
    pub line: u32,
    /// From a glossary file, so the whole project sees it; otherwise from a document's own fence.
    pub source: bool,
    pub entry: Entry,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermError {
    pub project: String,
    pub path: String,
    pub error: String,
}

/// Where a term counts, narrowest first: a narrower layer's definition wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Layer {
    Doc,
    Project,
    Shared,
}

impl Layer {
    pub fn as_str(self) -> &'static str {
        match self {
            Layer::Doc => "doc",
            Layer::Project => "project",
            Layer::Shared => "shared",
        }
    }
}

/// A term in a scope: its layer, and how many entries of that layer define the same term.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scoped {
    pub term: Term,
    pub layer: Layer,
    /// More than one means the layer disagrees with itself: the first by path is shown.
    pub definitions: u32,
}

/// `glossary.md` at the project's top, or a Markdown file anywhere under `glossary/`.
pub fn is_source(path: &str) -> bool {
    path == "glossary.md" || path.strip_prefix("glossary/").is_some_and(|rest| rest.ends_with(".md") && !rest.is_empty())
}

/// The projects whose glossary files `project` sees, narrowest first: itself, then `shared`.
pub fn scope_projects(project: &str) -> Vec<&str> {
    if project == SHARED { vec![SHARED] } else { vec![project, SHARED] }
}

/// `terms` (as `Index::terms` gives them for a scope) ordered narrowest layer first, each counted
/// against the other entries of its layer that name the same term.
pub fn scoped(terms: Vec<Term>) -> Vec<Scoped> {
    let layer = |t: &Term| match (t.source, t.project == SHARED) {
        (false, _) => Layer::Doc,
        (true, false) => Layer::Project,
        (true, true) => Layer::Shared,
    };
    let mut counts: HashMap<(Layer, String), u32> = HashMap::new();
    for t in &terms {
        *counts.entry((layer(t), t.entry.term.to_lowercase())).or_default() += 1;
    }
    let mut out: Vec<Scoped> = terms.into_iter().map(|term| Scoped { layer: layer(&term), definitions: counts[&(layer(&term), term.entry.term.to_lowercase())], term }).collect();
    out.sort_by_key(|s| s.layer);
    out
}

/// The entry each term resolves to: the first of the narrowest layer that defines it.
pub fn winners(scoped: &[Scoped]) -> Vec<&Scoped> {
    let mut seen = HashSet::new();
    scoped.iter().filter(|s| seen.insert(s.term.entry.term.to_lowercase())).collect()
}

/// Every entry that defines `name`, by its term or an alias, case aside, narrowest first.
pub fn define<'a>(scoped: &'a [Scoped], name: &str) -> Vec<&'a Scoped> {
    let name = name.trim().to_lowercase();
    scoped.iter().filter(|s| s.term.entry.term.to_lowercase() == name || s.term.entry.aliases.iter().any(|a| a.trim().to_lowercase() == name)).collect()
}

/// A term `matches` found, at its first use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match<'a> {
    pub scoped: &'a Scoped,
    /// The words as the text writes them.
    pub found: String,
    /// Byte offset of the first use.
    pub at: usize,
}

/// The terms `text` uses, in the order it first uses them, until their names and short
/// definitions pass `budget` characters. Code spans and fenced blocks never match. True when the
/// budget left some out.
pub fn matches<'a>(text: &str, scoped: &'a [Scoped], budget: usize) -> (Vec<Match<'a>>, bool) {
    let winners = winners(scoped);
    let entries: Vec<Entry> = winners.iter().map(|s| s.term.entry.clone()).collect();
    let names = names(&entries);
    let prose = prose(text);
    let mut used = HashSet::new();
    let mut found = first_uses(&prose, &names, &mut used, &[]);
    found.sort_by_key(|&(start, ..)| start);
    let mut spent = 0;
    let mut out = Vec::new();
    for (start, end, entry) in found {
        let scoped = winners[entry];
        let cost = scoped.term.entry.term.chars().count() + short(&scoped.term.entry.def).chars().count();
        if spent + cost > budget {
            return (out, true);
        }
        spent += cost;
        out.push(Match { scoped, found: text[start..end].to_owned(), at: start });
    }
    (out, false)
}

/// A term's id: `<project>/term/<slug>`, under the project's Drive id.
pub fn slug(term: &str) -> String {
    let mut slug = String::new();
    for ch in term.trim().chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            slug.push(ch);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_end_matches('-').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(project: &str, path: &str, source: bool, name: &str, def: &str) -> Term {
        Term { project: project.into(), path: path.into(), line: 1, source, entry: Entry { term: name.into(), def: def.into(), ..Entry::default() } }
    }

    #[test]
    fn glossary_files_are_the_top_file_and_anything_under_the_folder() {
        assert!(is_source("glossary.md") && is_source("glossary/ops.md") && is_source("glossary/a/b.md"));
        assert!(!is_source("docs/glossary.md") && !is_source("glossary/") && !is_source("glossary/x.txt") && !is_source("glossary.markdown"));
    }

    #[test]
    fn the_narrowest_layer_wins_and_a_layer_that_disagrees_with_itself_is_counted() {
        let terms = vec![
            term("shared", "glossary.md", true, "gate", "Shared gate."),
            term("p", "glossary.md", true, "Gate", "Project gate."),
            term("p", "glossary/more.md", true, "gate", "Another project gate."),
            term("p", "plan.md", false, "gate", "This plan's gate."),
            term("shared", "glossary.md", true, "trim", "Drops output."),
        ];
        let scoped = scoped(terms);
        let won: Vec<(&str, Layer)> = winners(&scoped).iter().map(|s| (s.term.entry.def.as_str(), s.layer)).collect();
        assert_eq!(won, [("This plan's gate.", Layer::Doc), ("Drops output.", Layer::Shared)]);
        let all = define(&scoped, "GATE");
        assert_eq!(all.iter().map(|s| (s.layer, s.definitions)).collect::<Vec<_>>(), [(Layer::Doc, 1), (Layer::Project, 2), (Layer::Project, 2), (Layer::Shared, 1)]);
    }

    #[test]
    fn matches_follow_first_use_skip_code_and_stop_at_the_budget() {
        let mut gate = term("p", "glossary.md", true, "gate session", "The one session that runs the full build. More.");
        gate.entry.aliases = vec!["the gate".into()];
        let scoped = scoped(vec![gate, term("p", "glossary.md", true, "trim", "Drops stale output."), term("p", "glossary.md", true, "CI", "Not used.")]);
        let text = "Run `trim` first.\n```\nCI\n```\nThen THE GATE runs, and we trim.";
        let (found, cut) = matches(text, &scoped, 1500);
        assert!(!cut);
        assert_eq!(found.iter().map(|m| m.found.as_str()).collect::<Vec<_>>(), ["THE GATE", "trim"]);
        assert_eq!(found[1].at, text.rfind("trim").unwrap());
        let (found, cut) = matches(text, &scoped, 60);
        assert!(cut);
        assert_eq!(found.len(), 1, "the second term passes the budget");
    }

    #[test]
    fn a_slug_is_lower_case_words_joined_by_hyphens() {
        assert_eq!(slug(" Gate session "), "gate-session");
        assert_eq!(slug("drive.read"), "drive-read");
        assert_eq!(slug("CI/CD!"), "ci-cd");
    }
}
