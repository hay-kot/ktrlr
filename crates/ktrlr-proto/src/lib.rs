//! The ktrl daemon's wire format: JSON-RPC 2.0, one JSON value per line.
//!
//! It is a subset of herdr-core's plain mode (its `schema/README.md`): the
//! same framing, error shape and codes, `hello` with a protocol generation,
//! and `events.subscribe` with a snapshot, `seq`, and `missed` for a
//! subscriber that fell behind.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::io::{self, BufRead, Write};

pub mod fuzzy;
pub mod glob;
pub mod glossary;
mod host;
pub mod icons;
pub mod log;
mod paths;
pub mod shown;
pub mod slug;
pub mod surface;
pub mod version;
pub mod yaml;
pub use host::host_name;
pub use paths::Paths;

/// The protocol generation. The API only grows inside a generation; a
/// breaking change moves it.
pub const GENERATION: u32 = 1;

/// The generations a daemon answers `hello` in, newest first. After a bump it also lists the one before
/// (`[N, N-1]`) until the next stable release carries N, so a hub or a machine on the stable channel keeps its link
/// through the bump; the N-1 surface stays what it was. A hub's link asks in each, in this order. Bumps are rare and
/// Hayden's call (t-duqvynoj, `.hive/design-docs/2026-12-09-daemon-compatibility.html` section 7).
pub const SUPPORTED_GENERATIONS: &[u32] = &[GENERATION];

/// Daemon methods for connection setup, inspection and shutdown, outside the op catalog.
pub const DAEMON_PROTOCOL_METHODS: &[&str] = &["hello", "events.subscribe", "daemon.status", "daemon.stop", "daemon.surface"];

/// The longest line either side accepts, in bytes.
pub const MAX_LINE: usize = 16 << 20;

/// Seconds `session.wait` waits when the call gives no timeout.
pub const SESSION_WAIT_DEFAULT_S: f64 = 300.0;
/// Seconds a `session.send` or `terminal.send` with `wait` waits when the call gives no timeout: herdr-core's default.
pub const SEND_WAIT_DEFAULT_S: f64 = 180.0;
/// Seconds `ask.create` and `ask.wait` hold their reply when the call gives no `wait`.
pub const ASK_WAIT_DEFAULT_S: f64 = 50.0;

/// The text of a panic's payload, for a panic hook that logs it: `panic!` with a literal gives a `&str`, with a format a
/// `String`; anything else (`panic_any`) has no text.
pub fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
    payload.downcast_ref::<&str>().copied().or_else(|| payload.downcast_ref::<String>().map(String::as_str)).unwrap_or("a panic with no message")
}

/// How long the daemon holds its reply to this call on purpose, because the call waits for something: `session.wait`, or a send with `wait`.
/// A client reads with this much more patience, since the daemon writes nothing on the connection until the reply.
pub fn held_reply(method: &str, params: &Value) -> Option<std::time::Duration> {
    let seconds = match method {
        "session.wait" => params["timeout"].as_f64().unwrap_or(SESSION_WAIT_DEFAULT_S),
        "session.send" | "terminal.send" if params["wait"].as_bool() == Some(true) => params["timeout"].as_f64().unwrap_or(SEND_WAIT_DEFAULT_S),
        "ask.create" | "ask.wait" => params["wait"].as_f64().unwrap_or(ASK_WAIT_DEFAULT_S),
        _ => return None,
    };
    Some(std::time::Duration::from_secs_f64(seconds.clamp(0.0, 86_400.0)))
}

/// How much longer than any other op this one may take: it runs a commit hook, or git and gh over a slow network. A client
/// that stops waiting sooner reports a failure for work that then succeeds.
pub fn slow_reply(method: &str) -> Option<std::time::Duration> {
    let seconds = match method {
        "review.publish" | "pr.open" => 90,
        "branch.push" | "repo.commit" => 120,
        "branch.sync" => 150,
        "machine.add" | "machine.remove" | "machine.rename" | "machine.update" => 180,
        _ => return None,
    };
    Some(std::time::Duration::from_secs(seconds))
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request { id: Value, method: String, params: Value },
    Notification { method: String, params: Value },
    Response { id: Value, result: Result<Value, RpcError> },
}

impl Message {
    /// Classifies one line. An object with `method` and an `id` key is a
    /// request even when the id is null; `method` without `id` is a
    /// notification. Missing or null params become `{}`.
    pub fn parse(line: &str) -> Result<Message, RpcError> {
        let value: Value = serde_json::from_str(line).map_err(|e| RpcError::new(ErrorKind::ParseError, e.to_string()))?;
        let Value::Object(mut object) = value else {
            return Err(RpcError::new(ErrorKind::InvalidRequest, "a message must be a JSON object"));
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err(RpcError::new(ErrorKind::InvalidRequest, "jsonrpc must be \"2.0\""));
        }
        if let Some(method) = object.remove("method") {
            let Value::String(method) = method else {
                return Err(RpcError::new(ErrorKind::InvalidRequest, "method must be a string"));
            };
            let params = match object.remove("params") {
                None | Some(Value::Null) => Value::Object(Map::new()),
                Some(params @ Value::Object(_)) => params,
                Some(_) => return Err(RpcError::new(ErrorKind::InvalidRequest, "params must be an object")),
            };
            return Ok(match object.remove("id") {
                Some(id) => Message::Request { id, method, params },
                None => Message::Notification { method, params },
            });
        }
        let id = object.remove("id").ok_or_else(|| RpcError::new(ErrorKind::InvalidRequest, "a message needs a method or an id"))?;
        let result = match (object.remove("result"), object.remove("error")) {
            (Some(result), None) => Ok(result),
            (None, Some(error)) => Err(serde_json::from_value(error).map_err(|e| RpcError::new(ErrorKind::InvalidRequest, format!("bad error object: {e}")))?),
            _ => return Err(RpcError::new(ErrorKind::InvalidRequest, "a response needs exactly one of result and error")),
        };
        Ok(Message::Response { id, result })
    }
}

/// What a `needs` row of the notification history is about. The daemon and the phone both count the badge by it.
#[derive(Clone, Copy, Debug, Default)]
pub struct NeedsRow<'a> {
    pub id: i64,
    pub machine: &'a str,
    pub event: &'a str,
    pub kind: &'a str,
    pub source: Option<&'a str>,
    pub title: &'a str,
    pub session: Option<&'a str>,
    pub agent: Option<&'a str>,
    pub terminal: Option<&'a str>,
    pub task: Option<&'a str>,
}

impl NeedsRow<'_> {
    /// Whether Needs you lists it: an agent that waits, an ask, or a plugin's approval.
    pub fn is_listed(&self) -> bool {
        self.event == "needs_you" || self.is_ask() || self.kind == "mod"
    }

    /// The same for every row about one thing. A row that targets no session or terminal is told apart by who raised it and what it
    /// says, and an ask by its row: two asks can have one title while both wait.
    pub fn about(&self) -> String {
        let mut about = vec![self.machine, self.session.unwrap_or(""), self.agent.unwrap_or(""), self.terminal.unwrap_or("")];
        let id = self.id.to_string();
        if self.session.is_none() && self.terminal.is_none() {
            about.extend([self.task.unwrap_or(""), self.source.unwrap_or(""), if self.is_ask() { &id } else { self.title }]);
        }
        about.join("\n")
    }

    fn is_ask(&self) -> bool {
        self.source == Some("ask")
    }
}

pub fn request(id: Value, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

pub fn reply(id: Value, result: Result<Value, RpcError>) -> Value {
    match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
    }
}

pub fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

/// Error kinds and their codes, as herdr-core's `rpc.rs` has them. Every
/// domain kind shares -32000; clients branch on `kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    ParseError,
    InvalidRequest,
    UnknownMethod,
    InvalidParams,
    Internal,
    Invalid,
    NotFound,
    Conflict,
    Unavailable,
    UnsupportedGeneration,
    /// The machine a hub forwards to runs a ktrl whose surface lacks the op or an input field the call sets.
    Unsupported,
}

impl ErrorKind {
    pub fn code(self) -> i64 {
        match self {
            ErrorKind::ParseError => -32700,
            ErrorKind::InvalidRequest => -32600,
            ErrorKind::UnknownMethod => -32601,
            ErrorKind::InvalidParams => -32602,
            ErrorKind::Internal => -32603,
            _ => -32000,
        }
    }

    /// The `ktrl` exit code for an error of this kind (Hive's table).
    pub fn exit_code(self) -> u8 {
        match self {
            ErrorKind::Invalid | ErrorKind::InvalidParams => 2,
            ErrorKind::NotFound => 3,
            ErrorKind::Conflict => 4,
            ErrorKind::Unavailable => 5,
            _ => 1,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ErrorKind::ParseError => "parse_error",
            ErrorKind::InvalidRequest => "invalid_request",
            ErrorKind::UnknownMethod => "unknown_method",
            ErrorKind::InvalidParams => "invalid_params",
            ErrorKind::Internal => "internal",
            ErrorKind::Invalid => "invalid",
            ErrorKind::NotFound => "not_found",
            ErrorKind::Conflict => "conflict",
            ErrorKind::Unsupported => "unsupported",
            ErrorKind::Unavailable => "unavailable",
            ErrorKind::UnsupportedGeneration => "unsupported_generation",
        }
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error, Serialize, Deserialize)]
#[error("{message}")]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: ErrorData,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorData {
    pub kind: ErrorKind,
    /// Always present on the wire, empty when there is no hint, as in herdr-core.
    #[serde(default)]
    pub hint: String,
    /// Structured facts a client can act on, such as the risk behind a refused `session.recycle`. Left out when there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<serde_json::Value>,
}

impl RpcError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        RpcError { code: kind.code(), message: message.into(), data: ErrorData { kind, hint: String::new(), detail: None } }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.data.hint = hint.into();
        self
    }

    pub fn detail(mut self, detail: serde_json::Value) -> Self {
        self.data.detail = Some(detail);
        self
    }

    pub fn kind(&self) -> ErrorKind {
        self.data.kind
    }

    /// The `op_id` to repeat when this error says the write may have applied: the call was sent and not answered.
    /// Repeating the call with the same `op_id` is safe, because the machine answers a repeat with its first result.
    pub fn retry_op_id(&self) -> Option<&str> {
        let detail = self.data.detail.as_ref()?;
        if detail.get("may_have_applied")?.as_bool()? { detail.get("op_id")?.as_str() } else { None }
    }
}

/// The start of `client` in the hello of a hub's link to another machine. A daemon answers such a link in its own ids, which only the hub can name.
pub const HUB_CLIENT: &str = "ktrl hub ";

/// The start of `client` in the hello of the ktrlr app, followed by its version. The daemon finds the apps it serves by it.
pub const APP_CLIENT: &str = "ktrlr ";
/// The `client` of the phone app's hello.
pub const PHONE_CLIENT: &str = "ktrlr-ios";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HelloParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// Who this connection acts for: the agent session, from `KTRLR_SESSION`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
    /// The secret `KTRLR_TOKEN` holds. The daemon checks it against the session's stored hash; without a match `caller` stays a plain claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// The agent of that session this connection runs in, from `KTRLR_AGENT`. The daemon takes it as the calling agent when the session's
    /// token proved the session; an agent's own token names the agent itself and wins over this field. Without a proof it is only a hint
    /// for which agent a call that names none means.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// From an installed ktrlr app (`client` starting with [`APP_CLIENT`]): the release channel it updates from,
    /// `stable` or `dev`. The daemon then belongs to that app ([`Owner::App`]) and keeps the channel. Absent from a
    /// build from source, from `ktrl` and from a hub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// From an app or a phone: the name of the computer or phone the person sits at, for records of what they did there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

/// Who installs and updates a daemon's ktrl: an installed ktrlr app on its machine, or `ktrl` alone (a hub's
/// `machine.update`, `ktrl update`, install.sh).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Owner {
    App,
    #[default]
    Ktrl,
}

/// The release channels an app can name in `hello`.
pub const CHANNELS: [&str; 2] = ["stable", "dev"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloResult {
    pub generation: u32,
    pub version: String,
    /// A random id this daemon made once and keeps in its data home. A hub stores it per machine name, so a name that starts to reach another daemon is noticed.
    /// Empty from a daemon that predates it.
    #[serde(default)]
    pub machine_id: String,
    pub methods: Vec<String>,
    pub features: Vec<String>,
    /// `Surface::hash` of what the daemon accepts; `daemon.surface` sends the surface itself. Empty from a daemon that
    /// predates it.
    #[serde(default)]
    pub surface: String,
    /// Who updates this daemon. A hub never installs ktrl on a machine whose app owns it: that app updates it, and
    /// a newer ktrl would move its stores past the app. `ktrl` from a daemon that predates it.
    #[serde(default)]
    pub owner: Owner,
    /// The owning app's release channel (`stable` or `dev`); absent when `ktrl` owns the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Tasks,
    Sessions,
    /// The daemon's own config file: an edit applied, or refused with the reason.
    Config,
    /// Background work: runs, their steps and their log lines as they are written.
    Runs,
    /// The daemon's links to other machines: `machine.updated` when a link changes state.
    Machines,
    /// Pins: a `pins` event carries the whole list each time it changes.
    Pins,
    /// Agent workspaces: `workspace.changed {machine, ids, workspaces}` after the root or an external folder changes on disk, or a
    /// workspace's chats, its tags, or its schedules' tags or switches change.
    Workspaces,
    /// Drive: `drive.changed {machine, project, paths}` after documents change on disk. `project` is null when the project
    /// list itself can have changed, and `paths` is `["*"]` when the whole project (or root) should be read again.
    Drive,
    /// Tags of items that carry no record of their own (plain terminals): `tag.changed {kind, id, tags}`
    /// whenever one changes or ends. Sessions and chats carry their tags in `session.updated`.
    Tags,
    /// Notification history: `notification {machine, op, ids}` after rows are appended (`op` is `appended`) or marked read (`read`).
    /// It only says the history changed; a client reads `notification.list` again.
    Notifications,
    /// Reviews of sessions' diffs: `review.changed {machine, session, review, open, unseen}` after any review write, with the counts the session tree shows.
    Reviews,
    /// The inbox of the home machine: `inbox.changed {machine, inbox, unread, open}` after an inbox's items or their read marks change or the inbox is made or changed (then also `title` and `folder`),
    /// `inbox.item {machine, item, inboxes}` after an item is made or changes, `inbox.deleted {machine, inbox}`, `inbox.folder.changed {machine, folder, name, parent, collapsed}` and `inbox.folder.deleted {machine, folder, moved, moved_folders}` after an inbox or folder is made, changed or deleted, `workflow.changed {machine, workflow, error}` after a workflow file is read or the workflow is switched on or off, and `action.changed {machine, error}` after `actions.yml` is read.
    Inbox,
    /// Repository memories: `memory.created`, `memory.updated` and `memory.deleted` with `{machine, id, project, repo, kind, status, author_kind}` after a write.
    Memories,
    /// Key/value records: `kv.changed {machine, ns, key, value}` after `kv.set` or after a `kv.delete` that removed a value (`value` is null then).
    Kv,
    /// Plugins: `plugin.changed {machine}` after a collection, an index, a `plugin.yaml`, `plugins.json` or a plugin's problems change what `plugin.list` or `plugin_job.list` answers. It only says a list changed; a client reads them again.
    Plugins,
    /// Shared conversations this machine hosts: `share.changed {machine, share}` after a share is made or changes (a guest asks to join or is let in or out, the code is used up or expires, the share ends). `share` is a `ShareView`, as `share.show` has it.
    Shares,
}

impl Topic {
    pub const ALL: &'static [Topic] = &[
        Topic::Tasks,
        Topic::Sessions,
        Topic::Config,
        Topic::Runs,
        Topic::Machines,
        Topic::Pins,
        Topic::Workspaces,
        Topic::Drive,
        Topic::Tags,
        Topic::Notifications,
        Topic::Reviews,
        Topic::Inbox,
        Topic::Memories,
        Topic::Kv,
        Topic::Plugins,
        Topic::Shares,
    ];

    /// The topic's name on the wire, as serde writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Topic::Tasks => "tasks",
            Topic::Sessions => "sessions",
            Topic::Config => "config",
            Topic::Runs => "runs",
            Topic::Machines => "machines",
            Topic::Pins => "pins",
            Topic::Workspaces => "workspaces",
            Topic::Drive => "drive",
            Topic::Tags => "tags",
            Topic::Notifications => "notifications",
            Topic::Reviews => "reviews",
            Topic::Inbox => "inbox",
            Topic::Memories => "memories",
            Topic::Kv => "kv",
            Topic::Plugins => "plugins",
            Topic::Shares => "shares",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SubscribeParams {
    /// Empty means every topic.
    #[serde(default)]
    pub topics: Vec<Topic>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscribeResult {
    /// Events after this seq follow.
    pub seq: u64,
    pub snapshot: Snapshot,
}

/// The state of each subscribed topic. Items stay JSON values so this crate
/// does not depend on the domain crates.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// The machine whose state this is, as the sending daemon names it: `local`
    /// for its own. A daemon that relays another machine puts that machine's name here.
    pub machine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks: Option<Vec<Value>>,
    /// Active sessions with their terminals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions: Option<Vec<Value>>,
    /// `{ "file": "daemon.json", "error": <the reason the last edit was refused, or null> }`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
    /// Runs that have not ended, each as `run.show` has it: `{ "run": ..., "steps": [...] }`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<Vec<Value>>,
    /// The other machines this daemon links to, each as `machine.list` has it. This daemon's own machine is not in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machines: Option<Vec<Value>>,
    /// The pins in list order, each as `pin.list` has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pins: Option<Vec<Value>>,
    /// The agent workspaces, each as `workspace.list` has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspaces: Option<Vec<Value>>,
    /// The tagged terminals, each as a `tag.changed` event carries it: `{kind, id, tags}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<Value>>,
    /// The sessions with something waiting in their reviews, each as `{machine, session, open, unseen}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviews: Option<Vec<Value>>,
    /// The counts of each inbox, as an `inbox.changed` event carries them: `{machine, inbox, unread, open}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox: Option<Vec<Value>>,
    /// Every memory as a `memory.list` row, whatever its status or owner. Only for a subscriber that names the `memories` topic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memories: Option<Vec<Value>>,
    /// The unread pull request notifications of this machine, each as a `ship.notify` event carries it. A hub takes the ones that came while its link was down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship: Option<Vec<Value>>,
    /// The unread notifications this machine's workflows raised, oldest first, each as an `inbox.notify` event carries it. A hub takes the ones it
    /// has not had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_notify: Option<Vec<Value>>,
    /// The id of the last notification this machine made. A hub that had a higher one knows that the machine's database was replaced and its ids
    /// started again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_notification: Option<i64>,
    /// The asks of this machine that still wait, each as an `ask.changed` event carries it. One that does not fit has only the start of each question, and no options.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<Vec<Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Counts the events of `machine` only: seqs of two machines do not compare.
    pub seq: u64,
    /// The machine whose data changed, named as in [`Snapshot::machine`].
    pub machine: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub data: Value,
}

/// Sent in place of the events a slow subscriber lost. The client replaces
/// its state and drops events whose seq is not above this one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Missed {
    pub seq: u64,
    pub snapshot: Snapshot,
}

/// Reads one line into `buf` (without the newline). Returns `Ok(false)` at
/// end of input. A line longer than [`MAX_LINE`] fails with `InvalidData`
/// before it is buffered whole.
pub fn read_line(r: &mut impl BufRead, buf: &mut Vec<u8>) -> io::Result<bool> {
    buf.clear();
    loop {
        let available = match r.fill_buf() {
            Ok(available) => available,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if available.is_empty() {
            return Ok(!buf.is_empty());
        }
        let (taken, done) = match available.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true),
            None => (available.len(), false),
        };
        let line_part = if done { &available[..taken - 1] } else { available };
        if buf.len() + line_part.len() > MAX_LINE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("line longer than {MAX_LINE} bytes")));
        }
        buf.extend_from_slice(line_part);
        r.consume(taken);
        if done {
            return Ok(true);
        }
    }
}

/// Writes `msg` and a newline in one `write_all`, then flushes, so lines
/// from one writer never interleave.
pub fn write_line(w: &mut impl Write, msg: &Value) -> io::Result<()> {
    let mut line = serde_json::to_vec(msg).map_err(io::Error::other)?;
    line.push(b'\n');
    w.write_all(&line)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_topic_names_itself_as_serde_does() {
        for topic in Topic::ALL {
            assert_eq!(serde_json::to_value(topic).unwrap(), json!(topic.as_str()));
        }
    }

    #[test]
    fn a_null_id_is_still_a_request() {
        let message = Message::parse(r#"{"jsonrpc":"2.0","id":null,"method":"hello"}"#).unwrap();
        assert_eq!(message, Message::Request { id: Value::Null, method: "hello".into(), params: json!({}) });
    }

    #[test]
    fn a_message_without_id_is_a_notification_and_null_params_are_empty() {
        let message = Message::parse(r#"{"jsonrpc":"2.0","method":"ping","params":null}"#).unwrap();
        assert_eq!(message, Message::Notification { method: "ping".into(), params: json!({}) });
    }

    #[test]
    fn responses_carry_results_and_errors() {
        let ok = Message::parse(r#"{"jsonrpc":"2.0","id":3,"result":{"a":1}}"#).unwrap();
        assert_eq!(ok, Message::Response { id: json!(3), result: Ok(json!({"a": 1})) });
        let line = serde_json::to_string(&reply(json!(4), Err(RpcError::new(ErrorKind::NotFound, "no task t-1")))).unwrap();
        let Message::Response { result: Err(error), .. } = Message::parse(&line).unwrap() else { panic!("not an error response") };
        assert_eq!((error.code, error.kind(), error.message.as_str(), error.data.hint.as_str()), (-32000, ErrorKind::NotFound, "no task t-1", ""));
    }

    #[test]
    fn bad_messages_are_classified() {
        assert_eq!(Message::parse("{").unwrap_err().kind(), ErrorKind::ParseError);
        assert_eq!(Message::parse("[]").unwrap_err().kind(), ErrorKind::InvalidRequest);
        assert_eq!(Message::parse(r#"{"jsonrpc":"1.0","method":"x"}"#).unwrap_err().kind(), ErrorKind::InvalidRequest);
        assert_eq!(Message::parse(r#"{"jsonrpc":"2.0","id":1,"method":"x","params":[1]}"#).unwrap_err().kind(), ErrorKind::InvalidRequest);
    }

    #[test]
    fn error_codes_and_exit_codes_follow_herdr_and_hive() {
        assert_eq!(ErrorKind::UnknownMethod.code(), -32601);
        assert_eq!(ErrorKind::UnsupportedGeneration.code(), -32000);
        assert_eq!(ErrorKind::InvalidParams.exit_code(), 2);
        assert_eq!(ErrorKind::NotFound.exit_code(), 3);
        assert_eq!(ErrorKind::Internal.exit_code(), 1);
        assert_eq!(serde_json::to_value(ErrorKind::UnsupportedGeneration).unwrap(), json!(ErrorKind::UnsupportedGeneration.as_str()));
    }

    #[test]
    fn lines_round_trip_and_end_at_eof() {
        let mut out = Vec::new();
        write_line(&mut out, &json!({"a": 1})).unwrap();
        write_line(&mut out, &json!({"b": 2})).unwrap();
        out.extend_from_slice(b"{\"c\":3}");
        let mut reader = io::BufReader::with_capacity(4, &out[..]);
        let mut buf = Vec::new();
        let mut lines = Vec::new();
        while read_line(&mut reader, &mut buf).unwrap() {
            lines.push(String::from_utf8(buf.clone()).unwrap());
        }
        assert_eq!(lines, [r#"{"a":1}"#, r#"{"b":2}"#, r#"{"c":3}"#]);
    }

    #[test]
    fn an_overlong_line_is_refused() {
        let long = vec![b'x'; MAX_LINE + 1];
        let mut buf = Vec::new();
        let error = read_line(&mut &long[..], &mut buf).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}

#[cfg(test)]
mod slow_reply_tests {
    #[test]
    fn a_slow_op_is_an_op_of_the_catalog() {
        let catalog = include_str!("../../../api/ktrl-ops.json");
        for op in ["review.publish", "pr.open", "branch.push", "repo.commit", "branch.sync", "machine.add", "machine.remove", "machine.rename", "machine.update"] {
            assert!(super::slow_reply(op).is_some(), "{op}");
            assert!(catalog.contains(&format!("\"{op}\"")), "{op} is no op in api/ktrl-ops.json");
        }
        assert_eq!(super::slow_reply("session.list"), None);
    }
}

#[cfg(test)]
mod held_reply_tests {
    use std::time::Duration;

    use serde_json::json;

    use super::held_reply;

    #[test]
    fn only_calls_that_wait_hold_their_reply_for_their_timeout_or_its_default() {
        assert_eq!(held_reply("session.wait", &json!({"sessions": ["s"]})), Some(Duration::from_secs(300)));
        assert_eq!(held_reply("session.wait", &json!({"timeout": 900})), Some(Duration::from_secs(900)));
        assert_eq!(held_reply("session.send", &json!({"wait": true})), Some(Duration::from_secs(180)));
        assert_eq!(held_reply("terminal.send", &json!({"wait": true, "timeout": 5})), Some(Duration::from_secs(5)));
        assert_eq!(held_reply("session.send", &json!({"text": "hi"})), None);
        assert_eq!(held_reply("session.list", &json!({})), None);
    }
}

#[cfg(test)]
mod panic_message_tests {
    use super::panic_message;

    #[test]
    fn a_panic_payload_gives_its_text() {
        let text = |f: fn()| panic_message(&*std::panic::catch_unwind(f).unwrap_err()).to_owned();
        let (literal, formatted, other) = (text(|| panic!("plain")), text(|| panic!("formatted {}", 7)), text(|| std::panic::panic_any(7_u8)));
        assert_eq!(literal, "plain");
        assert_eq!(formatted, "formatted 7");
        assert_eq!(other, "a panic with no message");
    }
}
