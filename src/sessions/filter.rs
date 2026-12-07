//! A Code tab's filter: which sessions, chats and terminals its sidebar lists,
//! in the tasks search box's grammar (`tasks_view::query`):
//! `machine:box repo:hay-kot/hive tag:watched status:active kind:session api`.
//! `kind:` also takes `inbox`, for the inboxes of the Inbox panel (an inbox
//! matches `tag:` on its own tags or its folder's, and name words on its title),
//! `workflow`, for the workflows of the Workflows panel (`tag:` on its tags, words on its title),
//! `task`, for the Tasks section's tasks still to do (`repo:` on the task's repo, `tag:` and title words),
//! and `schedule`, for the Schedules section (`tag:` on its tags or its workspace's, words on its name).
//! A chat matches `tag:` on its own tags or its workspace's, as an inbox does on its folder's.
//! A qualifier takes a comma list (any of them), a leading `-` negates it,
//! and the other words match an item's name. Everything must match.
//! `machine:local` is this computer.
//!
//! A qualifier narrows only the kinds that have its field and passes the
//! others through (Hayden, t-cchqy7p5): `repo:` leaves chats and terminals
//! alone, `status:` leaves terminals alone. Showing or hiding a whole kind is
//! `kind:` or the sidebar's section choice, never a side effect of another key.

use std::collections::BTreeMap;

use super::Session;
use crate::ui::query_field::{Grammar, shape};
use crate::ui::{FilterField, FilterValue, Icon};

/// The sidebar filter's keys, for `ui::QueryField`. Every key takes a list.
pub static GRAMMAR: Grammar = Grammar {
    keys: &KEYS,
    lists: &["machine", "repo", "tag", "status", "kind"],
    toggle,
    count: |text| Filter::parse(text).rules.len(),
};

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

/// The kinds of item a Code sidebar lists, as `kind:` names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Session,
    Chat,
    Terminal,
    Inbox,
    Workflow,
    Task,
    Schedule,
    Run,
    Drive,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Session => "session",
            Kind::Chat => "chat",
            Kind::Terminal => "terminal",
            Kind::Inbox => "inbox",
            Kind::Workflow => "workflow",
            Kind::Task => "task",
            Kind::Schedule => "schedule",
            Kind::Run => "run",
            Kind::Drive => "drive",
        }
    }
}

/// One sidebar item as the filter sees it. A field that is None is one the
/// item's kind does not have, so its qualifier passes the item.
struct Item<'a> {
    kind: Kind,
    machine: Option<&'a str>,
    repo: Option<Option<&'a str>>,
    status: Option<&'a str>,
    tags: &'a [String],
    name: &'a str,
}

impl Filter {
    pub fn parse(text: &str) -> Filter {
        let mut f = Filter::default();
        for token in text.split_whitespace() {
            let (negated, rest) = token
                .strip_prefix('-')
                .map_or((false, token), |r| (true, r));
            let key = rest.split_once(':').and_then(|(k, v)| {
                let key = match k.to_ascii_lowercase().as_str() {
                    "machine" => Key::Machine,
                    "repo" => Key::Repo,
                    "tag" => Key::Tag,
                    "status" => Key::Status,
                    "kind" => Key::Kind,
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
        self.rules
            .iter()
            .filter(|(_, k, _)| *k == Key::Kind)
            .all(|(neg, _, v)| v.iter().any(|v| v == kind.name()) != *neg)
    }

    /// Whether a plain terminal on `machine` (None: this computer) with these tags and this name passes.
    pub fn matches_terminal(&self, machine: Option<&str>, tags: &[String], name: &str) -> bool {
        self.passes(&Item {
            kind: Kind::Terminal,
            machine,
            repo: None,
            status: None,
            tags,
            name,
        })
    }

    /// Whether an inbox on `machine` passes. `tags` are its own and its folder's. An inbox has no repository or status, so those qualifiers pass it.
    pub fn matches_inbox(&self, machine: &str, tags: &[String], title: &str) -> bool {
        self.passes(&Item {
            kind: Kind::Inbox,
            machine: Some(machine),
            repo: None,
            status: None,
            tags,
            name: title,
        })
    }

    /// Whether a workflow on `machine` passes. A workflow has no repository or status, so those qualifiers pass it.
    pub fn matches_workflow(&self, machine: &str, tags: &[String], title: &str) -> bool {
        self.passes(&Item {
            kind: Kind::Workflow,
            machine: Some(machine),
            repo: None,
            status: None,
            tags,
            name: title,
        })
    }

    /// Whether a task on `machine` passes. Its repo is the one it names, if any; a task status is not a session's, so `status:` passes it.
    pub fn matches_task(
        &self,
        machine: &str,
        repo: Option<&str>,
        tags: &[String],
        title: &str,
    ) -> bool {
        self.passes(&Item {
            kind: Kind::Task,
            machine: Some(machine),
            repo: Some(repo),
            status: None,
            tags,
            name: title,
        })
    }

    /// Whether a workspace's schedule on `machine` passes. `tags` are its own and its workspace's.
    pub fn matches_schedule(&self, machine: &str, tags: &[String], name: &str) -> bool {
        self.passes(&Item {
            kind: Kind::Schedule,
            machine: Some(machine),
            repo: None,
            status: None,
            tags,
            name,
        })
    }

    /// Whether a run on `machine` passes. `tags` are its own and its session's; `status:` matches its status (`failed`, `running`).
    pub fn matches_run(&self, machine: &str, tags: &[String], status: &str, title: &str) -> bool {
        self.passes(&Item {
            kind: Kind::Run,
            machine: Some(machine),
            repo: None,
            status: Some(status),
            tags,
            name: title,
        })
    }

    /// Whether a Drive document or folder on `machine` passes. `repo` is its project's repository, None for `shared`, `personal` and a workspace's project.
    pub fn matches_drive(
        &self,
        machine: &str,
        repo: Option<&str>,
        tags: &[String],
        name: &str,
    ) -> bool {
        self.passes(&Item {
            kind: Kind::Drive,
            machine: Some(machine),
            repo: Some(repo),
            status: None,
            tags,
            name,
        })
    }

    /// Whether a session or a chat passes, a chat also by its workspace's tags (`inherited`).
    pub fn matches_with(&self, s: &Session, inherited: &[String]) -> bool {
        if inherited.is_empty() {
            return self.matches(s);
        }
        let mut both = s.clone();
        both.tags.extend(inherited.iter().cloned());
        self.matches(&both)
    }

    /// Whether something on `machine` (None: this computer) passes the `machine:` terms.
    pub fn shows_machine(&self, machine: Option<&str>) -> bool {
        let here = machine.unwrap_or("local").to_lowercase();
        self.rules
            .iter()
            .filter(|(_, k, _)| *k == Key::Machine)
            .all(|(neg, _, v)| v.contains(&here) != *neg)
    }

    /// Whether a session or a chat passes. A chat has no repository, so `repo:` passes it.
    pub fn matches(&self, s: &Session) -> bool {
        let kind = if s.chat { Kind::Chat } else { Kind::Session };
        let repo = (!s.chat).then(|| s.repo.as_ref().map(|r| r.name.as_str()));
        self.passes(&Item {
            kind,
            machine: s.machine.as_deref(),
            repo,
            status: Some(status(s)),
            tags: &s.tags,
            name: &s.name,
        })
    }

    fn passes(&self, item: &Item) -> bool {
        if !self.shows(item.kind) || !self.shows_machine(item.machine) {
            return false;
        }
        let rules = self.rules.iter().all(|(neg, key, values)| {
            let hit = match key {
                Key::Repo => match item.repo {
                    None => return true,
                    Some(repo) => repo.map(str::to_lowercase).is_some_and(|r| {
                        values
                            .iter()
                            .any(|v| r == *v || r.ends_with(&format!("/{v}")))
                    }),
                },
                Key::Tag => item.tags.iter().any(|t| values.contains(&t.to_lowercase())),
                Key::Status => match item.status {
                    None => return true,
                    Some(status) => values.iter().any(|v| v == status),
                },
                Key::Machine | Key::Kind => return true,
            };
            hit != *neg
        });
        let name = item.name.to_lowercase();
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
    toggle_among(&KEYS, text, key, value)
}

/// `toggle` for a grammar whose keys are `keys` (colon included): the new token goes after the last of them.
pub fn toggle_among(keys: &[&str], text: &str, key: &str, value: &str) -> String {
    let mut tokens: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    let ours = |t: &str| {
        shape(t)
            .filter(|(neg, k, _)| !neg && k == key)
            .map(|(_, _, v)| {
                v.split(',')
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
    };
    let checked = tokens
        .iter()
        .any(|t| ours(t).is_some_and(|vs| vs.iter().any(|v| v.eq_ignore_ascii_case(value))));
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
        let at = tokens
            .iter()
            .rposition(|t| {
                shape(t).is_some_and(|(_, k, _)| {
                    keys.iter()
                        .any(|known| known.strip_suffix(':') == Some(k.as_str()))
                })
            })
            .map_or(0, |i| i + 1);
        tokens.insert(at, format!("{key}:{value}"));
    }
    tokens.join(" ")
}

/// An inbox, a workflow, a task, a workspace or a schedule as the Filter dropdown counts it: its machine and its own tags.
pub struct InboxFacts {
    pub machine: String,
    pub tags: Vec<String>,
}

/// The Filter dropdown's fields over `sessions` (chats among them), the
/// tags of each plain terminal, and the other sections' items by `kind:` name (an empty name counts the items' machines and
/// tags but is no kind of its own: the workspaces): how many have each value, and which values `text` checks. This computer is
/// always a machine.
pub fn fields(
    sessions: &[Session],
    terminals: &[&[String]],
    others: &[(&str, &[InboxFacts])],
    text: &str,
) -> Vec<FilterField> {
    let checked = |key: &str, value: &str| {
        typed_values(text, key)
            .iter()
            .any(|v| v.eq_ignore_ascii_case(value))
    };
    let field = |key: &str, label: &str, icon: Icon, counts: BTreeMap<String, usize>| {
        let mut counts = counts;
        for typed in typed_values(text, key) {
            if !counts.keys().any(|k| k.eq_ignore_ascii_case(&typed)) {
                counts.insert(typed, 0);
            }
        }
        let values = counts
            .into_iter()
            .map(|(v, count)| FilterValue {
                checked: checked(key, &v),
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
    for inbox in others.iter().flat_map(|(_, items)| items.iter()) {
        *machines.entry(inbox.machine.clone()).or_insert(0) += 1;
    }
    machines.entry("local".into()).or_insert(0);
    let mut statuses = tally(&|s| vec![status(s).to_owned()]);
    for s in STATUSES {
        statuses.entry(s.into()).or_insert(0);
    }
    let chats = sessions.iter().filter(|s| s.chat).count();
    let mut kinds = BTreeMap::from([
        ("session".to_owned(), sessions.len() - chats),
        ("chat".to_owned(), chats),
        ("terminal".to_owned(), terminals.len()),
    ]);
    for (kind, items) in others.iter().filter(|(kind, _)| !kind.is_empty()) {
        *kinds.entry((*kind).to_owned()).or_insert(0) += items.len();
    }
    let mut tags: BTreeMap<String, usize> = BTreeMap::new();
    for tag in sessions
        .iter()
        .flat_map(|s| s.tags.iter())
        .chain(terminals.iter().flat_map(|t| t.iter()))
        .chain(
            others
                .iter()
                .flat_map(|(_, items)| items.iter())
                .flat_map(|i| i.tags.iter()),
        )
    {
        match tags.keys().find(|k| k.eq_ignore_ascii_case(tag)).cloned() {
            Some(known) => *tags.entry(known).or_insert(0) += 1,
            None => {
                tags.insert(tag.clone(), 1);
            }
        }
    }
    vec![
        field("machine", "Machine", Icon::Layers, machines),
        field(
            "repo",
            "Repository",
            Icon::GitBranch,
            tally(&|s| s.repo.iter().map(|r| r.name.clone()).collect()),
        ),
        field("tag", "Tag", Icon::Tag, tags),
        field("status", "Status", Icon::StatusInProgress, statuses),
        field("kind", "Kind", Icon::Terminal, kinds),
    ]
}

/// What a new session from a tab with this filter starts on: the machine it
/// is scoped to when it names one (several or none: this computer), and the
/// first repository it names, as typed.
pub fn new_session_defaults(text: &str) -> (Option<String>, Option<String>) {
    (
        scoped_machine(text),
        typed_values(text, "repo").into_iter().next(),
    )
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
    let rest = text
        .split_whitespace()
        .filter(|t| shape(t).is_none_or(|(_, k, _)| k != "machine"));
    machine
        .map(|m| format!("machine:{m}"))
        .into_iter()
        .chain(rest.map(str::to_owned))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The values of every un-negated `key:` token in `text`.
fn typed_values(text: &str, key: &str) -> Vec<String> {
    text.split_whitespace()
        .filter_map(shape)
        .filter(|(neg, k, _)| !neg && k == key)
        .flat_map(|(_, _, v)| {
            v.split(',')
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::{Note, Repo};
    use super::*;

    /// t-oik7nr6v: page.filter's help listed only two kinds. It names every kind and session status the filter takes.
    #[test]
    fn page_filter_help_names_every_kind_and_status() {
        let help = crate::commands::COMMANDS
            .iter()
            .find(|c| c.name == "page.filter")
            .expect("page.filter")
            .about;
        let kinds = [
            Kind::Session,
            Kind::Chat,
            Kind::Terminal,
            Kind::Inbox,
            Kind::Workflow,
            Kind::Task,
            Kind::Schedule,
            Kind::Run,
            Kind::Drive,
        ];
        for word in kinds.iter().map(|k| k.name()).chain(STATUSES).chain(KEYS) {
            assert!(
                help.contains(word),
                "page.filter's help lacks {word:?}: {help}"
            );
        }
    }

    fn session(name: &str, machine: Option<&str>, repo: &str, tags: &[&str]) -> Session {
        Session {
            id: name.into(),
            machine: machine.map(str::to_owned),
            repo: Some(Repo {
                key: format!("/src/{repo}/.git"),
                name: repo.into(),
            }),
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
        let shown = |q: &str| {
            [&a, &b, &c]
                .iter()
                .filter(|s| Filter::parse(q).matches(s))
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(""), ["api-fix", "ui", "web"]);
        assert_eq!(shown("machine:box"), ["ui", "web"]);
        assert_eq!(shown("machine:local"), ["api-fix"]);
        assert_eq!(shown("-machine:local"), ["ui", "web"]);
        assert_eq!(shown("repo:hive"), ["api-fix", "web"]);
        assert_eq!(
            shown("repo:hay-kot/ktrlr,hay-kot/hive machine:box"),
            ["ui", "web"]
        );
        assert_eq!(shown("tag:watched"), ["api-fix", "web"]);
        assert_eq!(shown("status:stopped"), ["web"]);
        assert_eq!(shown("-status:stopped fix"), ["api-fix"]);
        assert_eq!(shown("kind:terminal"), Vec::<&str>::new());
        let mut d = a.clone();
        d.note = Some(Note {
            busy: true,
            ..Note::default()
        });
        assert!(Filter::parse("status:creating").matches(&d));
    }

    #[test]
    fn the_machine_picker_swaps_only_the_machine_terms() {
        assert_eq!(
            with_machine("repo:a/b -machine:local api", Some("box")),
            "machine:box repo:a/b api"
        );
        assert_eq!(with_machine("machine:box,local tag:x", None), "tag:x");
        assert_eq!(with_machine("", Some("local")), "machine:local");
        assert_eq!(scoped_machines("machine:box tag:x"), ["box"]);
        assert!(
            scoped_machines("-machine:box tag:x").is_empty(),
            "a negated machine scopes to no one machine"
        );
        assert!(
            Filter::parse("machine:box").shows_machine(Some("box"))
                && !Filter::parse("machine:box").shows_machine(None)
        );
    }

    #[test]
    fn a_qualifier_narrows_only_the_kinds_that_have_its_field() {
        let tagged = vec!["Hack".to_owned()];
        let terminal = |q: &str, machine: Option<&str>, tags: &[String]| {
            Filter::parse(q).matches_terminal(machine, tags, "docker logs")
        };
        assert!(
            terminal("repo:hive status:stopped", None, &[]),
            "a terminal has no repository or status"
        );
        assert!(
            terminal("tag:hack", None, &tagged)
                && !terminal("tag:hack", None, &[])
                && !terminal("-tag:hack", None, &tagged)
        );
        assert!(
            terminal("docker", None, &[]) && !terminal("api", None, &[]),
            "words match a terminal's name"
        );
        assert!(
            !terminal("kind:session", None, &[])
                && terminal("kind:terminal machine:box", Some("box"), &[])
        );
        assert!(!terminal("machine:box", None, &[]));

        let mut chat = session("ask", None, "", &["hack"]);
        chat.chat = true;
        chat.repo = None;
        let code = session("api", None, "hay-kot/hive", &["hack"]);
        let outside = Session {
            repo: None,
            ..session("scratch", None, "", &[])
        };
        let shown = |q: &str| {
            [&chat, &code, &outside]
                .iter()
                .filter(|s| Filter::parse(q).matches(s))
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            shown("repo:ktrlr"),
            ["ask"],
            "repo: passes a chat and still narrows a session outside git"
        );
        assert_eq!(shown("tag:hack"), ["ask", "api"]);
        assert_eq!(shown("kind:chat"), ["ask"]);
        assert_eq!(shown("-kind:chat"), ["api", "scratch"]);
        assert!(Filter::parse("").is_empty() && !Filter::parse("x").is_empty());
    }

    #[test]
    fn an_inbox_passes_by_machine_tag_and_title_and_ignores_repo_and_status() {
        let own = vec!["work".to_owned()];
        let inbox = |q: &str, machine: &str, tags: &[String]| {
            Filter::parse(q).matches_inbox(machine, tags, "Review me")
        };
        assert!(
            inbox("repo:hive status:stopped", "local", &[]),
            "an inbox has no repository or status"
        );
        assert!(
            inbox("tag:WORK", "local", &own)
                && !inbox("tag:work", "local", &[])
                && !inbox("-tag:work", "local", &own),
            "tags are its own and its folder's"
        );
        assert!(
            inbox("review", "local", &[]) && !inbox("api", "local", &[]),
            "words match its title"
        );
        assert!(
            inbox("machine:box", "box", &[])
                && !inbox("machine:box", "local", &[])
                && inbox("machine:local", "local", &[])
        );
        assert!(
            inbox("kind:inbox", "local", &[])
                && !inbox("kind:session", "local", &[])
                && !inbox("-kind:inbox", "local", &[])
        );
        let session = session("api", None, "hay-kot/hive", &["work"]);
        assert!(
            !Filter::parse("kind:inbox").matches(&session),
            "kind:inbox leaves sessions out"
        );
        assert!(
            !Filter::parse("kind:inbox").matches_workflow("local", &[], "Review me")
                && !Filter::parse("kind:workflow").matches_inbox("local", &[], "Review me"),
            "each kind: leaves the other panel out"
        );
    }

    #[test]
    fn a_workflow_passes_by_machine_tag_and_title_and_ignores_repo_and_status() {
        let own = vec!["project/demo".to_owned()];
        let workflow = |q: &str, machine: &str, tags: &[String]| {
            Filter::parse(q).matches_workflow(machine, tags, "Triage PRs")
        };
        assert!(
            workflow("repo:hive status:stopped", "local", &[]),
            "a workflow has no repository or status"
        );
        assert!(
            workflow("tag:Project/Demo", "local", &own)
                && !workflow("tag:project/demo", "local", &[])
                && !workflow("-tag:project/demo", "local", &own)
        );
        assert!(
            workflow("triage", "local", &[]) && !workflow("api", "local", &[]),
            "words match its title"
        );
        assert!(workflow("machine:box", "box", &[]) && !workflow("machine:box", "local", &[]));
        assert!(
            workflow("kind:workflow", "local", &[])
                && !workflow("kind:session", "local", &[])
                && !workflow("-kind:workflow", "local", &[])
        );
        let session = session("api", None, "hay-kot/hive", &["project/demo"]);
        assert!(
            !Filter::parse("kind:workflow").matches(&session),
            "kind:workflow leaves sessions out"
        );
        assert!(
            Filter::parse("tag:project/demo").matches(&session),
            "a tag term reaches sessions and workflows alike"
        );
    }

    #[test]
    fn the_dropdown_toggles_values_in_place() {
        assert_eq!(toggle("api", "machine", "box"), "machine:box api");
        assert_eq!(
            toggle("machine:box api", "machine", "local"),
            "machine:box,local api"
        );
        assert_eq!(
            toggle("machine:box,local api", "machine", "BOX"),
            "machine:local api"
        );
        assert_eq!(toggle("machine:local api", "machine", "local"), "api");
        assert_eq!(
            toggle("repo:a/b api", "kind", "session"),
            "repo:a/b kind:session api"
        );
        assert_eq!(
            toggle("-tag:x", "tag", "y"),
            "-tag:x tag:y",
            "a negated token stays as it is"
        );
    }

    #[test]
    fn fields_count_sessions_and_check_what_the_text_names() {
        let a = session("api", None, "hay-kot/hive", &["watched"]);
        let b = session("ui", Some("box"), "hay-kot/ktrlr", &[]);
        let mut chat = session("ask", None, "", &["Watched"]);
        chat.chat = true;
        let inboxes = [InboxFacts {
            machine: "box".into(),
            tags: vec!["Watched".into(), "mail".into()],
        }];
        let workflows = [InboxFacts {
            machine: "local".into(),
            tags: vec!["WATCHED".into(), "flow".into()],
        }];
        let built = fields(
            &[a, b, chat],
            &[&["watched".to_owned()], &[], &["docker".to_owned()]],
            &[
                ("inbox", &inboxes),
                ("workflow", &workflows),
                ("task", &[]),
                (
                    "",
                    &[InboxFacts {
                        machine: "local".into(),
                        tags: vec!["watched".into()],
                    }],
                ),
            ],
            "machine:box,ghost tag:watched",
        );
        let by = |key: &str| built.iter().find(|f| f.key == key).unwrap();
        let machine = |v: &str| {
            by("machine")
                .values
                .iter()
                .find(|x| x.value == v)
                .map(|x| (x.count, x.checked))
        };
        assert_eq!(
            machine("local"),
            Some((4, false)),
            "a workflow and a workspace count for their machine"
        );
        assert_eq!(
            machine("box"),
            Some((2, true)),
            "an inbox counts for its machine"
        );
        assert_eq!(
            machine("ghost"),
            Some((0, true)),
            "a typed machine nobody has still shows"
        );
        assert_eq!(by("status").values.len(), 4);
        assert_eq!(
            by("kind")
                .values
                .iter()
                .map(|v| (v.value.to_string(), v.count))
                .collect::<Vec<_>>(),
            [
                ("chat".into(), 1),
                ("inbox".into(), 1),
                ("session".into(), 2),
                ("task".into(), 0),
                ("terminal".into(), 3),
                ("workflow".into(), 1)
            ]
        );
        let tags: Vec<_> = by("tag")
            .values
            .iter()
            .map(|v| (v.value.to_string(), v.count, v.checked))
            .collect();
        assert_eq!(
            tags,
            [
                ("docker".into(), 1, false),
                ("flow".into(), 1, false),
                ("mail".into(), 1, false),
                ("watched".into(), 6, true)
            ],
            "one tag spelled two ways, from sessions, chats, terminals, inboxes, workflows and workspaces"
        );
        assert_eq!(GRAMMAR.parts("machine:box nope:x").len(), 3);
        assert_eq!((GRAMMAR.count)("machine:box api"), 1);
        assert_eq!(
            new_session_defaults("-machine:local repo:Hay-Kot/Hive,x api"),
            (None, Some("Hay-Kot/Hive".into()))
        );
        assert_eq!(
            new_session_defaults("machine:box"),
            (Some("box".into()), None)
        );
        assert_eq!(
            new_session_defaults("machine:box,local"),
            (None, None),
            "several machines: this computer"
        );
    }
}
