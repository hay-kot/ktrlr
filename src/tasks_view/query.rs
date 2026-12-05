//! The tasks search box holds the whole filter as text, GitHub style, with
//! Hive's grammar (`cmd/desktop/frontend/src/lib/taskViews.ts`):
//! `repo:hay-kot/ktrlr,hay-kot/hive tag:ui -is:blocked status:open,in_progress parser`.
//! Qualifiers narrow by field, a leading `-` negates one, and the other words
//! match a title or id. Everything must match. A token shaped like a
//! qualifier that this build does not read stays a plain word, so nothing
//! typed is lost.

use serde_json::Value;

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
}

enum Qualifier {
    Condition(Condition),
    Repo(Vec<String>),
}

/// `-key:value` split into its parts, or None for a plain word.
fn shape(token: &str) -> Option<(bool, String, &str)> {
    let (negated, rest) = token.strip_prefix('-').map_or((false, token), |r| (true, r));
    let (key, value) = rest.split_once(':')?;
    (!key.is_empty() && key.chars().all(|c| c.is_ascii_alphabetic()) && !value.is_empty()).then(|| (negated, key.to_ascii_lowercase(), value))
}

fn read(token: &str) -> Option<Qualifier> {
    let (negated, key, value) = shape(token)?;
    let list = |sep: &[char]| value.split(sep).filter(|v| !v.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    match key.as_str() {
        "repo" if !negated => {
            let repos = list(&[',']);
            (!repos.is_empty()).then_some(Qualifier::Repo(repos))
        }
        "tag" => {
            let all = !negated && value.contains('+');
            let values = list(if all { &['+'] } else { &[',', '+'] });
            let op = if negated { TagOp::None } else if all { TagOp::All } else { TagOp::Any };
            (!values.is_empty()).then_some(Qualifier::Condition(Condition::Tag { op, values }))
        }
        "status" => {
            let values = list(&[',']);
            (!values.is_empty() && values.iter().all(|v| STATUSES.contains(&v.as_str()))).then_some(Qualifier::Condition(Condition::Status { negated, values }))
        }
        "type" if !negated && matches!(value, "epic" | "task") => Some(Qualifier::Condition(Condition::Type(value.to_owned()))),
        "is" => match value {
            "blocked" => Some(Qualifier::Condition(Condition::Blocked(!negated))),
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
            Some(Qualifier::Repo(r)) => query.repo.extend(r),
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
            let tags: Vec<String> = item["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_lowercase).collect();
            let has = |v: &String| tags.contains(&v.to_lowercase());
            match op {
                TagOp::All => values.iter().all(has),
                TagOp::Any => values.iter().any(has),
                TagOp::None => !values.iter().any(has),
            }
        }
        Condition::Status { negated, values } => values.iter().any(|v| v == text(item, "status")) != *negated,
        Condition::Assigned(assigned) => !text(item, "session_id").is_empty() == *assigned,
        Condition::Type(kind) => text(item, "type") == kind,
        Condition::Blocked(blocked) => (item["blocked"] == true) == *blocked,
    }
}

impl Query {
    /// Whether a task passes the repo, every qualifier and the search words.
    pub fn matches(&self, item: &Value) -> bool {
        if !self.repo.is_empty() && !self.repo.iter().any(|r| text(item, "repo").eq_ignore_ascii_case(r)) {
            return false;
        }
        let words = self.search.to_lowercase();
        if !words.is_empty() && !text(item, "title").to_lowercase().contains(&words) && !text(item, "id").to_lowercase().contains(&words) {
            return false;
        }
        self.conditions.iter().all(|c| matches_condition(item, c))
    }

    /// How many qualifiers apply, the repo included: the Filter button's count.
    pub fn active_filters(&self) -> usize {
        self.conditions.len() + usize::from(!self.repo.is_empty())
    }

    /// The values the query lists for a list field (repo or tag), as typed, so
    /// the Filter menu can show ones no task has.
    pub fn listed(&self, field: Field) -> Vec<String> {
        match field {
            Field::Repo => self.repo.clone(),
            Field::Tag => self.conditions.iter().filter_map(|c| match c {
                Condition::Tag { op, values } if *op != TagOp::None => Some(values.iter().cloned()),
                _ => None,
            }).flatten().collect(),
            _ => Vec::new(),
        }
    }

    /// Whether the Filter menu shows `value` of `field` as checked.
    pub fn has(&self, field: Field, value: &str) -> bool {
        if field == Field::Repo {
            return self.repo.iter().any(|r| r.eq_ignore_ascii_case(value));
        }
        self.conditions.iter().any(|c| match (field, c) {
            (Field::Tag, Condition::Tag { op, values }) => *op != TagOp::None && values.iter().any(|v| v.eq_ignore_ascii_case(value)),
            (Field::Status, Condition::Status { negated: false, values }) => values.iter().any(|v| v == value),
            (Field::Assignee, Condition::Assigned(a)) => (if *a { "assigned" } else { "unassigned" }) == value,
            (Field::Type, Condition::Type(t)) => t == value,
            (Field::Blocked, Condition::Blocked(b)) => (if *b { "yes" } else { "no" }) == value,
            _ => false,
        })
    }
}

/// The fields the Filter menu edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Repo,
    Tag,
    Status,
    Assignee,
    Type,
    Blocked,
}

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Field::Repo => "repo",
            Field::Tag => "tag",
            Field::Status => "status",
            Field::Assignee => "assignee",
            Field::Type => "type",
            Field::Blocked => "blocked",
        }
    }

    pub fn from_key(key: &str) -> Option<Field> {
        [Field::Repo, Field::Tag, Field::Status, Field::Assignee, Field::Type, Field::Blocked].into_iter().find(|f| f.key() == key)
    }

    fn owns(self, condition: &Condition) -> bool {
        matches!(
            (self, condition),
            (Field::Tag, Condition::Tag { .. }) | (Field::Status, Condition::Status { .. }) | (Field::Assignee, Condition::Assigned(_)) | (Field::Type, Condition::Type(_)) | (Field::Blocked, Condition::Blocked(_))
        )
    }

    fn qualifier(self, value: &str) -> String {
        match self {
            Field::Repo => format!("repo:{value}"),
            Field::Tag => format!("tag:{value}"),
            Field::Status => format!("status:{value}"),
            Field::Assignee => format!("is:{value}"),
            Field::Type => format!("type:{value}"),
            Field::Blocked if value == "no" => "-is:blocked".into(),
            Field::Blocked => "is:blocked".into(),
        }
    }
}

fn qualifier_text(condition: &Condition) -> String {
    match condition {
        Condition::Tag { op, values } => format!("{}tag:{}", if *op == TagOp::None { "-" } else { "" }, values.join(if *op == TagOp::All { "+" } else { "," })),
        Condition::Status { negated, values } => format!("{}status:{}", if *negated { "-" } else { "" }, values.join(",")),
        Condition::Assigned(a) => format!("is:{}", if *a { "assigned" } else { "unassigned" }),
        Condition::Type(t) => format!("type:{t}"),
        Condition::Blocked(b) => format!("{}is:blocked", if *b { "" } else { "-" }),
    }
}

/// A qualifier the menu adds goes after the last qualifier already there, so
/// the words someone typed stay at the end where the caret is.
fn insert(tokens: &mut Vec<String>, qualifier: String) {
    let at = tokens.iter().rposition(|t| read(t).is_some()).map_or(0, |i| i + 1);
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
        Some(Qualifier::Repo(_)) => field == Field::Repo,
        Some(Qualifier::Condition(c)) => field.owns(&c),
        None => false,
    };
    if matches!(field, Field::Tag | Field::Status | Field::Repo) {
        let mut added = false;
        tokens = tokens
            .into_iter()
            .filter_map(|token| {
                let qualifier = read(&token).filter(|_| owned(&token));
                let (mut condition, mut repos) = match qualifier {
                    Some(Qualifier::Condition(condition)) => (Some(condition), None),
                    Some(Qualifier::Repo(repos)) => (None, Some(repos)),
                    None => return Some(token),
                };
                let all_tags = matches!(condition, Some(Condition::Tag { op: TagOp::All, .. }));
                let (negative, values) = match (&mut condition, &mut repos) {
                    (Some(Condition::Tag { op, values }), _) => (*op == TagOp::None, values),
                    (Some(Condition::Status { negated, values }), _) => (*negated, values),
                    (_, Some(repos)) => (false, repos),
                    _ => unreachable!("owned by tag, status or repo"),
                };
                if checked && !negative {
                    values.retain(|v| !v.eq_ignore_ascii_case(value));
                    let empty = values.is_empty();
                    return (!empty).then(|| match (&condition, &repos) {
                        (Some(condition), _) => qualifier_text(condition),
                        (_, Some(repos)) => format!("repo:{}", repos.join(",")),
                        _ => unreachable!(),
                    });
                }
                if !checked && !added && !negative && !all_tags {
                    added = true;
                    values.push(value.to_owned());
                    return Some(match (&condition, &repos) {
                        (Some(condition), _) => qualifier_text(condition),
                        (_, Some(repos)) => format!("repo:{}", repos.join(",")),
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

/// How the search field colors a piece of the query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// `-status:` of a qualifier this build reads.
    Key,
    /// Its values.
    Value,
    /// A token shaped like a qualifier that this build does not read.
    Unknown,
}

fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split(char::is_whitespace).scan(0, |at, word| {
        let start = *at;
        *at += word.len() + 1;
        Some((start, word))
    }).filter(|(_, w)| !w.is_empty())
}

/// The byte ranges of the query's qualifiers, split into key and value, and
/// of tokens whose key it does not know. A known key with a value it cannot
/// read yet (`status:in` while typing) still counts as key and value.
pub fn parts(text: &str) -> Vec<(std::ops::Range<usize>, Part)> {
    let mut out = Vec::new();
    for (start, word) in words(text) {
        let known = shape(word).is_some_and(|(_, key, _)| KEYS.iter().any(|k| k.strip_suffix(':') == Some(key.as_str())));
        if read(word).is_some() || known {
            let colon = start + word.find(':').unwrap_or(0) + 1;
            out.push((start..colon, Part::Key));
            out.push((colon..start + word.len(), Part::Value));
        } else if shape(word).is_some() {
            out.push((start..start + word.len(), Part::Unknown));
        }
    }
    out
}

/// The keys the grammar reads, as they are typed.
pub const KEYS: [&str; 5] = ["status:", "type:", "repo:", "tag:", "is:"];

/// What completes the word at the cursor: the byte range it replaces and
/// what goes there, best first.
#[derive(Debug, PartialEq)]
pub struct Completion {
    pub range: std::ops::Range<usize>,
    pub items: Vec<String>,
}

/// Completions for the word that ends at `cursor`: a key while there is no
/// colon, else values of that key from `values` (a list field completes the
/// part after its last comma). Nothing for a value typed out in full.
pub fn complete(text: &str, cursor: usize, values: impl Fn(&str) -> Vec<String>) -> Option<Completion> {
    let before = text.get(..cursor)?;
    let start = before.rfind(char::is_whitespace).map_or(0, |i| i + 1);
    let word = &before[start..];
    let bare = word.strip_prefix('-').unwrap_or(word);
    let lead = word.len() - bare.len();
    let Some((key, typed)) = bare.split_once(':') else {
        let items: Vec<String> = KEYS.iter().filter(|k| !bare.is_empty() && k.starts_with(&bare.to_ascii_lowercase())).map(|k| (*k).to_owned()).collect();
        return (!items.is_empty()).then(|| Completion { range: start + lead..cursor, items });
    };
    let key = key.to_ascii_lowercase();
    let list = matches!(key.as_str(), "status" | "repo" | "tag");
    let from = if list { typed.rfind([',', '+']).map_or(0, |i| i + 1) } else { 0 };
    let part = typed[from..].to_lowercase();
    let all = values(&key);
    if all.iter().any(|v| v.to_lowercase() == part) {
        return None;
    }
    let (mut prefix, contains): (Vec<String>, Vec<String>) = all.into_iter().filter(|v| v.to_lowercase().contains(&part)).partition(|v| v.to_lowercase().starts_with(&part));
    prefix.extend(contains);
    prefix.truncate(8);
    let at = start + lead + key.len() + 1 + from;
    (!prefix.is_empty()).then(|| Completion { range: at..cursor, items: prefix })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn task(status: &str, tags: &[&str], session: &str) -> Value {
        json!({"id": "hc-abc123", "title": "Parser rework", "status": status, "type": "task", "tags": tags, "session_id": session, "repo": "hay-kot/ktrlr", "blocked": false})
    }

    #[test]
    fn qualifiers_and_words_split() {
        let q = parse("repo:hay-kot/ktrlr tag:ui -is:blocked status:open,in_progress parser nope:x");
        assert_eq!(q.repo, ["hay-kot/ktrlr"]);
        assert_eq!(q.search, "parser nope:x");
        assert_eq!(
            q.conditions,
            [
                Condition::Tag { op: TagOp::Any, values: vec!["ui".into()] },
                Condition::Blocked(false),
                Condition::Status { negated: false, values: vec!["open".into(), "in_progress".into()] }
            ]
        );
        assert_eq!(q.active_filters(), 4);
        assert_eq!(parse("status:bogus").search, "status:bogus", "an unknown status stays a word");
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
        assert_eq!(toggle("repo:a/b parser", Field::Repo, "c/d"), "repo:a/b,c/d parser");
        assert_eq!(toggle("repo:a/b,c/d parser", Field::Repo, "A/B"), "repo:c/d parser");
        assert_eq!(toggle("repo:c/d parser", Field::Repo, "c/d"), "parser");
        assert_eq!(toggle(&toggle(&toggle("x", Field::Repo, "a/b"), Field::Repo, "c/d"), Field::Repo, "c/d"), "repo:a/b x");
        assert_eq!(q.listed(Field::Repo), ["hay-kot/ktrlr", "Other/App"]);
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
        assert_eq!(toggle("parser", Field::Status, "open"), "status:open parser");
        assert_eq!(toggle("status:open parser", Field::Status, "done"), "status:open,done parser");
        assert_eq!(toggle("status:open,done parser", Field::Status, "open"), "status:done parser");
        assert_eq!(toggle("status:done parser", Field::Status, "done"), "parser");
        assert_eq!(toggle("type:task x", Field::Type, "epic"), "type:epic x");
        assert_eq!(toggle("type:epic x", Field::Type, "epic"), "x");
        assert_eq!(toggle("repo:a/b x", Field::Repo, "c/d"), "repo:a/b,c/d x");
        assert_eq!(toggle("", Field::Blocked, "yes"), "is:blocked");
        assert_eq!(toggle("-tag:x", Field::Tag, "y"), "-tag:x tag:y");
    }

    #[test]
    fn query_tokens_split_into_keys_values_and_unknown_keys() {
        let text = "repo:a/b parser -is:blocked nope:x status:in";
        let got: Vec<(&str, Part)> = parts(text).into_iter().map(|(r, p)| (&text[r], p)).collect();
        assert_eq!(got, [("repo:", Part::Key), ("a/b", Part::Value), ("-is:", Part::Key), ("blocked", Part::Value), ("nope:x", Part::Unknown), ("status:", Part::Key), ("in", Part::Value)]);
    }

    #[test]
    fn completion_offers_keys_then_values_after_the_last_comma() {
        let values = |key: &str| match key {
            "status" => STATUSES.iter().map(|s| s.to_string()).collect(),
            "repo" => vec!["hay-kot/ktrlr".into(), "org/repo-042".into()],
            _ => Vec::new(),
        };
        let at = |t: &str| complete(t, t.len(), values);
        assert_eq!(at("parser st"), Some(Completion { range: 7..9, items: vec!["status:".into()] }));
        assert_eq!(at("-st").unwrap().range, 1..3, "the minus stays");
        assert_eq!(at("status:in"), Some(Completion { range: 7..9, items: vec!["in_progress".into()] }));
        assert_eq!(at("status:open,d"), Some(Completion { range: 12..13, items: vec!["done".into(), "cancelled".into()] }), "prefix matches first");
        assert_eq!(at("repo:042").unwrap().items, ["org/repo-042"], "a match inside the value counts");
        assert_eq!(at("status:open"), None, "a value typed out in full");
        assert_eq!(at("parser "), None);
        assert_eq!(complete("status:o rest", 8, values).unwrap().range, 7..8, "completes at the cursor, not the end");
    }
}
