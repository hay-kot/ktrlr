//! Listing an ACP agent's past conversations for `conversation.history`: `session/list` (agentclientprotocol.com,
//! "Session List"), offered when `initialize` answers `agentCapabilities.sessionCapabilities.list`. A conversation lists
//! only when the agent can also load one (`loadSession`), since resuming a pick is `session/load`.
//!
//! What an agent can do comes from its `initialize` answer. The daemon keeps it per program and command line, from every
//! conversation process it starts and from the probes below. A probe is a short-lived process of the agent that answers
//! `initialize`, lists the scope's folders and ends: no session, no turn, no model call.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sessions::Session;

use super::history::title_of;
use super::{OneShot, agent_env, group};
use crate::Inner;
use crate::agent_sessions;

/// How long a probe waits for the agent in all: its start, `initialize` and every page.
const PROBE_DEADLINE: Duration = Duration::from_secs(15);
/// The most conversations one probe collects, so a long list stops somewhere.
const COLLECT_LIMIT: usize = 400;
const UNTITLED: &str = "Untitled conversation";

/// What an ACP agent's `initialize` answer says about its past conversations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Capabilities {
    pub lists: bool,
    pub loads: bool,
}

impl Capabilities {
    pub(crate) fn from_initialize(result: &Value) -> Capabilities {
        let agent = &result["agentCapabilities"];
        Capabilities { lists: agent["sessionCapabilities"]["list"].is_object(), loads: agent["loadSession"] == true }
    }

    pub(crate) fn listable(self) -> bool {
        self.lists && self.loads
    }

    /// Why the agent has no list, naming what its `initialize` answer lacks. None when it lists.
    pub(crate) fn missing(self, program: &str) -> Option<String> {
        match (self.lists, self.loads) {
            (true, true) => None,
            (false, false) => Some(format!("{program} can't list or load its past conversations")),
            (false, true) => Some(format!("{program} can't list its past conversations: it does not offer session/list")),
            (true, false) => Some(format!("{program} can't load its past conversations: it does not offer loadSession")),
        }
    }
}

/// The capabilities each ACP agent reported, by program and the command line it ran. A different line (another flag, a
/// wrapper) is another agent as far as this knows.
#[derive(Clone, Default)]
pub(crate) struct CapabilityCache(Arc<Mutex<HashMap<(String, String), Capabilities>>>);

impl CapabilityCache {
    pub(crate) fn put(&self, program: &str, line: &str, capabilities: Capabilities) {
        crate::lock(&self.0).insert((program.to_owned(), line.to_owned()), capabilities);
    }

    pub(crate) fn get(&self, program: &str, line: &str) -> Option<Capabilities> {
        crate::lock(&self.0).get(&(program.to_owned(), line.to_owned())).copied()
    }

    /// The programs some command line of which listed.
    pub(crate) fn listable_programs(&self) -> Vec<String> {
        let mut programs: Vec<String> = crate::lock(&self.0).iter().filter(|(_, c)| c.listable()).map(|((program, _), _)| program.clone()).collect();
        programs.sort();
        programs.dedup();
        programs
    }
}

/// One conversation of a `session/list` answer.
#[derive(Debug, PartialEq)]
pub(crate) struct Listed {
    pub id: String,
    pub title: String,
    /// Milliseconds since the epoch; 0 when the agent gave no usable time, which sorts it last.
    pub updated_at: i64,
    pub folder: String,
}

/// An RFC 3339 time as milliseconds since the epoch.
pub(crate) fn updated_ms(text: &str) -> i64 {
    text.parse::<jiff::Timestamp>().map_or(0, |at| at.as_millisecond())
}

/// The conversations of one `session/list` page, and the cursor of the next. An entry without a `sessionId` is left out.
pub(crate) fn parse_page(result: &Value) -> (Vec<Listed>, Option<String>) {
    let rows = result["sessions"].as_array().into_iter().flatten().filter_map(|entry| {
        let id = entry["sessionId"].as_str().filter(|id| !id.is_empty())?;
        let title = entry["title"].as_str().map(title_of).filter(|t| !t.is_empty()).unwrap_or_else(|| UNTITLED.to_owned());
        Some(Listed { id: id.to_owned(), title, updated_at: entry["updatedAt"].as_str().map_or(0, updated_ms), folder: entry["cwd"].as_str().unwrap_or_default().to_owned() })
    });
    (rows.collect(), result["nextCursor"].as_str().filter(|c| !c.is_empty()).map(str::to_owned))
}

/// What a probe learned.
pub(crate) struct Probed {
    pub capabilities: Capabilities,
    pub conversations: Vec<Listed>,
    /// The list was cut at `COLLECT_LIMIT`.
    pub cut: bool,
}

/// Starts the agent as `line` in the session's folder, asks `initialize` and, when `list` and the agent can list and
/// load, pages `session/list` for each of `folders` that exists. The process ends before this returns, whatever the
/// outcome. An error is a failed probe (no start, no answer in time, a refusal), which says nothing of what the agent can
/// do, so it is not cached.
pub(crate) fn probe(inner: &Arc<Inner>, session: &Session, program: &str, line: &str, folders: &[String], list: bool) -> Result<Probed, String> {
    let argv = agent_sessions::command_argv(&agent_sessions::login_shell(), line);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).current_dir(&session.path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    cmd.envs(agent_env(inner, session, None));
    group::own_group(&mut cmd);
    let mut child = spawn::spawn(&mut cmd).map_err(|e| format!("cannot start {program}: {e}"))?;
    let pid = child.id();
    inner.conversation_groups.add(pid);
    let stdin = child.stdin.take().expect("stdin is piped");
    let stdout = child.stdout.take().expect("stdout is piped");
    let (tx, replies) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            // Requests of the agent carry ids of their own, which must not pass for answers to ours.
            if let Ok(record) = serde_json::from_str::<Value>(&line)
                && record["id"].is_u64()
                && record.get("method").is_none()
                && tx.send(record).is_err()
            {
                return;
            }
        }
    });
    let static_name: &'static str = crate::conversation::acp::named(program).map_or("the agent", |p| p.name);
    let mut call = OneShot { name: static_name, stdin, replies, next: 0, deadline: Instant::now() + PROBE_DEADLINE };
    let probed = (|| {
        let answer = call.ask("initialize", super::acp::initialize_params())?.map_err(|e| format!("{program} refused initialize: {e}"))?;
        let capabilities = Capabilities::from_initialize(&answer);
        inner.acp_capabilities.put(program, line, capabilities);
        let mut found: Vec<Listed> = Vec::new();
        let mut seen = HashSet::new();
        let mut cut = false;
        if list && capabilities.listable() {
            'folders: for folder in folders.iter().filter(|f| std::path::Path::new(f).is_dir()) {
                let mut cursor: Option<String> = None;
                loop {
                    let mut params = json!({ "cwd": folder });
                    if let Some(cursor) = &cursor {
                        params["cursor"] = json!(cursor);
                    }
                    let page = call.ask("session/list", params)?.map_err(|e| format!("{program} refused session/list: {e}"))?;
                    let (rows, next) = parse_page(&page);
                    for row in rows {
                        if seen.insert(row.id.clone()) {
                            found.push(row);
                        }
                        if found.len() == COLLECT_LIMIT {
                            cut = true;
                            break 'folders;
                        }
                    }
                    match next {
                        Some(next) => cursor = Some(next),
                        None => break,
                    }
                }
            }
        }
        Ok(Probed { capabilities, conversations: found, cut })
    })();
    drop(call);
    group::kill(pid);
    let _ = child.kill();
    let _ = child.wait();
    inner.conversation_groups.remove(pid);
    probed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_lists_when_it_offers_session_list_and_load_session() {
        let both = json!({ "agentCapabilities": { "loadSession": true, "sessionCapabilities": { "list": {} } } });
        let only_load = json!({ "agentCapabilities": { "loadSession": true } });
        let only_list = json!({ "agentCapabilities": { "sessionCapabilities": { "list": {} } } });
        assert!(Capabilities::from_initialize(&both).listable());
        assert_eq!(Capabilities::from_initialize(&only_load).missing("gemini").unwrap(), "gemini can't list its past conversations: it does not offer session/list");
        assert_eq!(Capabilities::from_initialize(&only_list).missing("gemini").unwrap(), "gemini can't load its past conversations: it does not offer loadSession");
        assert_eq!(Capabilities::from_initialize(&json!({})).missing("gemini").unwrap(), "gemini can't list or load its past conversations");
    }

    #[test]
    fn a_page_gives_rows_with_a_title_a_time_and_the_next_cursor() {
        let page = json!({ "sessions": [
            { "sessionId": "a", "cwd": "/w", "title": "  Fix the build\nmore", "updatedAt": "2026-12-01T10:00:00Z" },
            { "sessionId": "b", "cwd": "/w" },
            { "cwd": "/w", "title": "no id" },
        ], "nextCursor": "p2" });
        let (rows, next) = parse_page(&page);
        assert_eq!(next.as_deref(), Some("p2"));
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].title.as_str(), rows[0].updated_at, rows[0].folder.as_str()), ("Fix the build", 1_796_119_200_000, "/w"));
        assert_eq!((rows[1].title.as_str(), rows[1].updated_at), (UNTITLED, 0));
        assert_eq!(parse_page(&json!({ "sessions": [] })), (Vec::new(), None));
    }

    #[test]
    fn a_time_that_is_not_rfc_3339_is_zero() {
        assert_eq!(updated_ms("2026-12-01T10:00:00.5+01:00"), 1_796_115_600_500);
        assert_eq!(updated_ms("yesterday"), 0);
    }

    #[test]
    fn the_cache_tells_programs_by_command_line() {
        let cache = CapabilityCache::default();
        cache.put("gemini", "gemini --acp", Capabilities { lists: true, loads: true });
        cache.put("opencode", "opencode acp", Capabilities { lists: false, loads: true });
        assert_eq!(cache.get("gemini", "gemini --acp --model x"), None);
        assert!(cache.get("gemini", "gemini --acp").is_some_and(Capabilities::listable));
        assert_eq!(cache.listable_programs(), ["gemini"]);
    }
}
