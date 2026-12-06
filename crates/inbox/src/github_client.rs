//! One GitHub GraphQL client for every github source on a machine, after Hive's feed engine (colonyops/hive#403).
//!
//! Sources that ask the same search share one answer: a search is keyed by its host, text and limit, never by the node that asks.
//! The searches due at one time go out together, two aliases to a request with pages of `PAGE_SIZE`: GitHub times out resolving
//! `statusCheckRollup` for larger batches. An answer stays fresh for as long as the caller says, so a source whose turn comes
//! shortly after another's with the same search costs no request.
//!
//! Nothing here starts a process: the caller passes a transport that sends a `Request` (the daemon runs `gh api graphql`).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::Observation;
use crate::github::{DEFAULT_HOST, NODE_FIELDS, parse_nodes};
use crate::sheet::Github;

/// Items per search page.
pub const PAGE_SIZE: usize = 25;
/// Items per state lookup request.
pub const LOOKUPS_PER_REQUEST: usize = 100;
/// Searches per request.
pub const SEARCHES_PER_REQUEST: usize = 2;
/// An answer no source asked for in this long is dropped.
const FORGET_AFTER: Duration = Duration::from_secs(2 * 24 * 60 * 60);

/// One search as GitHub sees it. Two sources with the same key get the same answer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SearchKey {
    /// None for github.com.
    pub host: Option<String>,
    /// The search text with its whitespace collapsed.
    pub query: String,
    pub limit: usize,
}

impl SearchKey {
    pub fn new(host: Option<&str>, query: &str, limit: usize) -> SearchKey {
        SearchKey { host: host.map(str::to_owned), query: query.split_whitespace().collect::<Vec<_>>().join(" "), limit }
    }

    pub fn of(github: &Github) -> SearchKey {
        SearchKey::new(github.account.as_deref(), &github.query, github.limit)
    }

    fn scope(&self) -> &str {
        self.host.as_deref().unwrap_or(DEFAULT_HOST)
    }

    /// The text GitHub gets: newest updated first, so a limit keeps the most recent items, unless the query picks its own order.
    fn search_text(&self) -> String {
        if self.query.split_whitespace().any(|term| term.starts_with("sort:")) { self.query.clone() } else { format!("{} sort:updated-desc", self.query) }
    }
}

/// A pull request or issue by repository and number, as a lookup asks for it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ItemRef {
    pub owner: String,
    pub name: String,
    pub number: u64,
}

impl ItemRef {
    /// The item an item key `owner/repo#7` names. None for a key of another shape.
    pub fn parse(key_id: &str) -> Option<ItemRef> {
        let (repo, number) = key_id.rsplit_once('#')?;
        let (owner, name) = repo.split_once('/')?;
        (!owner.is_empty() && !name.is_empty()).then_some(())?;
        Some(ItemRef { owner: owner.to_owned(), name: name.to_owned(), number: number.parse().ok()? })
    }
}

/// What a lookup learned: the lowercase state of each item GitHub answered for, None for one it has no state for (deleted, or no
/// access). An item whose request failed has no entry, and `error` says why.
#[derive(Debug, Default, PartialEq)]
pub struct Lookup {
    pub states: HashMap<ItemRef, Option<String>>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Variable {
    String(String),
    Int(u64),
}

/// One GraphQL request to one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub host: Option<String>,
    pub document: String,
    pub variables: Vec<(String, Variable)>,
}

impl Request {
    /// The `gh` arguments that send it: `-f` passes a string variable, `-F` a typed one.
    pub fn gh_args(&self) -> Vec<String> {
        let mut args = vec!["api".to_owned(), "graphql".to_owned()];
        if let Some(host) = &self.host {
            args.extend(["--hostname".to_owned(), host.clone()]);
        }
        args.extend(["-f".to_owned(), format!("query={}", self.document)]);
        for (name, value) in &self.variables {
            match value {
                Variable::String(text) => args.extend(["-f".to_owned(), format!("{name}={text}")]),
                Variable::Int(number) => args.extend(["-F".to_owned(), format!("{name}={number}")]),
            }
        }
        args
    }
}

/// Sends a request and returns the answer's text: an answer with `data` counts even when it also carries errors.
pub type Transport<'a> = dyn FnMut(&Request) -> Result<String, String> + 'a;

struct Cached {
    at: Instant,
    answer: Result<Vec<Observation>, String>,
}

#[derive(Default)]
pub struct Client {
    searches: HashMap<SearchKey, Cached>,
}

impl Client {
    /// Brings each wanted search up to date: one whose answer is older than its `max_age` at `now`, or that has none, is asked again.
    /// Duplicate keys are asked once, with the shortest `max_age` among them. A failed search keeps its error as its answer for the
    /// same time, so the sources that share it do not each ask again.
    pub fn prefetch(&mut self, wanted: &[(SearchKey, Duration)], now: Instant, transport: &mut Transport) {
        self.searches.retain(|_, cached| now.saturating_duration_since(cached.at) < FORGET_AFTER);
        let mut stale: Vec<SearchKey> = Vec::new();
        for (key, _) in wanted {
            let max_age = wanted.iter().filter(|(other, _)| other == key).map(|(_, age)| *age).min().unwrap_or_default();
            let fresh = self.searches.get(key).is_some_and(|cached| now.saturating_duration_since(cached.at) <= max_age);
            if !fresh && !stale.contains(key) {
                stale.push(key.clone());
            }
        }
        let mut hosts: Vec<Option<String>> = Vec::new();
        for key in &stale {
            if !hosts.contains(&key.host) {
                hosts.push(key.host.clone());
            }
        }
        for host in hosts {
            let keys: Vec<SearchKey> = stale.iter().filter(|key| key.host == host).cloned().collect();
            let answers = search_batch(&keys, transport);
            let at = Instant::now();
            for (key, answer) in keys.into_iter().zip(answers) {
                self.searches.insert(key, Cached { at, answer });
            }
        }
    }

    /// The state of each item on one host, asked once per item, `LOOKUPS_PER_REQUEST` to a request.
    pub fn lookup(&mut self, host: Option<&str>, refs: &[ItemRef], transport: &mut Transport) -> Lookup {
        let mut unique: Vec<&ItemRef> = Vec::new();
        for item in refs {
            if !unique.contains(&item) {
                unique.push(item);
            }
        }
        let mut lookup = Lookup::default();
        for chunk in unique.chunks(LOOKUPS_PER_REQUEST) {
            let answer = transport(&lookup_request(host, chunk)).and_then(|text| parse_lookup(&text, chunk.len()));
            match answer {
                Ok(states) => lookup.states.extend(chunk.iter().map(|item| (*item).clone()).zip(states)),
                Err(error) => lookup.error = Some(error),
            }
        }
        lookup
    }

    /// The last answer to a search, if it was ever asked.
    pub fn search(&self, key: &SearchKey) -> Option<Result<Vec<Observation>, String>> {
        self.searches.get(key).map(|cached| cached.answer.clone())
    }
}

/// A search on its way through its pages.
struct Paging {
    items: Vec<Observation>,
    after: Option<String>,
    done: bool,
    error: Option<String>,
}

/// Runs searches on one host: up to `SEARCHES_PER_REQUEST` aliases per request, each page `PAGE_SIZE` items, and the next pages of
/// the searches that have more in further rounds until each reaches its limit. A failed request fails the searches it carried; an
/// error on one alias fails that search only.
fn search_batch(keys: &[SearchKey], transport: &mut Transport) -> Vec<Result<Vec<Observation>, String>> {
    let mut paging: Vec<Paging> = keys.iter().map(|_| Paging { items: Vec::new(), after: None, done: false, error: None }).collect();
    loop {
        let pending: Vec<usize> = (0..keys.len()).filter(|&index| !paging[index].done).collect();
        if pending.is_empty() {
            break;
        }
        for chunk in pending.chunks(SEARCHES_PER_REQUEST) {
            let pages: Vec<(usize, usize)> = chunk.iter().map(|&index| (index, PAGE_SIZE.min(keys[index].limit - paging[index].items.len()))).collect();
            let request = search_request(keys, &paging, &pages);
            let answer = transport(&request).and_then(|text| serde_json::from_str::<Value>(&text).map_err(|e| format!("the answer is not JSON: {e}")));
            for (alias, &(index, first)) in pages.iter().enumerate() {
                let state = &mut paging[index];
                let page = answer.as_ref().map_err(Clone::clone).and_then(|root| alias_page(root, alias));
                match page {
                    Ok((nodes, next)) => {
                        state.items.extend(parse_nodes(&nodes, keys[index].scope()));
                        let full = state.items.len() >= keys[index].limit;
                        state.after = next.filter(|_| !full && nodes.len() >= first);
                        state.done = state.after.is_none();
                    }
                    Err(error) => {
                        state.error = Some(error);
                        state.done = true;
                    }
                }
            }
        }
    }
    paging
        .into_iter()
        .zip(keys)
        .map(|(mut state, key)| match state.error {
            Some(error) => Err(error),
            None => {
                state.items.truncate(key.limit);
                Ok(state.items)
            }
        })
        .collect()
}

fn search_request(keys: &[SearchKey], paging: &[Paging], pages: &[(usize, usize)]) -> Request {
    let mut declarations = Vec::new();
    let mut fields = String::new();
    let mut variables = Vec::new();
    for (alias, &(index, first)) in pages.iter().enumerate() {
        declarations.push(format!("$q{alias}: String!, $after{alias}: String"));
        fields.push_str(&format!(
            "  s{alias}: search(query: $q{alias}, type: ISSUE, first: {first}, after: $after{alias}) {{\n    pageInfo {{ endCursor hasNextPage }}\n    nodes {{\n      {NODE_FIELDS}\n    }}\n  }}\n"
        ));
        variables.push((format!("q{alias}"), Variable::String(keys[index].search_text())));
        if let Some(after) = &paging[index].after {
            variables.push((format!("after{alias}"), Variable::String(after.clone())));
        }
    }
    let host = keys[pages[0].0].host.clone();
    Request { host, document: format!("query({}) {{\n{fields}}}", declarations.join(", ")), variables }
}

/// The nodes of alias `s<alias>` in an answer and the cursor of its next page, if it has one.
fn alias_page(root: &Value, alias: usize) -> Result<(Vec<Value>, Option<String>), String> {
    let name = format!("s{alias}");
    let Some(search) = root.get("data").and_then(|data| data.get(&name)).filter(|search| search.is_object()) else {
        return Err(alias_error(root, &name).unwrap_or_else(|| "the answer has no search results".to_owned()));
    };
    let nodes = search["nodes"].as_array().cloned().unwrap_or_default();
    let next = (search.pointer("/pageInfo/hasNextPage") == Some(&Value::Bool(true))).then(|| search.pointer("/pageInfo/endCursor").and_then(Value::as_str).map(str::to_owned)).flatten();
    Ok((nodes, next))
}

/// The message of the error about `alias`, else of the first error with no path (one about the whole request).
fn alias_error(root: &Value, alias: &str) -> Option<String> {
    let errors = root.get("errors")?.as_array()?;
    let about = |error: &&Value| error.pointer("/path/0").and_then(Value::as_str) == Some(alias);
    let general = |error: &&Value| error.get("path").is_none_or(Value::is_null);
    errors.iter().find(about).or_else(|| errors.iter().find(general)).and_then(|error| error["message"].as_str()).map(str::to_owned)
}

fn lookup_request(host: Option<&str>, refs: &[&ItemRef]) -> Request {
    let mut declarations = Vec::new();
    let mut fields = String::new();
    let mut variables = Vec::new();
    for (alias, item) in refs.iter().enumerate() {
        declarations.push(format!("$o{alias}: String!, $n{alias}: String!, $i{alias}: Int!"));
        fields.push_str(&format!("  a{alias}: repository(owner: $o{alias}, name: $n{alias}) {{ issueOrPullRequest(number: $i{alias}) {{ ... on PullRequest {{ state }} ... on Issue {{ state }} }} }}\n"));
        variables.extend([
            (format!("o{alias}"), Variable::String(item.owner.clone())),
            (format!("n{alias}"), Variable::String(item.name.clone())),
            (format!("i{alias}"), Variable::Int(item.number)),
        ]);
    }
    Request { host: host.map(str::to_owned), document: format!("query({}) {{\n{fields}}}", declarations.join(", ")), variables }
}

/// The lowercase state of each of `count` looked-up items, by alias. An answer with no `data` at all is an error: nothing is known.
fn parse_lookup(answer: &str, count: usize) -> Result<Vec<Option<String>>, String> {
    let root: Value = serde_json::from_str(answer).map_err(|e| format!("the answer is not JSON: {e}"))?;
    let Some(data) = root.get("data").filter(|data| data.is_object()) else {
        return Err(root.pointer("/errors/0/message").and_then(Value::as_str).unwrap_or("the answer has no data").to_owned());
    };
    Ok((0..count).map(|alias| data.pointer(&format!("/a{alias}/issueOrPullRequest/state")).and_then(Value::as_str).map(str::to_lowercase)).collect())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use serde_json::json;

    use super::*;

    fn key(query: &str, limit: usize) -> SearchKey {
        SearchKey::new(None, query, limit)
    }

    fn pr(repo: &str, number: u64) -> Value {
        json!({"__typename": "PullRequest", "number": number, "title": format!("PR {number}"), "url": "u", "state": "OPEN", "updatedAt": "2026-12-05T10:00:00Z", "repository": {"nameWithOwner": repo}})
    }

    /// A GitHub with `total` items for every search, numbered from 1, paged by the cursor `"<offset>"`.
    fn github(requests: &RefCell<Vec<Request>>) -> impl FnMut(&Request) -> Result<String, String> + '_ {
        move |request: &Request| {
            requests.borrow_mut().push(request.clone());
            let mut data = serde_json::Map::new();
            for alias in 0..SEARCHES_PER_REQUEST {
                let Some((_, Variable::String(query))) = request.variables.iter().find(|(name, _)| *name == format!("q{alias}")) else { continue };
                if query.contains("broken") {
                    continue;
                }
                let total: usize = query.split_whitespace().find_map(|term| term.strip_prefix("total:")).and_then(|n| n.parse().ok()).unwrap_or(0);
                let offset: usize = request.variables.iter().find(|(name, _)| *name == format!("after{alias}")).map_or(0, |(_, value)| match value {
                    Variable::String(cursor) => cursor.parse().unwrap(),
                    Variable::Int(_) => unreachable!(),
                });
                let first: usize = request.document.split(&format!("s{alias}: search(")).nth(1).unwrap().split("first: ").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
                let end = total.min(offset + first);
                let nodes: Vec<Value> = (offset..end).map(|n| pr("acme/app", n as u64 + 1)).collect();
                data.insert(format!("s{alias}"), json!({"pageInfo": {"endCursor": end.to_string(), "hasNextPage": end < total}, "nodes": nodes}));
            }
            let errors: Vec<Value> = (0..SEARCHES_PER_REQUEST)
                .filter(|alias| !data.contains_key(&format!("s{alias}")) && request.variables.iter().any(|(name, _)| *name == format!("q{alias}")))
                .map(|alias| json!({"path": [format!("s{alias}")], "message": "Something went wrong"}))
                .collect();
            Ok(json!({"data": data, "errors": errors}).to_string())
        }
    }

    #[test]
    fn identical_searches_go_out_once_and_two_share_a_request() {
        let requests = RefCell::new(Vec::new());
        let mut client = Client::default();
        let now = Instant::now();
        let minute = Duration::from_secs(60);
        let a = key("is:pr total:3", 50);
        let b = key("is:issue  total:2", 50);
        let c = key("assignee:@me total:1", 50);
        client.prefetch(&[(a.clone(), minute), (b.clone(), minute), (a.clone(), minute), (c.clone(), minute)], now, &mut github(&requests));
        let sent = requests.borrow();
        assert_eq!(sent.len(), 2, "three searches, two to a request");
        assert_eq!(sent[0].variables[0], ("q0".to_owned(), Variable::String("is:pr total:3 sort:updated-desc".to_owned())));
        assert_eq!(sent[0].variables[1], ("q1".to_owned(), Variable::String("is:issue total:2 sort:updated-desc".to_owned())), "whitespace collapses");
        assert!(sent[0].document.contains("s1: search(query: $q1, type: ISSUE, first: 25, after: $after1)"), "{}", sent[0].document);
        assert_eq!(client.search(&a).unwrap().unwrap().len(), 3);
        assert_eq!(client.search(&b).unwrap().unwrap().len(), 2);
        assert_eq!(client.search(&c).unwrap().unwrap().len(), 1);
    }

    #[test]
    fn a_fresh_answer_is_reused_and_a_stale_one_asked_again() {
        let requests = RefCell::new(Vec::new());
        let mut client = Client::default();
        let start = Instant::now();
        let a = key("total:1", 50);
        client.prefetch(&[(a.clone(), Duration::from_secs(30))], start, &mut github(&requests));
        client.prefetch(&[(a.clone(), Duration::from_secs(30))], start + Duration::from_secs(20), &mut github(&requests));
        assert_eq!(requests.borrow().len(), 1, "20 s old is fresh for 30 s");
        client.prefetch(&[(a.clone(), Duration::from_secs(30)), (a.clone(), Duration::from_secs(10))], start + Duration::from_secs(20), &mut github(&requests));
        assert_eq!(requests.borrow().len(), 2, "the shortest age among the askers wins");
        client.prefetch(&[(a.clone(), Duration::ZERO)], Instant::now() - Duration::from_millis(1), &mut github(&requests));
        assert_eq!(requests.borrow().len(), 2, "an answer fetched after the tick began is fresh even for age zero");
    }

    #[test]
    fn a_search_pages_up_to_its_limit_and_stops_when_github_has_no_more() {
        let requests = RefCell::new(Vec::new());
        let mut client = Client::default();
        let big = key("total:200", 60);
        let small = key("total:30", 100);
        client.prefetch(&[(big.clone(), Duration::ZERO), (small.clone(), Duration::ZERO)], Instant::now(), &mut github(&requests));
        // Round 1: 25 + 25 in one request; round 2: 25 + the last 5 of `small`; round 3: the last 10 of `big`.
        assert_eq!(requests.borrow().len(), 3);
        assert!(requests.borrow()[2].document.contains("first: 10"), "the last page asks only for what the limit leaves");
        let items = client.search(&big).unwrap().unwrap();
        assert_eq!((items.len(), items[0].key_id.as_str(), items[59].key_id.as_str()), (60, "acme/app#1", "acme/app#60"));
        assert_eq!(client.search(&small).unwrap().unwrap().len(), 30);
    }

    #[test]
    fn an_error_on_one_alias_fails_that_search_only_and_a_failed_request_fails_its_searches() {
        let requests = RefCell::new(Vec::new());
        let mut client = Client::default();
        let good = key("total:1", 50);
        let bad = key("broken", 50);
        client.prefetch(&[(good.clone(), Duration::ZERO), (bad.clone(), Duration::ZERO)], Instant::now(), &mut github(&requests));
        assert_eq!(client.search(&good).unwrap().unwrap().len(), 1);
        assert_eq!(client.search(&bad).unwrap().unwrap_err(), "Something went wrong");

        let mut offline = |_: &Request| Err("gh: HTTP 401: Bad credentials".to_owned());
        let other = key("total:2", 50);
        client.prefetch(&[(other.clone(), Duration::ZERO)], Instant::now(), &mut offline);
        assert_eq!(client.search(&other).unwrap().unwrap_err(), "gh: HTTP 401: Bad credentials");
        assert_eq!(client.search(&key("never asked", 50)), None);
    }

    #[test]
    fn each_host_gets_its_own_requests_and_the_query_keeps_its_own_sort() {
        let requests = RefCell::new(Vec::new());
        let mut client = Client::default();
        let public = key("total:1 sort:created-asc", 50);
        let enterprise = SearchKey::new(Some("git.example.com"), "total:1", 50);
        client.prefetch(&[(public, Duration::ZERO), (enterprise, Duration::ZERO)], Instant::now(), &mut github(&requests));
        let sent = requests.borrow();
        assert_eq!(sent.iter().map(|request| request.host.as_deref()).collect::<Vec<_>>(), [None, Some("git.example.com")]);
        assert_eq!(sent[0].variables[0].1, Variable::String("total:1 sort:created-asc".to_owned()));
    }

    fn item(repo: &str, number: u64) -> ItemRef {
        ItemRef::parse(&format!("{repo}#{number}")).unwrap()
    }

    #[test]
    fn a_lookup_asks_each_item_once_a_hundred_to_a_request_and_reads_the_states_back() {
        let requests = RefCell::new(Vec::new());
        let mut answer = |request: &Request| {
            requests.borrow_mut().push(request.clone());
            let count = request.variables.len() / 3;
            // The first item merged, the second has no state (a deleted repository), the rest are open.
            let data: serde_json::Map<String, Value> = (0..count)
                .map(|alias| {
                    let state = match alias {
                        0 => json!({"issueOrPullRequest": {"state": "MERGED"}}),
                        1 => Value::Null,
                        _ => json!({"issueOrPullRequest": {"state": "OPEN"}}),
                    };
                    (format!("a{alias}"), state)
                })
                .collect();
            Ok(json!({"data": data, "errors": [{"type": "NOT_FOUND", "path": ["a1"], "message": "not found"}]}).to_string())
        };
        let mut refs: Vec<ItemRef> = (1..=250).map(|n| item("acme/app", n)).collect();
        refs.push(item("acme/app", 1));
        let lookup = Client::default().lookup(Some("git.example.com"), &refs, &mut answer);
        let sent = requests.borrow();
        assert_eq!(sent.iter().map(|request| request.variables.len() / 3).collect::<Vec<_>>(), [100, 100, 50], "250 items, the repeat asked once");
        assert_eq!(sent[0].host.as_deref(), Some("git.example.com"));
        assert!(sent[0].document.contains("a1: repository(owner: $o1, name: $n1) { issueOrPullRequest(number: $i1)"), "{}", sent[0].document);
        assert_eq!(sent[0].variables[..3], [("o0".to_owned(), Variable::String("acme".to_owned())), ("n0".to_owned(), Variable::String("app".to_owned())), ("i0".to_owned(), Variable::Int(1))]);
        assert_eq!((lookup.states.len(), lookup.error.clone()), (250, None));
        assert_eq!(lookup.states[&item("acme/app", 1)].as_deref(), Some("merged"));
        assert_eq!(lookup.states[&item("acme/app", 2)], None);
        assert_eq!(lookup.states[&item("acme/app", 3)].as_deref(), Some("open"));
        assert_eq!(lookup.states[&item("acme/app", 102)], None, "each request numbers its aliases from 0");
    }

    #[test]
    fn a_failed_lookup_request_leaves_its_items_unanswered() {
        let mut calls = 0;
        let mut flaky = |_: &Request| {
            calls += 1;
            if calls == 1 { Err("gh: HTTP 502".to_owned()) } else { Ok(json!({"errors": [{"message": "Bad credentials"}]}).to_string()) }
        };
        let refs: Vec<ItemRef> = (1..=150).map(|n| item("acme/app", n)).collect();
        let lookup = Client::default().lookup(None, &refs, &mut flaky);
        assert_eq!((lookup.states.len(), lookup.error.as_deref()), (0, Some("Bad credentials")));
        assert_eq!(ItemRef::parse("acme/app#x"), None);
        assert_eq!(ItemRef::parse("app#7"), None);
        assert_eq!(ItemRef::parse("acme/a\"pp#7").map(|item| item.name), Some("a\"pp".to_owned()), "a variable carries any name");
    }

    #[test]
    fn a_request_becomes_gh_arguments_with_typed_variables() {
        let request = Request { host: Some("git.example.com".to_owned()), document: "query { x }".to_owned(), variables: vec![("q0".to_owned(), Variable::String("is:pr".to_owned())), ("i0".to_owned(), Variable::Int(7))] };
        assert_eq!(request.gh_args(), ["api", "graphql", "--hostname", "git.example.com", "-f", "query=query { x }", "-f", "q0=is:pr", "-F", "i0=7"]);
        assert_eq!(Request { host: None, ..request }.gh_args()[..3], ["api", "graphql", "-f"]);
    }
}
