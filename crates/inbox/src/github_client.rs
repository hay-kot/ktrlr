//! One GitHub GraphQL client for every github source on a machine, after Hive's feed engine (colonyops/hive#403).
//!
//! Sources that ask the same search share one answer: a search is keyed by its host, text and limit, never by the node that asks.
//! The searches due at one time go out together, two aliases to a request with pages of `PAGE_SIZE`: GitHub times out resolving
//! `statusCheckRollup` for larger batches. An answer stays fresh for as long as the caller says, so a source whose turn comes
//! shortly after another's with the same search costs no request.
//!
//! A host that answers with a rate limit pauses: no request goes to it until GitHub's `Retry-After`, else its `X-RateLimit-Reset`
//! when the budget is spent, else a wait that doubles for each limit in a row. A host whose budget falls under a twentieth pauses
//! until its reset too, so the sources never spend the last of a budget that `gh` in terminals and agents also need.
//!
//! Nothing here starts a process: the caller passes a transport that sends a `Request` (the daemon runs `gh api -i graphql`).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::github::{NODE_FIELDS, message, parse_nodes};
use crate::workflow::Github;

/// Items per search page.
pub const PAGE_SIZE: usize = 25;
/// Items per state lookup request.
pub const LOOKUPS_PER_REQUEST: usize = 100;
/// Branches per pull request lookup request: each asks for a few pull requests with their checks.
pub const BRANCHES_PER_REQUEST: usize = 50;
/// The pull requests a branch lookup reads, newest first, to find an open one.
const PULLS_PER_BRANCH: usize = 5;
/// Searches per request.
pub const SEARCHES_PER_REQUEST: usize = 2;
/// An answer no source asked for in this long is dropped.
const FORGET_AFTER: Duration = Duration::from_secs(2 * 24 * 60 * 60);
/// How long a pull request's reviewers and checks stay fresh: moving through a list costs one request per pull request per this.
pub const DETAIL_MAX_AGE: Duration = Duration::from_secs(60);
/// The pause after a rate limit that names no time: doubled for each limit in a row, up to `LONGEST_PAUSE`.
const FIRST_PAUSE: Duration = Duration::from_secs(60);
const LONGEST_PAUSE: Duration = Duration::from_secs(15 * 60);
/// A host pauses until its reset once less than 1/`BUDGET_FLOOR` of its budget is left.
const BUDGET_FLOOR: u64 = 20;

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

/// What `Client::pulls` learned: the message of each pull request GitHub answered for, None for one it has none for (deleted, or no
/// access). One whose request failed has no entry, and `error` says why.
#[derive(Debug, Default, PartialEq)]
pub struct Pulls {
    pub messages: HashMap<ItemRef, Option<Value>>,
    pub error: Option<String>,
}

/// A branch of a repository, whose pull request a lookup asks for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BranchRef {
    pub owner: String,
    pub name: String,
    pub branch: String,
}

/// What a pull request lookup learned: for each branch GitHub answered for, the pull request node (`PULL_FIELDS`) of its open
/// pull request, else of its newest one, or None when it has none. A branch whose request failed has no entry, and `error` says why.
#[derive(Debug, Default, PartialEq)]
pub struct PullLookup {
    pub pulls: HashMap<BranchRef, Option<Value>>,
    pub error: Option<String>,
}

/// What a pull request lookup asks about each pull request.
pub const PULL_FIELDS: &str = "number url state isDraft title additions deletions mergeable headRefOid reviews { totalCount } commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }";

/// One person or team on a pull request's reviewer list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reviewer {
    /// A team's name stands in for its login.
    pub login: String,
    pub state: ReviewState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
    /// A review is asked for and not given. It wins over an earlier review by the same reviewer: a re-request means a new one is due.
    Requested,
}

/// One check run or commit status on a pull request's newest commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    /// Empty when GitHub has none.
    pub url: String,
}

/// In the order checks sort: what needs a look first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Failing,
    Pending,
    Passing,
    Skipped,
}

/// A pull request's reviewers and individual checks, which the poll's search does not carry (`PullRequestDetail`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PullDetail {
    pub reviewers: Vec<Reviewer>,
    /// Failing first, then pending, passing and skipped; GitHub's order within each.
    pub checks: Vec<Check>,
}

/// What `pull_detail` asks about one pull request. It stays out of `NODE_FIELDS`: GitHub times out resolving `statusCheckRollup` for
/// search batches, and one pull request alone is cheap.
const DETAIL_FIELDS: &str = "latestReviews(first: 20) { nodes { author { login } state } } \
reviewRequests(first: 20) { nodes { requestedReviewer { __typename ... on User { login } ... on Team { name } ... on Bot { login } ... on Mannequin { login } } } } \
commits(last: 1) { nodes { commit { statusCheckRollup { contexts(first: 100) { nodes { __typename ... on CheckRun { name status conclusion detailsUrl } ... on StatusContext { context state targetUrl } } } } } } }";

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
    /// The `gh` arguments that send it: `-i` prints the status line and the headers before the body, `-f` passes a string
    /// variable and `-F` a typed one.
    pub fn gh_args(&self) -> Vec<String> {
        let mut args = vec!["api".to_owned(), "-i".to_owned(), "graphql".to_owned()];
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

/// Sends a request and returns what came back: the status line and headers, then a blank line and the body, or the body alone.
/// An error is a request that got no answer at all.
pub type Transport<'a> = dyn FnMut(&Request) -> Result<String, String> + 'a;

struct Cached {
    at: Instant,
    answer: Result<Vec<Value>, String>,
}

struct CachedDetail {
    at: Instant,
    detail: PullDetail,
}

struct Pause {
    until: Instant,
    /// `until` on the wall clock, for people.
    at: jiff::Timestamp,
    reason: String,
}

impl Pause {
    fn message(&self) -> String {
        format!("GitHub rate limit: paused until {} ({})", self.at.round(jiff::Unit::Second).unwrap_or(self.at), self.reason)
    }
}

#[derive(Default)]
struct HostState {
    pause: Option<Pause>,
    /// Rate limits in a row with no time of their own.
    strikes: u32,
}

#[derive(Default)]
pub struct Client {
    searches: HashMap<SearchKey, Cached>,
    details: HashMap<(Option<String>, ItemRef), CachedDetail>,
    hosts: HashMap<Option<String>, HostState>,
    /// The pauses that began since `take_new_pauses`, as messages.
    new_pauses: Vec<String>,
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
            let answers = {
                let (state, new_pauses) = (self.hosts.entry(host.clone()).or_default(), &mut self.new_pauses);
                search_batch(&keys, &mut |request: &Request| send(state, new_pauses, request, now, transport))
            };
            let at = Instant::now();
            let paused = self.paused(&host, now).is_some();
            for (key, answer) in keys.into_iter().zip(answers) {
                // A search the pause stopped keeps its last answer: the pause is not GitHub's answer to it.
                if answer.is_ok() || !paused {
                    self.searches.insert(key, Cached { at, answer });
                }
            }
        }
    }

    /// The pull request of each branch on one host, asked once per branch, `BRANCHES_PER_REQUEST` to a request. Like `gh pr view
    /// <branch>`, an open pull request wins over a newer closed or merged one.
    pub fn pull_requests(&mut self, host: Option<&str>, branches: &[BranchRef], transport: &mut Transport) -> PullLookup {
        let mut unique: Vec<&BranchRef> = Vec::new();
        for branch in branches {
            if !unique.contains(&branch) {
                unique.push(branch);
            }
        }
        let mut lookup = PullLookup::default();
        let now = Instant::now();
        let state = self.hosts.entry(host.map(str::to_owned)).or_default();
        for chunk in unique.chunks(BRANCHES_PER_REQUEST) {
            match send(state, &mut self.new_pauses, &pulls_request(host, chunk), now, transport) {
                Ok(root) => lookup.pulls.extend(chunk.iter().enumerate().map(|(alias, branch)| ((*branch).clone(), branch_pull(&root, alias)))),
                Err(error) => lookup.error = Some(error),
            }
        }
        lookup
    }

    /// The reviewers and checks of one pull request, from the last answer if it is no older than `max_age` at `now`, else asked
    /// again. Only an answer is kept: a failure is asked again by the next call, unless the host is paused.
    pub fn pull_detail(&mut self, host: Option<&str>, item: &ItemRef, max_age: Duration, now: Instant, transport: &mut Transport) -> Result<PullDetail, String> {
        self.details.retain(|_, cached| now.saturating_duration_since(cached.at) < FORGET_AFTER);
        let key = (host.map(str::to_owned), item.clone());
        if let Some(cached) = self.details.get(&key).filter(|cached| now.saturating_duration_since(cached.at) <= max_age) {
            return Ok(cached.detail.clone());
        }
        let state = self.hosts.entry(key.0.clone()).or_default();
        let root = send(state, &mut self.new_pauses, &detail_request(host, item), now, transport)?;
        let detail = parse_detail(&root)?;
        self.details.insert(key, CachedDetail { at: Instant::now().max(now), detail: detail.clone() });
        Ok(detail)
    }

    /// The answer to a search as of `now`: the last one if it is no older than `max_age`, else the pause that keeps the host from
    /// asking, else the last answer, if the search was ever asked.
    pub fn answer(&self, key: &SearchKey, max_age: Duration, now: Instant) -> Result<Vec<Value>, String> {
        let cached = self.searches.get(key);
        if let Some(cached) = cached.filter(|cached| now.saturating_duration_since(cached.at) <= max_age) {
            return cached.answer.clone();
        }
        if let Some(pause) = self.paused(&key.host, now) {
            return Err(pause.message());
        }
        cached.map_or_else(|| Err("the search was not asked".to_owned()), |cached| cached.answer.clone())
    }

    /// The pauses that began since the last call, as messages, each once.
    pub fn take_new_pauses(&mut self) -> Vec<String> {
        std::mem::take(&mut self.new_pauses)
    }

    fn paused(&self, host: &Option<String>, now: Instant) -> Option<&Pause> {
        self.hosts.get(host)?.pause.as_ref().filter(|pause| now < pause.until)
    }

    /// What a search would say of each pull request on one host, `PAGE_SIZE` to a request: each asks for its checks.
    pub fn pulls(&mut self, host: Option<&str>, refs: &[ItemRef], transport: &mut Transport) -> Pulls {
        let mut pulls = Pulls::default();
        let now = Instant::now();
        let state = self.hosts.entry(host.map(str::to_owned)).or_default();
        for chunk in refs.chunks(PAGE_SIZE) {
            let asked: Vec<&ItemRef> = chunk.iter().collect();
            match send(state, &mut self.new_pauses, &items_request(host, &asked, NODE_FIELDS), now, transport) {
                Ok(root) => pulls.messages.extend(chunk.iter().enumerate().map(|(alias, item)| {
                    let node = &root["data"][format!("a{alias}")]["issueOrPullRequest"];
                    (item.clone(), message(node).filter(|message| message["kind"] == "pr"))
                })),
                Err(error) => pulls.error = Some(error),
            }
        }
        pulls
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
        let now = Instant::now();
        let state = self.hosts.entry(host.map(str::to_owned)).or_default();
        for chunk in unique.chunks(LOOKUPS_PER_REQUEST) {
            let answer = send(state, &mut self.new_pauses, &items_request(host, chunk, STATE_FIELDS), now, transport).map(|root| parse_lookup(&root, chunk.len()));
            match answer {
                Ok(states) => lookup.states.extend(chunk.iter().map(|item| (*item).clone()).zip(states)),
                Err(error) => lookup.error = Some(error),
            }
        }
        lookup
    }
}

/// Sends one request to a host unless it is paused, and reads the answer: the parsed body when it has `data`, whatever errors come
/// with it (a search that matches an item in an organization that enforces SAML SSO gets an error for that one node). A rate limit
/// pauses the host; a budget under the floor pauses it until its reset, after this answer.
fn send(state: &mut HostState, new_pauses: &mut Vec<String>, request: &Request, now: Instant, transport: &mut Transport) -> Result<Value, String> {
    if let Some(pause) = state.pause.as_ref().filter(|pause| now < pause.until) {
        return Err(pause.message());
    }
    state.pause = None;
    let text = transport(request)?;
    let response = Response::parse(&text);
    let root: Option<Value> = serde_json::from_str(response.body).ok();
    if let Some(reason) = rate_limited(&response, root.as_ref()) {
        let backoff = FIRST_PAUSE.saturating_mul(1 << state.strikes.min(4)).min(LONGEST_PAUSE);
        let wait = response.retry_after().or_else(|| (response.header("x-ratelimit-remaining") == Some("0")).then(|| response.until_reset()).flatten());
        if wait.is_none() {
            state.strikes += 1;
        }
        let pause = pause_for(wait.unwrap_or(backoff), reason);
        let message = pause.message();
        new_pauses.push(message.clone());
        state.pause = Some(pause);
        return Err(message);
    }
    let root = match root {
        Some(root) if root.get("data").is_some_and(Value::is_object) => root,
        other => return Err(error_message(&response, other.as_ref())),
    };
    state.strikes = 0;
    let budget = response.header("x-ratelimit-remaining").zip(response.header("x-ratelimit-limit")).and_then(|(remaining, limit)| Some((remaining.parse::<u64>().ok()?, limit.parse::<u64>().ok()?)));
    if let Some((remaining, limit)) = budget
        && remaining.saturating_mul(BUDGET_FLOOR) < limit
        && let Some(wait) = response.until_reset()
    {
        let pause = pause_for(wait, format!("{remaining} of {limit} points left"));
        new_pauses.push(pause.message());
        state.pause = Some(pause);
    }
    Ok(root)
}

fn pause_for(wait: Duration, reason: String) -> Pause {
    let at = jiff::Timestamp::now().checked_add(wait).unwrap_or(jiff::Timestamp::MAX);
    Pause { until: Instant::now() + wait, at, reason }
}

/// Why GitHub refused a request for its rate, if it did: a 429, a 403 that names the rate (a spent budget, a `Retry-After`, or the
/// words in its message: the secondary limits), or a GraphQL `RATE_LIMITED` error.
fn rate_limited(response: &Response, root: Option<&Value>) -> Option<String> {
    let graphql =
        root.and_then(|root| root.get("errors")?.as_array()?.iter().find(|error| error["type"] == "RATE_LIMITED")).map(|error| error["message"].as_str().unwrap_or("rate limited").to_owned());
    if graphql.is_some() {
        return graphql;
    }
    let refused = match response.status {
        Some(429) => true,
        Some(403) => response.header("x-ratelimit-remaining") == Some("0") || response.header("retry-after").is_some() || response.body.to_lowercase().contains("rate limit"),
        _ => false,
    };
    refused.then(|| error_message(response, root))
}

/// What an answer without data says went wrong.
fn error_message(response: &Response, root: Option<&Value>) -> String {
    let message = root.and_then(|root| root.pointer("/errors/0/message").or_else(|| root.get("message"))).and_then(Value::as_str);
    match (message, response.status) {
        (Some(message), _) => message.to_owned(),
        (None, Some(status)) => format!("HTTP {status}"),
        (None, None) if response.body.trim().is_empty() => "the answer is empty".to_owned(),
        (None, None) => "the answer is not JSON".to_owned(),
    }
}

/// What `gh api -i` printed: the status and headers, when it printed them, and the body.
struct Response<'a> {
    status: Option<u16>,
    /// Lowercase names.
    headers: Vec<(String, &'a str)>,
    body: &'a str,
}

impl<'a> Response<'a> {
    fn parse(text: &'a str) -> Response<'a> {
        if !text.starts_with("HTTP/") {
            return Response { status: None, headers: Vec::new(), body: text };
        }
        let (head, body) = text.split_once("\r\n\r\n").or_else(|| text.split_once("\n\n")).unwrap_or((text, ""));
        let mut lines = head.lines();
        let status = lines.next().and_then(|line| line.split_whitespace().nth(1)).and_then(|code| code.parse().ok());
        let headers = lines.filter_map(|line| line.split_once(':')).map(|(name, value)| (name.trim().to_lowercase(), value.trim())).collect();
        Response { status, headers, body }
    }

    fn header(&self, name: &str) -> Option<&'a str> {
        self.headers.iter().find(|(known, _)| known == name).map(|(_, value)| *value)
    }

    fn retry_after(&self) -> Option<Duration> {
        self.header("retry-after")?.parse().ok().map(Duration::from_secs)
    }

    /// The time until `X-RateLimit-Reset`, if it is still to come.
    fn until_reset(&self) -> Option<Duration> {
        let reset: i64 = self.header("x-ratelimit-reset")?.parse().ok()?;
        let left = reset - jiff::Timestamp::now().as_second();
        (left > 0).then(|| Duration::from_secs(left.unsigned_abs()))
    }
}

/// A search on its way through its pages.
struct Paging {
    items: Vec<Value>,
    after: Option<String>,
    done: bool,
    error: Option<String>,
}

/// Runs searches on one host: up to `SEARCHES_PER_REQUEST` aliases per request, each page `PAGE_SIZE` items, and the next pages of
/// the searches that have more in further rounds until each reaches its limit. A failed request fails the searches it carried; an
/// error on one alias fails that search only.
fn search_batch(keys: &[SearchKey], send: &mut dyn FnMut(&Request) -> Result<Value, String>) -> Vec<Result<Vec<Value>, String>> {
    let mut paging: Vec<Paging> = keys.iter().map(|_| Paging { items: Vec::new(), after: None, done: false, error: None }).collect();
    loop {
        let pending: Vec<usize> = (0..keys.len()).filter(|&index| !paging[index].done).collect();
        if pending.is_empty() {
            break;
        }
        for chunk in pending.chunks(SEARCHES_PER_REQUEST) {
            let pages: Vec<(usize, usize)> = chunk.iter().map(|&index| (index, PAGE_SIZE.min(keys[index].limit - paging[index].items.len()))).collect();
            let request = search_request(keys, &paging, &pages);
            let answer = send(&request);
            for (alias, &(index, first)) in pages.iter().enumerate() {
                let state = &mut paging[index];
                let page = answer.as_ref().map_err(Clone::clone).and_then(|root| alias_page(root, alias));
                match page {
                    Ok((nodes, next)) => {
                        state.items.extend(parse_nodes(&nodes));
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

/// What a state lookup asks of each item.
const STATE_FIELDS: &str = "... on PullRequest { state } ... on Issue { state }";

fn items_request(host: Option<&str>, refs: &[&ItemRef], ask: &str) -> Request {
    let mut declarations = Vec::new();
    let mut fields = String::new();
    let mut variables = Vec::new();
    for (alias, item) in refs.iter().enumerate() {
        declarations.push(format!("$o{alias}: String!, $n{alias}: String!, $i{alias}: Int!"));
        fields.push_str(&format!("  a{alias}: repository(owner: $o{alias}, name: $n{alias}) {{ issueOrPullRequest(number: $i{alias}) {{ {ask} }} }}\n"));
        variables.extend([(format!("o{alias}"), Variable::String(item.owner.clone())), (format!("n{alias}"), Variable::String(item.name.clone())), (format!("i{alias}"), Variable::Int(item.number))]);
    }
    Request { host: host.map(str::to_owned), document: format!("query({}) {{\n{fields}}}", declarations.join(", ")), variables }
}

fn pulls_request(host: Option<&str>, branches: &[&BranchRef]) -> Request {
    let mut declarations = Vec::new();
    let mut fields = String::new();
    let mut variables = Vec::new();
    for (alias, branch) in branches.iter().enumerate() {
        declarations.push(format!("$o{alias}: String!, $n{alias}: String!, $b{alias}: String!"));
        fields.push_str(&format!(
            "  p{alias}: repository(owner: $o{alias}, name: $n{alias}) {{ pullRequests(headRefName: $b{alias}, first: {PULLS_PER_BRANCH}, orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ {PULL_FIELDS} }} }} }}\n"
        ));
        variables.extend([
            (format!("o{alias}"), Variable::String(branch.owner.clone())),
            (format!("n{alias}"), Variable::String(branch.name.clone())),
            (format!("b{alias}"), Variable::String(branch.branch.clone())),
        ]);
    }
    Request { host: host.map(str::to_owned), document: format!("query({}) {{\n{fields}}}", declarations.join(", ")), variables }
}

/// The pull request node of alias `p<alias>`: the first open one, else the newest. None for a branch with none, and for a
/// repository GitHub has no answer for.
fn branch_pull(root: &Value, alias: usize) -> Option<Value> {
    let nodes = root["data"].pointer(&format!("/p{alias}/pullRequests/nodes"))?.as_array()?;
    nodes.iter().find(|node| node["state"] == "OPEN").or_else(|| nodes.first()).filter(|node| node.is_object()).cloned()
}

fn detail_request(host: Option<&str>, item: &ItemRef) -> Request {
    Request {
        host: host.map(str::to_owned),
        document: format!("query($o: String!, $n: String!, $i: Int!) {{\n  repository(owner: $o, name: $n) {{ pullRequest(number: $i) {{ {DETAIL_FIELDS} }} }}\n}}"),
        variables: vec![("o".to_owned(), Variable::String(item.owner.clone())), ("n".to_owned(), Variable::String(item.name.clone())), ("i".to_owned(), Variable::Int(item.number))],
    }
}

fn parse_detail(root: &Value) -> Result<PullDetail, String> {
    let Some(pull) = root.pointer("/data/repository/pullRequest").filter(|pull| pull.is_object()) else {
        let message = root.pointer("/errors/0/message").and_then(Value::as_str);
        return Err(message.unwrap_or("GitHub has no such pull request").to_owned());
    };
    Ok(PullDetail { reviewers: parse_reviewers(pull), checks: parse_checks(pull) })
}

fn parse_reviewers(pull: &Value) -> Vec<Reviewer> {
    let nodes = |path: &str| pull.pointer(path).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut reviewers: Vec<Reviewer> = nodes("/latestReviews/nodes")
        .iter()
        .filter_map(|review| {
            let state = match review["state"].as_str()? {
                "APPROVED" => ReviewState::Approved,
                "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
                "COMMENTED" => ReviewState::Commented,
                "DISMISSED" => ReviewState::Dismissed,
                _ => return None,
            };
            Some(Reviewer { login: review.pointer("/author/login")?.as_str()?.to_owned(), state })
        })
        .collect();
    for request in nodes("/reviewRequests/nodes") {
        let who = &request["requestedReviewer"];
        let login = if who["__typename"] == "Team" { who["name"].as_str() } else { who["login"].as_str() };
        let Some(login) = login else { continue };
        match reviewers.iter_mut().find(|known| known.login == login) {
            Some(known) => known.state = ReviewState::Requested,
            None => reviewers.push(Reviewer { login: login.to_owned(), state: ReviewState::Requested }),
        }
    }
    reviewers
}

fn parse_checks(pull: &Value) -> Vec<Check> {
    let contexts = pull.pointer("/commits/nodes/0/commit/statusCheckRollup/contexts/nodes").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut checks: Vec<Check> = contexts
        .iter()
        .filter_map(|context| {
            let text = |field: &str| context[field].as_str().unwrap_or_default();
            let (name, state, url) = match context["__typename"].as_str()? {
                "CheckRun" => {
                    let state = if text("status") != "COMPLETED" {
                        CheckState::Pending
                    } else {
                        match text("conclusion") {
                            "SUCCESS" => CheckState::Passing,
                            "FAILURE" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => CheckState::Failing,
                            "NEUTRAL" | "SKIPPED" | "STALE" => CheckState::Skipped,
                            _ => return None,
                        }
                    };
                    (text("name"), state, text("detailsUrl"))
                }
                "StatusContext" => {
                    let state = match text("state") {
                        "SUCCESS" => CheckState::Passing,
                        "FAILURE" | "ERROR" => CheckState::Failing,
                        "PENDING" | "EXPECTED" => CheckState::Pending,
                        _ => return None,
                    };
                    (text("context"), state, text("targetUrl"))
                }
                _ => return None,
            };
            Some(Check { name: name.to_owned(), state, url: url.to_owned() })
        })
        .collect();
    checks.sort_by_key(|check| check.state);
    checks
}

/// The lowercase state of each of `count` looked-up items, by alias, from an answer with `data`.
fn parse_lookup(root: &Value, count: usize) -> Vec<Option<String>> {
    (0..count).map(|alias| root["data"].pointer(&format!("/a{alias}/issueOrPullRequest/state")).and_then(Value::as_str).map(str::to_lowercase)).collect()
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
        assert_eq!(client.answer(&a, Duration::MAX, Instant::now()).unwrap().len(), 3);
        assert_eq!(client.answer(&b, Duration::MAX, Instant::now()).unwrap().len(), 2);
        assert_eq!(client.answer(&c, Duration::MAX, Instant::now()).unwrap().len(), 1);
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
        let items = client.answer(&big, Duration::MAX, Instant::now()).unwrap();
        assert_eq!((items.len(), items[0]["id"].as_str(), items[59]["id"].as_str()), (60, Some("acme/app#1"), Some("acme/app#60")));
        assert_eq!(client.answer(&small, Duration::MAX, Instant::now()).unwrap().len(), 30);
    }

    #[test]
    fn an_error_on_one_alias_fails_that_search_only_and_a_failed_request_fails_its_searches() {
        let requests = RefCell::new(Vec::new());
        let mut client = Client::default();
        let good = key("total:1", 50);
        let bad = key("broken", 50);
        client.prefetch(&[(good.clone(), Duration::ZERO), (bad.clone(), Duration::ZERO)], Instant::now(), &mut github(&requests));
        assert_eq!(client.answer(&good, Duration::MAX, Instant::now()).unwrap().len(), 1);
        assert_eq!(client.answer(&bad, Duration::MAX, Instant::now()).unwrap_err(), "Something went wrong");

        let mut offline = |_: &Request| Err("gh: HTTP 401: Bad credentials".to_owned());
        let other = key("total:2", 50);
        client.prefetch(&[(other.clone(), Duration::ZERO)], Instant::now(), &mut offline);
        assert_eq!(client.answer(&other, Duration::MAX, Instant::now()).unwrap_err(), "gh: HTTP 401: Bad credentials");
        assert_eq!(client.answer(&key("never asked", 50), Duration::MAX, Instant::now()).unwrap_err(), "the search was not asked");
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
        let request = Request {
            host: Some("git.example.com".to_owned()),
            document: "query { x }".to_owned(),
            variables: vec![("q0".to_owned(), Variable::String("is:pr".to_owned())), ("i0".to_owned(), Variable::Int(7))],
        };
        assert_eq!(request.gh_args(), ["api", "-i", "graphql", "--hostname", "git.example.com", "-f", "query=query { x }", "-f", "q0=is:pr", "-F", "i0=7"]);
        assert_eq!(Request { host: None, ..request }.gh_args()[..4], ["api", "-i", "graphql", "-f"]);
    }

    /// What `gh api -i` prints: a status line, headers, a blank line and the body.
    fn http(status: &str, headers: &[(&str, String)], body: Value) -> String {
        let headers: String = headers.iter().map(|(name, value)| format!("{name}: {value}\r\n")).collect();
        format!("HTTP/2.0 {status}\r\n{headers}\r\n{body}")
    }

    fn in_secs(secs: i64) -> String {
        (jiff::Timestamp::now().as_second() + secs).to_string()
    }

    fn page(count: u64) -> Value {
        json!({"data": {"s0": {"pageInfo": {"endCursor": null, "hasNextPage": false}, "nodes": (1..=count).map(|n| pr("acme/app", n)).collect::<Vec<_>>()}}})
    }

    #[test]
    fn a_rate_limit_pauses_its_host_for_retry_after_and_keeps_the_last_answers() {
        let mut client = Client::default();
        let a = key("is:pr", 50);
        let mut ok = |_: &Request| Ok(http("200 OK", &[("X-Ratelimit-Remaining", "4000".to_owned()), ("X-Ratelimit-Limit", "5000".to_owned())], page(2)));
        client.prefetch(&[(a.clone(), Duration::ZERO)], Instant::now(), &mut ok);
        assert_eq!(client.answer(&a, Duration::MAX, Instant::now()).unwrap().len(), 2);
        assert!(client.take_new_pauses().is_empty());

        let sent = RefCell::new(0);
        let mut limited = |_: &Request| {
            *sent.borrow_mut() += 1;
            Ok(http("403 Forbidden", &[("Retry-After", "120".to_owned())], json!({"message": "You have exceeded a secondary rate limit."})))
        };
        let b = key("is:issue", 50);
        client.prefetch(&[(a.clone(), Duration::ZERO), (b.clone(), Duration::ZERO)], Instant::now(), &mut limited);
        assert_eq!(*sent.borrow(), 1, "the pause stops the batch");
        let pauses = client.take_new_pauses();
        assert!(pauses.len() == 1 && pauses[0].contains("You have exceeded a secondary rate limit"), "{pauses:?}");
        let soon = Instant::now();
        assert_eq!(client.answer(&a, Duration::MAX, soon).unwrap().len(), 2, "an answer from before the pause still counts where it is fresh");
        let refused = client.answer(&a, Duration::ZERO, soon).unwrap_err();
        assert!(refused.starts_with("GitHub rate limit: paused until "), "{refused}");
        assert!(client.answer(&b, Duration::MAX, soon).unwrap_err().starts_with("GitHub rate limit"));

        client.prefetch(&[(b.clone(), Duration::ZERO)], soon, &mut limited);
        assert_eq!(client.lookup(None, &[item("acme/app", 1)], &mut limited).error.unwrap(), refused, "lookups wait too");
        assert_eq!(*sent.borrow(), 1, "nothing goes to a paused host");
        let mut enterprise = |_: &Request| Ok(page(1).to_string());
        let other = SearchKey::new(Some("git.example.com"), "is:pr", 50);
        client.prefetch(&[(other.clone(), Duration::ZERO)], soon, &mut enterprise);
        assert_eq!(client.answer(&other, Duration::MAX, soon).unwrap().len(), 1, "another host is not paused");
        assert!(client.answer(&a, Duration::ZERO, soon + Duration::from_secs(121)).is_ok(), "the pause ends at its time");
    }

    #[test]
    fn a_spent_budget_pauses_until_the_reset_and_a_limit_with_no_time_backs_off() {
        let mut client = Client::default();
        let a = key("is:pr", 50);
        let mut spent = |_: &Request| {
            Ok(http("200 OK", &[("X-Ratelimit-Remaining", "0".to_owned()), ("X-Ratelimit-Reset", in_secs(600))], json!({"errors": [{"type": "RATE_LIMITED", "message": "API rate limit exceeded"}]})))
        };
        client.prefetch(&[(a.clone(), Duration::ZERO)], Instant::now(), &mut spent);
        let now = Instant::now();
        assert!(client.answer(&a, Duration::ZERO, now + Duration::from_secs(590)).unwrap_err().contains("API rate limit exceeded"));
        assert!(client.answer(&a, Duration::ZERO, now + Duration::from_secs(601)).unwrap_err().contains("not asked"), "paused until the reset only");

        let mut client = Client::default();
        let mut busy = |_: &Request| Ok(http("429 Too Many Requests", &[], json!({"message": "slow down"})));
        client.prefetch(&[(a.clone(), Duration::ZERO)], Instant::now(), &mut busy);
        let first = Instant::now();
        assert!(client.answer(&a, Duration::ZERO, first + Duration::from_secs(59)).is_err_and(|e| e.contains("slow down")));
        client.prefetch(&[(a.clone(), Duration::ZERO)], first + Duration::from_secs(61), &mut busy);
        let second = Instant::now();
        assert!(client.answer(&a, Duration::ZERO, second + Duration::from_secs(119)).is_err_and(|e| e.contains("paused")), "the second limit in a row waits twice as long");
        assert!(client.answer(&a, Duration::ZERO, second + Duration::from_secs(121)).is_err_and(|e| !e.contains("paused")));
    }

    #[test]
    fn a_budget_under_the_floor_pauses_after_the_answer_it_came_with() {
        let mut client = Client::default();
        let a = key("is:pr", 50);
        let mut low = |_: &Request| Ok(http("200 OK", &[("X-Ratelimit-Remaining", "200".to_owned()), ("X-Ratelimit-Limit", "5000".to_owned()), ("X-Ratelimit-Reset", in_secs(600))], page(3)));
        client.prefetch(&[(a.clone(), Duration::ZERO)], Instant::now(), &mut low);
        let now = Instant::now();
        assert_eq!(client.answer(&a, Duration::from_secs(60), now).unwrap().len(), 3, "the answer that brought the news counts");
        let pauses = client.take_new_pauses();
        assert!(pauses.len() == 1 && pauses[0].contains("200 of 5000 points left"), "{pauses:?}");
        assert!(client.answer(&a, Duration::ZERO, now).unwrap_err().contains("200 of 5000 points left"));
    }

    #[test]
    fn an_answer_without_data_reads_as_its_message() {
        let mut client = Client::default();
        let a = key("is:pr", 50);
        let mut denied = |_: &Request| Ok(http("401 Unauthorized", &[], json!({"message": "Bad credentials"})));
        client.prefetch(&[(a.clone(), Duration::ZERO)], Instant::now(), &mut denied);
        assert_eq!(client.answer(&a, Duration::MAX, Instant::now()).unwrap_err(), "Bad credentials");
        let mut garbled = |_: &Request| Ok("HTTP/2.0 502 Bad Gateway\n\n<html>".to_owned());
        client.prefetch(&[(a.clone(), Duration::ZERO)], Instant::now(), &mut garbled);
        assert_eq!(client.answer(&a, Duration::MAX, Instant::now()).unwrap_err(), "HTTP 502");
        assert!(client.take_new_pauses().is_empty(), "neither is a rate limit");
    }

    #[test]
    fn a_pull_request_lookup_asks_each_branch_once_and_prefers_an_open_pull_request() {
        let requests = RefCell::new(Vec::new());
        let mut answer = |request: &Request| {
            requests.borrow_mut().push(request.clone());
            let count = request.variables.len() / 3;
            let data: serde_json::Map<String, Value> = (0..count)
                .map(|alias| {
                    let nodes = match alias {
                        0 => json!([{"number": 9, "state": "MERGED"}, {"number": 4, "state": "OPEN"}]),
                        1 => json!([{"number": 8, "state": "CLOSED"}, {"number": 2, "state": "MERGED"}]),
                        2 => json!([]),
                        _ => return (format!("p{alias}"), Value::Null),
                    };
                    (format!("p{alias}"), json!({"pullRequests": {"nodes": nodes}}))
                })
                .collect();
            Ok(json!({"data": data}).to_string())
        };
        let branch = |name: &str| BranchRef { owner: "acme".to_owned(), name: "app".to_owned(), branch: name.to_owned() };
        let mut branches = vec![branch("a"), branch("b"), branch("c"), branch("gone"), branch("a")];
        branches.extend((0..60).map(|n| branch(&format!("x{n}"))));
        let lookup = Client::default().pull_requests(None, &branches, &mut answer);
        let sent = requests.borrow();
        assert_eq!(sent.iter().map(|request| request.variables.len() / 3).collect::<Vec<_>>(), [50, 14], "64 branches, the repeat asked once");
        assert!(sent[0].document.contains("p1: repository(owner: $o1, name: $n1) { pullRequests(headRefName: $b1, first: 5, orderBy: {field: CREATED_AT, direction: DESC})"), "{}", sent[0].document);
        assert_eq!(sent[0].variables[2], ("b0".to_owned(), Variable::String("a".to_owned())));
        assert_eq!(lookup.pulls[&branch("a")].as_ref().unwrap()["number"], 4, "the open one wins over a newer merged one");
        assert_eq!(lookup.pulls[&branch("b")].as_ref().unwrap()["number"], 8, "else the newest");
        assert_eq!(lookup.pulls[&branch("c")], None);
        assert_eq!(lookup.pulls[&branch("gone")], None);
        assert_eq!((lookup.pulls.len(), lookup.error), (64, None));
    }

    fn detail_answer(pull: Value) -> String {
        json!({"data": {"repository": {"pullRequest": pull}}}).to_string()
    }

    fn pull() -> ItemRef {
        ItemRef::parse("acme/app#7").unwrap()
    }

    fn detail_of(node: Value) -> PullDetail {
        let mut client = Client::default();
        client.pull_detail(None, &pull(), DETAIL_MAX_AGE, Instant::now(), &mut |_: &Request| Ok(detail_answer(node.clone()))).unwrap()
    }

    fn run(name: &str, status: &str, conclusion: Value) -> Value {
        json!({"__typename": "CheckRun", "name": name, "status": status, "conclusion": conclusion, "detailsUrl": format!("https://ci/{name}")})
    }

    fn status(context: &str, state: &str) -> Value {
        json!({"__typename": "StatusContext", "context": context, "state": state, "targetUrl": null})
    }

    fn with_contexts(contexts: Vec<Value>) -> Value {
        json!({"commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {"nodes": contexts}}}}]}})
    }

    #[test]
    fn a_detail_request_names_the_pull_request_and_the_host() {
        let requests = RefCell::new(Vec::new());
        let mut client = Client::default();
        let mut transport = |request: &Request| {
            requests.borrow_mut().push(request.clone());
            Ok(detail_answer(json!({})))
        };
        client.pull_detail(Some("ghe.example.com"), &pull(), DETAIL_MAX_AGE, Instant::now(), &mut transport).unwrap();
        let sent = requests.borrow();
        assert_eq!(sent[0].host.as_deref(), Some("ghe.example.com"));
        assert_eq!(sent[0].variables, vec![("o".to_owned(), Variable::String("acme".to_owned())), ("n".to_owned(), Variable::String("app".to_owned())), ("i".to_owned(), Variable::Int(7))]);
        assert!(sent[0].document.contains("latestReviews(first: 20)") && sent[0].document.contains("contexts(first: 100)"), "{}", sent[0].document);
    }

    #[test]
    fn reviews_map_to_states_and_a_pending_review_is_skipped() {
        let review = |login: &str, state: &str| json!({"author": {"login": login}, "state": state});
        let detail = detail_of(json!({"latestReviews": {"nodes": [
            review("a", "APPROVED"), review("b", "CHANGES_REQUESTED"), review("c", "COMMENTED"), review("d", "DISMISSED"), review("e", "PENDING"),
            {"author": null, "state": "APPROVED"},
        ]}}));
        let got: Vec<(&str, ReviewState)> = detail.reviewers.iter().map(|r| (r.login.as_str(), r.state)).collect();
        assert_eq!(got, [("a", ReviewState::Approved), ("b", ReviewState::ChangesRequested), ("c", ReviewState::Commented), ("d", ReviewState::Dismissed)]);
        assert_eq!(serde_json::to_value(&detail.reviewers[1]).unwrap(), json!({"login": "b", "state": "changes_requested"}));
    }

    #[test]
    fn a_requested_reviewer_wins_over_their_review_and_a_team_uses_its_name() {
        let detail = detail_of(json!({
            "latestReviews": {"nodes": [{"author": {"login": "a"}, "state": "APPROVED"}, {"author": {"login": "b"}, "state": "COMMENTED"}]},
            "reviewRequests": {"nodes": [
                {"requestedReviewer": {"__typename": "User", "login": "a"}},
                {"requestedReviewer": {"__typename": "Team", "name": "core"}},
                {"requestedReviewer": {"__typename": "Bot", "login": "copilot"}},
                {"requestedReviewer": null},
            ]},
        }));
        let got: Vec<(&str, ReviewState)> = detail.reviewers.iter().map(|r| (r.login.as_str(), r.state)).collect();
        assert_eq!(got, [("a", ReviewState::Requested), ("b", ReviewState::Commented), ("core", ReviewState::Requested), ("copilot", ReviewState::Requested)]);
    }

    #[test]
    fn checks_map_every_conclusion_and_status_and_sort_failing_first() {
        let detail = detail_of(with_contexts(vec![
            run("ok", "COMPLETED", json!("SUCCESS")),
            run("skip", "COMPLETED", json!("SKIPPED")),
            run("neutral", "COMPLETED", json!("NEUTRAL")),
            run("stale", "COMPLETED", json!("STALE")),
            run("queued", "QUEUED", Value::Null),
            run("running", "IN_PROGRESS", Value::Null),
            run("fail", "COMPLETED", json!("FAILURE")),
            run("timeout", "COMPLETED", json!("TIMED_OUT")),
            run("cancel", "COMPLETED", json!("CANCELLED")),
            run("action", "COMPLETED", json!("ACTION_REQUIRED")),
            run("startup", "COMPLETED", json!("STARTUP_FAILURE")),
            status("ci/ok", "SUCCESS"),
            status("ci/bad", "FAILURE"),
            status("ci/err", "ERROR"),
            status("ci/wait", "PENDING"),
            status("ci/expected", "EXPECTED"),
        ]));
        let got: Vec<(&str, CheckState)> = detail.checks.iter().map(|c| (c.name.as_str(), c.state)).collect();
        use CheckState::*;
        assert_eq!(
            got,
            [
                ("fail", Failing),
                ("timeout", Failing),
                ("cancel", Failing),
                ("action", Failing),
                ("startup", Failing),
                ("ci/bad", Failing),
                ("ci/err", Failing),
                ("queued", Pending),
                ("running", Pending),
                ("ci/wait", Pending),
                ("ci/expected", Pending),
                ("ok", Passing),
                ("ci/ok", Passing),
                ("skip", Skipped),
                ("neutral", Skipped),
                ("stale", Skipped),
            ]
        );
        assert_eq!(detail.checks[0].url, "https://ci/fail");
        assert_eq!(detail.checks.iter().find(|c| c.name == "ci/ok").unwrap().url, "", "a null target url is empty");
        assert_eq!(serde_json::to_value(&detail.checks[0]).unwrap(), json!({"name": "fail", "state": "failing", "url": "https://ci/fail"}));
    }

    #[test]
    fn no_rollup_means_no_checks() {
        assert!(detail_of(json!({"commits": {"nodes": [{"commit": {"statusCheckRollup": null}}]}})).checks.is_empty());
        assert!(detail_of(json!({"commits": {"nodes": []}})).checks.is_empty());
        assert_eq!(detail_of(json!({})), PullDetail::default());
    }

    #[test]
    fn a_detail_is_asked_once_a_minute_per_pull_request() {
        let requests = RefCell::new(Vec::new());
        let mut client = Client::default();
        let mut transport = |request: &Request| {
            requests.borrow_mut().push(request.clone());
            Ok(detail_answer(json!({})))
        };
        let start = Instant::now();
        client.pull_detail(None, &pull(), DETAIL_MAX_AGE, start, &mut transport).unwrap();
        client.pull_detail(None, &pull(), DETAIL_MAX_AGE, start + Duration::from_secs(30), &mut transport).unwrap();
        assert_eq!(requests.borrow().len(), 1, "30 s old is fresh");
        client.pull_detail(None, &ItemRef::parse("acme/app#8").unwrap(), DETAIL_MAX_AGE, start + Duration::from_secs(30), &mut transport).unwrap();
        client.pull_detail(Some("ghe.example.com"), &pull(), DETAIL_MAX_AGE, start + Duration::from_secs(30), &mut transport).unwrap();
        assert_eq!(requests.borrow().len(), 3, "another pull request or another host is another answer");
        client.pull_detail(None, &pull(), DETAIL_MAX_AGE, start + Duration::from_secs(61), &mut transport).unwrap();
        assert_eq!(requests.borrow().len(), 4, "61 s old is stale");
    }

    #[test]
    fn a_detail_failure_is_an_error_and_is_not_cached() {
        let mut client = Client::default();
        let now = Instant::now();
        let missing =
            json!({"data": {"repository": null}, "errors": [{"type": "NOT_FOUND", "path": ["repository"], "message": "Could not resolve to a Repository with the name 'acme/app'."}]}).to_string();
        let error = client.pull_detail(None, &pull(), DETAIL_MAX_AGE, now, &mut |_: &Request| Ok(missing.clone())).unwrap_err();
        assert_eq!(error, "Could not resolve to a Repository with the name 'acme/app'.");
        let error = client.pull_detail(None, &pull(), DETAIL_MAX_AGE, now, &mut |_: &Request| Err("gh: HTTP 401: Bad credentials".to_owned())).unwrap_err();
        assert_eq!(error, "gh: HTTP 401: Bad credentials");
        assert!(client.pull_detail(None, &pull(), DETAIL_MAX_AGE, now, &mut |_: &Request| Ok(detail_answer(json!({})))).is_ok(), "the failures were not kept");
    }

    #[test]
    fn a_rate_limit_pause_stops_a_detail_request() {
        let mut client = Client::default();
        let now = Instant::now();
        let limited = "HTTP/2.0 429 Too Many Requests\r\nRetry-After: 120\r\n\r\n{\"message\": \"rate limit\"}".to_owned();
        assert!(client.pull_detail(None, &pull(), DETAIL_MAX_AGE, now, &mut |_: &Request| Ok(limited.clone())).is_err());
        let error = client.pull_detail(None, &pull(), DETAIL_MAX_AGE, now, &mut |_: &Request| panic!("a paused host gets no request")).unwrap_err();
        assert!(error.starts_with("GitHub rate limit: paused until"), "{error}");
    }
}
