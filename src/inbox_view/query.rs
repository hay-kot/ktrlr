//! The inbox view's search box, in the grammar of the Code filter and the tasks search
//! (`ui::QueryField`): `author:octo repo:acme/app kind:pr state:open tag:work is:unread fix`.
//! A qualifier takes a comma list (any of them) and a leading `-` negates it. The other words
//! match an item's title or its `repo#num`. Everything must match. An item's tags are the ones its
//! inbox, folder and repository carry. It filters the items the view
//! has loaded, on this computer.

use std::collections::BTreeMap;

use super::Item;
use crate::run_view::text;
use crate::sessions::filter::toggle_among;
use crate::ui::query_field::Grammar;
use crate::ui::{FilterField, FilterValue, Icon};

const KEYS: [&str; 6] = ["author:", "repo:", "kind:", "state:", "tag:", "is:"];

/// The search box's keys, for `ui::QueryField`.
pub static GRAMMAR: Grammar = Grammar {
    keys: &KEYS,
    lists: &["author", "repo", "kind", "state", "tag", "is"],
    toggle,
    count: |text| Query::parse(text).rules.len(),
};

fn toggle(text: &str, key: &str, value: &str) -> String {
    toggle_among(&KEYS, text, key, value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Author,
    Repo,
    Kind,
    State,
    Tag,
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
            let (negated, rest) = token
                .strip_prefix('-')
                .map_or((false, token), |r| (true, r));
            let key = rest.split_once(':').and_then(|(k, v)| {
                let key = match k.to_ascii_lowercase().as_str() {
                    "author" => Key::Author,
                    "repo" => Key::Repo,
                    "kind" => Key::Kind,
                    "state" => Key::State,
                    "tag" => Key::Tag,
                    "is" => Key::Is,
                    _ => return None,
                };
                let values: Vec<String> = v
                    .split(',')
                    .filter(|v| !v.is_empty())
                    .map(str::to_lowercase)
                    .collect();
                (!values.is_empty()).then_some((key, values))
            });
            match key {
                Some((key, values)) => q.rules.push((negated, key, values)),
                None => q.words.push(token.to_lowercase()),
            }
        }
        q
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.words.is_empty()
    }

    /// Whether `item` passes. `unread` is what the row shows, which includes a mark the view keeps while it is open.
    pub fn matches(&self, item: &Item, unread: bool) -> bool {
        let rules = self.rules.iter().all(|(negated, key, values)| {
            let hit = match key {
                Key::Author => values.contains(&text(&item.payload, "author").to_lowercase()),
                Key::Repo => {
                    let repo = text(&item.payload, "repo").to_lowercase();
                    values
                        .iter()
                        .any(|v| repo == *v || repo.ends_with(&format!("/{v}")))
                }
                Key::Kind => values.contains(&item.kind.to_lowercase()),
                Key::State => values.contains(&item.state.to_lowercase()),
                Key::Tag => item.tags.iter().any(|t| values.contains(&t.to_lowercase())),
                Key::Is => values.iter().any(|v| v == "unread" && unread),
            };
            hit != *negated
        });
        let haystack = format!("{} {}", item.title, item.reference()).to_lowercase();
        rules && self.words.iter().all(|w| haystack.contains(w.as_str()))
    }
}

/// The Filter dropdown's fields over the loaded items: how many have each value, and which values `text` checks.
pub fn fields(items: &[&Item], text: &str) -> Vec<FilterField> {
    let q = Query::parse(text);
    let checked = |key: Key, value: &str| {
        q.rules
            .iter()
            .any(|(_, k, values)| *k == key && values.iter().any(|v| v.eq_ignore_ascii_case(value)))
    };
    let field =
        |key: &str, label: &str, icon: Icon, which: Key, of: &dyn Fn(&Item) -> Vec<String>| {
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for item in items {
                for value in of(item).into_iter().filter(|v| !v.is_empty()) {
                    *counts.entry(value).or_insert(0) += 1;
                }
            }
            // A value typed in the box stays listed, so it can be unticked, even when no loaded item has it.
            for (_, k, values) in &q.rules {
                for typed in values.iter().filter(|_| *k == which) {
                    if !counts.keys().any(|c| c.eq_ignore_ascii_case(typed)) {
                        counts.insert(typed.clone(), 0);
                    }
                }
            }
            let values = counts
                .into_iter()
                .map(|(v, count)| FilterValue {
                    checked: checked(which, &v),
                    label: v.clone().into(),
                    value: v.into(),
                    icon: None,
                    count,
                })
                .collect();
            FilterField {
                key: key.to_owned().into(),
                label: label.to_owned().into(),
                icon,
                values,
            }
        };
    vec![
        field("author", "Author", Icon::User, Key::Author, &|i| {
            vec![text_of(i, "author")]
        }),
        field("repo", "Repository", Icon::GitBranch, Key::Repo, &|i| {
            vec![text_of(i, "repo")]
        }),
        field("kind", "Kind", Icon::Terminal, Key::Kind, &|i| {
            vec![i.kind.clone()]
        }),
        field("state", "State", Icon::StatusInProgress, Key::State, &|i| {
            vec![i.state.clone()]
        }),
        field("tag", "Tag", Icon::Tag, Key::Tag, &|i| i.tags.clone()),
    ]
}

fn text_of(item: &Item, key: &str) -> String {
    text(&item.payload, key).to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{GRAMMAR, Query, fields};
    use crate::inbox_view::Item;

    fn item(title: &str, kind: &str, state: &str, repo: &str, num: u64, author: &str) -> Item {
        Item {
            id: format!("local/{title}"),
            title: title.into(),
            url: String::new(),
            kind: kind.into(),
            state: state.into(),
            last_event_at: 0,
            unread: false,
            archived_at: None,
            archived_reason: None,
            tags: Vec::new(),
            payload: json!({"repo": repo, "num": num, "author": author}),
        }
    }

    fn passes(q: &str, i: &Item, unread: bool) -> bool {
        Query::parse(q).matches(i, unread)
    }

    #[test]
    fn each_key_narrows_by_its_own_field() {
        let pr = item("Fix the parser", "pr", "open", "acme/app", 7, "Octo");
        let issue = item("Parser crashes", "issue", "closed", "acme/lib", 9, "mona");
        assert!(
            passes("author:octo", &pr, false) && !passes("author:octo", &issue, false),
            "authors compare without case"
        );
        assert!(
            passes("author:octo,mona", &issue, false),
            "a comma list is any of them"
        );
        assert!(!passes("-author:octo", &pr, false) && passes("-author:octo", &issue, false));
        assert!(
            passes("repo:acme/app", &pr, false)
                && passes("repo:app", &pr, false)
                && !passes("repo:app", &issue, false),
            "a repo is its full name or its last part"
        );
        assert!(
            passes("kind:pr", &pr, false)
                && !passes("kind:pr", &issue, false)
                && passes("kind:issue", &issue, false)
        );
        assert!(
            passes("state:open", &pr, false)
                && !passes("state:open", &issue, false)
                && passes("-state:open", &issue, false)
        );
        assert!(
            !passes("is:unread", &pr, false)
                && passes("is:unread", &pr, true)
                && passes("-is:unread", &pr, false)
        );
    }

    #[test]
    fn tag_matches_any_tag_the_item_carries() {
        let tagged = Item {
            tags: vec!["project/Demo".into(), "work".into()],
            ..item("a", "pr", "open", "acme/app", 1, "octo")
        };
        let bare = item("b", "pr", "open", "acme/app", 2, "octo");
        assert!(
            passes("tag:project/demo", &tagged, false) && !passes("tag:project/demo", &bare, false),
            "tags compare without case"
        );
        assert!(
            passes("tag:nope,work", &tagged, false)
                && !passes("-tag:work", &tagged, false)
                && passes("-tag:work", &bare, false)
        );
        let built = fields(&[&tagged, &bare], "tag:gone");
        let tag = built.iter().find(|f| f.key == "tag").unwrap();
        assert_eq!(
            tag.values
                .iter()
                .map(|v| (v.value.to_string(), v.count, v.checked))
                .collect::<Vec<_>>(),
            [
                ("gone".into(), 0, true),
                ("project/Demo".into(), 1, false),
                ("work".into(), 1, false)
            ]
        );
    }

    #[test]
    fn words_match_the_title_and_the_reference_and_everything_must_match() {
        let pr = item("Fix the parser", "pr", "open", "acme/app", 7, "octo");
        assert!(
            passes("parser", &pr, false)
                && passes("PARSER fix", &pr, false)
                && !passes("parser lexer", &pr, false)
        );
        assert!(
            passes("app#7", &pr, false)
                && passes("acme/app#7", &pr, false)
                && !passes("app#8", &pr, false)
        );
        assert!(
            passes("kind:pr state:open parser", &pr, false)
                && !passes("kind:issue parser", &pr, false)
        );
        assert!(Query::parse("").is_empty() && !Query::parse("x").is_empty());
        assert!(
            passes("nope:x", &pr, false) == false,
            "an unknown qualifier is a word, and no title has it"
        );
    }

    #[test]
    fn the_dropdown_counts_loaded_values_and_checks_what_the_text_names() {
        let a = item("a", "pr", "open", "acme/app", 1, "octo");
        let b = item("b", "pr", "merged", "acme/app", 2, "mona");
        let c = item("c", "issue", "open", "acme/lib", 3, "octo");
        let built = fields(&[&a, &b, &c], "author:octo,ghost kind:pr");
        let by = |key: &str| built.iter().find(|f| f.key == key).unwrap();
        let author: Vec<_> = by("author")
            .values
            .iter()
            .map(|v| (v.value.to_string(), v.count, v.checked))
            .collect();
        assert_eq!(
            author,
            [
                ("ghost".into(), 0, true),
                ("mona".into(), 1, false),
                ("octo".into(), 2, true)
            ],
            "a typed value nobody has still shows"
        );
        assert_eq!(
            by("kind")
                .values
                .iter()
                .map(|v| (v.value.to_string(), v.count, v.checked))
                .collect::<Vec<_>>(),
            [("issue".into(), 1, false), ("pr".into(), 2, true)]
        );
        assert_eq!(by("repo").values.len(), 2);
        assert_eq!(by("state").values.len(), 2);
    }

    #[test]
    fn the_dropdown_writes_tokens_and_counts_filters() {
        assert_eq!((GRAMMAR.toggle)("fix", "author", "octo"), "author:octo fix");
        assert_eq!(
            (GRAMMAR.toggle)("author:octo fix", "author", "mona"),
            "author:octo,mona fix"
        );
        assert_eq!(
            (GRAMMAR.toggle)("author:octo,mona fix", "author", "OCTO"),
            "author:mona fix"
        );
        assert_eq!((GRAMMAR.toggle)("kind:pr", "kind", "pr"), "");
        assert_eq!((GRAMMAR.count)("author:octo kind:pr fix"), 2);
        assert_eq!(GRAMMAR.parts("author:octo nope:x").len(), 3);
    }
}
