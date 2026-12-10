//! The converter from the daemon's sessions to the window's session spaces. Every rule reads facts each screen sees the
//! same way (the daemon's session rows, core's terminal records, the machine's layout document), so every screen that
//! runs it writes the same document, and no window keeps its own list of what ended.

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use crate::model::Model;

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
    (changed || !ended.is_empty(), ended)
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
