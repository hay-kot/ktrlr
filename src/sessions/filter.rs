//! A Code tab's filter: which sessions and terminals its sidebar lists, in
//! the tasks search box's grammar (`tasks_view::query`):
//! `machine:box repo:hay-kot/hive tag:watched status:active kind:session api`.
//! A qualifier takes a comma list (any of them), a leading `-` negates it,
//! and the other words match a session's name. Everything must match.
//! `machine:local` is this computer.

use super::Session;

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
        self.shows(Kind::Terminal) && self.machine_ok(machine)
    }

    fn machine_ok(&self, machine: Option<&str>) -> bool {
        let here = machine.unwrap_or("local").to_lowercase();
        self.rules.iter().filter(|(_, k, _)| *k == Key::Machine).all(|(neg, _, v)| v.contains(&here) != *neg)
    }

    pub fn matches(&self, s: &Session) -> bool {
        if !self.shows(Kind::Session) || !self.machine_ok(s.machine.as_deref()) {
            return false;
        }
        let status = if s.stopped {
            "stopped"
        } else {
            match &s.note {
                Some(n) if n.failed => "failed",
                Some(n) if n.busy => "creating",
                _ => "active",
            }
        };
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
    fn plain_terminals_answer_only_to_machine_and_kind() {
        assert!(Filter::parse("repo:hive tag:x").shows_terminal_on(None));
        assert!(!Filter::parse("kind:session").shows_terminal_on(None));
        assert!(Filter::parse("kind:terminal machine:box").shows_terminal_on(Some("box")));
        assert!(!Filter::parse("machine:box").shows_terminal_on(None));
        assert!(Filter::parse("").is_empty() && !Filter::parse("x").is_empty());
    }
}
