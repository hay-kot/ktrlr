//! `memory.*` through the hub. A memory lives on one machine and its id names it (`box/mem-1a2b3c4d`); a bare id or
//! `local/<id>` is this daemon's own. Lists and searches ask every machine unless `machine` names one.
//!
//! Links may point at another machine's records. Machine names are this hub's own (they change on `machine.rename` and
//! mean nothing on another machine), so a store keeps a target as the owning machine's id instead: bare for its own
//! records, `<machine id>/<id>` for another machine's. `targets_in` turns the names a caller gives into that form before
//! a store sees them, and `names_out` turns stored ids back into this hub's names on the way to a client. A daemon
//! answering a hub leaves the ids alone, because its own names mean nothing to the hub.

use std::sync::Arc;
use std::time::Duration;

use ktrlr_kernel::Timestamp;
use ktrlr_ops::agent::memory::MemoryRecallIn;
use ktrlr_ops::core::machines::{LOCAL, LinkState, MachineStatus};
use ktrlr_ops::core::memory::{ALL_MACHINES, MAX_LIST_LIMIT, MemoryCopyIn, MemoryFilterIn, MemoryGraphIn, MemoryGraphOut, MemoryRow};
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::conn::Deadline;
use super::route::{Routed, Target, forward, linked, not_linked, split};
use crate::{Caller, Inner};

/// The ops whose target is a memory id under `id`.
const BY_ID: &[&str] = &["memory.show", "memory.edit", "memory.retire", "memory.restore", "memory.delete", "memory.feedback", "memory.approve", "memory.revisions", "memory.uses"];
/// The write ops, which record who acts.
const WRITES: &[&str] = &["memory.add", "memory.edit", "memory.retire", "memory.restore", "memory.delete", "memory.feedback", "memory.approve"];
/// The reads that leave out other users' private memories.
const READS_FOR_A_USER: &[&str] = &["memory.list", "memory.search", "memory.recall", "memory.graph"];

/// Names this daemon's user as the reader, unless the call names one: another machine filters for the hub's user, not
/// its own, and a hub that relays a call keeps the user its own hub named.
fn with_viewer(inner: &Inner, params: &mut Value) {
    if params.get("user").is_none_or(|u| u.as_str().is_none_or(|u| u.trim().is_empty())) && params.is_object() {
        params["user"] = json!(inner.state().user.clone());
    }
}

/// Link kinds whose target is a record on one machine.
const OWNED_KINDS: &[&str] = &["memory", "task", "review", "session", "drive"];

pub(super) fn route(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, mut params: Value) -> Routed {
    if READS_FOR_A_USER.contains(&method) {
        with_viewer(inner, &mut params);
    }
    match method {
        "memory.list" | "memory.search" => fan_out(inner, caller, method, params),
        "memory.add" => add(inner, caller, params),
        "memory.recall" => recall(inner, caller, params),
        "memory.graph" => graph(inner, caller, params),
        "memory.copy" => copy(inner, caller, params),
        _ if BY_ID.contains(&method) => by_id(inner, caller, method, params),
        _ => Routed::Here(params),
    }
}

/// Whether `text` is a daemon's own machine id: `m-` and 16 characters of `[0-9a-z]`.
pub(crate) fn is_machine_id(text: &str) -> bool {
    text.strip_prefix("m-").is_some_and(|rest| rest.len() == 16 && rest.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()))
}

/// The machine id of `target`, the machine an op runs on: this daemon's own for `Here`.
fn id_of(inner: &Inner, target: &Target) -> Result<String, RpcError> {
    match target {
        Target::Here => Ok(inner.machines.machine_id.clone()),
        Target::There(name) => inner.machines.peers.get(name).ok_or_else(|| unknown_machine(name)),
    }
}

fn unknown_machine(name: &str) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, format!("this daemon has not met machine {name} yet, so it cannot name it in a link")).hint(format!("ktrl machine connect {name}, then try again"))
}

/// One target as the store of the machine with id `to` keeps it. `reference` is as a caller of this daemon writes it:
/// `local/x`, `box/x`, `<machine id>/x`, or a bare `x` for this daemon's own.
fn stored_target(inner: &Inner, to: &str, reference: &str) -> Result<String, RpcError> {
    let (owner, rest) = match reference.split_once('/') {
        Some((LOCAL, rest)) if !rest.is_empty() => (inner.machines.machine_id.clone(), rest),
        Some((first, rest)) if !rest.is_empty() && is_machine_id(first) => (first.to_owned(), rest),
        Some((first, rest)) if !rest.is_empty() && linked(inner, first) => (inner.machines.peers.get(first).ok_or_else(|| unknown_machine(first))?, rest),
        _ => (inner.machines.machine_id.clone(), reference),
    };
    Ok(if owner == to { rest.to_owned() } else { format!("{owner}/{rest}") })
}

/// Puts every link target and the author's session of `params` in the form the store of machine `to` keeps.
fn targets_in(inner: &Inner, to: &str, params: &mut Value) -> Result<(), RpcError> {
    for key in ["links", "add_link"] {
        for link in params.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
            if !link["kind"].as_str().is_some_and(|kind| OWNED_KINDS.contains(&kind)) {
                continue;
            }
            if let Some(target) = link["target"].as_str().map(str::to_owned) {
                link["target"] = json!(stored_target(inner, to, &target)?);
            }
        }
    }
    if let Some(session) = params.pointer("/author/session").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned) {
        params["author"]["session"] = json!(stored_target(inner, to, &session)?);
    }
    Ok(())
}

/// One stored `<machine id>/x` as this hub names it: `local/x` for its own, `<name>/x` for a machine it links to. An id it
/// does not know stays as it is. Anything else was already qualified.
fn named(inner: &Inner, text: &str) -> Option<String> {
    let (first, rest) = text.split_once('/')?;
    if !is_machine_id(first) {
        return None;
    }
    if first == inner.machines.machine_id {
        return Some(format!("{LOCAL}/{rest}"));
    }
    let names = inner.state().links.entries.keys().cloned().collect::<Vec<_>>();
    names.into_iter().find(|name| inner.machines.peers.get(name).as_deref() == Some(first)).map(|name| format!("{name}/{rest}"))
}

/// Turns stored machine ids in a memory answer into this hub's names. Run on the answer to a client, never to a hub.
pub(crate) fn names_out(inner: &Inner, method: &str, reply: &mut Value) {
    if !method.starts_with("memory.") {
        return;
    }
    fn walk(inner: &Inner, value: &mut Value) {
        match value {
            Value::Object(map) => {
                let owned = map.get("kind").and_then(Value::as_str).is_some_and(|kind| OWNED_KINDS.contains(&kind));
                for (key, field) in map.iter_mut() {
                    match field {
                        Value::String(text) if (key == "target" && owned) || key == "session" => {
                            if let Some(name) = named(inner, text) {
                                *text = name;
                            }
                        }
                        _ => walk(inner, field),
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| walk(inner, item)),
            _ => {}
        }
    }
    walk(inner, reply);
}

/// The author a forwarded write carries: the remote cannot see this daemon's caller, so the hub says who it is.
fn with_author(inner: &Inner, caller: Option<&Caller>, params: &mut Value) {
    if params.get("author").is_some_and(|a| !a.is_null()) {
        return;
    }
    let author = {
        let state = inner.state();
        crate::memories::caller_author(&state, caller)
    };
    params["author"] = json!(author);
}

/// The caller of a read that goes to another machine, which keeps the session as `<this machine's id>/<session>`: it cannot
/// see this daemon's caller, and records the use under the one the hub names. A hub that relays a call keeps the one it got.
fn remote_used_by(inner: &Inner, caller: Option<&Caller>) -> Option<Value> {
    let mut by = crate::memories::used_by(&inner.state(), caller)?;
    by.session = format!("{}/{}", inner.machines.machine_id, by.session);
    Some(json!(by))
}

fn with_used_by(inner: &Inner, caller: Option<&Caller>, params: &mut Value) {
    if params.get("used_by").is_some_and(|by| !by.is_null()) {
        return;
    }
    if let Some(by) = remote_used_by(inner, caller) {
        params["used_by"] = by;
    }
}

/// A create without `scope` takes the calling session's; only this machine knows its own sessions.
fn with_caller_scope(inner: &Inner, caller: Option<&Caller>, params: &mut Value) {
    if params.get("scope").is_some_and(|scope| !scope.is_null()) {
        return;
    }
    if let Some(scope) = crate::memories::caller_scope(&inner.state(), caller) {
        params["scope"] = json!(scope);
    }
}

fn add(inner: &Arc<Inner>, caller: Option<&Caller>, mut params: Value) -> Routed {
    let target = match params["machine"].as_str() {
        None | Some(LOCAL) => Target::Here,
        Some(machine) if !linked(inner, machine) => return Routed::Done(Err(not_linked(machine))),
        Some(machine) => Target::There(machine.to_owned()),
    };
    let to = match id_of(inner, &target) {
        Ok(id) => id,
        Err(e) => return Routed::Done(Err(e)),
    };
    with_author(inner, caller, &mut params);
    with_caller_scope(inner, caller, &mut params);
    if let Err(e) = targets_in(inner, &to, &mut params) {
        return Routed::Done(Err(e));
    }
    params["machine"] = json!(LOCAL);
    match target {
        Target::Here => Routed::Here(params),
        Target::There(machine) => Routed::Done(forward(inner, &machine, "memory.add", params, Duration::ZERO)),
    }
}

fn by_id(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, mut params: Value) -> Routed {
    let Some(reference) = params["id"].as_str().map(str::to_owned) else { return Routed::Here(params) };
    let (target, id) = split(inner, &reference);
    params["id"] = json!(id);
    if let Some(replacement) = params["replaced_by"].as_str().filter(|r| !r.is_empty()).map(str::to_owned) {
        match split(inner, &replacement) {
            (found, rest) if found == target => params["replaced_by"] = json!(rest),
            _ => {
                return Routed::Done(Err(RpcError::new(ErrorKind::Invalid, format!("replaced_by {replacement:?} is on another machine than {reference:?}"))
                    .hint("a replacement is a memory of the same machine; memory.copy brings one over")));
            }
        }
    }
    if let Some(use_ref) = params["use"].as_str().filter(|r| !r.is_empty()).map(str::to_owned) {
        match split(inner, &use_ref) {
            (found, rest) if found == target => params["use"] = json!(rest),
            _ => {
                return Routed::Done(Err(RpcError::new(ErrorKind::Invalid, format!("use {use_ref:?} is on another machine than {reference:?}"))
                    .hint("give the use id that a recall, search or show of this memory answered")));
            }
        }
    }
    if WRITES.contains(&method) {
        let to = match id_of(inner, &target) {
            Ok(id) => id,
            Err(e) => return Routed::Done(Err(e)),
        };
        // memory.delete records no author: a remote whose surface comes from the catalog refuses a field it does not take.
        if crate::surface::own().surface.has_field(method, "author") {
            with_author(inner, caller, &mut params);
        }
        if let Err(e) = targets_in(inner, &to, &mut params) {
            return Routed::Done(Err(e));
        }
    }
    if method == "memory.show" && target != Target::Here {
        with_used_by(inner, caller, &mut params);
    }
    match target {
        Target::Here => Routed::Here(params),
        Target::There(machine) => Routed::Done(forward(inner, &machine, method, params, Duration::ZERO)),
    }
}

/// `memory.list` and `memory.search` on this daemon and every machine `machine` allows, merged: local rows first, then each machine's.
/// Ids in `ids` name their machines, so each machine is asked only for its own.
fn fan_out(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, params: Value) -> Routed {
    let Ok(filter) = serde_json::from_value::<MemoryFilterIn>(params.clone()) else { return Routed::Here(params) };
    inner.machines.await_first_sync(Duration::from_secs(3));
    let wanted = filter.one_machine().map(str::to_owned);
    let names: Vec<String> = inner.state().links.entries.keys().filter(|name| wanted.as_deref().is_none_or(|w| w == name.as_str())).cloned().collect();
    let with_local = wanted.as_deref().is_none_or(|w| w == LOCAL);
    if !with_local && names.is_empty() {
        return Routed::Done(Err(not_linked(wanted.as_deref().unwrap_or_default())));
    }
    let remote_by = if method == "memory.search" && params.get("used_by").is_none_or(Value::is_null) { remote_used_by(inner, caller) } else { None };
    let params_for = |machine: &Target| -> Option<Value> {
        let mut own = params.clone();
        own["machine"] = json!(LOCAL);
        if let (Target::There(_), Some(by)) = (machine, &remote_by) {
            own["used_by"] = by.clone();
        }
        if !filter.ids.is_empty() {
            let ids: Vec<String> = filter
                .ids
                .iter()
                .filter_map(|id| match split(inner, id) {
                    (found, rest) if found == *machine => Some(rest.to_owned()),
                    _ => None,
                })
                .collect();
            if ids.is_empty() {
                return None;
            }
            own["ids"] = json!(ids);
        }
        Some(own)
    };
    let deadline = crate::lock(&inner.config).link.list();
    let (own, answers) = std::thread::scope(|scope| {
        let jobs: Vec<_> = names
            .iter()
            .map(|name| {
                let own = params_for(&Target::There(name.clone()));
                scope.spawn(move || (name.clone(), own.map(|own| ask(inner, name, method, own, deadline))))
            })
            .collect();
        let own = if with_local { params_for(&Target::Here).map(|own| crate::call_here(inner, caller, method, own)) } else { None };
        (own, jobs.into_iter().filter_map(|job| job.join().ok()).collect::<Vec<_>>())
    });
    let mut rows = Vec::new();
    let mut machines = Vec::new();
    if with_local {
        if let Some(own) = own {
            match own {
                Ok(mut own) => {
                    if let Some(Value::Array(found)) = own.get_mut("memories").map(Value::take) {
                        rows.extend(found);
                    }
                }
                Err(e) => return Routed::Done(Err(e)),
            }
        }
        machines.push(MachineStatus { name: LOCAL.to_owned(), state: LinkState::Connected, as_of: None, error: None, stale: false });
    }
    for (name, answer) in answers {
        match answer {
            None => machines.push(MachineStatus { name, state: LinkState::Connected, as_of: None, error: None, stale: false }),
            Some(Ok(mut reply)) => {
                if let Some(Value::Array(found)) = reply.get_mut("memories").map(Value::take) {
                    rows.extend(found);
                }
                machines.push(MachineStatus { name, state: LinkState::Connected, as_of: None, error: None, stale: false });
            }
            Some(Err(error)) => {
                let state = inner.state().links.entries.get(&name).map_or(LinkState::Offline, |entry| super::view(&name, entry).link);
                let cached = if method == "memory.list" { params_for(&Target::There(name.clone())).and_then(|own| cached_list(inner, &name, own)) } else { None };
                match cached {
                    Some((as_of, found)) => {
                        rows.extend(found);
                        machines.push(MachineStatus { name, state, as_of: Some(as_of), error: Some(error), stale: true });
                    }
                    None => machines.push(MachineStatus { name, state, as_of: None, error: Some(error), stale: false }),
                }
            }
        }
    }
    Routed::Done(Ok(json!({ "memories": rows, "machines": machines })))
}

/// A machine's part of a list from this hub's cache, filtered and ordered as its store would: its rows as of its last
/// event, when it cannot answer. Search, recall and graph have no cached answer: they need the machine's own index and
/// checkouts. Cached rows carry no links.
fn cached_list(inner: &Inner, name: &str, params: Value) -> Option<(Timestamp, Vec<Value>)> {
    let input = serde_json::from_value::<MemoryFilterIn>(params).ok()?;
    let (as_of, rows, filter) = {
        let state = inner.state();
        let (as_of, rows) = super::remote::cached_memories(&state, name)?;
        // The repo tags that count are the machine's own, as its store would see them, not this hub's.
        let tag_repos = input.tag.as_deref().map(|tag| super::remote::cached_repos_tagged(&state, name, tag)).unwrap_or_default();
        (as_of, rows, ::memories::ListFilter { tag_repos, ..crate::memories::list_filter(&state, &input) })
    };
    let mut found: Vec<MemoryRow> = rows
        .into_iter()
        .filter_map(|row| serde_json::from_value::<MemoryRow>(row).ok())
        .filter(|m| {
            filter.admits(&::memories::Listed {
                id: &m.id,
                scope: &m.scope,
                kind: &m.kind,
                status: &m.status,
                author_kind: m.author_kind,
                author_user: &m.user,
                visibility: m.visibility,
                tags: &m.tags,
                paths: &m.paths,
                score: m.score,
                approved: m.approved,
            })
        })
        .collect();
    found.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
    if filter.limit > 0 {
        found.truncate(filter.limit);
    }
    let rows = found.into_iter().map(|row| {
        let mut row = json!(row);
        super::qualify::memory_row(name, &mut row);
        row
    });
    Some((as_of, rows.collect()))
}

/// `memory.recall`: on the session's machine, or the one `machine` names, else here. With `machine: all` the hub then asks
/// every other machine for the same repo, files and base scopes (all but project/) the first answer ranked against, and merges the rows by rank.
fn recall(inner: &Arc<Inner>, caller: Option<&Caller>, mut params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<MemoryRecallIn>(params.clone()) else { return Routed::Here(params) };
    let all = input.machine.as_deref() == Some(ALL_MACHINES);
    let named = match input.machine.as_deref().filter(|m| *m != ALL_MACHINES) {
        None => None,
        Some(LOCAL) => Some(Target::Here),
        Some(machine) if linked(inner, machine) => Some(Target::There(machine.to_owned())),
        Some(machine) => return Routed::Done(Err(not_linked(machine))),
    };
    let by_session = match input.session.as_deref().filter(|s| !s.is_empty()) {
        Some(reference) => {
            let (target, id) = split(inner, reference);
            params["session"] = json!(id);
            Some(target)
        }
        None => None,
    };
    let first = match (by_session, named) {
        (Some(session), Some(machine)) if session != machine => {
            return Routed::Done(Err(RpcError::new(ErrorKind::Invalid, "the session is on another machine than machine names").hint("leave machine out, or give machine all")));
        }
        (Some(target), _) | (None, Some(target)) => target,
        (None, None) => Target::Here,
    };
    params["machine"] = json!(LOCAL);
    if first != Target::Here {
        with_used_by(inner, caller, &mut params);
    }
    if !all {
        return match first {
            Target::Here => Routed::Here(params),
            Target::There(machine) => Routed::Done(forward(inner, &machine, "memory.recall", params, Duration::ZERO)),
        };
    }
    inner.machines.await_first_sync(Duration::from_secs(3));
    let answer = match &first {
        Target::Here => crate::call_here(inner, caller, "memory.recall", params).map(|mut own| {
            super::qualify::reply(LOCAL, "memory.recall", &mut own);
            own
        }),
        Target::There(machine) => forward(inner, machine, "memory.recall", params, Duration::ZERO),
    };
    let mut answer = match answer {
        Ok(answer) => answer,
        Err(e) => return Routed::Done(Err(e)),
    };
    let first_name = match &first {
        Target::Here => LOCAL.to_owned(),
        Target::There(machine) => machine.clone(),
    };
    // Repo tags are per machine: each machine adds the project/ scopes its own tags give the repo.
    let base_scopes: Vec<&str> = answer["scopes"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|scope| !scope.starts_with("project/")).collect();
    let mut again = json!({ "repo": answer["repo"], "scopes": base_scopes, "paths": answer["paths"], "query": input.query, "tags": input.tags, "limit": input.limit, "budget": input.budget, "machine": LOCAL, "user": input.user, "include_private": input.include_private });
    // This machine's own part runs with no caller, so it names the caller as a forwarded part does.
    let mut again_here = again.clone();
    match &input.used_by {
        Some(by) => {
            again["used_by"] = json!(by);
            again_here["used_by"] = json!(by);
        }
        None => {
            if let Some(by) = remote_used_by(inner, caller) {
                again["used_by"] = by;
            }
            if let Some(by) = crate::memories::used_by(&inner.state(), caller) {
                again_here["used_by"] = json!(by);
            }
        }
    }
    let others: Vec<String> = inner.state().links.entries.keys().filter(|name| **name != first_name).cloned().collect();
    let deadline = crate::lock(&inner.config).link.list();
    let (own, answers) = std::thread::scope(|scope| {
        let jobs: Vec<_> = others
            .iter()
            .map(|name| {
                let again = again.clone();
                scope.spawn(move || (name.clone(), ask(inner, name, "memory.recall", again, deadline)))
            })
            .collect();
        let own = (first != Target::Here).then(|| {
            crate::call_here(inner, None, "memory.recall", again_here).map(|mut own| {
                super::qualify::reply(LOCAL, "memory.recall", &mut own);
                own
            })
        });
        (own, jobs.into_iter().filter_map(|job| job.join().ok()).collect::<Vec<_>>())
    });
    let connected = |name: &str| MachineStatus { name: name.to_owned(), state: LinkState::Connected, as_of: None, error: None, stale: false };
    let mut rows = take_rows(&mut answer);
    let mut truncated = answer["truncated"].as_bool().unwrap_or(false);
    let mut machines = vec![connected(&first_name)];
    if let Some(own) = own {
        match own {
            Ok(mut own) => {
                rows.extend(take_rows(&mut own));
                truncated |= own["truncated"].as_bool().unwrap_or(false);
                machines.insert(0, connected(LOCAL));
            }
            Err(e) => machines.insert(0, MachineStatus { error: Some(e.message), ..connected(LOCAL) }),
        }
    }
    for (name, reply) in answers {
        match reply {
            Ok(mut reply) => {
                rows.extend(take_rows(&mut reply));
                truncated |= reply["truncated"].as_bool().unwrap_or(false);
                machines.push(connected(&name));
            }
            Err(error) => {
                let state = inner.state().links.entries.get(&name).map_or(LinkState::Offline, |entry| super::view(&name, entry).link);
                machines.push(MachineStatus { name, state, as_of: None, error: Some(error), stale: false });
            }
        }
    }
    rows.sort_by(|a, b| b["rank"].as_i64().cmp(&a["rank"].as_i64()).then_with(|| b["updated_at"].as_str().cmp(&a["updated_at"].as_str())));
    truncated |= crate::memories::cut(&mut rows, input.limit(), input.budget(), |row| row["title"].as_str().map_or(0, |t| t.chars().count()));
    answer["memories"] = json!(rows);
    answer["machines"] = json!(machines);
    answer["truncated"] = json!(truncated);
    Routed::Done(Ok(answer))
}

/// The machine and own id of a memory id named for this hub's caller, or None when no machine here holds it.
fn place(inner: &Inner, id: &str) -> Option<(String, String)> {
    match id.split_once('/') {
        Some((LOCAL, rest)) if !rest.is_empty() => Some((LOCAL.to_owned(), rest.to_owned())),
        Some((machine, rest)) if !rest.is_empty() && !is_machine_id(machine) && linked(inner, machine) => Some((machine.to_owned(), rest.to_owned())),
        Some(_) => None,
        None => Some((LOCAL.to_owned(), id.to_owned())),
    }
}

/// One machine's memories by id with their links, named as this hub names records.
fn graph_rows(inner: &Arc<Inner>, caller: Option<&Caller>, input: &MemoryGraphIn, machine: &str, ids: &[String]) -> Result<Vec<Value>, String> {
    let params = json!({ "ids": ids, "links": true, "status": "all", "limit": MAX_LIST_LIMIT, "machine": LOCAL, "user": input.filter.user, "include_private": input.filter.include_private });
    let mut reply = if machine == LOCAL {
        let mut own = crate::call_here(inner, caller, "memory.list", params).map_err(|e| e.message)?;
        super::qualify::reply(LOCAL, "memory.list", &mut own);
        own
    } else {
        let deadline = crate::lock(&inner.config).link.list();
        ask(inner, machine, "memory.list", params, deadline)?
    };
    names_out(inner, "memory.list", &mut reply);
    Ok(take_rows(&mut reply))
}

/// `memory.graph` across machines: each hop asks every machine its frontier names for those memories with their links.
fn graph(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<MemoryGraphIn>(params.clone()) else { return Routed::Here(params) };
    inner.machines.await_first_sync(Duration::from_secs(3));
    let seeds: Vec<String> = if input.from.is_empty() {
        let mut list = serde_json::to_value(&input.filter).expect("a filter is JSON");
        if input.filter.status.is_none() {
            list["status"] = json!("all");
        }
        let mut listed = match fan_out(inner, caller, "memory.list", list) {
            Routed::Done(Ok(listed)) => listed,
            Routed::Done(Err(e)) => return Routed::Done(Err(e)),
            Routed::Here(_) => return Routed::Here(params),
        };
        super::qualify::reply(LOCAL, "memory.list", &mut listed);
        take_rows(&mut listed).iter().filter_map(|row| row["id"].as_str().map(str::to_owned)).collect()
    } else {
        input
            .from
            .iter()
            .map(|id| match split(inner, id) {
                (Target::Here, own) => format!("{LOCAL}/{own}"),
                (Target::There(machine), own) => format!("{machine}/{own}"),
            })
            .collect()
    };
    let mut asked: Vec<String> = Vec::new();
    let walked = crate::memories::walk(
        seeds,
        input.depth(),
        &input.rels,
        |machine, ids| {
            if !asked.iter().any(|m| m == machine) {
                asked.push(machine.to_owned());
            }
            graph_rows(inner, caller, &input, machine, ids)
        },
        |id| place(inner, id),
    );
    let machines = asked
        .into_iter()
        .map(|name| match walked.errors.get(&name) {
            Some(error) => {
                let state = inner.state().links.entries.get(&name).map_or(LinkState::Offline, |entry| super::view(&name, entry).link);
                MachineStatus { name, state, as_of: None, error: Some(error.clone()), stale: false }
            }
            None => MachineStatus { name, state: LinkState::Connected, as_of: None, error: None, stale: false },
        })
        .collect();
    let out = MemoryGraphOut { nodes: walked.nodes, edges: walked.edges, machines, truncated: walked.truncated };
    Routed::Done(Ok(serde_json::to_value(out).expect("a graph is JSON")))
}

/// `memory.copy`: reads the original on its machine, then adds the copy on `to` as `memory.add` does, with a `source` link back.
fn copy(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<MemoryCopyIn>(params.clone()) else { return Routed::Here(params) };
    let to = match input.to.as_str() {
        LOCAL => Target::Here,
        machine if linked(inner, machine) => Target::There(machine.to_owned()),
        machine => return Routed::Done(Err(not_linked(machine))),
    };
    let (from, own) = split(inner, &input.id);
    let own = own.to_owned();
    if from == Target::Here && to == Target::Here {
        let mut params = params;
        params["id"] = json!(own);
        return Routed::Here(params);
    }
    let shown = match &from {
        Target::Here => crate::call_here(inner, caller, "memory.show", json!({ "id": own })).map(|mut shown| {
            super::qualify::reply(LOCAL, "memory.show", &mut shown);
            shown
        }),
        Target::There(machine) => forward(inner, machine, "memory.show", json!({ "id": own }), Duration::ZERO),
    };
    let shown = match shown {
        Ok(shown) => shown,
        Err(e) => return Routed::Done(Err(e)),
    };
    let links = shown["links"].as_array().cloned().unwrap_or_default();
    let source = shown["memory"]["id"].as_str().unwrap_or_default().to_owned();
    let mut add_params = crate::memories::copy_of(&shown["memory"], &links, &source);
    add_params["machine"] = json!(input.to);
    if let Some(author) = input.author {
        add_params["author"] = json!(author);
    }
    match add(inner, caller, add_params) {
        Routed::Here(params) => Routed::Done(crate::call_here(inner, caller, "memory.add", params)),
        routed => routed,
    }
}

fn take_rows(answer: &mut Value) -> Vec<Value> {
    match answer.get_mut("memories").map(Value::take) {
        Some(Value::Array(rows)) => rows,
        _ => Vec::new(),
    }
}

/// One linked machine's answer to a list or search, its rows named for it, or why it gave none.
fn ask(inner: &Arc<Inner>, name: &str, method: &str, params: Value, deadline: Duration) -> Result<Value, String> {
    let link = crate::lock(&inner.config).link.clone();
    let Some(conn) = inner.machines.conn(name) else {
        let state = inner.state().links.entries.get(name).map_or("offline".to_owned(), |entry| super::view(name, entry).link.as_str().to_owned());
        return Err(format!("{name} is {state}"));
    };
    match conn.call(method, params, Deadline { within: deadline, write_line: link.write(), changes: false, op_id: None }) {
        Ok(mut reply) => {
            super::qualify::reply(name, method, &mut reply);
            Ok(reply)
        }
        Err(e) => Err(e.message),
    }
}
