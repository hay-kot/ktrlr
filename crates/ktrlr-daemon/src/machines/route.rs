//! The router in front of the session handlers (remote-machines design,
//! Decision 6). An op that names a machine, through a qualified id or a
//! `machine` input, goes to that machine's daemon over its call stream, or
//! over the connection for ends (`ends`). A list asks every machine and merges. Everything else runs here.
//!
//! The hub forwards every id as `local/<id>` and every create as
//! `machine: "local"`, so the remote runs it on its own data and never
//! relays it to a machine it links to itself.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ktrlr_kernel::Timestamp;
use ktrlr_ops::Validate;
use ktrlr_ops::agent::repos::RepoListIn;
use ktrlr_ops::agent::reviews::ReviewListIn;
use ktrlr_ops::agent::sessions::SessionListIn;
use ktrlr_ops::agent::workspaces::WorkspaceId;
use ktrlr_ops::core::inbox::{CardKind, InboxItemPostIn, InboxListIn};
use ktrlr_ops::core::machines::{LOCAL, LinkState, MachineStatus};
use ktrlr_ops::core::runs::{DEFAULT_LIST_LIMIT, MAX_LIST_LIMIT, RunListIn};
use ktrlr_ops::core::tags::TagListIn;
use ktrlr_proto::{ErrorKind, RpcError};
use runs::Run;
use serde_json::{Value, json};
use sessions::view::SessionView;

use super::conn::{Conn, Deadline};
use super::ends::{ENDS, names_of};
use super::qualify;
use super::remote::{cached_repos, cached_runs, cached_sessions, save_rows, saved_topic};
use super::tasks;
use crate::{Caller, Inner, State, op_ids};

/// Ops whose target is a session reference under `session`.
const BY_SESSION: &[&str] = &[
    "session.show",
    "session.read",
    "session.send",
    "session.stop",
    "session.switch",
    "session.start",
    "session.open",
    "session.risk",
    "session.recycle",
    "session.delete",
    "drive.show",
    "diff.changes",
    "diff.files",
    "diff.context",
    "diff.branches",
    "diff.locate",
    "branch.list",
    "branch.switch",
    "branch.push",
    "branch.sync",
    "session.ship",
    "pr.draft",
    "pr.open",
    "conversation.show",
    "conversation.switch",
    "conversation.send",
    "conversation.shell",
    "conversation.answer",
    "conversation.dismiss",
    "conversation.interrupt",
    "conversation.queue",
    "conversation.queue_move",
    "conversation.queue_remove",
    "conversation.queue_send",
    "conversation.mode",
    "conversation.attach",
    "conversation.files",
    "conversation.history",
    "conversation.model",
    "conversation.image",
    "conversation.close",
    "conversation.new",
    "conversation.task_output",
    "conversation.task_stop",
    "conversation.subagent_stop",
    "conversation.subagent_show",
    "share.create",
];
/// Ops whose target is a share id under `share`: the share lives on the machine its id names.
const BY_SHARE: &[&str] = &[
    "share.show",
    "share.allow",
    "share.deny",
    "share.invite",
    "share.remove",
    "share.role",
    "share.parts",
    "share.diff_show",
    "share.uninvite",
    "share.link",
    "share.typing",
    "share.chat",
    "share.extend",
    "share.stop",
    "share.approve",
    "share.reject",
    "share.level",
    "share.threads",
    "share.send_threads",
];
/// Ops whose target is a comment thread's id under `thread`: the thread lives on the machine its id names.
const BY_THREAD: &[&str] = &["share.reply", "share.resolve", "share.edit_comment", "share.delete_comment"];
/// Ops whose target is a joined share id under `joined`: the joined share lives on the machine its id names.
const BY_JOINED: &[&str] = &[
    "share.joined",
    "share.joined_image",
    "share.joined_documents",
    "share.joined_document",
    "share.joined_diff",
    "share.joined_diff_files",
    "share.joined_threads",
    "share.joined_thread",
    "share.joined_tasks",
    "share.leave",
    "share.propose",
    "share.withdraw",
    "share.joined_typing",
    "share.joined_chat",
    "share.joined_stop",
    "share.answer",
];
/// Ops that only read: a failed call cannot have changed anything.
/// `task.next` is a write only with `assign`, and the hub refuses that for another machine, so a forwarded one reads.
const READS: &[&str] = &[
    "tag.list",
    "ask.wait",
    "ask.list",
    "session.show",
    "session.read",
    "session.risk",
    "session.list",
    "conversation.show",
    "conversation.history",
    "conversation.past",
    "conversation.image",
    "conversation.task_output",
    "conversation.subagent_show",
    "task.show",
    "task.list",
    "task.next",
    "task_group.list",
    "memory.show",
    "memory.list",
    "memory.search",
    "memory.recall",
    "memory.graph",
    "memory.revisions",
    "memory.uses",
    "run.show",
    "run.logs",
    "run.list",
    "repo.list",
    "workspace.list",
    "workspace.show",
    "workspace.library",
    "plugin.list",
    "plugin.show",
    "plugin.pieces",
    "plugin.migration",
    "plugin_collection.list",
    "plugin_job.list",
    "plugin_binding.list",
    "plugin_input.list",
    "plugin_source.list",
    "plugin.catalog",
    "plugin.versions",
    "plugin.check_updates",
    "rules.resolve",
    "repo.info",
    "repo.status",
    "repo.diff",
    "review.list",
    "review.state",
    "diff.changes",
    "diff.files",
    "diff.context",
    "diff.branches",
    "diff.locate",
    "branch.list",
    "schedule.list",
    "schedule.preview",
    "share.list",
    "share.show",
    "share.decisions",
    "share.joined",
    "share.joined_image",
    "share.joined_documents",
    "share.joined_document",
    "share.joined_diff",
    "share.joined_diff_files",
    "share.joined_threads",
    "share.joined_tasks",
    "share.threads",
    "drive.projects",
    "drive.list",
    "drive.read",
    "drive.file",
    "drive.table",
    "drive.search",
    "drive.resolve",
    "glossary.list",
    "glossary.define",
    "glossary.match",
    "file.read",
    "file.bytes",
    "file.list",
    "port.listening",
    "kv.get",
    "kv.list",
    "push.list",
    "inbox.list",
    "workflow.list",
    "workflow.get",
    "workflow.preview",
    "inbox_item.list",
    "inbox_item.show",
    "inbox_item.pr",
    "inbox_item.image",
    "action.list",
    "daemon.paths",
    "debug.stats",
    "debug.profile",
    "debug.terminal_cpu",
    // A report is best effort and repeats, so a failed call needs no retry key.
    "input.active",
];
/// Ops whose target is a run id under `run`.
const BY_RUN: &[&str] = &["run.show", "run.logs", "run.cancel", "run.retry"];
/// How long `session.send` with `wait` may take when it gives no timeout.
const DEFAULT_SEND_WAIT: f64 = ktrlr_proto::SEND_WAIT_DEFAULT_S;
/// How long a call waits for a daemon that has just started to read core's machine list.
const FIRST_SYNC_WAIT: Duration = Duration::from_secs(3);
const PUBLISH_WAIT: Duration = Duration::from_secs(90);

pub(crate) enum Routed {
    /// Run the op here, with these params.
    Here(Value),
    Done(Result<Value, RpcError>),
}

pub(crate) fn route(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, params: Value) -> Routed {
    match method {
        "session.list" => list(inner, caller, params),
        "session.create" => create(inner, params),
        "conversation.past" => past_conversations(inner, params),
        "session.update" => by_reference(inner, method, "id", params),
        "tag.edit" | "tag.set" => by_reference(inner, method, "id", params),
        "tag.list" => list_tags(inner, caller, params),
        "ask.list" => list_asks(inner, caller, params),
        // An ask goes to its session's machine; one with no session to the machine it names.
        "ask.create" if params.get("session").and_then(Value::as_str).is_some() => by_reference(inner, method, "session", params),
        "ask.create" => by_machine(inner, method, params),
        "ask.wait" | "ask.answer" | "ask.reply" | "ask.cancel" | "ask.withdraw" => by_reference(inner, method, "id", params),
        "run.list" => list_runs(inner, caller, params),
        "share.list" => list_shares(inner, caller, params),
        "share.decisions" => share_decisions(inner, params),
        "repo.list" => list_repos(inner, caller, params),
        "run.exec" => exec(inner, params),
        "terminal.hc" => terminal_hc(inner, params),
        "debug.terminal_cpu" => terminal_cpu(inner, params),
        // A project names its machine and wins over the session; without one the session's machine answers.
        "drive.path" if params.get("project").is_some_and(|p| !p.is_null()) => super::drive_route::by_project(inner, method, params),
        "drive.path" | "drive.init" => by_reference(inner, method, "session", params),
        "drive.resolve" if params.get("project").is_none_or(Value::is_null) => by_reference(inner, method, "session", params),
        "rules.resolve"
        | "machine.which"
        | "daemon.paths"
        | "debug.stats"
        | "debug.profile"
        | "agent.check"
        | "agent.render"
        | "agent.detect"
        | "agent.set"
        | "agent.wire"
        | "agent.view"
        | "setup.check"
        | "piece.rename"
        | "repo_folder.suggest"
        | "repo_folder.set"
        | "repo_checkout.show"
        | "repo_checkout.set"
        | "user.show"
        | "user.set"
        | "share.settings"
        | "share.join"
        | "repo.info"
        | "repo.status"
        | "repo.diff"
        | "repo.commit"
        | "kv.get"
        | "kv.set"
        | "kv.delete"
        | "kv.list"
        | "push.register"
        | "push.unregister"
        | "push.test"
        | "push.list"
        | "session.prune"
        | "task.prune"
        | "task_group.set"
        | "task_group.delete"
        | "file.read"
        | "file.bytes"
        | "file.list"
        | "file.watch"
        | "port.listening" => by_machine(inner, method, params),
        _ if method.starts_with("review.") => reviews(inner, caller, method, params),
        _ if method.starts_with("inbox.") || method.starts_with("inbox_item.") || method.starts_with("inbox_folder.") || method.starts_with("workflow.") => inbox(inner, caller, method, params),
        "action.list" => by_machine(inner, method, params),
        "action.run" => action_run(inner, params),
        _ if BY_RUN.contains(&method) => by_reference(inner, method, "run", params),
        "share.approve" | "share.reject" | "share.comment" => as_hub_caller(inner, caller, method, "share", params),
        _ if BY_THREAD.contains(&method) => as_hub_caller(inner, caller, method, "thread", params),
        "share.create" => share_create(inner, params),
        "share.role" => share_role(inner, caller, params),
        "share.parts" => share_parts(inner, caller, params),
        "share.diff_show" => share_diff_show(inner, caller, params),
        _ if BY_SHARE.contains(&method) => by_reference(inner, method, "share", params),
        _ if BY_JOINED.contains(&method) => by_reference(inner, method, "joined", params),
        _ if BY_SESSION.contains(&method) => by_reference(inner, method, "session", params),
        "task_group.list" => tasks::list_groups(inner, caller, params),
        _ if method.starts_with("task.") => tasks::route(inner, caller, method, params),
        _ if method.starts_with("memory.") => super::memory_route::route(inner, caller, method, params),
        _ if method.starts_with("plugin.")
            || method.starts_with("plugin_collection.")
            || method.starts_with("plugin_job.")
            || method.starts_with("plugin_binding.")
            || method.starts_with("plugin_input.")
            || method.starts_with("plugin_source.") =>
        {
            super::plugin_route::route(inner, caller, method, params)
        }
        _ if method.starts_with("workspace.") || method.starts_with("schedule.") => super::workspace_route::route(inner, caller, method, params),
        _ if method.starts_with("drive.") || method.starts_with("glossary.") => super::drive_route::route(inner, caller, method, params),
        _ => Routed::Here(params),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Here,
    There(String),
}

pub(super) fn linked(inner: &Inner, name: &str) -> bool {
    inner.machines.await_first_sync(FIRST_SYNC_WAIT);
    inner.state().links.entries.contains_key(name)
}

/// Splits `box/s-1a2b` into the machine and the id. A reference with no machine part, or whose first part is no machine, is this daemon's own:
/// session names may hold a slash, so `fix/menu` stays a name. This is Decision 5's bare id, accepted until the app qualifies its ids.
pub(super) fn split<'a>(inner: &Inner, reference: &'a str) -> (Target, &'a str) {
    match reference.split_once('/') {
        Some((LOCAL, rest)) if !rest.is_empty() => (Target::Here, rest),
        Some((machine, rest)) if !rest.is_empty() && linked(inner, machine) => (Target::There(machine.to_owned()), rest),
        _ => (Target::Here, reference),
    }
}

fn by_reference(inner: &Arc<Inner>, method: &str, key: &str, mut params: Value) -> Routed {
    let Some(reference) = params.get(key).and_then(Value::as_str).map(str::to_owned) else { return Routed::Here(params) };
    match split(inner, &reference) {
        (Target::Here, id) => {
            params[key] = json!(id);
            Routed::Here(params)
        }
        (Target::There(machine), id) => {
            params[key] = json!(format!("{LOCAL}/{id}"));
            if method == "drive.show"
                && let Err(e) = own_project(&machine, &mut params)
            {
                return Routed::Done(Err(e));
            }
            let wait = send_wait(method, &params);
            Routed::Done(forward(inner, &machine, method, params, wait))
        }
    }
}

/// An op on another machine's share that records who called: the hub's link carries no caller, so the hub names its own in `on_behalf_of`,
/// when that machine takes the field. An older one gets the call as it was, and records a person.
fn as_hub_caller(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, key: &str, mut params: Value) -> Routed {
    let remote = params.get(key).and_then(Value::as_str).and_then(|reference| match split(inner, reference) {
        (Target::There(machine), _) => Some(machine),
        _ => None,
    });
    if let Some(machine) = remote
        && inner.machines.conn(&machine).is_some_and(|conn| conn.takes(method, "on_behalf_of"))
    {
        name_hub_caller(&inner.state(), caller, &ktrlr_proto::host_name(), &mut params);
    }
    by_reference(inner, method, key, params)
}

/// `share.create` on another machine. A machine whose ktrl does not know documents or tasks shares without them: the app names both parts
/// in every call, and guests then see less than the host picked, never more. The answer names no such part.
fn share_create(inner: &Arc<Inner>, mut params: Value) -> Routed {
    let there = params.get("session").and_then(Value::as_str).and_then(|reference| match split(inner, reference) {
        (Target::There(machine), _) => inner.machines.conn(&machine),
        _ => None,
    });
    if let (Some(conn), Some(map)) = (there, params.as_object_mut()) {
        map.retain(|field, _| !matches!(field.as_str(), "documents" | "tasks") || conn.takes("share.create", field));
    }
    by_reference(inner, "share.create", "session", params)
}

/// `share.role` of another machine's share. That machine reads the hub's link as a person, so the hub refuses a `straight_to_agent` yes that
/// no person here gave (`share::person_says_yes`). A machine whose ktrl does not take the field gets the role alone and keeps its own rule:
/// an Editor's messages skip approval there only while the agent asks.
fn share_role(inner: &Arc<Inner>, caller: Option<&Caller>, mut params: Value) -> Routed {
    let remote = params.get("share").and_then(Value::as_str).and_then(|reference| match split(inner, reference) {
        (Target::There(machine), _) => Some(machine),
        _ => None,
    });
    // A remote too old to take `by` would refuse the whole call for it; there the role works as it always did and makes no answering Editor.
    if let Some(machine) = &remote
        && !inner.machines.conn(machine).is_some_and(|conn| conn.takes("share.role", "by"))
        && let Some(map) = params.as_object_mut()
    {
        map.remove("by");
    }
    if let Some(machine) = remote
        && params.get("straight_to_agent").and_then(Value::as_bool) == Some(true)
    {
        if let Err(e) = crate::share::person_says_yes(&inner.state(), caller) {
            return Routed::Done(Err(e));
        }
        if !inner.machines.conn(&machine).is_some_and(|conn| conn.takes("share.role", "straight_to_agent"))
            && let Some(map) = params.as_object_mut()
        {
            map.remove("straight_to_agent");
        }
    }
    by_reference(inner, "share.role", "share", params)
}

/// `share.parts` of another machine's share. That machine reads the hub's link as a person, so the hub refuses to show documents or tasks
/// unless a person here asked (`share::person_shows_more`), also when they are on already: the hub does not know.
fn share_parts(inner: &Arc<Inner>, caller: Option<&Caller>, mut params: Value) -> Routed {
    let there = params.get("share").and_then(Value::as_str).is_some_and(|reference| matches!(split(inner, reference), (Target::There(_), _)));
    if there {
        let given = params.as_object_mut().and_then(|map| map.remove("on_behalf_of")).and_then(|by| serde_json::from_value(by).ok());
        if ["documents", "tasks", "diff"].iter().any(|part| params.get(part).and_then(Value::as_bool) == Some(true))
            && let Err(e) = crate::share::person_shows_more(&inner.state(), caller, given.as_ref())
        {
            return Routed::Done(Err(e));
        }
    }
    by_reference(inner, "share.parts", "share", params)
}

/// `share.diff_show` of another machine's share, by the rule of `share_parts`: a yes shows more, so only a person here may ask for it.
fn share_diff_show(inner: &Arc<Inner>, caller: Option<&Caller>, mut params: Value) -> Routed {
    let there = params.get("share").and_then(Value::as_str).is_some_and(|reference| matches!(split(inner, reference), (Target::There(_), _)));
    if there {
        let given = params.as_object_mut().and_then(|map| map.remove("on_behalf_of")).and_then(|by| serde_json::from_value(by).ok());
        if let Err(e) = crate::share::person_shows_more(&inner.state(), caller, given.as_ref()) {
            return Routed::Done(Err(e));
        }
    }
    by_reference(inner, "share.diff_show", "share", params)
}

/// Replaces the `on_behalf_of` of a decision bound for another machine with what this hub vouches for, so a caller cannot choose the
/// name the remote records. A person has none: the field goes and the remote records one.
fn name_hub_caller(state: &State, caller: Option<&Caller>, hub: &str, params: &mut Value) {
    let given = params.get("on_behalf_of").and_then(|by| serde_json::from_value(by.clone()).ok());
    match crate::share::forwarded_decider(state, caller, given.as_ref(), hub) {
        Some(by) => params["on_behalf_of"] = json!(by),
        None => {
            if let Some(map) = params.as_object_mut() {
                map.remove("on_behalf_of");
            }
        }
    }
}

/// `drive.show` names its project by the machine's name here (`box/drive/x`); the session's machine knows itself as `local`.
/// A project of any other machine cannot be shown beside this session.
fn own_project(machine: &str, params: &mut Value) -> Result<(), RpcError> {
    let Some(id) = params.get("project").and_then(Value::as_str) else { return Ok(()) };
    match super::drive_route::split(id) {
        Some((named, project)) if named == machine => {
            params["project"] = json!(format!("{LOCAL}/drive/{project}"));
            Ok(())
        }
        _ => Err(RpcError::new(ErrorKind::Invalid, format!("project {id:?} is not on machine {machine}, where the session runs"))
            .hint("the document must be in the Drive of the machine the session runs on")),
    }
}

/// The app asks this for each key that waits, and logs an unknown method as a fault. An older ktrl on the terminal's machine is none.
fn terminal_cpu(inner: &Arc<Inner>, params: Value) -> Routed {
    match by_reference(inner, "debug.terminal_cpu", "terminal", params) {
        Routed::Done(Err(e)) if e.kind() == ErrorKind::UnknownMethod => Routed::Done(Err(RpcError::new(ErrorKind::Unavailable, "the ktrl on the terminal's machine is too old to measure a program"))),
        routed => routed,
    }
}

/// `terminal.hc` runs where its session lives, else on `machine`. The forward waits as long as hc may run.
fn terminal_hc(inner: &Arc<Inner>, params: Value) -> Routed {
    if params.get("session").is_some_and(|s| !s.is_null()) {
        return by_reference(inner, "terminal.hc", "session", params);
    }
    by_machine(inner, "terminal.hc", params)
}

fn hc_wait(params: &Value) -> Duration {
    Duration::from_secs_f64(params["timeout"].as_f64().unwrap_or(ktrlr_ops::agent::terminals::HC_TIMEOUT_DEFAULT_S).clamp(0.0, ktrlr_ops::agent::terminals::HC_TIMEOUT_MAX_S))
}

fn send_wait(method: &str, params: &Value) -> Duration {
    if method == "terminal.hc" {
        return hc_wait(params);
    }
    if method == "branch.push" {
        return sessions::git::PUSH_TIMEOUT;
    }
    // Two reads and up to a few writes of gh, each of which may take its own timeout when GitHub is slow.
    if method == "review.publish" || method == "pr.open" {
        return PUBLISH_WAIT;
    }
    if method == "branch.sync" {
        return sessions::git::SYNC_TIMEOUT * 2 + Duration::from_secs(15);
    }
    if matches!(method, "ask.create" | "ask.wait") {
        return Duration::from_secs_f64(params["wait"].as_f64().unwrap_or(ktrlr_ops::agent::asks::DEFAULT_WAIT_S).clamp(0.0, ktrlr_ops::agent::asks::MAX_WAIT_S));
    }
    if method == "session.send" && params["wait"].as_bool() == Some(true) {
        Duration::from_secs_f64(params["timeout"].as_f64().unwrap_or(DEFAULT_SEND_WAIT).clamp(0.0, 86_400.0))
    } else {
        Duration::ZERO
    }
}

pub(super) fn not_linked(name: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no machine {name:?} in core's list")).hint("ktrl machine list shows them; ktrl machine add adds one")
}

/// Sends an end over the connection for ends, or over the call stream in the time that is left.
fn end(inner: &Inner, calls: &Conn, machine: &str, method: &str, params: Value, deadline: Deadline) -> Result<Value, RpcError> {
    let started = Instant::now();
    let sessions = cached_sessions(&inner.state(), machine).map(|(_, rows)| rows).unwrap_or_default();
    calls.go_ahead(method, &params, &names_of(params["session"].as_str().unwrap_or_default(), &sessions));
    let Some(ends) = inner.machines.conn_for_ends(machine) else { return calls.call(method, params, deadline) };
    ends.call_while_open(method, params.clone(), deadline).unwrap_or_else(|| {
        let left = deadline.within.saturating_sub(started.elapsed());
        calls.call(method, params, Deadline { within: Duration::from_millis(left.as_millis() as u64), ..deadline })
    })
}

/// Calls `method` on `machine` and qualifies the reply. The caller has already made every id in `params` the remote's own.
/// A write carries an `op_id`: the caller's, or one made here, so the remote runs a retry only once.
pub(crate) fn forward(inner: &Arc<Inner>, machine: &str, method: &str, mut params: Value, extra_wait: Duration) -> Result<Value, RpcError> {
    let changes = !READS.contains(&method);
    let op_id = if changes && op_ids::takes_key(method) { Some(keyed(&mut params)?) } else { None };
    let Some(conn) = inner.machines.conn(machine) else { return Err(unreachable(inner, machine, changes)) };
    let link = crate::lock(&inner.config).link.clone();
    let within = if changes { link.change() } else { link.read() } + extra_wait;
    let deadline = Deadline { within, write_line: link.write(), changes, op_id: op_id.as_deref() };
    let mut reply = if ENDS.contains(&method) { end(inner, &conn, machine, method, params, deadline) } else { conn.call(method, params, deadline) }?;
    qualify::reply(machine, method, &mut reply);
    Ok(reply)
}

/// Makes sure `params` holds an `op_id` and returns it.
fn keyed(params: &mut Value) -> Result<String, RpcError> {
    let key = match op_ids::take_key(params)? {
        Some(key) => key,
        None => sessions::new_uuid(),
    };
    params[op_ids::KEY] = json!(key);
    Ok(key)
}

fn unreachable(inner: &Inner, machine: &str, changes: bool) -> RpcError {
    let state = inner.state().links.entries.get(machine).map_or("offline", |entry| super::view(machine, entry).link.as_str());
    let message = if changes { format!("{machine} is {state}; nothing changed") } else { format!("{machine} is {state}") };
    RpcError::new(ErrorKind::Unavailable, message).hint(format!("ktrl machine connect {machine} retries now"))
}

/// The machine an entry names. A workspace id names its machine, which wins over `machine`; an id that does not parse is left for validation to refuse.
fn entry_machine(value: &Value) -> String {
    let workspace = value["workspace"].as_str().and_then(|id| WorkspaceId::parse(id).ok());
    workspace.map_or_else(|| value["machine"].as_str().unwrap_or(LOCAL).to_owned(), |id| id.machine)
}

/// The first entry that names a workspace on one machine and another machine in `machine`.
fn workspace_machine_clash(params: &Value) -> Option<String> {
    let entries = params.get("sessions").and_then(Value::as_array).map_or_else(|| vec![params], |list| list.iter().collect());
    entries.into_iter().find_map(|entry| {
        let id = WorkspaceId::parse(entry["workspace"].as_str()?).ok()?;
        let machine = entry["machine"].as_str().filter(|m| *m != id.machine)?;
        Some(format!("machine {machine:?} is not the workspace's machine {:?}", id.machine))
    })
}

/// A forwarded entry names its workspace by this machine's own key.
fn make_workspace_local(entry: &mut Value) {
    if let Some(id) = entry["workspace"].as_str().and_then(|id| WorkspaceId::parse(id).ok()) {
        entry["workspace"] = json!(WorkspaceId::new(LOCAL, id.key).to_string());
    }
}

/// The machines a create names: the top-level `machine`, or each entry's.
fn create_machines(params: &Value) -> Vec<String> {
    let name = entry_machine;
    match params.get("sessions").and_then(Value::as_array) {
        Some(entries) => entries.iter().map(name).collect(),
        None => vec![name(params)],
    }
}

fn create(inner: &Arc<Inner>, mut params: Value) -> Routed {
    if let Some(message) = workspace_machine_clash(&params) {
        return Routed::Done(Err(RpcError::new(ErrorKind::Invalid, message).hint("a workspace id names its machine, so leave machine out")));
    }
    let named: BTreeSet<String> = create_machines(&params).into_iter().collect();
    let remote: Vec<&String> = named.iter().filter(|m| *m != LOCAL).collect();
    if remote.is_empty() {
        return Routed::Here(params);
    }
    if named.len() > 1 {
        let all: Vec<&str> = named.iter().map(String::as_str).collect();
        return Routed::Done(Err(RpcError::new(ErrorKind::Invalid, format!("a batch must name one machine; it names {}", all.join(", "))).hint("send one session.create per machine")));
    }
    let machine = remote[0].clone();
    if !linked(inner, &machine) {
        return Routed::Done(Err(not_connected(&machine)));
    }
    let rewritten = if let Some(entries) = params.get_mut("sessions").and_then(Value::as_array_mut) {
        entries.iter_mut().try_for_each(|entry| {
            entry["machine"] = json!(LOCAL);
            make_workspace_local(entry);
            make_source_item_local(&machine, entry)
        })
    } else {
        params["machine"] = json!(LOCAL);
        make_workspace_local(&mut params);
        make_source_item_local(&machine, &mut params)
    };
    if let Err(e) = rewritten {
        return Routed::Done(Err(e));
    }
    let workspace_prefix = format!("{LOCAL}/workspace/");
    // The remote names a workspace as its own `local`; the caller knows it by the machine's name.
    Routed::Done(forward(inner, &machine, "session.create", params, Duration::ZERO).map_err(|mut e| {
        e.message = e.message.replace(&workspace_prefix, &format!("{machine}/workspace/"));
        e
    }))
}

/// `conversation.past` runs where a session there would start: on the workspace's machine, else the one `machine` names.
fn past_conversations(inner: &Arc<Inner>, mut params: Value) -> Routed {
    if let Some(message) = workspace_machine_clash(&params) {
        return Routed::Done(Err(RpcError::new(ErrorKind::Invalid, message).hint("a workspace id names its machine, so leave machine out")));
    }
    params["machine"] = json!(entry_machine(&params));
    make_workspace_local(&mut params);
    by_machine(inner, "conversation.past", params)
}

/// A session started on `machine` keeps the item it came from. The remote can only name an item of its own: another machine's item has
/// no name there that the hub could read back, so it is refused before anything is sent.
fn make_source_item_local(machine: &str, entry: &mut Value) -> Result<(), RpcError> {
    let Some(item) = entry["source_item"].as_str().map(str::to_owned) else { return Ok(()) };
    match item.split_once('/') {
        Some((named, rest)) if named == machine => {
            entry["source_item"] = json!(format!("{LOCAL}/{rest}"));
            Ok(())
        }
        _ => Err(RpcError::new(ErrorKind::Invalid, format!("source_item {item:?} is not an item of {machine}, the machine that starts the session"))
            .hint(format!("an item of {machine} is {machine}/<id>; a session on {machine} can only point at {machine}'s items"))),
    }
}

fn not_connected(machine: &str) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, format!("machine {machine:?} is not connected")).hint("ktrl machine list shows the machines this daemon links to")
}

/// `run.exec` with `machine: box` starts the command on box, in a folder of box.
fn exec(inner: &Arc<Inner>, mut params: Value) -> Routed {
    let machine = match params["machine"].as_str() {
        None | Some(LOCAL) => return Routed::Here(params),
        Some(machine) => machine.to_owned(),
    };
    if !linked(inner, &machine) {
        return Routed::Done(Err(not_connected(&machine)));
    }
    params["machine"] = json!(LOCAL);
    Routed::Done(forward(inner, &machine, "run.exec", params, Duration::ZERO))
}

/// `action.run` with `machine: box` runs box's action with box's `actions.yml`. The item is read by the machine that runs the action, so it
/// has to be one that machine can name: an item of box (`box/i-1a2b`). An item of the hub or of a third machine has no name there.
/// A session action runs on the session's machine, so `session: box/s-1` sends the call to box unless `machine` names another one.
fn action_run(inner: &Arc<Inner>, mut params: Value) -> Routed {
    if let Some((owner, rest)) = params["session"].as_str().and_then(|s| s.split_once('/')).map(|(m, r)| (m.to_owned(), r.to_owned())) {
        match params["machine"].as_str() {
            None => params["machine"] = json!(owner),
            Some(machine) if machine == owner => {}
            Some(machine) => {
                return Routed::Done(Err(
                    RpcError::new(ErrorKind::Invalid, format!("session {owner}/{rest} is not a session of {machine}")).hint("a session action runs on the session's machine: leave machine out")
                ));
            }
        }
        if owner != LOCAL {
            params["session"] = json!(format!("{LOCAL}/{rest}"));
        }
    }
    let machine = match params["machine"].as_str() {
        None | Some(LOCAL) => return Routed::Here(params),
        Some(machine) => machine.to_owned(),
    };
    if !linked(inner, &machine) {
        return Routed::Done(Err(not_linked(&machine)));
    }
    if let Some(item) = params["item"].as_str().map(str::to_owned) {
        match item.split_once('/') {
            Some((named, rest)) if named == machine => params["item"] = json!(format!("{LOCAL}/{rest}")),
            _ => {
                return Routed::Done(Err(RpcError::new(ErrorKind::Invalid, format!("item {item:?} is not an item of {machine}, the machine that runs the action"))
                    .hint(format!("run the action on the machine that holds the item, or on this one with machine local, which reads {item} from its own machine"))));
            }
        }
    }
    // `run_on` names where a session starts; the remote's own machine is `local` to it.
    match params["run_on"].as_str() {
        Some(run_on) if run_on == machine => params["run_on"] = json!(LOCAL),
        Some(run_on) if run_on != LOCAL => {
            return Routed::Done(Err(RpcError::new(ErrorKind::Invalid, format!("run_on {run_on:?} is not {machine}, the machine that runs the action"))
                .hint("a launch-session action started on a linked machine starts its session there")));
        }
        _ => {}
    }
    params["machine"] = json!(LOCAL);
    Routed::Done(forward(inner, &machine, "action.run", params, Duration::ZERO))
}

/// `rules.resolve` with `machine: box` reads box's rules, which are box's own config: each daemon applies its own to the sessions it creates.
/// An op whose `machine` input names where it runs: the hub forwards it there.
pub(super) fn by_machine(inner: &Arc<Inner>, method: &str, mut params: Value) -> Routed {
    let machine = match params["machine"].as_str() {
        None | Some(LOCAL) => return Routed::Here(params),
        Some(machine) => machine.to_owned(),
    };
    if !linked(inner, &machine) {
        return Routed::Done(Err(not_linked(&machine)));
    }
    params["machine"] = json!(LOCAL);
    let wait = match method {
        "repo.commit" => crate::repo_changes::COMMIT_TIMEOUT,
        // A fetch from a slow source runs longer than the link's deadline; the machine bounds it with its own git limits.
        "plugin.install" | "plugin.update" | "plugin_source.trust" | "plugin.catalog" | "plugin.versions" | "plugin.check_updates" => ::plugins::fetch::OP_LIMIT,
        "terminal.hc" => hc_wait(&params),
        "ask.create" => send_wait(method, &params),
        "debug.profile" => crate::debug_profile::wait(&params),
        _ => Duration::ZERO,
    };
    Routed::Done(forward(inner, &machine, method, params, wait))
}

/// The one machine a list is narrowed to by its `machine` filter and the machine parts of the ids it filters by, if any.
fn only_machine(inner: &Inner, wanted: Option<&str>, references: &[Option<&str>]) -> Result<Option<String>, RpcError> {
    let mut only: Option<String> = wanted.map(str::to_owned);
    for reference in references.iter().flatten() {
        let machine = match split(inner, reference) {
            (Target::Here, _) => LOCAL.to_owned(),
            (Target::There(machine), _) => machine,
        };
        match &only {
            Some(other) if *other != machine => {
                return Err(RpcError::new(ErrorKind::Invalid, format!("the filters name two machines, {other} and {machine}")).hint("a run and the session or batch it belongs to are on one machine"));
            }
            _ => only = Some(machine),
        }
    }
    Ok(only)
}

/// `run.list`: the runs of every machine, newest first. A remote is asked for its whole list, which the hub keeps for when the machine is offline, and the hub applies the filters and the limit to the merge.
fn list_runs(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<RunListIn>(params.clone()) else { return Routed::Here(params) };
    inner.machines.await_first_sync(FIRST_SYNC_WAIT);
    let only = match only_machine(inner, input.machine.as_deref(), &[input.session.as_deref(), input.batch.as_deref()]) {
        Ok(only) => only,
        Err(e) => return Routed::Done(Err(e)),
    };
    // A reference to a run's session or batch as the merged rows hold it: bare for this daemon's own, qualified for another machine's.
    let as_held =
        |reference: &Option<String>| reference.as_deref().map(|reference| if split(inner, reference).0 == Target::Here { split(inner, reference).1.to_owned() } else { reference.to_owned() });
    let (session, batch) = (as_held(&input.session), as_held(&input.batch));
    let limit = input.limit.unwrap_or(DEFAULT_LIST_LIMIT);
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    local_params["limit"] = json!(limit);
    for (key, held) in [("session", &session), ("batch", &batch)] {
        if let Some(held) = held {
            local_params[key] = json!(held);
        }
    }
    let remote_params = json!({ "machine": LOCAL, "limit": MAX_LIST_LIMIT });
    let keep = |_: &Value| true;
    let how = Merge { method: "run.list", key: "runs", qualify_row: qualify::run_row, cached: cached_runs, keep: &keep };
    let merged = merged(inner, caller, only.as_deref(), &local_params, &remote_params, &how);
    Routed::Done(merged.map(|(mut runs, machines)| {
        runs.retain(|row| run_wanted(row, session.as_deref(), batch.as_deref(), &input));
        runs.sort_by(|a, b| (b["created_at"].as_str(), b["id"].as_str()).cmp(&(a["created_at"].as_str(), a["id"].as_str())));
        runs.truncate(limit);
        json!({ "runs": runs, "machines": machines })
    }))
}

/// A run row against the list's filters, as the run store applies them.
fn run_wanted(row: &Value, session: Option<&str>, batch: Option<&str>, input: &RunListIn) -> bool {
    let Ok(run) = serde_json::from_value::<Run>(row.clone()) else { return true };
    session.is_none_or(|id| run.links.session_id.as_deref() == Some(id))
        && batch.is_none_or(|id| run.links.batch_id.as_deref() == Some(id))
        && input.kind.as_ref().is_none_or(|kind| run.kind == *kind)
        && input.status.is_none_or(|status| run.status == status.status())
}

/// `inbox.*`, `inbox_folder.*` and `workflow.*`: every machine runs its own inboxes and workflows, so the lists merge them and every other
/// op goes to the machine its target id names (`inbox`, `folder`, `parent`, `item` or `workflow`, as `<machine>/<id>`), else to its `machine` input,
/// else here. A machine input that disagrees with the id is refused. A create op has no id yet: it goes to `machine`, else here, and a
/// `folder` of `inbox.create` that names another machine is a mismatch like any other. The remote runs the op as its own
/// (`machine: local`, ids as `local/...`).
fn inbox(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, mut params: Value) -> Routed {
    if method == "inbox.list" || method == "workflow.list" {
        return list_inboxes(inner, caller, method, params);
    }
    if method == "inbox_item.post" {
        return post_item(inner, caller, params);
    }
    let named = params["machine"].as_str().map(str::to_owned);
    let mut of_id = None;
    let keys = id_keys(method);
    for key in &keys {
        let Some(id) = params[*key].as_str().map(str::to_owned) else {
            continue;
        };
        let (machine, rest) = match split(inner, &id) {
            (_, rest) if rest == id => (None, id),
            (Target::Here, rest) => (Some(LOCAL.to_owned()), rest.to_owned()),
            (Target::There(machine), rest) => (Some(machine), rest.to_owned()),
        };
        if let (Some(machine), Some(known)) = (&machine, &of_id)
            && machine != known
        {
            return Routed::Done(Err(
                RpcError::new(ErrorKind::Invalid, format!("the ids name two machines, {known} and {machine}")).hint("an inbox, its folder and a workflow of one call are on one machine")
            ));
        }
        params[*key] = json!(rest);
        of_id = machine.or(of_id);
    }
    let machine = match (named, of_id) {
        (Some(named), Some(of_id)) if named != of_id => {
            return Routed::Done(Err(RpcError::new(ErrorKind::Invalid, format!("machine is {named}, but the id is of {of_id}")).hint("drop machine: the id names it")));
        }
        (Some(machine), _) | (None, Some(machine)) => machine,
        (None, None) => LOCAL.to_owned(),
    };
    if machine == LOCAL {
        params["machine"] = json!(LOCAL);
        return Routed::Here(params);
    }
    if !linked(inner, &machine) {
        return Routed::Done(Err(not_linked(&machine)));
    }
    params["machine"] = json!(LOCAL);
    // An empty `folder`, `parent` or `before` means none (out of a folder, to the top, last) and stays empty.
    for key in &keys {
        if let Some(rest) = params[*key].as_str().filter(|rest| !rest.is_empty()).map(str::to_owned) {
            params[*key] = json!(format!("{LOCAL}/{rest}"));
        }
    }
    let own = |key: &str| params[key].as_str().and_then(|id| id.strip_prefix(&format!("{LOCAL}/"))).map(str::to_owned);
    let seen = own("inbox").filter(|_| method == "inbox.seen");
    let archived = own("item").filter(|_| method == "inbox_item.archive" && params["archived"] != json!(false));
    let marked = own("item").filter(|_| method == "inbox_item.mark" && params["read"] != json!(false));
    let cleared_out = method == "inbox.archive_read";
    let answer = forward(inner, &machine, method, params, Duration::ZERO);
    if let Ok(reply) = &answer {
        // This daemon keeps its own rows for the machine's cards (`remote::append_notify_row`), so it reads them too.
        let state = &mut inner.state();
        let read = if let Some(inbox) = &seen {
            crate::inbox::read_card_notifications(state, &machine, crate::inbox::Read::Inbox(inbox))
        } else if let Some(item) = &archived {
            crate::inbox::read_card_notifications(state, &machine, crate::inbox::Read::Card(item))
        } else if let Some(item) = &marked {
            let cleared: Vec<String> = reply["cleared"].as_array().into_iter().flatten().filter_map(|id| Some(id.as_str()?.rsplit('/').next()?.to_owned())).collect();
            crate::inbox::read_marked_notifications(state, &machine, item, reply["unread"] == json!(true), &cleared)
        } else if cleared_out {
            let archived: Vec<String> = reply["archived"].as_array().into_iter().flatten().filter_map(|id| Some(id.as_str()?.rsplit('/').next()?.to_owned())).collect();
            archived.iter().try_for_each(|item| crate::inbox::read_card_notifications(state, &machine, crate::inbox::Read::Card(item)))
        } else {
            Ok(())
        };
        if let Err(error) = read {
            tracing::warn!(%machine, error = %error.message, "cannot mark the notifications of a linked machine's inbox read");
        }
    }
    Routed::Done(answer)
}

/// `inbox_item.post` names two places, the session's inbox and an inbox of choice. One on one machine goes there as it is. On two, the
/// named inbox's machine takes the card first and the session's machine a copy with the same key: nothing moves between machines.
fn post_item(inner: &Arc<Inner>, caller: Option<&Caller>, mut params: Value) -> Routed {
    let input = match serde_json::from_value::<InboxItemPostIn>(params.clone()) {
        Ok(input) if input.validate().is_ok() => input,
        // The op says what is wrong with it.
        _ => return Routed::Here(params),
    };
    let place = |reference: &str| {
        let (target, rest) = split(inner, reference);
        match target {
            Target::There(machine) => (Some(machine), rest.to_owned()),
            Target::Here => ((rest != reference).then(|| LOCAL.to_owned()), rest.to_owned()),
        }
    };
    let clash = |named: &str, other: &str| Routed::Done(Err(RpcError::new(ErrorKind::Invalid, format!("machine is {named}, but the id is of {other}")).hint("drop machine: the id names it")));
    let inbox = input.inbox.as_deref().map(place);
    let mut session = input.session.as_deref().map(place);
    let named = input.machine.as_deref();
    let inbox = match inbox {
        Some((machine, id)) => {
            if let (Some(named), Some(of_id)) = (named, &machine)
                && named != of_id
            {
                return clash(named, of_id);
            }
            Some((machine.or_else(|| named.map(str::to_owned)).unwrap_or_else(|| LOCAL.to_owned()), id))
        }
        None => None,
    };
    if session.is_none() {
        let state = inner.state();
        session = crate::inbox::posting_session(&state, caller, None).ok().flatten().map(|own| (Some(LOCAL.to_owned()), own.id));
    }
    // Without an inbox, `machine` is the session's.
    if let (None, Some(named), Some((Some(of_id), _))) = (&inbox, named, &session)
        && named != of_id
    {
        return clash(named, of_id);
    }
    let session = session.map(|(machine, id)| {
        let fallback = if inbox.is_none() { named.unwrap_or(LOCAL) } else { LOCAL };
        (machine.unwrap_or_else(|| fallback.to_owned()), id)
    });
    for (machine, _) in inbox.iter().chain(&session) {
        if machine != LOCAL && !linked(inner, machine) {
            return Routed::Done(Err(not_linked(machine)));
        }
    }
    let machine = match (&inbox, &session) {
        (Some((to, _)), Some((of, _))) if to != of => return Routed::Done(post_to_both(inner, caller, params, &input, inbox.as_ref(), session.as_ref())),
        (Some((machine, _)), _) | (None, Some((machine, _))) => machine.clone(),
        (None, None) => named.unwrap_or(LOCAL).to_owned(),
    };
    if machine != LOCAL && !linked(inner, &machine) {
        return Routed::Done(Err(not_linked(&machine)));
    }
    let own = |id: &str| if machine == LOCAL { id.to_owned() } else { format!("{LOCAL}/{id}") };
    if let Some((_, id)) = &inbox {
        params["inbox"] = json!(own(id));
    }
    // A session the call did not name is the caller's: only another machine has to be told it.
    if let Some((_, id)) = &session
        && (input.session.is_some() || machine != LOCAL)
    {
        params["session"] = json!(own(id));
    }
    params["machine"] = json!(LOCAL);
    if machine == LOCAL { Routed::Here(params) } else { Routed::Done(forward(inner, &machine, "inbox_item.post", params, Duration::ZERO)) }
}

fn post_to_both(
    inner: &Arc<Inner>,
    caller: Option<&Caller>,
    mut params: Value,
    input: &InboxItemPostIn,
    inbox: Option<&(String, String)>,
    session: Option<&(String, String)>,
) -> Result<Value, RpcError> {
    let ((to, inbox), (of, session)) = (inbox.expect("an inbox"), session.expect("a session"));
    // A session of this machine that has no inbox must not leave a card behind on the other one.
    if of == LOCAL && input.session.is_some() {
        crate::inbox::posting_session(&inner.state(), caller, Some(session))?;
    }
    let key = match &input.key {
        Some(key) => key.clone(),
        None if input.kind == CardKind::Pr => input.url.as_deref().unwrap_or_default().trim().to_owned(),
        None => ktrlr_kernel::random_id("post-"),
    };
    params["key"] = json!(key);
    params["machine"] = json!(LOCAL);
    let object = params.as_object_mut().expect("a post is an object");
    object.remove("inbox");
    object.remove("session");
    let send = |machine: &str, field: &str, id: &str| {
        let mut params = params.clone();
        if machine != LOCAL {
            params[field] = json!(format!("{LOCAL}/{id}"));
            return forward(inner, machine, "inbox_item.post", params, Duration::ZERO);
        }
        params[field] = json!(id);
        // No caller: the half for the named inbox must not go to the caller's session too.
        let mut reply = crate::call_here(inner, None, "inbox_item.post", params)?;
        qualify::inbox_reply(LOCAL, "inbox_item.post", &mut reply);
        Ok(reply)
    };
    let again = format!("The card has the key {key:?}: a post with it puts both right");
    let mut reply = send(to, "inbox", inbox).map_err(|mut error| {
        // Only an answer that never came leaves the card in doubt.
        if error.kind() == ErrorKind::Unavailable && !error.message.ends_with("nothing changed") {
            error.message = format!("{}. {again}", error.message);
        }
        error
    })?;
    let copy = send(of, "session", session).map_err(|mut error| {
        error.message = format!("the card is posted on {to}, but not in the session's inbox: {}. {again}", error.message);
        error
    })?;
    reply["copy"] = json!({ "id": copy["id"], "machine": copy["machine"], "inbox": copy["inboxes"][0] });
    Ok(reply)
}

/// The inputs of the inbox and workflow ops that name a record by id.
const ID_KEYS: &[&str] = &["inbox", "folder", "parent", "item", "workflow"];

/// `before` names a sibling on the two reorder ops. On `inbox.item.list` it is a cursor, not an id.
fn id_keys(method: &str) -> Vec<&'static str> {
    let mut keys = ID_KEYS.to_vec();
    if matches!(method, "inbox.update" | "inbox_folder.update") {
        keys.push("before");
    }
    keys
}

/// `inbox.list` and `workflow.list`: the inboxes and folders, or the workflows and their nodes, of this daemon and every linked machine,
/// each row naming its machine. A machine that cannot answer shows in `machines` with no rows: its records are its own, and the hub
/// keeps no copy of them.
fn list_inboxes(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<InboxListIn>(params.clone()) else {
        return Routed::Here(params);
    };
    let keys: &[&str] = if method == "inbox.list" { &["inboxes", "folders"] } else { &["workflows", "sources"] };
    inner.machines.await_first_sync(FIRST_SYNC_WAIT);
    // A session's inbox is on the session's machine, so only that one is asked.
    let session = input.session.as_deref().filter(|_| method == "inbox.list");
    let of_session = match session.map(|session| only_machine(inner, input.machine.as_deref(), &[Some(session)])).transpose() {
        Ok(machine) => machine.flatten(),
        Err(e) => return Routed::Done(Err(e)),
    };
    let wanted = of_session.as_deref().or(input.machine.as_deref());
    let session = session.map(|session| split(inner, session).1.to_owned());
    let names: Vec<String> = inner.state().links.entries.keys().filter(|name| wanted.is_none_or(|w| w == name.as_str())).cloned().collect();
    let with_local = wanted.is_none_or(|w| w == LOCAL);
    if !with_local && names.is_empty() {
        return Routed::Done(Err(not_linked(wanted.unwrap_or_default())));
    }
    let list_deadline = crate::lock(&inner.config).link.list();
    let mut own_params = json!({ "machine": LOCAL });
    let mut their_params = own_params.clone();
    if let Some(session) = &session {
        own_params["session"] = json!(session);
        their_params["session"] = json!(format!("{LOCAL}/{session}"));
    }
    let (own, answers) = std::thread::scope(|scope| {
        let jobs: Vec<_> = names.iter().map(|name| scope.spawn(|| list_machine_inbox(inner, name, method, &their_params, list_deadline))).collect();
        let own = with_local.then(|| crate::call_here(inner, caller, method, own_params.clone()));
        (own, jobs.into_iter().filter_map(|job| job.join().ok()).collect::<Vec<_>>())
    });
    let mut out = json!({ "machines": [] });
    for key in keys {
        out[*key] = json!([]);
    }
    let mut take = |mut reply: Value, status: MachineStatus| {
        for key in keys {
            if let (Some(Value::Array(rows)), Some(Value::Array(into))) = (reply.get_mut(*key).map(Value::take), out.get_mut(*key)) {
                into.extend(rows);
            }
        }
        out["machines"].as_array_mut().expect("machines is an array").push(json!(status));
    };
    if let Some(own) = own {
        let mut own = match own {
            Ok(own) => own,
            Err(e) => return Routed::Done(Err(e)),
        };
        qualify::inbox_reply(LOCAL, method, &mut own);
        take(own, MachineStatus { name: LOCAL.to_owned(), state: LinkState::Connected, as_of: None, error: None, stale: false });
    }
    for (reply, status) in answers {
        take(reply, status);
    }
    Routed::Done(Ok(out))
}

/// One linked machine's `inbox.list` or `workflow.list`, its rows named for it, or an empty list with the reason it did not answer.
fn list_machine_inbox(inner: &Arc<Inner>, name: &str, method: &str, params: &Value, deadline: Duration) -> (Value, MachineStatus) {
    let link = crate::lock(&inner.config).link.clone();
    let live = inner.machines.conn(name).map(|conn| conn.call(method, params.clone(), Deadline { within: deadline, write_line: link.write(), changes: false, op_id: None }));
    let mut error = None;
    match live {
        Some(Ok(mut reply)) => {
            qualify::inbox_reply(name, method, &mut reply);
            return (reply, MachineStatus { name: name.to_owned(), state: LinkState::Connected, as_of: None, error: None, stale: false });
        }
        Some(Err(e)) => error = Some(e.message),
        None => {}
    }
    let state = inner.state();
    let entry = state.links.entries.get(name);
    let link_state = entry.map_or(LinkState::Offline, |entry| super::view(name, entry).link);
    let error = error.or_else(|| entry.and_then(|entry| entry.error.clone())).or_else(|| Some(format!("{name} is {}", link_state.as_str())));
    (json!({}), MachineStatus { name: name.to_owned(), state: link_state, as_of: None, error, stale: false })
}

/// `review.*`: a session's reviews live on the session's machine, so the hub routes by `session`. `review.put` without a session is the caller's own,
/// and `review.list` with a repo and no session merges the history of every machine.
fn reviews(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, mut params: Value) -> Routed {
    if method == "review.list" && params.get("session").is_none_or(Value::is_null) {
        return list_reviews(inner, caller, params);
    }
    let Some(reference) = params.get("session").and_then(Value::as_str).map(str::to_owned) else { return Routed::Here(params) };
    let machine = match split(inner, &reference) {
        (Target::There(machine), _) => Some(machine),
        (Target::Here, _) => None,
    };
    if let Err(e) = same_machine_receiver(inner, machine.as_deref(), &mut params) {
        return Routed::Done(Err(e));
    }
    if let Some(machine) = &machine
        && let Err(e) = own_review_ids(machine, method, &mut params)
    {
        return Routed::Done(Err(e));
    }
    by_reference(inner, method, "session", params)
}

/// `review.send`'s `to` must be a session on the reviewed session's machine: the text is typed there, and a review never
/// crosses to another machine. It reaches that machine as its own (`local/<id>`).
fn same_machine_receiver(inner: &Arc<Inner>, machine: Option<&str>, params: &mut Value) -> Result<(), RpcError> {
    let Some(to) = params.get("to").and_then(Value::as_str).map(str::to_owned) else { return Ok(()) };
    let (receiver, rest) = match split(inner, &to) {
        (Target::There(m), rest) => (Some(m), rest),
        (Target::Here, rest) => (None, rest),
    };
    if receiver.as_deref() != machine {
        let on = |m: Option<&str>| m.map_or_else(|| LOCAL.to_owned(), str::to_owned);
        return Err(RpcError::new(ErrorKind::Invalid, format!("to names a session on {}, but the review is of a session on {}: send only within one machine", on(receiver.as_deref()), on(machine)))
            .hint(format!("give a session of {} as {}/<id>", on(machine), on(machine))));
    }
    params["to"] = json!(if machine.is_some() { format!("{LOCAL}/{rest}") } else { rest.to_owned() });
    Ok(())
}

/// The comment and review ids of a call for another machine's session must be that machine's: the remote knows them bare.
fn own_review_ids(machine: &str, method: &str, params: &mut Value) -> Result<(), RpcError> {
    let own = |key: &str, id: &str| {
        id.strip_prefix(&format!("{machine}/"))
            .filter(|rest| !rest.is_empty() && !rest.contains('/'))
            .map(str::to_owned)
            .ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("{key} {id:?} is not an id of machine {machine}, where the session is")).hint(format!("ids of {machine} start with {machine}/")))
    };
    for key in ["comment", "review", "id", "parent"] {
        let Some(id) = params.get(key).and_then(Value::as_str).map(str::to_owned) else { continue };
        params[key] = json!(own(key, &id)?);
    }
    // review.put's comments are objects; review.publish's are ids.
    if method == "review.publish"
        && let Some(ids) = params.get("comments").and_then(Value::as_array)
    {
        let bare = ids.iter().map(|id| own("comments", id.as_str().unwrap_or_default()).map(Value::from)).collect::<Result<Vec<Value>, RpcError>>()?;
        params["comments"] = Value::Array(bare);
    }
    Ok(())
}

/// `review.list` with a repo: the reviews of every machine, newest first. A machine that cannot answer adds none, and `machines` says so.
fn list_reviews(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<ReviewListIn>(params.clone()) else { return Routed::Here(params) };
    let limit = input.limit.unwrap_or(ktrlr_ops::agent::reviews::DEFAULT_LIST_LIMIT);
    let mut own = params;
    own["machine"] = json!(LOCAL);
    own["limit"] = json!(limit);
    let keep = |_: &Value| true;
    let how = Merge { method: "review.list", key: "reviews", qualify_row: qualify::review_row, cached: |_, _| None, keep: &keep };
    let merged = merged(inner, caller, input.machine.as_deref(), &own, &own, &how);
    Routed::Done(merged.map(|(mut reviews, machines)| {
        reviews.sort_by(|a, b| (b["created_at"].as_str(), b["id"].as_str()).cmp(&(a["created_at"].as_str(), a["id"].as_str())));
        reviews.truncate(limit);
        json!({ "reviews": reviews, "machines": machines })
    }))
}

/// `share.list`: the shares of every machine, each naming its machine, and the shares each machine joined. Both are in memory on the machine
/// that holds them, so the hub keeps no copy and an offline machine adds none. A merge joins one list per call, so the joined ones are a second call.
fn list_shares(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<ktrlr_ops::agent::share::ShareListIn>(params.clone()) else { return Routed::Here(params) };
    let own = json!({ "machine": LOCAL });
    let keep = |_: &Value| true;
    let hosted = Merge { method: "share.list", key: "shares", qualify_row: qualify::share_row, cached: |_, _| None, keep: &keep };
    let joined = Merge { method: "share.list", key: "joined", qualify_row: qualify::share_row, cached: |_, _| None, keep: &keep };
    let wanted = input.machine.as_deref();
    let result = merged(inner, caller, wanted, &own, &own, &hosted).and_then(|(shares, machines)| {
        let (joined, _) = merged(inner, caller, wanted, &own, &own, &joined)?;
        Ok(json!({ "shares": shares, "joined": joined, "machines": machines }))
    });
    Routed::Done(result)
}

/// `share.decisions`: the log of one machine. It is the machine `machine` names, else the one the `share` or `session` id names, else this one; ids that
/// name different machines are invalid, as is an id of a machine other than `machine`. A bare id belongs to the machine the call is for.
fn share_decisions(inner: &Arc<Inner>, mut params: Value) -> Routed {
    let mut named: Vec<String> = params.get("machine").and_then(Value::as_str).map(str::to_owned).into_iter().collect();
    for key in ["share", "session"] {
        let Some(reference) = params.get(key).and_then(Value::as_str).map(str::to_owned) else { continue };
        let (target, id) = split(inner, &reference);
        match target {
            Target::There(machine) => named.push(machine),
            Target::Here if reference.starts_with(&format!("{LOCAL}/")) => named.push(LOCAL.to_owned()),
            Target::Here => {}
        }
        params[key] = json!(id);
    }
    if let Some(other) = named.iter().find(|machine| **machine != named[0]) {
        let message = format!("the filters name two machines, {} and {other}", named[0]);
        return Routed::Done(Err(RpcError::new(ErrorKind::Invalid, message).hint("a share and its session are on one machine; give ids of one machine")));
    }
    params["machine"] = json!(named.first().map_or(LOCAL, String::as_str));
    by_machine(inner, "share.decisions", params)
}

/// `repo.list`: the repositories of every machine. Each machine's list is kept for when it is offline.
fn list_repos(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<RepoListIn>(params.clone()) else { return Routed::Here(params) };
    let own = json!({ "machine": LOCAL });
    let keep = |_: &Value| true;
    let how = Merge { method: "repo.list", key: "repos", qualify_row: qualify::repo_row, cached: cached_repos, keep: &keep };
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &own, &own, &how).map(|(repos, machines)| json!({ "repos": repos, "machines": machines })))
}

fn list(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<SessionListIn>(params.clone()) else { return Routed::Here(params) };
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |row: &Value| wanted(&input, row);
    let how = Merge { method: "session.list", key: "sessions", qualify_row: qualify::session_view, cached: cached_sessions, keep: &keep };
    // Every remote lists only its own sessions, whatever it links to.
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &local_params, &local_params, &how).map(|(sessions, machines)| json!({ "sessions": sessions, "machines": machines })))
}

/// `tag.list`: each machine's tags, merged with their machine. Tags are not cached, so an offline machine adds none.
fn list_tags(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<TagListIn>(params.clone()) else { return Routed::Here(params) };
    let own = json!({ "machine": LOCAL });
    let keep = |_: &Value| true;
    let how = Merge { method: "tag.list", key: "tags", qualify_row: qualify::tag_row, cached: |_, _| None, keep: &keep };
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &own, &own, &how).map(|(tags, machines)| json!({ "tags": tags, "machines": machines })))
}

fn list_asks(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<ktrlr_ops::agent::asks::AskListIn>(params.clone()) else { return Routed::Here(params) };
    // A session names its machine, so only that machine is asked.
    let (wanted, session) = match input.session.as_deref().map(|s| split(inner, s)) {
        Some((Target::There(machine), id)) => (Some(machine), Some(format!("{LOCAL}/{id}"))),
        Some((Target::Here, id)) => (Some(LOCAL.to_owned()), Some(id.to_owned())),
        None => (input.machine.clone(), None),
    };
    let mut own = json!({ "all": input.all });
    if let Some(session) = session {
        own["session"] = json!(session);
    }
    if let Some(agent) = &input.agent {
        own["agent"] = json!(agent);
    }
    let keep = |_: &Value| true;
    let how = Merge { method: "ask.list", key: "asks", qualify_row: qualify::ask_row, cached: |_, _| None, keep: &keep };
    Routed::Done(merged(inner, caller, wanted.as_deref(), &own, &own, &how).map(|(mut asks, machines)| {
        crate::asks::fit_merged_list(&mut asks);
        json!({ "asks": asks, "machines": machines })
    }))
}

/// What differs between the lists the hub merges: the rows' key in a reply, how a remote's row is qualified, where its cached rows are, and which of them a filter keeps.
pub(super) struct Merge<'a> {
    pub method: &'static str,
    pub key: &'static str,
    pub qualify_row: fn(&str, &mut Value),
    pub cached: fn(&State, &str) -> Option<(Timestamp, Vec<Value>)>,
    pub keep: &'a (dyn Fn(&Value) -> bool + Sync),
}

/// Asks this daemon and every linked machine `wanted` allows, in parallel, and joins their rows: the local ones first, then each machine's.
pub(super) fn merged(
    inner: &Arc<Inner>,
    caller: Option<&Caller>,
    wanted: Option<&str>,
    local_params: &Value,
    remote_params: &Value,
    how: &Merge,
) -> Result<(Vec<Value>, Vec<MachineStatus>), RpcError> {
    inner.machines.await_first_sync(FIRST_SYNC_WAIT);
    let names: Vec<String> = inner.state().links.entries.keys().filter(|name| wanted.is_none_or(|w| w == name.as_str())).cloned().collect();
    let with_local = wanted.is_none_or(|w| w == LOCAL);
    if !with_local && names.is_empty() {
        return Err(not_linked(wanted.unwrap_or_default()));
    }
    let list_deadline = crate::lock(&inner.config).link.list();

    let (own, answers) = std::thread::scope(|scope| {
        let jobs: Vec<_> = names.iter().map(|name| scope.spawn(|| list_machine(inner, name, how, remote_params, list_deadline))).collect();
        let own = with_local.then(|| crate::call_here(inner, caller, how.method, local_params.clone()));
        (own, jobs.into_iter().filter_map(|job| job.join().ok()).collect::<Vec<_>>())
    });

    let (mut rows, mut machines) = (Vec::new(), Vec::new());
    if let Some(own) = own {
        let mut own = own?;
        if let Some(Value::Array(own_rows)) = own.get_mut(how.key).map(Value::take) {
            rows = own_rows;
        }
        machines.push(MachineStatus { name: LOCAL.to_owned(), state: LinkState::Connected, as_of: None, error: None, stale: false });
    }
    for (machine_rows, status) in answers {
        rows.extend(machine_rows);
        machines.push(status);
    }
    Ok((rows, machines))
}

/// One machine's part of a merged list: its live rows, or its cached rows marked stale when it cannot answer within `deadline`.
fn list_machine(inner: &Arc<Inner>, name: &str, how: &Merge, params: &Value, deadline: Duration) -> (Vec<Value>, MachineStatus) {
    let link = crate::lock(&inner.config).link.clone();
    let live = inner.machines.conn(name).map(|conn| conn.call(how.method, params.clone(), Deadline { within: deadline, write_line: link.write(), changes: false, op_id: None }));
    let mut error = None;
    match live {
        Some(Ok(mut reply)) => {
            let mut rows = match reply.get_mut(how.key).map(Value::take) {
                Some(Value::Array(rows)) => rows,
                _ => Vec::new(),
            };
            if let Some(topic) = saved_topic(how.method) {
                save_rows(&mut inner.state(), name, topic, &rows);
            }
            rows.iter_mut().for_each(|row| (how.qualify_row)(name, row));
            return (rows, MachineStatus { name: name.to_owned(), state: LinkState::Connected, as_of: None, error: None, stale: false });
        }
        Some(Err(e)) => error = Some(e.message),
        None => {}
    }
    let state = inner.state();
    let entry = state.links.entries.get(name);
    let link_state = entry.map_or(LinkState::Offline, |entry| super::view(name, entry).link);
    let error = error.or_else(|| entry.and_then(|entry| entry.error.clone())).or_else(|| Some(format!("{name} is {}", link_state.as_str())));
    match (how.cached)(&state, name) {
        Some((as_of, rows)) => {
            let rows = rows
                .into_iter()
                .filter(|row| (how.keep)(row))
                .map(|mut row| {
                    (how.qualify_row)(name, &mut row);
                    row
                })
                .collect();
            (rows, MachineStatus { name: name.to_owned(), state: link_state, as_of: Some(as_of), error, stale: true })
        }
        None => (Vec::new(), MachineStatus { name: name.to_owned(), state: link_state, as_of: None, error, stale: false }),
    }
}

/// The list's filters, applied to a cached row as the machine's own handler applies them to a live one.
fn wanted(input: &SessionListIn, row: &Value) -> bool {
    let Ok(view) = serde_json::from_value::<SessionView>(row.clone()) else { return true };
    let session = &view.session;
    input.state.map_or(session.state.holds_name(), |filter| crate::agent_sessions::wants(filter, session.state))
        && input.repo.as_ref().is_none_or(|repo| session.repo.eq_ignore_ascii_case(repo))
        && sessions::tags::has_all(&session.tags, &input.tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_create_names_its_machines_from_the_top_or_from_each_entry() {
        assert_eq!(create_machines(&json!({"name": "a"})), ["local"]);
        assert_eq!(create_machines(&json!({"name": "a", "machine": "box"})), ["box"]);
        assert_eq!(create_machines(&json!({"sessions": [{"name": "a"}, {"name": "b", "machine": "box"}]})), ["local", "box"]);
    }

    #[test]
    fn a_publish_of_another_machines_session_names_its_comments_bare() {
        let mut params = json!({"session": "local/s-1", "comments": ["box/rc-1", "box/rc-2"], "event": "comment"});
        own_review_ids("box", "review.publish", &mut params).unwrap();
        assert_eq!(params["comments"], json!(["rc-1", "rc-2"]));
        let mut mixed = json!({"session": "local/s-1", "comments": ["box/rc-1", "other/rc-2"]});
        let refused = own_review_ids("box", "review.publish", &mut mixed).unwrap_err();
        assert!(refused.message.contains("not an id of machine box"), "{refused}");
        let mut put = json!({"session": "local/s-1", "comments": [{"path": "a.rs", "start_line": 1, "text": "x"}]});
        own_review_ids("box", "review.put", &mut put).unwrap();
        assert_eq!(put["comments"][0]["path"], "a.rs", "a put's comments are not ids");
        assert_eq!(send_wait("review.publish", &json!({})), PUBLISH_WAIT);
    }

    fn empty_state() -> State {
        State::new(ktrlr_tasks::TaskStore::open_in_memory().unwrap(), sessions::SessionStore::open_in_memory().unwrap(), crate::RunStore::open_in_memory().unwrap())
    }

    #[test]
    fn a_decision_for_another_machine_carries_the_hub_as_its_caller() {
        let state = empty_state();
        let verified = Caller { verified: true, ..Caller::free("s-1") };
        let mut agent = json!({"share": "box/sh-1", "proposal": "p1"});
        name_hub_caller(&state, Some(&verified), "mac", &mut agent);
        assert_eq!(agent["on_behalf_of"]["kind"], "agent");
        let name = agent["on_behalf_of"]["name"].as_str().unwrap();
        assert!(name.contains("s-1") && name.ends_with(" (mac)"), "{name}");

        let mut person = json!({"share": "box/sh-1", "on_behalf_of": {"kind": "agent", "name": ""}});
        name_hub_caller(&state, None, "mac", &mut person);
        assert!(person.get("on_behalf_of").is_none(), "a person's call goes as it is, and the remote records a person: {person}");

        let mut stray = json!({"share": "box/sh-1", "on_behalf_of": {"kind": "agent", "name": "claude\u{202e}"}});
        name_hub_caller(&state, None, "mac", &mut stray);
        assert!(stray.get("on_behalf_of").is_none(), "{stray}");
    }

    #[test]
    fn a_send_waits_as_long_as_its_timeout() {
        assert_eq!(send_wait("session.send", &json!({"wait": true, "timeout": 20.0})), Duration::from_secs(20));
        assert_eq!(send_wait("session.send", &json!({"wait": true})), Duration::from_secs(180));
        assert_eq!(send_wait("session.send", &json!({"text": "hi"})), Duration::ZERO);
        assert_eq!(send_wait("session.stop", &json!({"wait": true})), Duration::ZERO);
    }
}
