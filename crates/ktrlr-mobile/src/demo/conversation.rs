//! The conversation and ask ops.

use super::link::Demo;
use super::script::{self, Script};
use super::sessions;
use super::world::{HOME, LOCAL, World, not_found, now_ms, rfc3339, text};
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};
use std::sync::Arc;

type Reply = Result<Value, RpcError>;

const SENT_REPLY: &str = "This is the **demo**, so no agent read your message and nothing ran.\n\nOn your own computer the agent would now:\n\n1. Read the code your message is about.\n2. Make the change and run the tests.\n3. Tell you here what it did, and ask before anything risky.\n\nAdd your computer to ktrlr to try it for real.";

/// The `conversation.show` answer. The daemon leaves `items` out of a view that only moves the status.
pub(super) fn view(world: &mut World, session: &str, agent: &str, with_items: bool) -> Reply {
    let owner = world.session(session)?;
    let (machine, stopped) = (owner.machine, owner.stopped);
    let held = owner.agent(agent)?;
    let status = match held.status {
        _ if stopped => "stopped",
        "done" => "idle",
        status => status,
    };
    let mode = |value: &str, label: &str, hint: &str| json!({"value": value, "label": label, "hint": hint, "risky": false});
    let model = |value: &str, label: &str| json!({"value": value, "label": label, "efforts": ["low", "medium", "high"]});
    let mut view = json!({
        "session": session, "machine": machine, "agent_name": held.name, "terminal": held.name, "view": "conversation",
        "status": status, "agent": held.driver, "activity": held.activity, "turn_started_at": held.turn_started_at,
        "model": held.model, "effort": held.effort, "models": [model("opus", "Opus"), model("sonnet", "Sonnet")],
        "mode": held.mode, "modes": ["default", "acceptEdits", "plan"],
        "mode_info": [
            mode("default", "Default", "asks before edits and commands"),
            mode("acceptEdits", "Accept edits", "edits files without asking"),
            mode("plan", "Plan", "reads and plans, changes nothing"),
        ],
    });
    if with_items {
        view["items"] = json!(held.items);
    }
    Ok(view)
}

fn keys(params: &Value) -> (&str, &str) {
    (text(params, "session"), text(params, "agent"))
}

pub(super) fn show(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let (session, agent) = keys(params);
    view(world, session, agent, true)
}

pub(super) fn send(demo: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let (session, agent) = keys(params);
    if world.agent(session, agent)?.status == "blocked" {
        return Err(RpcError::new(ErrorKind::Conflict, "Answer the question above first."));
    }
    if world.session(session)?.stopped {
        sessions::resume(world, session)?;
    }
    let id = format!("sent-{}", world.next_id());
    let item = json!({"id": id, "kind": "user", "text": text(params, "text"), "started_at": now_ms()});
    let held = world.agent(session, agent)?;
    held.cut_off();
    if let Some(replaced) = params["replaces"].as_str() {
        held.items.retain(|held| held["id"] != replaced);
    }
    held.put(item);
    world.withdraw_asks(session, Some(agent));
    world.conversation_changed(session, agent, true);
    script::start(demo, world, session, agent, Script { tool: None, answer: SENT_REPLY.into() });
    view(world, session, agent, false)
}

pub(super) fn dismiss(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let (session, agent) = keys(params);
    let held = world.agent(session, agent)?;
    let at = held.items.iter().position(|item| params["item"] == item["id"] && item["not_sent"].is_object()).ok_or_else(|| not_found("that message"))?;
    held.items.remove(at);
    world.conversation_changed(session, agent, true);
    view(world, session, agent, false)
}

pub(super) fn interrupt(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let (session, agent) = keys(params);
    let id = format!("stop-{}", world.next_id());
    let held = world.agent(session, agent)?;
    if matches!(held.status, "working" | "blocked") {
        held.cut_off();
        held.put(json!({"id": id, "kind": "event", "text": "Interrupted", "event": {"kind": "interrupted", "summary": "Interrupted"}, "started_at": now_ms()}));
        world.withdraw_asks(session, Some(agent));
        world.conversation_changed(session, agent, true);
    }
    view(world, session, agent, false)
}

pub(super) fn answer(demo: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let (session, agent) = keys(params);
    let held = world.agent(session, agent)?;
    let item = held.items.iter_mut().find(|item| item["tool"]["status"] == "asking" && item["tool"]["request"] == params["request"]);
    let item = item.ok_or_else(|| not_found("that request"))?;
    let allowed = params["allow"] != false;
    item["tool"]["status"] = json!(if allowed { "running" } else { "denied" });
    if let Some(tool) = item["tool"].as_object_mut() {
        tool.remove("request");
    }
    let (item, id) = (item.clone(), item["id"].as_str().unwrap_or_default().to_owned());
    world.item_changed(session, agent, item);
    let script = if allowed {
        Script {
            tool: Some((id, "$ bun run db:migrate\n0007_recipe_source.sql applied\nDone in 1.2s")),
            answer: "The migration ran. `recipes` now has a `source_url` column, and imported recipes keep a link back to where they came from.".into(),
        }
    } else {
        Script { tool: None, answer: "I left the database as it is. The migration file is in `db/migrations/` when you want to run it.".into() }
    };
    script::start(demo, world, session, agent, script);
    view(world, session, agent, false)
}

pub(super) fn ask_list(_: &Arc<Demo>, world: &mut World, _: &Value) -> Reply {
    Ok(json!({"asks": world.asks}))
}

/// Takes the ask off the list as settled, and tells the session's agent about it. An ask outlives its session, and then nobody hears.
fn settle(demo: &Arc<Demo>, world: &mut World, params: &Value, end: Value, answer: impl FnOnce(&Value) -> String) -> Reply {
    let at = world.asks.iter().position(|ask| ask["id"] == params["id"]).ok_or_else(|| not_found("that question"))?;
    let mut ask = world.asks.remove(at);
    ask.as_object_mut().expect("an ask is an object").extend(end.as_object().expect("an end is an object").clone());
    ask["note"] = params.get("note").or_else(|| params.get("text")).cloned().unwrap_or_default();
    ask["settled_by"] = json!({"kind": "person", "name": "demo", "device": "iPhone"});
    ask["settled_at"] = json!(rfc3339(now_ms()));
    world.publish(LOCAL, "ask.changed", ask.clone());
    let (session, agent) = (text(&ask, "session"), text(&ask, "agent"));
    if let Ok(owner) = world.agent(session, agent) {
        let waiting = owner.items.iter().find(|item| item["tool"]["status"] == "running").and_then(|item| item["id"].as_str().map(str::to_owned));
        script::start(demo, world, session, agent, Script { tool: waiting.map(|id| (id, "answered")), answer: answer(&ask) });
    }
    Ok(ask)
}

pub(super) fn ask_answer(demo: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    let answers = params.get("answers").cloned().unwrap_or_else(|| json!([{"id": "q1", "answer": params["answer"]}]));
    let answers: Vec<Value> = answers.as_array().into_iter().flatten().map(|a| json!({"id": a["id"], "picked": a["answer"]})).collect();
    let first = answers.first().map_or(&Value::Null, |a| &a["picked"]);
    let picked = first.as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
    let end = json!({"status": "answered", "answers": answers});
    settle(demo, world, params, end, |_| {
        format!("**{picked}** it is. I put it in the middle of `{HOME}/code/website/src/pages/pricing.astro`, gave it the accent border and moved the yearly toggle above the cards.")
    })
}

pub(super) fn ask_reply(demo: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    settle(demo, world, params, json!({"status": "replied"}), |ask| format!("You wrote: \"{}\" I leave the page as it is until you choose.", text(ask, "note")))
}

fn set(world: &mut World, params: &Value, key: &str, field: fn(&mut super::world::Agent) -> &mut String) -> Result<(), RpcError> {
    let (session, agent) = keys(params);
    if let Some(value) = params[key].as_str() {
        *field(world.agent(session, agent)?) = value.to_owned();
        world.conversation_changed(session, agent, false);
    }
    Ok(())
}

pub(super) fn model(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    set(world, params, "model", |agent| &mut agent.model)?;
    set(world, params, "effort", |agent| &mut agent.effort)?;
    let (session, agent) = keys(params);
    view(world, session, agent, false)
}

pub(super) fn mode(_: &Arc<Demo>, world: &mut World, params: &Value) -> Reply {
    set(world, params, "mode", |agent| &mut agent.mode)?;
    let (session, agent) = keys(params);
    view(world, session, agent, false)
}

/// `conversation.past` and `conversation.history`: the client shows the words of `unsupported` in place of a list.
pub(super) fn past(_: &Arc<Demo>, _: &mut World, _: &Value) -> Reply {
    Ok(json!({"agent": "claude", "conversations": [], "unsupported": "The demo keeps no past conversations."}))
}
