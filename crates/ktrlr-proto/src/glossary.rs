//! The glossary format (design doc `2026-12-06-drive-glossary.md`): a `glossary` fence (alias
//! `ktrlr-glossary`) holds a YAML list of terms. The app draws the fence and marks a body's own
//! terms; the daemon indexes a Drive project's glossary files and matches terms in documents.
//! Both read the format and match words here, so they never disagree.

use serde::{Deserialize, Serialize};

pub const LANGS: [&str; 2] = ["glossary", "ktrlr-glossary"];
pub const TERM_CHARS: usize = 60;
pub const DEF_CHARS: usize = 600;
/// The short form of a definition: its first sentence, cut to this.
pub const SHORT_CHARS: usize = 160;

/// One term. Unknown keys are ignored, as in the other fences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub term: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub def: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub avoid: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub code: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub see: Vec<String>,
}

/// A fence's good entries and why each bad one was left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Glossary {
    pub entries: Vec<Entry>,
    pub errors: Vec<String>,
}

/// What a `use:` fence lists under "Terms in this document".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Use {
    /// `use: auto`: every term the document uses.
    Auto,
    /// `use: [gate session, trim]`: these terms, in this order.
    Named(Vec<String>),
}

/// A fence body that is a mapping with `use` asks for a terms block instead of defining terms:
/// None for any other body.
pub fn parse_use(body: &str) -> Option<Result<Use, String>> {
    let serde_yaml::Value::Mapping(map) = serde_yaml::from_str(body).ok()? else { return None };
    let value = map.get("use")?;
    Some(match value {
        serde_yaml::Value::String(word) if word.trim() == "auto" => Ok(Use::Auto),
        serde_yaml::Value::Sequence(names) => {
            let names: Option<Vec<String>> = names.iter().map(|n| n.as_str().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())).collect();
            names.filter(|n| !n.is_empty()).map(Use::Named).ok_or_else(|| "use lists the terms by name: use: [gate session, trim]".to_owned())
        }
        _ => Err("use is auto or a list of terms: use: auto".to_owned()),
    })
}

/// A fence body: a YAML list of entries. A body that is not a list is an error for the whole
/// fence; an entry that breaks a rule is left out with its error, and the rest still count. A
/// `use:` body defines nothing.
pub fn parse(body: &str) -> Result<Glossary, String> {
    if parse_use(body).is_some() {
        return Ok(Glossary::default());
    }
    let items: Vec<serde_yaml::Value> = serde_yaml::from_str(body).map_err(|e| e.to_string())?;
    let mut glossary = Glossary::default();
    let mut seen = std::collections::HashSet::new();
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

/// A definition's first sentence, at most `SHORT_CHARS` characters: what a tooltip or a list shows.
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

/// A top-level glossary fence of a Markdown document: its 1-based opening line and its body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fence {
    pub line: usize,
    pub body: String,
}

/// The document's glossary fences that open in column 1, outside any other fence, as the block
/// parser reads them: a fence inside a list or a quote is code, here as in the reader.
pub fn fences(markdown: &str) -> Vec<Fence> {
    struct Open {
        mark: char,
        length: usize,
        line: usize,
        glossary: bool,
        body: Vec<String>,
    }
    let mut found = Vec::new();
    let mut open: Option<Open> = None;
    let finish = |open: Open, found: &mut Vec<Fence>| {
        if open.glossary {
            found.push(Fence { line: open.line, body: open.body.join("\n") });
        }
    };
    for (n, line) in markdown.lines().enumerate() {
        let Some(mark) = line.chars().next().filter(|c| matches!(c, '`' | '~')) else {
            if let Some(open) = &mut open {
                open.body.push(line.to_owned());
            }
            continue;
        };
        let length = line.chars().take_while(|c| *c == mark).count();
        let rest = &line[length..];
        match &mut open {
            Some(current) if mark == current.mark && length >= current.length && rest.trim().is_empty() => {
                let closed = open.take().expect("matched Some");
                finish(closed, &mut found);
            }
            Some(current) => current.body.push(line.to_owned()),
            None if length >= 3 && !(mark == '`' && rest.contains('`')) => {
                let language = rest.split_whitespace().next().unwrap_or("");
                open = Some(Open { mark, length, line: n + 1, glossary: LANGS.contains(&language), body: Vec::new() });
            }
            None => {}
        }
    }
    if let Some(unclosed) = open {
        finish(unclosed, &mut found);
    }
    found
}

/// Every entry and error of a document's top-level glossary fences, in order. A fence whose body
/// is not a list counts as one error.
pub fn of_document(markdown: &str) -> Glossary {
    let mut all = Glossary::default();
    for fence in fences(markdown) {
        match parse(&fence.body) {
            Ok(g) => {
                all.entries.extend(g.entries);
                all.errors.extend(g.errors.into_iter().map(|e| format!("line {}: {e}", fence.line)));
            }
            Err(e) => all.errors.push(format!("line {}: {e}", fence.line)),
        }
    }
    all
}

/// A name a term matches by: the term or one of its aliases, and the index of its entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub text: String,
    pub entry: usize,
    /// Matches only as written; otherwise in any case.
    pub exact: bool,
}

/// The names of `entries`, longest first, so "gate session" wins over "gate" where they overlap.
pub fn names(entries: &[Entry]) -> Vec<Name> {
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

/// All-caps words ("CI") and code-like names (`mise run build`, `drive.read`) match only as written;
/// a term with lower case matches in any case.
pub fn exact_case(text: &str) -> bool {
    !text.chars().any(char::is_lowercase) || text.contains(['_', '.', '/', ':', '`'])
}

/// Each whole-word occurrence of `word` in `text`, as byte ranges.
pub fn find_word<'a>(text: &'a str, word: &'a str, exact: bool) -> impl Iterator<Item = (usize, usize)> + 'a {
    let lower = (!exact).then(|| word.to_lowercase());
    text.char_indices().filter_map(move |(i, _)| {
        let candidate = text.get(i..i + word.len())?;
        let same = match &lower {
            None => candidate == word,
            Some(lower) => candidate.to_lowercase() == *lower,
        };
        let before = text[..i].chars().next_back().is_none_or(|ch| !is_word(ch));
        let after = text[i + word.len()..].chars().next().is_none_or(|ch| !is_word(ch));
        (same && before && after).then_some((i, i + word.len()))
    })
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// The first use of each entry in `text` not yet in `used`, kept off `blocked` ranges and off
/// each other: `(start, end, entry)`, by entry as `names` orders them. Marks each one used.
pub fn first_uses(text: &str, names: &[Name], used: &mut std::collections::HashSet<usize>, blocked: &[(usize, usize)]) -> Vec<(usize, usize, usize)> {
    let mut found: Vec<(usize, usize, usize)> = Vec::new();
    for name in names {
        if used.contains(&name.entry) {
            continue;
        }
        let hit = find_word(text, &name.text, name.exact).find(|&(s, e)| !blocked.iter().copied().chain(found.iter().map(|&(fs, fe, _)| (fs, fe))).any(|(bs, be)| s < be && bs < e));
        if let Some((s, e)) = hit {
            used.insert(name.entry);
            found.push((s, e, name.entry));
        }
    }
    found
}

/// The prose of a Markdown document, for matching: fenced blocks and inline code blanked to
/// spaces, so a term in code never matches and every other byte keeps its offset.
pub fn prose(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut fence: Option<(char, usize)> = None;
    for line in markdown.split_inclusive('\n') {
        let first = line.chars().next().filter(|c| matches!(c, '`' | '~'));
        let length = first.map_or(0, |mark| line.chars().take_while(|c| *c == mark).count());
        match (fence, first) {
            (Some((mark, open)), Some(c)) if c == mark && length >= open && line[length..].trim().is_empty() => {
                fence = None;
                blank(line, &mut out);
            }
            (Some(_), _) => blank(line, &mut out),
            (None, Some(mark)) if length >= 3 => {
                fence = Some((mark, length));
                blank(line, &mut out);
            }
            (None, _) => out.push_str(&blank_inline_code(line)),
        }
    }
    out
}

/// Each character as spaces of its own byte length, so every offset after it stays right.
fn blank(text: &str, out: &mut String) {
    for c in text.chars() {
        if c == '\n' {
            out.push('\n');
        } else {
            out.extend(std::iter::repeat_n(' ', c.len_utf8()));
        }
    }
}

fn blank_inline_code(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('`') {
        let ticks = rest[open..].chars().take_while(|c| *c == '`').count();
        let after = &rest[open + ticks..];
        let marker = "`".repeat(ticks);
        let Some(close) = after.find(&marker) else { break };
        out.push_str(&rest[..open]);
        blank(&rest[open..open + ticks + close + ticks], &mut out);
        rest = &after[close + ticks..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{exact_case, first_uses, names, of_document, parse, prose, short};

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
    fn a_use_body_asks_for_a_terms_block_and_defines_nothing() {
        use super::{Use, parse_use};
        assert_eq!(parse_use("use: auto"), Some(Ok(Use::Auto)));
        assert_eq!(parse_use("use: [gate session, trim]"), Some(Ok(Use::Named(vec!["gate session".into(), "trim".into()]))));
        assert!(matches!(parse_use("use: 3"), Some(Err(_))));
        assert!(matches!(parse_use("use: []"), Some(Err(_))));
        assert_eq!(parse_use("- term: x\n  def: y\n"), None);
        assert_eq!(parse("use: auto"), Ok(Default::default()), "the index and the marks skip it");
    }

    #[test]
    fn the_short_form_is_the_first_sentence_cut_to_its_limit() {
        assert_eq!(short("The one session. It also cuts releases."), "The one session.");
        assert_eq!(short("No stop at v1.2 here"), "No stop at v1.2 here");
        let s = short(&format!("{} end.", "word ".repeat(60)));
        assert_eq!(s.chars().count(), super::SHORT_CHARS);
        assert!(s.ends_with('\u{2026}'));
    }

    #[test]
    fn all_caps_and_code_like_terms_match_only_as_written() {
        assert!(exact_case("CI") && exact_case("drive.read") && exact_case("just_build"));
        assert!(!exact_case("gate session") && !exact_case("Chats page"));
    }

    #[test]
    fn a_documents_fences_are_read_at_the_top_level_only() {
        let doc = "# Plan\n\n```glossary\n- term: trim\n  def: Drops stale build output.\n```\n\n- item\n\n  ```glossary\n  - term: nested\n    def: x\n  ```\n\n````md\n```glossary\n- term: quoted\n  def: x\n```\n````\n\n~~~ktrlr-glossary\n- term: gate\n- term: CI\n  def: Not here.\n~~~\n";
        let g = of_document(doc);
        assert_eq!(g.entries.iter().map(|e| e.term.as_str()).collect::<Vec<_>>(), ["trim", "CI"]);
        assert_eq!(g.errors.len(), 1);
        assert!(g.errors[0].starts_with("line 22: entry 1:"), "{:?}", g.errors);
    }

    #[test]
    fn first_uses_take_the_longest_name_whole_words_and_skip_blocked_ranges() {
        let g = parse("- term: gate session\n  aliases: [the gate]\n  def: x\n- term: gate\n  def: y\n- term: CI\n  def: z\n").unwrap();
        let names = names(&g.entries);
        let text = "gatekeeper. The gate session ran, then the gate. ci, CI";
        let mut used = HashSet::new();
        let found = first_uses(text, &names, &mut used, &[]);
        let words: Vec<(&str, usize)> = found.iter().map(|&(s, e, n)| (&text[s..e], n)).collect();
        assert_eq!(words, [("gate session", 0), ("gate", 1), ("CI", 2)], "longest first, whole words, all caps as written");
        let mut used = HashSet::new();
        let blocked = [(0, 30)];
        let found = first_uses(text, &names, &mut used, &blocked);
        assert_eq!(found.iter().map(|&(s, e, _)| &text[s..e]).collect::<Vec<_>>(), ["the gate", "CI"], "a blocked range is skipped");
    }

    #[test]
    fn prose_blanks_code_and_keeps_offsets() {
        let doc = "a `gate` b\n```sh\ngate\n```\nc é gate\n";
        let p = prose(doc);
        assert_eq!(p.len(), doc.len());
        assert_eq!(p.find("gate"), doc.rfind("gate"), "only the prose use is left");
    }
}
