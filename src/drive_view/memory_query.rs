//! The Memories page's filter, in the grammar of the inbox search and the Code filter (`ui::QueryField`):
//! `scope:repo/acme/app kind:hazard status:retired author:person tag:build machine:box is:approved is:private is:stale is:unused
//! parser`. A qualifier takes a comma list (any of them) and a leading `-` negates it. `scope:` matches a whole
//! scope or its kind (`scope:repo` is every repository's, `scope:user` every person's). The other words match the
//! title. Everything must match. It narrows the rows the page has read.

use std::collections::BTreeMap;

use super::memory_data::MemoryRow;
use crate::sessions::filter::toggle_among;
use crate::ui::query_field::Grammar;
use crate::ui::{FilterField, FilterValue, Icon};

const KEYS: [&str; 7] = ["scope:", "kind:", "status:", "author:", "tag:", "machine:", "is:"];

/// What `is:` reads.
pub const IS: [&str; 4] = ["approved", "private", "stale", "unused"];

pub static GRAMMAR: Grammar = Grammar { keys: &KEYS, lists: &["scope", "kind", "status", "author", "tag", "machine", "is"], toggle, count: |text| Query::parse(text).rules.len() };

/// The filter's grammar, on hover: the placeholder stays a few words.
pub const HINT: &str = "Search titles, or filter: scope:repo kind:hazard status:retired author:person tag: machine: is:approved is:private is:stale is:unused";

fn toggle(text: &str, key: &str, value: &str) -> String {
    toggle_among(&KEYS, text, key, value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Scope,
    Kind,
    Status,
    Author,
    Tag,
    Machine,
    Is,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    rules: Vec<(bool, Key, Vec<String>)>,
    words: Vec<String>,
}

impl Query {
    pub fn parse(text: &str) -> Query {
        let mut q = Query::default();
        for token in text.split_whitespace() {
            let (negated, rest) = token.strip_prefix('-').map_or((false, token), |r| (true, r));
            let rule = rest.split_once(':').and_then(|(k, v)| {
                let key = match k.to_ascii_lowercase().as_str() {
                    "scope" => Key::Scope,
                    "kind" => Key::Kind,
                    "status" => Key::Status,
                    "author" => Key::Author,
                    "tag" => Key::Tag,
                    "machine" => Key::Machine,
                    "is" => Key::Is,
                    _ => return None,
                };
                let values: Vec<String> = v.split(',').filter(|v| !v.is_empty()).map(str::to_lowercase).collect();
                (!values.is_empty()).then_some((key, values))
            });
            match rule {
                Some((key, values)) => q.rules.push((negated, key, values)),
                None => q.words.push(token.to_lowercase()),
            }
        }
        q
    }

    /// The filter asks for active memories no call returned lately (`is:unused`): the page offers Retire on each.
    pub fn wants_unused(&self) -> bool {
        self.rules.iter().any(|(negated, key, values)| !negated && *key == Key::Is && values.iter().any(|v| v == "unused"))
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.words.is_empty()
    }

    pub fn matches(&self, row: &MemoryRow) -> bool {
        let rules = self.rules.iter().all(|(negated, key, values)| {
            let hit = match key {
                Key::Scope => {
                    let scope = row.scope.to_lowercase();
                    // A bare kind (`repo`) is every scope of it; anything longer is one whole scope.
                    values.iter().any(|v| scope == *v || (!v.contains('/') && scope.starts_with(&format!("{v}/"))))
                }
                Key::Kind => values.contains(&row.kind.to_lowercase()),
                Key::Status => values.contains(&row.status.to_lowercase()),
                Key::Author => values.iter().any(|v| *v == row.author_kind),
                Key::Tag => row.tags.iter().any(|t| values.contains(&t.to_lowercase())),
                Key::Machine => values.contains(&row.machine.to_lowercase()),
                Key::Is => values.iter().any(|v| is(v, row)),
            };
            hit != *negated
        });
        let title = row.title.to_lowercase();
        rules && self.words.iter().all(|w| title.contains(w.as_str()))
    }
}

/// What `is:<word>` says of a row.
fn is(word: &str, row: &MemoryRow) -> bool {
    match word {
        "approved" => row.approved,
        "private" => row.private,
        "stale" => row.cites_stale,
        "unused" => row.unused(crate::ui::time::now()),
        _ => false,
    }
}

/// The Filter dropdown's fields over the rows read: how many have each value, and which values `text` checks.
pub fn fields(rows: &[MemoryRow], text: &str) -> Vec<FilterField> {
    let q = Query::parse(text);
    let checked = |key: Key, value: &str| q.rules.iter().any(|(negated, k, values)| !negated && *k == key && values.iter().any(|v| v.eq_ignore_ascii_case(value)));
    let field = |key: &str, label: &str, icon: Icon, which: Key, of: &dyn Fn(&MemoryRow) -> Vec<String>| {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for row in rows {
            for value in of(row).into_iter().filter(|v| !v.is_empty()) {
                *counts.entry(value).or_insert(0) += 1;
            }
        }
        // A value typed in the box stays listed, so it can be unticked, even when no row has it.
        for (_, k, values) in &q.rules {
            for typed in values.iter().filter(|_| *k == which) {
                if !counts.keys().any(|c| c.eq_ignore_ascii_case(typed)) {
                    counts.insert(typed.clone(), 0);
                }
            }
        }
        let values = counts.into_iter().map(|(v, count)| FilterValue { checked: checked(which, &v), label: v.clone().into(), value: v.into(), icon: None, count }).collect();
        FilterField { key: key.to_owned().into(), label: label.to_owned().into(), icon, values }
    };
    vec![
        field("scope", "Scope", Icon::Folder, Key::Scope, &|r| vec![r.scope.clone()]),
        field("kind", "Kind", Icon::Bookmark, Key::Kind, &|r| vec![r.kind.clone()]),
        field("status", "Status", Icon::StatusInProgress, Key::Status, &|r| vec![r.status.clone()]),
        field("author", "Author", Icon::User, Key::Author, &|r| vec![r.author_kind.clone()]),
        field("is", "Marked", Icon::Check, Key::Is, &|r| IS.iter().filter(|w| is(w, r)).map(|w| (*w).to_owned()).collect()),
        field("tag", "Tag", Icon::Tag, Key::Tag, &|r| r.tags.clone()),
        field("machine", "Machine", Icon::Layers, Key::Machine, &|r| vec![r.machine.clone()]),
    ]
}

#[cfg(test)]
mod tests {
    use super::{GRAMMAR, Query, fields};
    use crate::drive_view::memory_data::MemoryRow;

    fn row(title: &str, scope: &str, kind: &str, status: &str, author_kind: &str) -> MemoryRow {
        MemoryRow {
            id: title.into(),
            machine: "local".into(),
            scope: scope.into(),
            title: title.into(),
            kind: kind.into(),
            author: String::new(),
            author_kind: author_kind.into(),
            score: 0,
            updated_at: String::new(),
            stale: false,
            status: status.into(),
            approved: false,
            private: false,
            tags: vec![],
            cites_stale: false,
            last_used: crate::ui::time::stamp(crate::ui::time::now() * 1000),
        }
    }

    fn passes(q: &str, r: &MemoryRow) -> bool {
        Query::parse(q).matches(r)
    }

    #[test]
    fn each_key_narrows_by_its_own_field() {
        let lesson = row("Build through just", "repo/acme/app", "lesson", "active", "agent");
        let mine = MemoryRow { approved: true, private: true, tags: vec!["Style".into()], machine: "box".into(), ..row("Prefers hyphens", "user/sam", "convention", "retired", "person") };
        assert!(passes("scope:repo", &lesson) && !passes("scope:repo", &mine), "a scope's kind matches every scope of it");
        assert!(passes("scope:repo/acme/app", &lesson) && !passes("scope:repo/acme", &lesson), "or the whole scope, not a piece of one");
        assert!(passes("scope:user", &mine) && passes("-scope:user", &lesson));
        assert!(passes("kind:hazard,lesson", &lesson) && !passes("kind:hazard", &lesson));
        assert!(passes("status:retired", &mine) && passes("-status:retired", &lesson));
        assert!(passes("author:person", &mine) && passes("author:agent", &lesson) && !passes("author:person", &lesson));
        assert!(passes("tag:style", &mine) && !passes("tag:style", &lesson), "tags compare without case");
        assert!(passes("machine:box", &mine) && !passes("machine:box", &lesson));
        assert!(passes("is:approved", &mine) && passes("is:private", &mine) && passes("-is:approved", &lesson) && !passes("is:private", &lesson));
        let stale = MemoryRow { cites_stale: true, ..lesson.clone() };
        assert!(passes("is:stale", &stale) && !passes("is:stale", &lesson) && passes("-is:stale", &lesson));
    }

    #[test]
    fn unused_is_an_active_memory_no_call_returned_in_sixty_days() {
        let lesson = row("Build through just", "repo/acme/app", "lesson", "active", "agent");
        let days_ago = |days: i64| crate::ui::time::stamp((crate::ui::time::now() - days * 86_400) * 1000);
        let old = MemoryRow { last_used: days_ago(61), ..lesson.clone() };
        assert!(passes("is:unused", &old) && !passes("is:unused", &lesson), "a use or a change in 60 days keeps it");
        assert!(!passes("is:unused", &MemoryRow { last_used: days_ago(59), ..lesson.clone() }));
        assert!(!passes("is:unused", &MemoryRow { status: "retired".into(), ..old.clone() }), "a retired one is not a candidate");
        assert!(Query::parse("is:unused").wants_unused() && !Query::parse("-is:unused").wants_unused() && !Query::parse("is:stale").wants_unused());
    }

    #[test]
    fn words_match_the_title_and_everything_must_match() {
        let lesson = row("Build through just", "repo/acme/app", "lesson", "active", "agent");
        assert!(passes("JUST build", &lesson) && !passes("just cargo", &lesson));
        assert!(passes("kind:lesson just", &lesson) && !passes("kind:hazard just", &lesson));
        assert!(Query::parse("").is_empty() && !Query::parse("x").is_empty());
        assert!(!passes("nope:x", &lesson), "an unknown qualifier is a word, and no title has it");
    }

    #[test]
    fn the_dropdown_counts_values_and_writes_tokens() {
        let rows = [
            row("a", "repo/acme/app", "lesson", "active", "agent"),
            row("b", "repo/acme/app", "hazard", "retired", "person"),
            MemoryRow { approved: true, ..row("c", "global", "lesson", "active", "agent") },
        ];
        let built = fields(&rows, "kind:lesson,gone");
        let by = |key: &str| built.iter().find(|f| f.key == key).unwrap().values.iter().map(|v| (v.value.to_string(), v.count, v.checked)).collect::<Vec<_>>();
        assert_eq!(by("kind"), [("gone".into(), 0, true), ("hazard".into(), 1, false), ("lesson".into(), 2, true)]);
        assert_eq!(by("scope"), [("global".into(), 1, false), ("repo/acme/app".into(), 2, false)]);
        assert_eq!(by("is"), [("approved".into(), 1, false)]);
        assert_eq!((GRAMMAR.toggle)("just", "status", "retired"), "status:retired just");
        assert_eq!((GRAMMAR.toggle)("status:retired just", "status", "retired"), "just");
        assert_eq!((GRAMMAR.count)("status:retired kind:lesson just"), 2);
    }
}
