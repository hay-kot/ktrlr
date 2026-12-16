//! The converter from the daemon's sessions to the window's session spaces. Every rule reads facts each screen sees the
//! same way (the daemon's session rows, core's terminal records, the machine's layout document), so every screen that
//! runs it writes the same document, and no window keeps its own list of what ended.

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use crate::closed_tabs::Closed;
use crate::daemon::ConversationKey;
use crate::layout::{Content, Node};
use crate::model::Model;

/// A terminal waiting for adoption: its address, its space and its tab.
pub type Adoption = (String, String, Option<String>);

/// What the converter reads of the daemon's session rows and the machines' layout documents. A machine is None for
/// this one.
pub struct Rows<'a> {
    /// The daemon's sessions by id (`daemon::Sessions::items`).
    pub items: &'a BTreeMap<String, Value>,
    /// Machines whose rows are current (`Sessions::current`): only there does a missing row mean the session ended.
    pub current: HashSet<Option<String>>,
    /// Machines whose layout document is available: a change elsewhere could not be written.
    pub writable: HashSet<Option<String>>,
    /// Sessions this window is starting or opening and waits to show: never removed, so a row that has not arrived
    /// yet does not undo this window's own start.
    pub holding: HashSet<String>,
}

/// Marks each space whose id is a daemon session as that session's, then removes every marked space of a current,
/// writable machine whose session has no row and is not held: the session was recycled or deleted, and its space
/// goes with every pane in it, view panes too. Returns whether the model changed and the ids it removed.
pub fn converge(model: &mut Model, rows: &Rows) -> (bool, Vec<String>) {
    let mut changed = false;
    for space in &mut model.spaces {
        if !space.session && !space.is_window_space() && rows.items.contains_key(&space.id) {
            space.session = true;
            changed = true;
        }
    }
    let ended: Vec<String> = model
        .spaces
        .iter()
        .filter(|s| s.session && !rows.items.contains_key(&s.id) && !rows.holding.contains(&s.id))
        .filter(|s| rows.current.contains(&s.machine) && rows.writable.contains(&s.machine))
        .map(|s| s.id.clone())
        .collect();
    for id in &ended {
        model.remove_space(id);
    }
    changed |= name_conversation_panes(model, rows);
    (changed || !ended.is_empty(), ended)
}

/// Names the agent of every conversation pane that was saved without one, in the model's tabs and in the closed tabs. A layout saved before agents
/// were peers has a pane for "the session's own agent" with no name (and one for an agent opened beside it, which kept its name in
/// `terminal`). The pane takes the agent's name, or else the session's oldest agent that is not closed (the oldest one when all are), and carries it from then on. A
/// session whose row is not here yet leaves its panes as they are. Returns whether anything changed.
pub fn name_conversation_panes(model: &mut Model, rows: &Rows) -> bool {
    let mut changed = false;
    let writable = |machine: &Option<String>| rows.current.contains(machine) && rows.writable.contains(machine);
    for space in model.spaces.iter_mut().filter(|s| writable(&s.machine)) {
        for tab in &mut space.tabs {
            changed |= name_in(&mut tab.root, rows.items);
        }
    }
    for closed in &mut model.closed {
        if let Closed::Tab(tab) = closed
            && writable(&tab.space.machine)
        {
            changed |= name_in(&mut tab.root, rows.items);
        }
    }
    changed
}

fn name_in(root: &mut Node, items: &BTreeMap<String, Value>) -> bool {
    let unnamed: Vec<String> = root
        .panes()
        .into_iter()
        .filter(|n| matches!(n.content(), Some(Content::View { view, props }) if view == crate::conversation_view::VIEW && crate::sessions::agents::of_pane(props).is_none()))
        .map(|n| n.id.clone())
        .collect();
    let mut changed = false;
    for id in unnamed {
        let Some(props) = root.find_mut(&id).and_then(Node::view_props_mut) else { continue };
        let session = crate::daemon::own_id(props["session"].as_str().unwrap_or_default());
        let named = props["terminal"].as_str().filter(|name| !name.is_empty()).map(str::to_owned);
        let oldest = || {
            let item = items.get(&session)?;
            crate::sessions::agents::oldest_open(item).or_else(|| crate::sessions::agents::of(item).first()?["name"].as_str().map(str::to_owned))
        };
        let Some(agent) = named.or_else(oldest) else { continue };
        props["agent"] = Value::String(agent);
        if let Some(props) = props.as_object_mut() {
            props.remove("terminal");
        }
        changed = true;
    }
    changed
}

/// The agent conversation a pane in `space` shows once its terminal ended, when the daemon ended it because the agent
/// moved to the conversation view (`ktrlr.ending_view=conversation`, set before the kill and kept on core's finished
/// record). None: the pane goes as any ended terminal's does. `ended` is core's `terminal.get` answer.
pub fn ended_agent_pane(space: &str, ended: &anyhow::Result<Value>) -> Option<ConversationKey> {
    let labels = &ended.as_ref().ok()?["labels"];
    let label = |key: &str| labels[key].as_str().filter(|v| !v.is_empty());
    if label("ktrlr.ending_view") != Some("conversation") || label("ktrlr.role") != Some("agent") {
        return None;
    }
    Some((space.to_owned(), label("ktrlr.terminal")?.to_owned()))
}

/// Puts each agent terminal of `verified` into the pane that shows its agent's conversation, as the way back from the
/// conversation view leaves it, whoever made the switch; returns the adoptions that still need a pane of their own.
/// `agent_of` answers an agent terminal's agent name and None for any other terminal. A conversation-view agent has no terminal, so a terminal of the same agent means its view changed.
pub fn place_agents(model: &mut Model, verified: Vec<Adoption>, agent_of: impl Fn(&str) -> Option<String>) -> Vec<Adoption> {
    let mut rest = Vec::new();
    for (addr, space, tab) in verified {
        let pane = agent_of(&addr).and_then(|agent| {
            let shows = |props: &Value| props["session"] == space.as_str() && crate::sessions::agents::of_pane(props) == Some(agent.as_str());
            model
                .tabs()
                .flat_map(|t| t.root.panes())
                .find(|n| matches!(n.content(), Some(Content::View { view, props }) if view == crate::conversation_view::VIEW && shows(props)))
                .map(|n| n.id.clone())
        });
        match pane.and_then(|pane| model.tabs_mut().find_map(|t| t.root.find_mut(&pane))) {
            Some(node) => {
                node.set_content(Content::Terminal { terminal: addr });
            }
            None => rest.push((addr, space, tab)),
        }
    }
    rest
}

/// The name a session's space made by adoption gets: the session's, as `open_conversation_tab` and a new tab name it.
/// Empty for a space that is no session's, which then shows its folder.
pub fn adopted_name(items: &BTreeMap<String, Value>, space: &str) -> String {
    items.get(space).and_then(|s| s["name"].as_str()).unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Content, Node};
    use crate::model::Tab;
    use serde_json::json;

    fn local() -> HashSet<Option<String>> {
        HashSet::from([None])
    }

    fn rows(items: &BTreeMap<String, Value>) -> Rows<'_> {
        Rows { items, current: local(), writable: local(), holding: HashSet::new() }
    }

    fn conversation_tab(session: &str) -> Tab {
        let content = Content::View { view: crate::conversation_view::VIEW.to_owned(), props: json!({ "session": session }) };
        Tab::with_pane(&format!("tb-{session}"), "", Node::block(format!("p-{session}"), content))
    }

    fn model_with(spaces: &[(&str, Option<&str>)]) -> Model {
        let mut model = Model::default();
        for (id, machine) in spaces {
            model.add_space(id, "", "/", conversation_tab(id));
            model.space_mut(id).unwrap().machine = machine.map(str::to_owned);
        }
        model
    }

    fn items(ids: &[&str]) -> BTreeMap<String, Value> {
        ids.iter().map(|id| ((*id).to_owned(), json!({ "id": id, "state": "active" }))).collect()
    }

    #[test]
    fn a_marked_space_goes_with_its_session_and_its_view_panes() {
        let mut model = model_with(&[("s-1", None), ("s-2", None)]);
        assert_eq!(converge(&mut model, &rows(&items(&["s-1", "s-2"]))), (true, vec![]), "both are marked");
        assert!(model.space("s-1").unwrap().session);
        assert_eq!(converge(&mut model, &rows(&items(&["s-1", "s-2"]))), (false, vec![]), "nothing to do twice");
        assert_eq!(converge(&mut model, &rows(&items(&["s-2"]))), (true, vec!["s-1".to_owned()]));
        assert!(model.space("s-1").is_none(), "its conversation pane does not keep it");
        assert!(model.space("s-2").is_some());
    }

    #[test]
    fn a_space_that_never_had_a_row_stays() {
        let mut model = model_with(&[("sp1", None)]);
        assert_eq!(converge(&mut model, &rows(&items(&[]))), (false, vec![]));
        assert!(model.space("sp1").is_some_and(|s| !s.session));
    }

    #[test]
    fn a_space_stays_while_its_machine_is_not_current_or_not_writable_or_the_window_holds_it() {
        let mut model = model_with(&[("s-1", None), ("box/s-2", Some("box"))]);
        for space in &mut model.spaces {
            space.session = true;
        }
        let none = items(&[]);
        let box_ = HashSet::from([Some("box".to_owned())]);
        let not_current = Rows { items: &none, current: HashSet::new(), writable: local(), holding: HashSet::new() };
        assert_eq!(converge(&mut model, &not_current), (false, vec![]), "stale, unsnapshotted or offline rows say nothing");
        let not_writable = Rows { items: &none, current: box_.clone(), writable: local(), holding: HashSet::new() };
        assert_eq!(converge(&mut model, &not_writable), (false, vec![]), "box's layout is not reachable");
        let held = Rows { items: &none, current: local(), writable: local(), holding: HashSet::from(["s-1".to_owned()]) };
        assert_eq!(converge(&mut model, &held), (false, vec![]), "this window waits for its row");
        let both = Rows { items: &none, current: box_.clone(), writable: box_, holding: HashSet::new() };
        assert_eq!(converge(&mut model, &both), (true, vec!["box/s-2".to_owned()]), "only the current, writable machine's");
        assert!(model.space("s-1").is_some());
    }

    #[test]
    fn creating_failed_and_stopped_sessions_keep_their_spaces() {
        let mut model = model_with(&[("s-1", None), ("s-2", None), ("s-3", None)]);
        let rows_ = ["creating", "failed", "stopped"].iter().enumerate().map(|(i, state)| (format!("s-{}", i + 1), json!({ "state": state }))).collect();
        converge(&mut model, &rows(&rows_));
        assert_eq!(converge(&mut model, &rows(&rows_)), (false, vec![]));
        assert_eq!(model.spaces.len(), 3);
    }

    #[test]
    fn every_screen_writes_the_same_document() {
        let build = || {
            let mut model = model_with(&[("s-1", None), ("s-2", None), ("sp1", None)]);
            converge(&mut model, &rows(&items(&["s-1", "s-2"])));
            converge(&mut model, &rows(&items(&["s-2"])));
            crate::mirror::Document::capture(&model, None)
        };
        assert_eq!(build(), build());
    }

    #[test]
    fn an_agent_terminal_ended_for_the_conversation_view_leaves_its_pane_to_the_conversation() {
        let ended = |labels: Value| -> anyhow::Result<Value> { Ok(json!({ "state": "finished", "reason": "killed", "labels": labels })) };
        let agent = ended(json!({ "ktrlr.role": "agent", "ktrlr.terminal": "claude", "ktrlr.ending_view": "conversation" }));
        assert_eq!(ended_agent_pane("s-1", &agent), Some(("s-1".to_owned(), "claude".to_owned())));
        let second = ended(json!({ "ktrlr.role": "agent", "ktrlr.terminal": "claude-2", "ktrlr.ending_view": "conversation" }));
        assert_eq!(ended_agent_pane("box/s-1", &second), Some(("box/s-1".to_owned(), "claude-2".to_owned())));
        assert_eq!(ended_agent_pane("s-1", &ended(json!({ "ktrlr.role": "agent", "ktrlr.terminal": "claude" }))), None, "an agent that exited or was stopped closes its pane");
        assert_eq!(ended_agent_pane("s-1", &ended(json!({ "ktrlr.role": "shell", "ktrlr.ending_view": "conversation" }))), None);
        assert_eq!(ended_agent_pane("s-1", &Err(anyhow::anyhow!("no terminal t1"))), None);
    }

    fn waiting(props: Value) -> Model {
        let content = Content::View { view: crate::conversation_view::VIEW.to_owned(), props };
        let mut model = Model::default();
        model.add_space("s-1", "", "/", Tab::with_pane("tb", "", Node::block("pa".to_owned(), content)));
        model
    }

    #[test]
    fn an_agent_terminal_takes_the_conversation_pane_of_its_agent_whoever_switched() {
        let claude = |_: &str| Some("claude".to_owned());
        let mut model = waiting(json!({ "session": "s-1", "agent": "claude" }));
        assert!(place_agents(&mut model, vec![("t9".into(), "s-1".into(), None)], claude).is_empty());
        assert_eq!(model.pane_of("t9").as_deref(), Some("pa"), "the pane keeps its id and shows the terminal");

        let mut model = waiting(json!({ "session": "s-1", "agent": "claude" }));
        assert_eq!(place_agents(&mut model, vec![("t8".into(), "s-1".into(), None)], |_| None).len(), 1, "a shell gets its own pane");
        assert_eq!(place_agents(&mut model, vec![("t7".into(), "s-2".into(), None)], claude).len(), 1, "another session's agent is not this pane's");
        assert!(model.pane_of("t8").is_none() && model.pane_of("t7").is_none());

        let mut model = waiting(json!({ "session": "s-1", "agent": "claude-2" }));
        assert_eq!(place_agents(&mut model, vec![("t8".into(), "s-1".into(), None)], claude).len(), 1, "claude's terminal is not claude-2's pane");
        assert!(place_agents(&mut model, vec![("t9".into(), "s-1".into(), None)], |_| Some("claude-2".into())).is_empty());
        assert_eq!(model.pane_of("t9").as_deref(), Some("pa"));
    }

    /// A layout saved before agents were peers has a conversation pane for "the session's own agent" with no name.
    #[test]
    fn a_conversation_pane_saved_without_an_agent_takes_the_oldest_open_agent_once_and_keeps_it() {
        let agent = |name: &str, state: &str| json!({ "name": name, "state": state, "view": "conversation" });
        let items = BTreeMap::from([("s-1".to_owned(), json!({ "id": "s-1", "state": "active", "agents": [agent("codex", "closed"), agent("claude", "running"), agent("pi", "running")] }))]);
        let pane = |id: &str, props: Value| Node::block(id.to_owned(), Content::View { view: crate::conversation_view::VIEW.to_owned(), props });
        let mut model = model_with(&[("s-1", None)]);
        let tab = model.space_mut("s-1").unwrap().tabs.first_mut().unwrap();
        tab.root = Node::container(
            "tb-s-1",
            crate::layout::Axis::Row,
            vec![pane("p-own", json!({ "session": "s-1" })), pane("p-extra", json!({ "session": "local/s-1", "terminal": "pi" })), pane("p-named", json!({ "session": "s-1", "agent": "claude" }))],
        );
        let closed_root = Node::container("tb-old", crate::layout::Axis::Row, vec![pane("p-old", json!({ "session": "s-1" }))]);
        model.closed.push(Closed::Tab(crate::closed_tabs::ClosedTab {
            space: crate::closed_tabs::SpaceRef { id: "s-1".into(), name: "app".into(), folder: "/".into(), machine: None, session: true },
            at: 0,
            name: String::new(),
            root: closed_root,
            terminals: Default::default(),
            agents: Default::default(),
        }));
        let ready = rows(&items);
        assert!(name_conversation_panes(&mut model, &ready));
        let props = |model: &Model, id: &str| {
            model.tabs().find_map(|t| t.root.find(id)).and_then(|n| n.content().cloned()).map(|c| match c {
                Content::View { props, .. } => props,
                _ => Value::Null,
            })
        };
        assert_eq!(props(&model, "p-own").unwrap(), json!({ "session": "s-1", "agent": "claude" }), "the oldest agent that is not closed");
        assert_eq!(props(&model, "p-extra").unwrap(), json!({ "session": "local/s-1", "agent": "pi" }), "an extra agent's pane kept its name in `terminal`");
        assert_eq!(props(&model, "p-named").unwrap(), json!({ "session": "s-1", "agent": "claude" }));
        let Some(Closed::Tab(closed)) = model.closed.first() else { panic!("a closed tab") };
        assert_eq!(
            closed.root.find("p-old").and_then(|n| n.content().cloned()),
            Some(Content::View { view: crate::conversation_view::VIEW.to_owned(), props: json!({ "session": "s-1", "agent": "claude" }) })
        );
        assert!(!name_conversation_panes(&mut model, &ready), "once written, nothing is read again");

        let mut waiting_for_the_row = model_with(&[("s-1", None)]);
        waiting_for_the_row.space_mut("s-1").unwrap().tabs[0].root = pane("p-own", json!({ "session": "s-1" }));
        assert!(!name_conversation_panes(&mut waiting_for_the_row, &rows(&BTreeMap::new())), "a session whose row has not arrived keeps its pane as it is");
    }

    #[test]
    fn a_session_space_made_by_adoption_is_named_after_the_session() {
        let items = BTreeMap::from([("s-1".to_owned(), json!({ "id": "s-1", "name": "sw1" }))]);
        assert_eq!(adopted_name(&items, "s-1"), "sw1");
        assert_eq!(adopted_name(&items, "sp1"), "", "a plain space shows its folder");
    }

    #[test]
    fn the_mark_survives_the_layout_document() {
        let mut model = model_with(&[("s-1", None), ("sp1", None)]);
        converge(&mut model, &rows(&items(&["s-1"])));
        let doc = crate::mirror::Document::capture(&model, None);
        let text = serde_json::to_value(&doc).unwrap();
        assert_eq!(text["spaces"][0]["session"], true);
        assert!(text["spaces"][1].get("session").is_none(), "a plain space's entry is as older builds wrote it");
        let mut read = Model::default();
        serde_json::from_value::<crate::mirror::Document>(text).unwrap().replace(&mut read, None);
        assert!(read.space("s-1").unwrap().session && !read.space("sp1").unwrap().session);
    }
}
