//! The session ops: the lifecycle of a session and of its parts.

use super::link::Demo;
use super::script::{self, Script};
use super::world::{Agent, LOCAL, Session, World, not_found, now_ms, text};
use ktrlr_proto::slug::slugify;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};
use std::sync::Arc;

type Reply = Result<Value, RpcError>;

const FIRST_REPLY: &str = "This is the **demo**, so there is no checkout behind this session and nothing ran.\n\nOn your own computer ktrlr would make a fresh checkout, start the agent in it and hand it your prompt. You would follow along from here.";

fn taken(world: &World, name: &str, machine: &str, except: &str) -> Result<(), RpcError> {
    let slug = slugify(name);
    if world.sessions.iter().any(|s| s.id != except && s.machine == machine && slugify(&s.name) == slug) {
        return Err(RpcError::new(ErrorKind::Conflict, format!("A session named {name} already exists.")));
    }
    Ok(())
}

/// Runs a stopped session again, with its shell back.
pub(super) fn resume(world: &mut World, id: &str) -> Result<(), RpcError> {
    let session = world.session(id)?;
    if !session.stopped {
        return Ok(());
    }
    session.stopped = false;
    let (machine, code) = (session.machine, session.kind == "code");
    if code {
        let shell = world.terminal_address(machine);
        world.session(id)?.shells.push(shell);
    }
    world.changed(id, "session.updated");
    Ok(())
}

fn halt(world: &mut World, id: &str) -> Result<(), RpcError> {
    let session = world.session(id)?;
    session.stopped = true;
    let shells = std::mem::take(&mut session.shells);
    let agents: Vec<String> = session.agents.iter().filter(|a| !a.closed).map(|a| a.name.clone()).collect();
    shells.iter().for_each(|address| world.close_console(address));
    for agent in &agents {
        world.agent(id, agent)?.cut_off();
        world.conversation_changed(id, agent, true);
    }
    world.withdraw_asks(id, None);
    world.changed(id, "session.updated");
    Ok(())
}

pub(super) fn start(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let id = text(params, "session");
    resume(world, id)?;
    Ok(world.session(id)?.row())
}

pub(super) fn stop(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let id = text(params, "session");
    halt(world, id)?;
    Ok(world.session(id)?.row())
}

pub(super) fn risk(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let session = world.session(text(params, "session"))?;
    Ok(json!({"session": session.id, "owned": session.kind == "code", "branch": session.branch, "dirty": [], "unpushed": []}))
}

pub(super) fn recycle(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let id = text(params, "session");
    let session = world.session(id)?;
    if session.kind == "chat" {
        return Err(RpcError::new(ErrorKind::Unsupported, "A chat has no checkout to recycle."));
    }
    let (machine, shells) = (session.machine, session.shells.clone());
    shells.iter().for_each(|address| world.close_console(address));
    world.withdraw_asks(id, None);
    world.sessions.retain(|s| s.id != id);
    world.publish(machine, "session.deleted", json!({"id": id}));
    Ok(json!({"id": id}))
}

pub(super) fn update(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let (id, name) = (text(params, "id"), text(params, "name"));
    let machine = world.session(id)?.machine;
    taken(world, name, machine, id)?;
    world.session(id)?.name = name.to_owned();
    world.changed(id, "session.updated");
    Ok(world.session(id)?.row())
}

fn repo_of(source: &str) -> String {
    let name = source.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = name.rsplit(['/', ':']);
    let (repo, owner) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    if owner.is_empty() { repo.to_owned() } else { format!("{owner}/{repo}") }
}

pub(super) fn create(demo: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let name = text(params, "name");
    let machine = match text(params, "machine") {
        "" | LOCAL => LOCAL,
        super::world::BOX => super::world::BOX,
        _ => return Err(not_found("that machine")),
    };
    taken(world, name, machine, "")?;
    let workspace = params["workspace"].as_str();
    let source = params["remote"].as_str().or_else(|| params["path"].as_str()).unwrap_or_default();
    let driver = params["agent"].as_str().unwrap_or("claude");
    let id = format!("{machine}/s-{}", world.next_id());
    let shells = if workspace.is_some() { Vec::new() } else { vec![world.terminal_address(machine)] };
    world.sessions.push(Session {
        id: id.clone(),
        name: name.to_owned(),
        machine,
        kind: if workspace.is_some() { "chat" } else { "code" },
        stopped: false,
        repo: if workspace.is_some() { String::new() } else { repo_of(source) },
        workspace: workspace.map(str::to_owned),
        branch: workspace.is_none().then(|| format!("feat/{}", slugify(name))),
        agents: vec![Agent::new(driver, driver)],
        shells,
        updated_ms: now_ms(),
    });
    world.changed(&id, "session.created");
    if let Some(prompt) = params["prompt"].as_str() {
        let item = json!({"id": format!("sent-{}", world.next_id()), "kind": "user", "text": prompt, "started_at": now_ms()});
        world.agent(&id, driver)?.put(item);
        script::start(demo, world, &id, driver, Script { tool: None, answer: FIRST_REPLY.into() });
    }
    Ok(json!({"id": id, "run_id": format!("r-{}", world.next_id())}))
}

/// The run of a create. A demo create never fails, so there is nothing in it to explain.
pub(super) fn run_show(_: &Arc<Demo>, _: &mut World, params: &Value) -> Reply {
    Ok(json!({"run": {"id": params["run"], "status": "succeeded"}, "steps": []}))
}

pub(super) fn run_logs(_: &Arc<Demo>, _: &mut World, _: &Value) -> Reply {
    Ok(json!({"lines": []}))
}

/// `session.open`: another agent or shell in the session.
pub(super) fn open(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let id = text(params, "session");
    resume(world, id)?;
    let session = world.session(id)?;
    if params["terminal"] == "agent" {
        let driver = params["agent"].as_str().unwrap_or("claude");
        let name = session.free_agent_name(driver);
        session.agents.push(Agent::new(&name, driver));
        world.changed(id, "session.updated");
        return Ok(json!({"session": world.session(id)?.row(), "agent": name}));
    }
    let machine = session.machine;
    let address = world.terminal_address(machine);
    world.session(id)?.shells.push(address.clone());
    world.changed(id, "session.updated");
    Ok(json!({"session": world.session(id)?.row(), "terminal": address}))
}

/// `conversation.close`: ends one agent, and a chat with its last one.
pub(super) fn close_agent(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let (id, name) = (text(params, "session"), text(params, "agent"));
    let agent = world.session(id)?.agents.iter_mut().find(|a| a.name == name && !a.closed).ok_or_else(|| not_found("that agent"))?;
    agent.cut_off();
    agent.closed = true;
    world.withdraw_asks(id, Some(name));
    let session = world.session(id)?;
    if session.kind == "chat" && session.agents.iter().all(|a| a.closed) {
        halt(world, id)?;
    } else {
        world.changed(id, "session.updated");
    }
    Ok(json!({"session": id, "agent": name}))
}
