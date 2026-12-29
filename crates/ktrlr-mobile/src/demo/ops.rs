//! The ops the demo daemon answers: every one the phone calls over its daemon link, and the reads among them here.

use super::link::Demo;
use super::world::{BOX, HOME, LOCAL, World, now_ms, rfc3339, text};
use super::{conversation, feeds, sessions};
use ktrlr_proto::{ErrorKind, GENERATION, RpcError};
use serde_json::{Value, json};
use std::sync::Arc;

type Reply = Result<Value, RpcError>;
type Handler = fn(&Arc<Demo>, &mut World, &Value) -> Reply;

const OPS: &[(&str, Handler)] = &[
    ("hello", hello),
    ("events.subscribe", subscribe),
    ("session.list", session_list),
    ("machine.list", machine_list),
    ("terminal.list", terminal_list),
    ("terminal.read", terminal_read),
    ("terminal.keys", terminal_keys),
    ("terminal.send", terminal_send),
    ("workspace.list", workspace_list),
    ("notification.list", notification_list),
    ("notification.read", notification_read),
    ("push.list", push_list),
    ("push.register", push_register),
    ("push.unregister", push_unregister),
    ("daemon.paths", daemon_paths),
    ("repo.list", repo_list),
    ("agent.check", agent_check),
    ("rules.resolve", rules_resolve),
    ("ask.list", conversation::ask_list),
    ("ask.answer", conversation::ask_answer),
    ("ask.reply", conversation::ask_reply),
    ("conversation.show", conversation::show),
    ("conversation.send", conversation::send),
    ("conversation.dismiss", conversation::dismiss),
    ("conversation.interrupt", conversation::interrupt),
    ("conversation.answer", conversation::answer),
    ("conversation.model", conversation::model),
    ("conversation.mode", conversation::mode),
    ("conversation.past", conversation::past),
    ("conversation.history", conversation::past),
    ("conversation.attach", attach),
    ("conversation.switch", switch),
    ("conversation.close", sessions::close_agent),
    ("session.create", sessions::create),
    ("session.open", sessions::open),
    ("session.start", sessions::start),
    ("session.stop", sessions::stop),
    ("session.risk", sessions::risk),
    ("session.recycle", sessions::recycle),
    ("session.update", sessions::update),
    ("inbox.list", feeds::list),
    ("inbox.update", feeds::update),
    ("inbox_item.list", feeds::items),
    ("inbox_item.show", feeds::show),
    ("inbox_item.archive", feeds::archive),
    ("inbox_item.mark", feeds::mark),
    ("inbox_item.image", feeds::image),
    ("inbox_item.pr", feeds::pull),
    ("run.show", sessions::run_show),
    ("run.logs", sessions::run_logs),
    ("share.list", share_list),
];

/// The names of the ops the demo answers.
pub fn op_names() -> Vec<&'static str> {
    OPS.iter().map(|(name, _)| *name).collect()
}

pub(super) fn call(demo: &Arc<Demo>, method: &str, params: &Value) -> Reply {
    let (_, handler) = OPS.iter().find(|(name, _)| *name == method).ok_or_else(|| RpcError::new(ErrorKind::UnknownMethod, format!("unknown method {method}")))?;
    handler(demo, &mut demo.world(), params)
}

fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn hello(_: &Arc<Demo>, _: &mut World, _: &Value) -> Reply {
    Ok(json!({"generation": GENERATION, "version": version(), "methods": op_names(), "features": []}))
}

fn subscribe(_: &Arc<Demo>, world: &mut World, _: &Value) -> Reply {
    Ok(json!({"seq": world.seq(), "snapshot": {"machine": LOCAL}}))
}

fn session_list(_: &Arc<Demo>, world: &mut World, _: &Value) -> Reply {
    let rows: Vec<Value> = world.sessions.iter().map(|s| s.row()).collect();
    Ok(json!({"sessions": rows, "machines": [{"name": LOCAL, "state": "connected"}, {"name": BOX, "state": "connected"}]}))
}

fn machine_list(_: &Arc<Demo>, _: &mut World, _: &Value) -> Reply {
    let machine = |name: &str, target: &str| json!({"name": name, "link": "connected", "version": version(), "target": target});
    Ok(json!({"machines": [machine(LOCAL, "demo-mac"), machine(BOX, "demo@demo-box")]}))
}

fn terminal_list(_: &Arc<Demo>, world: &mut World, _: &Value) -> Reply {
    Ok(json!({"terminals": world.terminals}))
}

fn terminal_read(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let history = params["lines"].as_u64().unwrap_or_default() as usize;
    Ok(json!({"text": world.terminal_text(text(params, "terminal"), history)?, "complete": true, "how": "screen"}))
}

/// The bytes a terminal gets for a key `terminal.keys` names. A name it does not know is typed as text.
fn key_bytes(name: &str) -> &[u8] {
    match name {
        "enter" => b"\r",
        "escape" => b"\x1b",
        "backspace" => b"\x7f",
        "up" => b"\x1b[A",
        "down" => b"\x1b[B",
        "right" => b"\x1b[C",
        "ctrl+c" => b"\x03",
        "ctrl+d" => b"\x04",
        text => text.as_bytes(),
    }
}

fn terminal_send(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    world.type_into(text(params, "terminal"), format!("{}\r", text(params, "text")).as_bytes())?;
    Ok(json!({"turn": 0}))
}

fn terminal_keys(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let keys = params["keys"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let bytes: Vec<u8> = keys.flat_map(|name| key_bytes(name).to_vec()).collect();
    world.type_into(text(params, "terminal"), &bytes)?;
    Ok(json!({"turn": 0}))
}

fn unsupported(message: &str) -> Reply {
    Err(RpcError::new(ErrorKind::Unsupported, message))
}

fn attach(_: &Arc<Demo>, _: &mut World, _: &Value) -> Reply {
    unsupported("The demo cannot take files.")
}

fn switch(_: &Arc<Demo>, _: &mut World, _: &Value) -> Reply {
    unsupported("The demo has no agent terminal.")
}

fn workspace_list(_: &Arc<Demo>, _: &mut World, _: &Value) -> Reply {
    let workspace = |machine: &str| json!({"id": format!("{machine}/workspace/notes"), "machine": machine, "name": "Notes", "path": format!("{HOME}/agents/notes"), "problems": []});
    Ok(json!({"workspaces": [workspace(LOCAL), workspace(BOX)]}))
}

fn notification_list(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let wanted = |row: &&Value| params["kind"].as_str().is_none_or(|kind| row["kind"] == kind) && (params["unread"] != true || row["read_at"].is_null());
    Ok(json!({"notifications": world.notifications.iter().filter(wanted).collect::<Vec<_>>()}))
}

fn notification_read(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let bare = |id: &Value| id.as_str().map(|id| id.rsplit('/').next().unwrap_or(id).to_owned());
    let machine = params["machine"].as_str().unwrap_or(LOCAL);
    let ids = params["ids"].as_array();
    let targeted = |row: &Value| {
        if let Some(ids) = ids {
            ids.contains(&row["id"])
        } else {
            row["machine"] == machine && ["session", "agent", "terminal"].iter().all(|key| params[*key].is_null() || bare(&row[*key]) == bare(&params[*key]))
        }
    };
    let now = rfc3339(now_ms());
    let mut read = Vec::new();
    for row in world.notifications.iter_mut().filter(|row| row["read_at"].is_null() && targeted(row)) {
        row["read_at"] = json!(now);
        read.push(row["id"].clone());
    }
    if !read.is_empty() {
        world.publish(machine, "notification", json!({"machine": machine, "op": "read", "ids": read}));
    }
    Ok(json!({"changed": read.len()}))
}

/// Nobody shares a demo conversation.
fn share_list(_: &Arc<Demo>, _: &mut World, _: &Value) -> Reply {
    Ok(json!({"shares": [], "joined": [], "machines": []}))
}

/// The demo has no relay, so the app never offers to register with it.
fn push_list(_: &Arc<Demo>, _: &mut World, _: &Value) -> Reply {
    Ok(json!({"machine": LOCAL, "relay": "", "phones": []}))
}

fn push_register(_: &Arc<Demo>, _: &mut World, _: &Value) -> Reply {
    unsupported("The demo sends no notifications.")
}

fn push_unregister(_: &Arc<Demo>, _: &mut World, params: &Value) -> Reply {
    Ok(json!({"machine": LOCAL, "device": params["device"], "removed": false}))
}

fn daemon_paths(_: &Arc<Demo>, _: &mut World, params: &Value) -> Reply {
    Ok(json!({"machine": params["machine"].as_str().unwrap_or(LOCAL), "version": version(), "home": HOME, "groups": []}))
}

fn repo_list(_: &Arc<Demo>, _: &mut World, params: &Value) -> Reply {
    let machine = params["machine"].as_str().unwrap_or(LOCAL);
    let repo = |name: &str| json!({"machine": machine, "name": format!("acme/{name}"), "remote": format!("git@example.com:acme/{name}.git"), "path": format!("{HOME}/code/{name}")});
    Ok(json!({"repos": [repo("recipes"), repo("website")]}))
}

fn agent_check(_: &Arc<Demo>, _: &mut World, _: &Value) -> Reply {
    let driver = |name: &str| json!({"name": name, "found": format!("{HOME}/.local/bin/{name}")});
    Ok(json!({"drivers": [driver("claude"), driver("codex")]}))
}

fn rules_resolve(_: &Arc<Demo>, _: &mut World, _: &Value) -> Reply {
    Ok(json!({"agent": {"name": "claude"}}))
}
