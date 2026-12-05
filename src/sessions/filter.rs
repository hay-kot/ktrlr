//! A Code tab's filter: which sessions and terminals its sidebar lists, in
//! the tasks search box's grammar (`tasks_view::query`):
//! `machine:box repo:hay-kot/hive tag:watched status:active kind:session api`.
//! A qualifier takes a comma list (any of them), a leading `-` negates it,
//! and the other words match a session's name. Everything must match.
//! `machine:local` is this computer.

use std::collections::BTreeMap;

use super::Session;
use crate::ui::query_field::{Grammar, shape};
use crate::ui::{FilterField, FilterValue, Icon};

/// The sidebar filter's keys, for `ui::QueryField`. Every key takes a list.
pub static GRAMMAR: Grammar = Grammar { keys: &KEYS, lists: &["machine", "repo", "tag", "status", "kind"], toggle, count: |text| Filter::parse(text).rules.len() };

const KEYS: [&str; 5] = ["machine:", "repo:", "tag:", "status:", "kind:"];
pub const STATUSES: [&str; 4] = ["active", "stopped", "creating", "failed"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    rules: Vec<(bool, Key, Vec<String>)>,
    words: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Machine,
    Repo,
    Tag,
    Status,
    Kind,
}

/// What the Terminals section and the sessions tree each show under a filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Session,
    Terminal,
}

impl Filter {
    pub fn parse(text: &str) -> Filter {
        let mut f = Filter::default();
        for token in text.split_whitespace() {
            let (negated, rest) = token.strip_prefix('-').map_or((false, token), |r| (true, r));
            let key = rest.split_once(':').and_then(|(k, v)| {
                let key = match k.to_ascii_lowercase().as_str() {
                    "machine" => Key::Machine,
                    "repo" => Key::Repo,
                    "tag" => Key::Tag,
                    "status" => Key::Status,
                    "kind" => Key::Kind,
                    _ => return None,
                };
                let values: Vec<String> = v.split(',').filter(|v| !v.is_empty()).map(str::to_lowercase).collect();
                (!values.is_empty()).then_some((key, values))
            });
            match key {
                Some((key, values)) => f.rules.push((negated, key, values)),
                None => f.words.push(token.to_lowercase()),
            }
        }
        f
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.words.is_empty()
    }

    /// Whether the filter lets this kind of row through at all (`kind:`).
    pub fn shows(&self, kind: Kind) -> bool {
        let name = match kind {
            Kind::Session => "session",
            Kind::Terminal => "terminal",
        };
        self.rules.iter().filter(|(_, k, _)| *k == Key::Kind).all(|(neg, _, v)| v.iter().any(|v| v == name) != *neg)
    }

    /// Whether a terminal on `machine` (None: this computer) passes: only
    /// `machine:` and the kind speak to plain terminals.
    pub fn shows_terminal_on(&self, machine: Option<&str>) -> bool {
        self.shows(Kind::Terminal) && self.shows_machine(machine)
    }

    /// Whether something on `machine` (None: this computer) passes the `machine:` terms.
    pub fn shows_machine(&self, machine: Option<&str>) -> bool {
        let here = machine.unwrap_or("local").to_lowercase();
        self.rules.iter().filter(|(_, k, _)| *k == Key::Machine).all(|(neg, _, v)| v.contains(&here) != *neg)
    }

    pub fn matches(&self, s: &Session) -> bool {
        if !self.shows(Kind::Session) || !self.shows_machine(s.machine.as_deref()) {
            return false;
        }
        let status = status(s);
        let repo = s.repo.as_ref().map(|r| r.name.to_lowercase());
        let tags: Vec<String> = s.tags.iter().map(|t| t.to_lowercase()).collect();
        let rules = self.rules.iter().all(|(neg, key, values)| {
            let hit = match key {
                Key::Repo => repo.as_ref().is_some_and(|r| values.iter().any(|v| r == v || r.ends_with(&format!("/{v}")))),
                Key::Tag => values.iter().any(|v| tags.contains(v)),
                Key::Status => values.iter().any(|v| v == status),
                Key::Machine | Key::Kind => return true,
            };
            hit != *neg
        });
        let name = s.name.to_lowercase();
        rules && self.words.iter().all(|w| name.contains(w.as_str()))
    }
}

fn status(s: &Session) -> &'static str {
    if s.stopped {
        return "stopped";
    }
    match &s.note {
        Some(n) if n.failed => "failed",
        Some(n) if n.busy => "creating",
        _ => "active",
    }
}

/// `value` of `key` checked or unchecked, as the Filter dropdown does: a
/// checked value leaves its list (and the token, when it was the last), an
/// unchecked one joins the first list for that key, or a new token goes
/// after the last qualifier so typed words stay at the end.
pub fn toggle(text: &str, key: &str, value: &str) -> String {
    let mut tokens: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    let ours = |t: &str| shape(t).filter(|(neg, k, _)| !neg && k == key).map(|(_, _, v)| v.split(',').filter(|v| !v.is_empty()).map(str::to_owned).collect::<Vec<_>>());
    let checked = tokens.iter().any(|t| ours(t).is_some_and(|vs| vs.iter().any(|v| v.eq_ignore_ascii_case(value))));
    if checked {
        tokens = tokens
            .into_iter()
            .filter_map(|t| match ours(&t) {
                Some(mut vs) => {
                    vs.retain(|v| !v.eq_ignore_ascii_case(value));
                    (!vs.is_empty()).then(|| format!("{key}:{}", vs.join(",")))
                }
                None => Some(t),
            })
            .collect();
    } else if let Some(at) = tokens.iter().position(|t| ours(t).is_some()) {
        tokens[at] = format!("{},{value}", tokens[at]);
    } else {
        let at = tokens.iter().rposition(|t| shape(t).is_some_and(|(_, k, _)| KEYS.iter().any(|known| known.strip_suffix(':') == Some(k.as_str())))).map_or(0, |i| i + 1);
        tokens.insert(at, format!("{key}:{value}"));
    }
    tokens.join(" ")
}

/// The Filter dropdown's fields over `sessions` and the count of plain
/// `terminals`: how many have each value, and which values `text` checks.
/// This computer is always a machine.
pub fn fields(sessions: &[Session], terminals: usize, text: &str) -> Vec<FilterField> {
    let checked = |key: &str, value: &str| typed_values(text, key).iter().any(|v| v.eq_ignore_ascii_case(value));
    let field = |key: &str, label: &str, icon: Icon, counts: BTreeMap<String, usize>| {
        let mut counts = counts;
        for typed in typed_values(text, key) {
            if !counts.keys().any(|k| k.eq_ignore_ascii_case(&typed)) {
                counts.insert(typed, 0);
            }
        }
        let values = counts.into_iter().map(|(v, count)| FilterValue { checked: checked(key, &v), label: v.clone().into(), value: v.into(), icon: None, count }).collect();
        FilterField { key: key.to_owned().into(), label: label.to_owned().into(), icon, values }
    };
    let tally = |of: &dyn Fn(&Session) -> Vec<String>| {
        let mut out = BTreeMap::new();
        for s in sessions {
            for v in of(s) {
                *out.entry(v).or_insert(0) += 1;
            }
        }
        out
    };
    let mut machines = tally(&|s| vec![s.machine.clone().unwrap_or_else(|| "local".into())]);
    machines.entry("local".into()).or_insert(0);
    let mut statuses = tally(&|s| vec![status(s).to_owned()]);
    for s in STATUSES {
        statuses.entry(s.into()).or_insert(0);
    }
    let kinds = BTreeMap::from([("session".to_owned(), sessions.len()), ("terminal".to_owned(), terminals)]);
    vec![
        field("machine", "Machine", Icon::Layers, machines),
        field("repo", "Repository", Icon::GitBranch, tally(&|s| s.repo.iter().map(|r| r.name.clone()).collect())),
        field("tag", "Tag", Icon::Tag, tally(&|s| s.tags.clone())),
        field("status", "Status", Icon::StatusInProgress, statuses),
        field("kind", "Kind", Icon::Terminal, kinds),
    ]
}

/// What a new session from a tab with this filter starts on: the machine it
/// is scoped to when it names one (several or none: this computer), and the
/// first repository it names, as typed.
pub fn new_session_defaults(text: &str) -> (Option<String>, Option<String>) {
    (scoped_machine(text), typed_values(text, "repo").into_iter().next())
}

/// The one machine a filter names: where new things start. None for every machine or several.
pub fn scoped_machine(text: &str) -> Option<String> {
    match scoped_machines(text).as_slice() {
        [one] => Some(one.clone()),
        _ => None,
    }
}

/// The machines a filter's `machine:` terms name, as typed (`local` is this
/// computer). Empty: every machine, the sidebar picker's "All machines".
pub fn scoped_machines(text: &str) -> Vec<String> {
    typed_values(text, "machine")
}

/// `text` with every `machine:` term, negated ones too, replaced by one for
/// `machine`; None drops them, so the filter takes every machine again.
pub fn with_machine(text: &str, machine: Option<&str>) -> String {
    let rest = text.split_whitespace().filter(|t| shape(t).is_none_or(|(_, k, _)| k != "machine"));
    machine.map(|m| format!("machine:{m}")).into_iter().chain(rest.map(str::to_owned)).collect::<Vec<_>>().join(" ")
}

/// The values of every un-negated `key:` token in `text`.
fn typed_values(text: &str, key: &str) -> Vec<String> {
    text.split_whitespace()
        .filter_map(shape)
        .filter(|(neg, k, _)| !neg && k == key)
        .flat_map(|(_, _, v)| v.split(',').filter(|v| !v.is_empty()).map(str::to_owned).collect::<Vec<_>>())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::{Note, Repo};
    use super::*;

    fn session(name: &str, machine: Option<&str>, repo: &str, tags: &[&str]) -> Session {
        Session {
            id: name.into(),
            machine: machine.map(str::to_owned),
            repo: Some(Repo { key: format!("/src/{repo}/.git"), name: repo.into() }),
            name: name.into(),
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            ..Session::default()
        }
    }

    #[test]
    fn qualifiers_narrow_by_machine_repo_tag_status_and_kind() {
        let a = session("api-fix", None, "hay-kot/hive", &["watched"]);
        let b = session("ui", Some("box"), "hay-kot/ktrlr", &[]);
        let mut c = session("web", Some("box"), "hay-kot/hive", &["Watched"]);
        c.stopped = true;
        let shown = |q: &str| [&a, &b, &c].iter().filter(|s| Filter::parse(q).matches(s)).map(|s| s.name.as_str()).collect::<Vec<_>>();
        assert_eq!(shown(""), ["api-fix", "ui", "web"]);
        assert_eq!(shown("machine:box"), ["ui", "web"]);
        assert_eq!(shown("machine:local"), ["api-fix"]);
        assert_eq!(shown("-machine:local"), ["ui", "web"]);
        assert_eq!(shown("repo:hive"), ["api-fix", "web"]);
        assert_eq!(shown("repo:hay-kot/ktrlr,hay-kot/hive machine:box"), ["ui", "web"]);
        assert_eq!(shown("tag:watched"), ["api-fix", "web"]);
        assert_eq!(shown("status:stopped"), ["web"]);
        assert_eq!(shown("-status:stopped fix"), ["api-fix"]);
        assert_eq!(shown("kind:terminal"), Vec::<&str>::new());
        let mut d = a.clone();
        d.note = Some(Note { busy: true, ..Note::default() });
        assert!(Filter::parse("status:creating").matches(&d));
    }

    #[test]
    fn the_machine_picker_swaps_only_the_machine_terms() {
        assert_eq!(with_machine("repo:a/b -machine:local api", Some("box")), "machine:box repo:a/b api");
        assert_eq!(with_machine("machine:box,local tag:x", None), "tag:x");
        assert_eq!(with_machine("", Some("local")), "machine:local");
        assert_eq!(scoped_machines("machine:box tag:x"), ["box"]);
        assert!(scoped_machines("-machine:box tag:x").is_empty(), "a negated machine scopes to no one machine");
        assert!(Filter::parse("machine:box").shows_machine(Some("box")) && !Filter::parse("machine:box").shows_machine(None));
    }

    #[test]
    fn plain_terminals_answer_only_to_machine_and_kind() {
        assert!(Filter::parse("repo:hive tag:x").shows_terminal_on(None));
        assert!(!Filter::parse("kind:session").shows_terminal_on(None));
        assert!(Filter::parse("kind:terminal machine:box").shows_terminal_on(Some("box")));
        assert!(!Filter::parse("machine:box").shows_terminal_on(None));
        assert!(Filter::parse("").is_empty() && !Filter::parse("x").is_empty());
    }

    #[test]
    fn the_dropdown_toggles_values_in_place() {
        assert_eq!(toggle("api", "machine", "box"), "machine:box api");
        assert_eq!(toggle("machine:box api", "machine", "local"), "machine:box,local api");
        assert_eq!(toggle("machine:box,local api", "machine", "BOX"), "machine:local api");
        assert_eq!(toggle("machine:local api", "machine", "local"), "api");
        assert_eq!(toggle("repo:a/b api", "kind", "session"), "repo:a/b kind:session api");
        assert_eq!(toggle("-tag:x", "tag", "y"), "-tag:x tag:y", "a negated token stays as it is");
    }

    #[test]
    fn fields_count_sessions_and_check_what_the_text_names() {
        let a = session("api", None, "hay-kot/hive", &["watched"]);
        let b = session("ui", Some("box"), "hay-kot/ktrlr", &[]);
        let built = fields(&[a, b], 3, "machine:box,ghost tag:watched");
        let by = |key: &str| built.iter().find(|f| f.key == key).unwrap();
        let machine = |v: &str| by("machine").values.iter().find(|x| x.value == v).map(|x| (x.count, x.checked));
        assert_eq!(machine("local"), Some((1, false)));
        assert_eq!(machine("box"), Some((1, true)));
        assert_eq!(machine("ghost"), Some((0, true)), "a typed machine nobody has still shows");
        assert_eq!(by("status").values.len(), 4);
        assert_eq!(by("kind").values.iter().map(|v| v.count).collect::<Vec<_>>(), [2, 3]);
        assert!(by("tag").values.iter().any(|v| v.value == "watched" && v.checked));
        assert_eq!(GRAMMAR.parts("machine:box nope:x").len(), 3);
        assert_eq!((GRAMMAR.count)("machine:box api"), 1);
        assert_eq!(new_session_defaults("-machine:local repo:Hay-Kot/Hive,x api"), (None, Some("Hay-Kot/Hive".into())));
        assert_eq!(new_session_defaults("machine:box"), (Some("box".into()), None));
        assert_eq!(new_session_defaults("machine:box,local"), (None, None), "several machines: this computer");
    }
}
