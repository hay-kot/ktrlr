//! A workflow sheet: one YAML file of nodes and the wires between them.
//!
//! ```yaml
//! name: Work
//! nodes:
//!   - id: my-prs
//!     type: github
//!     query: "is:open is:pr author:@me archived:false"
//!     interval: 1m
//!     pos: [80, 120]
//!   - id: mine
//!     type: inbox
//!     title: My PRs
//! wires:
//!   - { from: my-prs, to: mine }
//! ```
//!
//! Decoding is strict: an unknown key in a node is an error, so a typo never reads as a default.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;
use serde_yaml::{Mapping, Value};

pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 100;
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(60);
pub const MIN_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    /// The file's stem.
    pub id: String,
    pub name: String,
    pub nodes: Vec<Node>,
    pub wires: Vec<Wire>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: String,
    pub pos: Option<[f64; 2]>,
    pub kind: NodeKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum NodeKind {
    Github(Github),
    Inbox(InboxNode),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Github {
    pub query: String,
    pub limit: usize,
    pub interval: Duration,
    /// The GitHub host `gh` is logged in to, for a GitHub Enterprise server. Default: github.com.
    pub account: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InboxNode {
    pub title: String,
    pub folder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wire {
    pub from: String,
    pub to: String,
}

impl Sheet {
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// The address of a node outside its sheet: `<sheet>/<node>`.
    pub fn address(&self, node: &str) -> String {
        format!("{}/{node}", self.id)
    }

    /// The inbox nodes a source node feeds.
    pub fn inboxes_of(&self, source: &str) -> Vec<&Node> {
        self.wires.iter().filter(|wire| wire.from == source).filter_map(|wire| self.node(&wire.to)).collect()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSheet {
    name: Option<String>,
    nodes: Vec<Value>,
    #[serde(default)]
    wires: Vec<RawWire>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWire {
    from: String,
    #[serde(default)]
    out: Option<u32>,
    to: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGithub {
    query: String,
    limit: Option<usize>,
    interval: Option<String>,
    account: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawInbox {
    title: String,
    folder: Option<String>,
}

/// A sheet's id is its file's stem: letters, digits, `-`, `_` and `.`. `local` is taken: a hub that lists the inboxes of another
/// machine rewrites a leading `local/` in ids it forwards, and an inbox address `<sheet>/<node>` must survive that.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id != "local" && !id.starts_with('.') && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Reads `text` as the sheet `id`. The error names the first problem, with the node it is in.
pub fn parse(id: &str, text: &str) -> Result<Sheet, String> {
    if !valid_id(id) {
        return Err(format!("{id:?} is not a sheet name: use letters, digits, '-', '_' and '.' in the file name, and not `local`"));
    }
    let raw: RawSheet = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
    let mut nodes: Vec<Node> = Vec::new();
    for (index, value) in raw.nodes.into_iter().enumerate() {
        let node = parse_node(value).map_err(|e| format!("nodes[{index}]: {e}"))?;
        if nodes.iter().any(|known| known.id == node.id) {
            return Err(format!("nodes[{index}]: two nodes are named {:?}", node.id));
        }
        nodes.push(node);
    }
    let mut wires = Vec::new();
    for (index, wire) in raw.wires.into_iter().enumerate() {
        let find = |name: &str| nodes.iter().find(|node| node.id == name).ok_or_else(|| format!("wires[{index}]: no node {name:?}"));
        let (from, to) = (find(&wire.from)?, find(&wire.to)?);
        if !matches!((&from.kind, &to.kind), (NodeKind::Github(_), NodeKind::Inbox(_))) {
            return Err(format!("wires[{index}]: {} -> {}: a wire goes from a github node to an inbox node", wire.from, wire.to));
        }
        if wire.out.is_some_and(|out| out != 0) {
            return Err(format!("wires[{index}]: a github node has one output, 0"));
        }
        wires.push(Wire { from: wire.from, to: wire.to });
    }
    Ok(Sheet { id: id.to_owned(), name: raw.name.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| id.to_owned()), nodes, wires })
}

fn parse_node(value: Value) -> Result<Node, String> {
    let Value::Mapping(mut fields) = value else { return Err("a node is a mapping with an id and a type".into()) };
    let id = take_string(&mut fields, "id")?.ok_or("a node needs an id")?;
    if !valid_node_id(&id) {
        return Err(format!("{id:?} is not a node id: use letters, digits, '-', '_' and '.'"));
    }
    let kind = take_string(&mut fields, "type")?.ok_or_else(|| format!("node {id:?} needs a type"))?;
    let pos = take(&mut fields, "pos").map(|pos| serde_yaml::from_value::<[f64; 2]>(pos).map_err(|_| format!("node {id:?}: pos is [x, y]"))).transpose()?;
    let rest = Value::Mapping(fields);
    let kind = match kind.as_str() {
        "github" => NodeKind::Github(github(rest).map_err(|e| format!("node {id:?}: {e}"))?),
        "inbox" => NodeKind::Inbox(inbox(rest).map_err(|e| format!("node {id:?}: {e}"))?),
        other => return Err(format!("node {id:?}: {other:?} is not a node type this version reads (github, inbox)")),
    };
    Ok(Node { id, pos, kind })
}

fn valid_node_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn take(fields: &mut Mapping, key: &str) -> Option<Value> {
    fields.remove(key)
}

fn take_string(fields: &mut Mapping, key: &str) -> Result<Option<String>, String> {
    match take(fields, key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(format!("{key} is text")),
    }
}

fn github(rest: Value) -> Result<Github, String> {
    let raw: RawGithub = serde_yaml::from_value(rest).map_err(|e| e.to_string())?;
    if raw.query.trim().is_empty() {
        return Err("query is empty".into());
    }
    let limit = raw.limit.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 || limit > MAX_LIMIT {
        return Err(format!("limit is between 1 and {MAX_LIMIT}"));
    }
    let interval = match raw.interval {
        None => DEFAULT_INTERVAL,
        Some(text) => parse_interval(&text)?,
    };
    if interval < MIN_INTERVAL {
        return Err(format!("interval is at least {} s: GitHub rate limits searches", MIN_INTERVAL.as_secs()));
    }
    let account = raw.account.map(|account| account.trim().to_owned()).filter(|account| !account.is_empty());
    Ok(Github { query: raw.query.trim().to_owned(), limit, interval, account })
}

fn inbox(rest: Value) -> Result<InboxNode, String> {
    let raw: RawInbox = serde_yaml::from_value(rest).map_err(|e| e.to_string())?;
    if raw.title.trim().is_empty() {
        return Err("title is empty".into());
    }
    let folder = raw.folder.map(|f| f.trim().to_owned()).filter(|f| !f.is_empty());
    if folder.as_deref().is_some_and(|f| f.contains('/')) {
        return Err("folder has a '/': a folder is addressed as <machine>/<sheet>/<folder>".into());
    }
    Ok(InboxNode { title: raw.title.trim().to_owned(), folder })
}

/// `90s`, `1m`, `2h` or `1d`.
pub fn parse_interval(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (digits, unit) = text.split_at(split);
    let count: u64 = digits.parse().map_err(|_| format!("interval {text:?} is a number and a unit: 90s, 1m, 2h or 1d"))?;
    let seconds = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return Err(format!("interval {text:?} is a number and a unit: 90s, 1m, 2h or 1d")),
    };
    count.checked_mul(seconds).map(Duration::from_secs).ok_or_else(|| format!("interval {text:?} is too long"))
}

/// The inbox nodes of every sheet by address, for a lookup from an inbox id.
pub fn inboxes<'a>(sheets: impl IntoIterator<Item = &'a Sheet>) -> BTreeMap<String, (&'a Sheet, &'a Node)> {
    let mut found = BTreeMap::new();
    for sheet in sheets {
        for node in sheet.nodes.iter().filter(|node| matches!(node.kind, NodeKind::Inbox(_))) {
            found.insert(sheet.address(&node.id), (sheet, node));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "name: Work\nnodes:\n  - id: my-prs\n    type: github\n    query: \"is:open is:pr author:@me\"\n    interval: 2m\n    limit: 30\n    pos: [80, 120]\n  - id: mine\n    type: inbox\n    title: My PRs\n    folder: Pull requests\nwires:\n  - { from: my-prs, to: mine }\n";

    #[test]
    fn a_sheet_reads_its_nodes_wires_and_defaults() {
        let sheet = parse("work", GOOD).unwrap();
        assert_eq!((sheet.id.as_str(), sheet.name.as_str()), ("work", "Work"));
        let NodeKind::Github(github) = &sheet.nodes[0].kind else { panic!("a github node") };
        assert_eq!((github.limit, github.interval, github.account.as_deref()), (30, Duration::from_secs(120), None));
        assert_eq!(sheet.nodes[0].pos, Some([80.0, 120.0]));
        let NodeKind::Inbox(inbox) = &sheet.nodes[1].kind else { panic!("an inbox node") };
        assert_eq!((inbox.title.as_str(), inbox.folder.as_deref()), ("My PRs", Some("Pull requests")));
        assert_eq!(sheet.inboxes_of("my-prs").len(), 1);

        let bare = parse("w", "nodes:\n  - {id: a, type: github, query: x}\n  - {id: b, type: inbox, title: B}\nwires: [{from: a, to: b}]\n").unwrap();
        assert_eq!(bare.name, "w", "a sheet without a name takes its file's");
        let NodeKind::Github(github) = &bare.nodes[0].kind else { panic!() };
        assert_eq!((github.limit, github.interval), (DEFAULT_LIMIT, DEFAULT_INTERVAL));
    }

    #[test]
    fn what_this_version_does_not_read_is_refused_with_the_place() {
        let cases = [
            ("nodes:\n  - {id: a, type: script}\n", "nodes[0]"),
            ("nodes:\n  - {id: a, type: github, query: x, extra: 1}\n", "extra"),
            ("nodes:\n  - {id: a, type: inbox, title: T, query: x}\n", "query"),
            ("nodes:\n  - {id: a, type: github}\n", "query"),
            ("nodes:\n  - {id: a, type: github, query: x, limit: 101}\n", "limit"),
            ("nodes:\n  - {id: a, type: github, query: x, limit: 0}\n", "limit"),
            ("nodes:\n  - {id: a, type: github, query: x, interval: 30s}\n", "interval"),
            ("nodes:\n  - {id: a, type: github, query: x, interval: soon}\n", "interval"),
            ("nodes:\n  - {id: a, type: github, query: x}\n  - {id: a, type: inbox, title: T}\n", "two nodes"),
            ("nodes:\n  - {id: a/b, type: inbox, title: T}\n", "node id"),
            ("nodes:\n  - {id: a, type: github, query: x}\n  - {id: b, type: inbox, title: T}\nwires: [{from: a, to: c}]\n", "no node \"c\""),
            ("nodes:\n  - {id: a, type: github, query: x}\n  - {id: b, type: inbox, title: T}\nwires: [{from: b, to: a}]\n", "github node to an inbox"),
            ("nodes:\n  - {id: a, type: github, query: x}\n  - {id: b, type: inbox, title: T}\nwires: [{from: a, out: 1, to: b}]\n", "one output"),
            ("nodes: []\nextra: 1\n", "extra"),
            ("nodes: [", "line"),
        ];
        for (text, expect) in cases {
            let error = parse("w", text).unwrap_err();
            assert!(error.contains(expect), "{text:?} gave {error:?}, wanted {expect:?}");
        }
        assert!(parse("local", GOOD).is_err() && parse("a/b", GOOD).is_err() && parse(".x", GOOD).is_err());
    }

    #[test]
    fn intervals_read_a_number_and_a_unit() {
        assert_eq!(parse_interval("90s"), Ok(Duration::from_secs(90)));
        assert_eq!(parse_interval(" 2h "), Ok(Duration::from_secs(7200)));
        assert!(parse_interval("m").is_err() && parse_interval("5").is_err() && parse_interval("1w").is_err());
    }
}
