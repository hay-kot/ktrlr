//! What a demo agent does on its turn: finishes a tool call and writes an answer in pieces, through the events a real agent
//! makes.

use super::link::Demo;
use super::world::{Agent, World, now_ms};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::sleep;

const TOOL_TIME: Duration = Duration::from_millis(600);
const PIECE_TIME: Duration = Duration::from_millis(70);
const WORDS_PER_PIECE: usize = 4;

pub(super) struct Script {
    /// The id of the tool call that runs first, and what it prints.
    pub tool: Option<(String, &'static str)>,
    pub answer: String,
}

#[derive(Clone)]
struct Turn {
    session: String,
    agent: String,
    number: u64,
}

impl Turn {
    /// Applies a change to the agent unless the turn is over: it was interrupted, or its agent or session is gone.
    fn apply<T>(&self, world: &mut World, change: impl FnOnce(&mut Agent) -> T) -> Option<T> {
        let agent = world.agent(&self.session, &self.agent).ok()?;
        (agent.turn == self.number).then(|| change(agent))
    }

    fn put(&self, demo: &Demo, item: Value) -> bool {
        let mut world = demo.world();
        let held = self.apply(&mut world, |agent| agent.put(item.clone())).is_some();
        if held {
            world.item_changed(&self.session, &self.agent, item);
        }
        held
    }
}

/// Starts a turn of the agent that plays `script`. Does nothing for an agent that is not there.
pub(super) fn start(demo: &Arc<Demo>, world: &mut World, session: &str, agent: &str, script: Script) {
    let Ok(running) = world.agent(session, agent) else { return };
    let number = running.begin_turn("Thinking");
    world.conversation_changed(session, agent, false);
    let turn = Turn { session: session.into(), agent: agent.into(), number };
    demo.spawn(play(demo.clone(), turn, script));
}

async fn play(demo: Arc<Demo>, turn: Turn, script: Script) {
    if let Some((tool, output)) = script.tool {
        sleep(TOOL_TIME).await;
        finish_tool(&demo, &turn, &tool, output);
    }
    let id = format!("answer-{}", demo.world().next_id());
    let started = now_ms();
    let words: Vec<&str> = script.answer.split_inclusive(' ').collect();
    let mut written = String::new();
    for piece in words.chunks(WORDS_PER_PIECE) {
        sleep(PIECE_TIME).await;
        written.extend(piece.iter().copied());
        if !turn.put(&demo, json!({"id": id, "kind": "assistant", "text": written, "streaming": true, "started_at": started})) {
            return;
        }
    }
    sleep(PIECE_TIME).await;
    turn.put(&demo, json!({"id": id, "kind": "assistant", "text": written, "started_at": started, "ended_at": now_ms()}));
    finish(&demo, &turn);
}

fn finish_tool(demo: &Demo, turn: &Turn, id: &str, output: &str) {
    let mut world = demo.world();
    let done = turn.apply(&mut world, |agent| {
        let item = agent.items.iter_mut().find(|item| item["id"] == id)?;
        item["tool"]["status"] = json!("done");
        item["tool"]["output"] = json!(output);
        item["ended_at"] = json!(now_ms());
        Some(item.clone())
    });
    if let Some(item) = done.flatten() {
        world.item_changed(&turn.session, &turn.agent, item);
    }
}

fn finish(demo: &Demo, turn: &Turn) {
    let mut world = demo.world();
    if turn.apply(&mut world, |agent| agent.end_turn("done")).is_some() {
        world.conversation_changed(&turn.session, &turn.agent, false);
        world.notify_done(&turn.session);
    }
}
