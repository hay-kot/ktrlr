//! The tasks search box holds the whole filter as text, GitHub style, with
//! Hive's grammar (`cmd/desktop/frontend/src/lib/taskViews.ts`):
//! `repo:hay-kot/ktrlr,hay-kot/hive tag:ui -is:blocked status:open,in_progress parser`.
//! Qualifiers narrow by field, a leading `-` negates one, and the other words
//! match a title or id. Everything must match. A token shaped like a
//! qualifier that this build does not read stays a plain word, so nothing
//! typed is lost.

use serde_json::Value;

use crate::daemon::machine_of;
use crate::ui::query_field::{Grammar, shape};

pub const STATUSES: [&str; 4] = ["open", "in_progress", "done", "cancelled"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Condition {
    /// `tag:a,b` (any), `tag:a+b` (all), `-tag:a` (none).
    Tag { op: TagOp, values: Vec<String> },
    /// `status:a,b`, or `-status:a` for none of them.
    Status { negated: bool, values: Vec<String> },
    /// `is:assigned` or `is:unassigned`.
    Assigned(bool),
    /// `type:epic` or `type:task`.
    Type(String),
    /// `is:blocked` or `-is:blocked`.
    Blocked(bool),
    /// `is:archived` shows only archived tasks. Without it the view leaves them out.
    Archived(bool),
    /// `session:<id>`: tasks assigned to that session, named as the app keys sessions
    /// (`s-1` here, `box/s-1` on another machine). A chat's Tasks pane opens on it.
    Session(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagOp {
    Any,
    All,
    None,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub conditions: Vec<Condition>,
    /// The words that are not qualifiers, matched against title and id.
    pub search: String,
    /// `repo:a,b`: any of them, ignoring case.
    pub repo: Vec<String>,
    /// `machine:local,box`: any of them, ignoring case. `local` is this computer.
    pub machine: Vec<String>,
}

enum Qualifier {
    Condition(Condition),
    /// A field that lists values with commas (`repo`, `machine`).
    List(Field, Vec<String>),
}

fn read(token: &str) -> Option<Qualifier> {
    let (negated, key, value) = shape(token)?;
    let list = |sep: &[char]| {
        value
            .split(sep)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    match key.as_str() {
        "repo" if !negated => {
            let repos = list(&[',']);
            (!repos.is_empty()).then_some(Qualifier::List(Field::Repo, repos))
        }
        "machine" if !negated => {
            let machines = list(&[',']);
            (!machines.is_empty()).then_some(Qualifier::List(Field::Machine, machines))
        }
        "tag" => {
            let all = !negated && value.contains('+');
            let values = list(if all { &['+'] } else { &[',', '+'] });
            let op = if negated {
                TagOp::None
            } else if all {
                TagOp::All
            } else {
                TagOp::Any
            };
            (!values.is_empty()).then_some(Qualifier::Condition(Condition::Tag { op, values }))
        }
        "status" => {
            let values = list(&[',']);
            (!values.is_empty() && values.iter().all(|v| STATUSES.contains(&v.as_str())))
                .then_some(Qualifier::Condition(Condition::Status { negated, values }))
        }
        "type" if !negated && matches!(value, "epic" | "task") => {
            Some(Qualifier::Condition(Condition::Type(value.to_owned())))
        }
        "session" if !negated && !value.is_empty() => {
            Some(Qualifier::Condition(Condition::Session(value.to_owned())))
        }
        "is" => match value {
            "blocked" => Some(Qualifier::Condition(Condition::Blocked(!negated))),
            "archived" => Some(Qualifier::Condition(Condition::Archived(!negated))),
            "assigned" => Some(Qualifier::Condition(Condition::Assigned(!negated))),
            "unassigned" => Some(Qualifier::Condition(Condition::Assigned(negated))),
            _ => None,
        },
        _ => None,
    }
}

pub fn parse(text: &str) -> Query {
    let mut query = Query::default();
    let mut words = Vec::new();
    for token in text.split_whitespace() {
        match read(token) {
            Some(Qualifier::Condition(c)) => query.conditions.push(c),
            Some(Qualifier::List(Field::Machine, m)) => query.machine.extend(m),
            Some(Qualifier::List(_, r)) => query.repo.extend(r),
            None => words.push(token),
        }
    }
    query.search = words.join(" ");
    query
}

fn text<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

fn matches_condition(item: &Value, condition: &Condition) -> bool {
    match condition {
        Condition::Tag { op, values } => {
            let tags: Vec<String> = item["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_lowercase)
                .collect();
            let has = |v: &String| tags.contains(&v.to_lowercase());
            match op {
                TagOp::All => values.iter().all(has),
                TagOp::Any => values.iter().any(has),
                TagOp::None => !values.iter().any(has),
            }
        }
        Condition::Status { negated, values } => {
            values.iter().any(|v| v == text(item, "status")) != *negated
        }
        Condition::Assigned(assigned) => !text(item, "session_id").is_empty() == *assigned,
        Condition::Type(kind) => text(item, "type") == kind,
        Condition::Blocked(blocked) => (item["blocked"] == true) == *blocked,
        Condition::Archived(archived) => is_archived(item) == *archived,
        Condition::Session(session) => {
            assigned_session(item).is_some_and(|s| this_computer(&s) == this_computer(session))
        }
    }
}

/// This computer's sessions arrive bare or `local/`-qualified, depending on the path they took.
fn this_computer(id: &str) -> &str {
    id.strip_prefix("local/").unwrap_or(id)
}

/// The app's key for the session a task is assigned to: a task's `session_id`
/// may be bare or `local/`-qualified, and a bare id on another machine's task
/// is that machine's session.
pub fn assigned_session(item: &Value) -> Option<String> {
    let id = text(item, "session_id");
    if id.is_empty() {
        return None;
    }
    let machine = machine_of(item);
    let on = (machine != crate::daemon::LOCAL_MACHINE).then_some(machine);
    Some(crate::mirror::qualify(crate::mirror::local(id, on), on))
}

pub fn is_archived(item: &Value) -> bool {
    item["archived_at"]
        .as_str()
        .is_some_and(|at| !at.is_empty())
}

impl Query {
    /// The session a `session:` qualifier narrows to, if any.
    pub fn session(&self) -> Option<&str> {
        self.conditions.iter().find_map(|c| match c {
            Condition::Session(s) => Some(s.as_str()),
            _ => None,
        })
    }

    /// Whether a task passes the repo, every qualifier and the search words.
    pub fn matches(&self, item: &Value) -> bool {
        if !self.repo.is_empty()
            && !self
                .repo
                .iter()
                .any(|r| text(item, "repo").eq_ignore_ascii_case(r))
        {
            return false;
        }
        if !self.machine.is_empty()
            && !self
                .machine
                .iter()
                .any(|m| machine_of(item).eq_ignore_ascii_case(m))
        {
            return false;
        }
        let words = self.search.to_lowercase();
        if !words.is_empty()
            && !text(item, "title").to_lowercase().contains(&words)
            && !text(item, "id").to_lowercase().contains(&words)
        {
            return false;
        }
        let asks_archived = self
            .conditions
            .iter()
            .any(|c| matches!(c, Condition::Archived(_)));
        if !asks_archived && is_archived(item) {
            return false;
        }
        self.conditions.iter().all(|c| matches_condition(item, c))
    }

    /// How many qualifiers apply, the repo and machine included: the Filter button's count.
    pub fn active_filters(&self) -> usize {
        self.conditions.len()
            + usize::from(!self.repo.is_empty())
            + usize::from(!self.machine.is_empty())
    }

    /// The values the query lists for a list field (repo, machine or tag), as typed, so
    /// the Filter menu can show ones no task has.
    pub fn listed(&self, field: Field) -> Vec<String> {
        match field {
            Field::Repo => self.repo.clone(),
            Field::Machine => self.machine.clone(),
            Field::Tag => self
                .conditions
                .iter()
                .filter_map(|c| match c {
                    Condition::Tag { op, values } if *op != TagOp::None => {
                        Some(values.iter().cloned())
                    }
                    _ => None,
                })
                .flatten()
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Whether the Filter menu shows `value` of `field` as checked.
    pub fn has(&self, field: Field, value: &str) -> bool {
        match field {
            Field::Repo => return self.repo.iter().any(|r| r.eq_ignore_ascii_case(value)),
            Field::Machine => return self.machine.iter().any(|m| m.eq_ignore_ascii_case(value)),
            _ => {}
        }
        self.conditions.iter().any(|c| match (field, c) {
            (Field::Tag, Condition::Tag { op, values }) => {
                *op != TagOp::None && values.iter().any(|v| v.eq_ignore_ascii_case(value))
            }
            (
                Field::Status,
                Condition::Status {
                    negated: false,
                    values,
                },
            ) => values.iter().any(|v| v == value),
            (Field::Assignee, Condition::Assigned(a)) => {
                (if *a { "assigned" } else { "unassigned" }) == value
            }
            (Field::Type, Condition::Type(t)) => t == value,
            (Field::Blocked, Condition::Blocked(b)) => (if *b { "yes" } else { "no" }) == value,
            (Field::Archived, Condition::Archived(true)) => value == "yes",
            _ => false,
        })
    }
}

/// The fields the Filter menu edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Repo,
    Machine,
    Tag,
    Status,
    Assignee,
    Type,
    Blocked,
    Archived,
}

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Field::Repo => "repo",
            Field::Machine => "machine",
            Field::Tag => "tag",
            Field::Status => "status",
            Field::Assignee => "assignee",
            Field::Type => "type",
            Field::Blocked => "blocked",
            Field::Archived => "archived",
        }
    }

    pub fn from_key(key: &str) -> Option<Field> {
        [
            Field::Repo,
            Field::Machine,
            Field::Tag,
            Field::Status,
            Field::Assignee,
            Field::Type,
            Field::Blocked,
            Field::Archived,
        ]
        .into_iter()
        .find(|f| f.key() == key)
    }

    fn owns(self, condition: &Condition) -> bool {
        matches!(
            (self, condition),
            (Field::Tag, Condition::Tag { .. })
                | (Field::Status, Condition::Status { .. })
                | (Field::Assignee, Condition::Assigned(_))
                | (Field::Type, Condition::Type(_))
                | (Field::Blocked, Condition::Blocked(_))
                | (Field::Archived, Condition::Archived(_))
        )
    }

    fn qualifier(self, value: &str) -> String {
        match self {
            Field::Repo => format!("repo:{value}"),
            Field::Machine => format!("machine:{value}"),
            Field::Tag => format!("tag:{value}"),
            Field::Status => format!("status:{value}"),
            Field::Assignee => format!("is:{value}"),
            Field::Type => format!("type:{value}"),
            Field::Blocked if value == "no" => "-is:blocked".into(),
            Field::Blocked => "is:blocked".into(),
            Field::Archived => "is:archived".into(),
        }
    }
}

fn qualifier_text(condition: &Condition) -> String {
    match condition {
        Condition::Tag { op, values } => format!(
            "{}tag:{}",
            if *op == TagOp::None { "-" } else { "" },
            values.join(if *op == TagOp::All { "+" } else { "," })
        ),
        Condition::Status { negated, values } => format!(
            "{}status:{}",
            if *negated { "-" } else { "" },
            values.join(",")
        ),
        Condition::Assigned(a) => format!("is:{}", if *a { "assigned" } else { "unassigned" }),
        Condition::Type(t) => format!("type:{t}"),
        Condition::Blocked(b) => format!("{}is:blocked", if *b { "" } else { "-" }),
        Condition::Archived(a) => format!("{}is:archived", if *a { "" } else { "-" }),
        Condition::Session(s) => format!("session:{s}"),
    }
}

/// A qualifier the menu adds goes after the last qualifier already there, so
/// the words someone typed stay at the end where the caret is.
fn insert(tokens: &mut Vec<String>, qualifier: String) {
    let at = tokens
        .iter()
        .rposition(|t| read(t).is_some())
        .map_or(0, |i| i + 1);
    tokens.insert(at, qualifier);
}

/// The query with `value` of `field` switched, as Hive's Filter menu does: a
/// checked value comes out (with its qualifier when it was the last value),
/// an unchecked one goes in. Repo, tag and status hold a list of values.
/// Assignee, type and blocked hold one value, which a new one replaces.
pub fn toggle(text: &str, field: Field, value: &str) -> String {
    let parsed = parse(text);
    let checked = parsed.has(field, value);
    let mut tokens: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    let owned = |t: &String| match read(t) {
        Some(Qualifier::List(owner, _)) => field == owner,
        Some(Qualifier::Condition(c)) => field.owns(&c),
        None => false,
    };
    if matches!(
        field,
        Field::Tag | Field::Status | Field::Repo | Field::Machine
    ) {
        let mut added = false;
        tokens = tokens
            .into_iter()
            .filter_map(|token| {
                let qualifier = read(&token).filter(|_| owned(&token));
                let (mut condition, mut repos) = match qualifier {
                    Some(Qualifier::Condition(condition)) => (Some(condition), None),
                    Some(Qualifier::List(_, repos)) => (None, Some(repos)),
                    None => return Some(token),
                };
                let all_tags = matches!(condition, Some(Condition::Tag { op: TagOp::All, .. }));
                let (negative, values) = match (&mut condition, &mut repos) {
                    (Some(Condition::Tag { op, values }), _) => (*op == TagOp::None, values),
                    (Some(Condition::Status { negated, values }), _) => (*negated, values),
                    (_, Some(repos)) => (false, repos),
                    _ => unreachable!("owned by tag, status, repo or machine"),
                };
                if checked && !negative {
                    values.retain(|v| !v.eq_ignore_ascii_case(value));
                    let empty = values.is_empty();
                    return (!empty).then(|| match (&condition, &repos) {
                        (Some(condition), _) => qualifier_text(condition),
                        (_, Some(repos)) => format!("{}:{}", field.key(), repos.join(",")),
                        _ => unreachable!(),
                    });
                }
                if !checked && !added && !negative && !all_tags {
                    added = true;
                    values.push(value.to_owned());
                    return Some(match (&condition, &repos) {
                        (Some(condition), _) => qualifier_text(condition),
                        (_, Some(repos)) => format!("{}:{}", field.key(), repos.join(",")),
                        _ => unreachable!(),
                    });
                }
                Some(token)
            })
            .collect();
        if !checked && !added {
            insert(&mut tokens, field.qualifier(value));
        }
        return tokens.join(" ");
    }
    tokens.retain(|t| !owned(t));
    if !checked {
        insert(&mut tokens, field.qualifier(value));
    }
    tokens.join(" ")
}

/// The tasks search box's keys, for `ui::QueryField`.
pub static GRAMMAR: Grammar = Grammar {
    keys: &[
        "status:", "type:", "repo:", "machine:", "tag:", "is:", "session:",
    ],
    lists: &["status", "repo", "machine", "tag"],
    toggle: toggle_key,
    count: |text| parse(text).active_filters(),
};

fn toggle_key(text: &str, key: &str, value: &str) -> String {
    Field::from_key(key).map_or_else(|| text.to_owned(), |field| toggle(text, field, value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::query_field::{Completion, Part};
    use serde_json::json;

    fn task(status: &str, tags: &[&str], session: &str) -> Value {
        json!({"id": "hc-abc123", "title": "Parser rework", "status": status, "type": "task", "tags": tags, "session_id": session, "repo": "hay-kot/ktrlr", "blocked": false})
    }

    #[test]
    fn qualifiers_and_words_split() {
        let q =
            parse("repo:hay-kot/ktrlr tag:ui -is:blocked status:open,in_progress parser nope:x");
        assert_eq!(q.repo, ["hay-kot/ktrlr"]);
        assert_eq!(q.search, "parser nope:x");
        assert_eq!(
            q.conditions,
            [
                Condition::Tag {
                    op: TagOp::Any,
                    values: vec!["ui".into()]
                },
                Condition::Blocked(false),
                Condition::Status {
                    negated: false,
                    values: vec!["open".into(), "in_progress".into()]
                }
            ]
        );
        assert_eq!(q.active_filters(), 4);
        assert_eq!(
            parse("status:bogus").search,
            "status:bogus",
            "an unknown status stays a word"
        );
    }

    #[test]
    fn session_narrows_to_the_tasks_assigned_to_it_on_its_machine() {
        let q = parse("session:c-1 plan");
        assert_eq!(
            (q.session(), q.search.as_str(), q.active_filters()),
            (Some("c-1"), "plan", 1)
        );
        let on = |session: &str, machine: &str| {
            let mut item = task("open", &[], session);
            item["title"] = "plan it".into();
            item["machine"] = machine.into();
            item
        };
        assert!(
            q.matches(&on("c-1", "local")) && q.matches(&on("local/c-1", "local")),
            "a bare or local/ id is this computer's"
        );
        assert!(!q.matches(&on("c-2", "local")) && !q.matches(&on("", "local")));
        assert!(
            !q.matches(&on("c-1", "box")),
            "a bare id on box's task is box's session"
        );
        assert!(
            parse("session:local/c-1").matches(&on("c-1", "local")),
            "either form names this computer's session"
        );
        let remote = parse("session:box/c-1");
        assert!(
            remote.matches(&on("c-1", "box"))
                && remote.matches(&on("box/c-1", "box"))
                && !remote.matches(&on("c-1", "local"))
        );
        assert_eq!(parse("-session:c-1").session(), None, "no negation");
        assert_eq!(
            parse("session:").search,
            "session:",
            "an empty id stays a word"
        );
    }

    #[test]
    fn several_repos_parse_match_and_toggle() {
        let q = parse("repo:hay-kot/ktrlr,Other/App parser");
        assert_eq!(q.repo, ["hay-kot/ktrlr", "Other/App"]);
        assert_eq!(q.active_filters(), 1);
        assert!(q.has(Field::Repo, "other/app"), "membership ignores case");
        assert!(!q.has(Field::Repo, "x/y"));
        assert!(q.matches(&task("open", &[], "")));
        let mut elsewhere = task("open", &[], "");
        elsewhere["repo"] = "OTHER/app".into();
        assert!(q.matches(&elsewhere));
        elsewhere["repo"] = "x/y".into();
        assert!(!q.matches(&elsewhere));
        assert_eq!(parse("repo:").search, "repo:", "an empty list stays a word");

        assert_eq!(toggle("parser", Field::Repo, "a/b"), "repo:a/b parser");
        assert_eq!(
            toggle("repo:a/b parser", Field::Repo, "c/d"),
            "repo:a/b,c/d parser"
        );
        assert_eq!(
            toggle("repo:a/b,c/d parser", Field::Repo, "A/B"),
            "repo:c/d parser"
        );
        assert_eq!(toggle("repo:c/d parser", Field::Repo, "c/d"), "parser");
        assert_eq!(
            toggle(
                &toggle(&toggle("x", Field::Repo, "a/b"), Field::Repo, "c/d"),
                Field::Repo,
                "c/d"
            ),
            "repo:a/b x"
        );
        assert_eq!(q.listed(Field::Repo), ["hay-kot/ktrlr", "Other/App"]);
    }

    #[test]
    fn machines_parse_match_and_toggle() {
        let q = parse("machine:box,LOCAL parser");
        assert_eq!(q.machine, ["box", "LOCAL"]);
        assert_eq!((q.search.as_str(), q.active_filters()), ("parser", 1));
        assert!(q.has(Field::Machine, "Box") && !q.has(Field::Machine, "vps"));
        assert_eq!(q.listed(Field::Machine), ["box", "LOCAL"]);
        let on = |machine: Option<&str>| {
            let mut item = task("open", &[], "");
            if let Some(machine) = machine {
                item["machine"] = machine.into();
            }
            item
        };
        assert!(
            q.matches(&on(None)),
            "a task with no machine is this computer's"
        );
        assert!(q.matches(&on(Some("local"))) && q.matches(&on(Some("BOX"))));
        assert!(!q.matches(&on(Some("vps"))));
        assert!(
            parse("machine:box").matches(&on(Some("box")))
                && !parse("machine:box").matches(&on(None))
        );
        assert!(!parse("machine:local").matches(&on(Some("box"))));
        assert_eq!(
            parse("-machine:box").search,
            "-machine:box",
            "a negated machine stays a word"
        );
        assert_eq!(parse("machine:").search, "machine:");

        assert_eq!(
            toggle("parser", Field::Machine, "box"),
            "machine:box parser"
        );
        assert_eq!(
            toggle("machine:box parser", Field::Machine, "local"),
            "machine:box,local parser"
        );
        assert_eq!(
            toggle("machine:box,local parser", Field::Machine, "BOX"),
            "machine:local parser"
        );
        assert_eq!(
            toggle("machine:local repo:a/b", Field::Machine, "local"),
            "repo:a/b"
        );
        assert_eq!(
            toggle("repo:a/b", Field::Machine, "box"),
            "repo:a/b machine:box",
            "repo and machine edit apart"
        );
        assert_eq!(
            toggle("machine:box repo:a/b", Field::Repo, "c/d"),
            "machine:box repo:a/b,c/d"
        );
        assert_eq!(GRAMMAR.keys.contains(&"machine:"), true);
    }

    #[test]
    fn archived_tasks_show_only_when_the_query_asks_for_them() {
        let mut archived = task("done", &[], "");
        archived["archived_at"] = serde_json::json!("2026-12-01T00:00:00.000000000Z");
        let open = task("open", &[], "");
        assert!(!parse("").matches(&archived) && parse("").matches(&open));
        assert!(parse("is:archived").matches(&archived) && !parse("is:archived").matches(&open));
        assert!(!parse("-is:archived").matches(&archived));
        assert_eq!(toggle("", Field::Archived, "yes"), "is:archived");
        assert!(parse("is:archived").has(Field::Archived, "yes"));
    }

    #[test]
    fn matching_needs_every_part() {
        let item = task("open", &["UI", "gpui"], "s1");
        assert!(parse("parser").matches(&item));
        assert!(parse("abc1").matches(&item), "words match the id too");
        assert!(parse("tag:ui+gpui is:assigned repo:HAY-KOT/ktrlr").matches(&item));
        assert!(!parse("tag:ui+docs").matches(&item));
        assert!(!parse("-tag:gpui").matches(&item));
        assert!(!parse("-status:open").matches(&item));
        assert!(!parse("is:unassigned").matches(&item));
        assert!(!parse("repo:hay-kot/other").matches(&item));
        assert!(!parse("type:epic").matches(&item));
    }

    #[test]
    fn the_filter_menu_toggles_values_in_place() {
        assert_eq!(
            toggle("parser", Field::Status, "open"),
            "status:open parser"
        );
        assert_eq!(
            toggle("status:open parser", Field::Status, "done"),
            "status:open,done parser"
        );
        assert_eq!(
            toggle("status:open,done parser", Field::Status, "open"),
            "status:done parser"
        );
        assert_eq!(
            toggle("status:done parser", Field::Status, "done"),
            "parser"
        );
        assert_eq!(toggle("type:task x", Field::Type, "epic"), "type:epic x");
        assert_eq!(toggle("type:epic x", Field::Type, "epic"), "x");
        assert_eq!(toggle("repo:a/b x", Field::Repo, "c/d"), "repo:a/b,c/d x");
        assert_eq!(toggle("", Field::Blocked, "yes"), "is:blocked");
        assert_eq!(toggle("-tag:x", Field::Tag, "y"), "-tag:x tag:y");
    }

    #[test]
    fn query_tokens_split_into_keys_values_and_unknown_keys() {
        let text = "repo:a/b parser -is:blocked nope:x status:in";
        let got: Vec<(&str, Part)> = GRAMMAR
            .parts(text)
            .into_iter()
            .map(|(r, p)| (&text[r], p))
            .collect();
        assert_eq!(
            got,
            [
                ("repo:", Part::Key),
                ("a/b", Part::Value),
                ("-is:", Part::Key),
                ("blocked", Part::Value),
                ("nope:x", Part::Unknown),
                ("status:", Part::Key),
                ("in", Part::Value)
            ]
        );
    }

    #[test]
    fn completion_offers_keys_then_values_after_the_last_comma() {
        let values = |key: &str| match key {
            "status" => STATUSES.iter().map(|s| s.to_string()).collect(),
            "repo" => vec!["hay-kot/ktrlr".into(), "org/repo-042".into()],
            _ => Vec::new(),
        };
        let at = |t: &str| GRAMMAR.complete(t, t.len(), values);
        assert_eq!(
            at("parser st"),
            Some(Completion {
                range: 7..9,
                items: vec!["status:".into()]
            })
        );
        assert_eq!(at("-st").unwrap().range, 1..3, "the minus stays");
        assert_eq!(
            at("status:in"),
            Some(Completion {
                range: 7..9,
                items: vec!["in_progress".into()]
            })
        );
        assert_eq!(
            at("status:open,d"),
            Some(Completion {
                range: 12..13,
                items: vec!["done".into(), "cancelled".into()]
            }),
            "prefix matches first"
        );
        assert_eq!(
            at("repo:042").unwrap().items,
            ["org/repo-042"],
            "a match inside the value counts"
        );
        assert_eq!(at("status:open"), None, "a value typed out in full");
        assert_eq!(at("parser "), None);
        assert_eq!(
            GRAMMAR.complete("status:o rest", 8, values).unwrap().range,
            7..8,
            "completes at the cursor, not the end"
        );
    }
}
