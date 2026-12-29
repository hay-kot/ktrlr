//! The records that view panes name, in a layout two computers read.
//!
//! A machine keeps the layout of its own spaces, and each app that shows them has its own name for every machine. So a
//! saved layout names a record of its own machine as that machine's app does (`s-1`, `local/in-a`), and a record of any
//! other machine by that machine's stable id (`m-0123456789abcdef/in-a`). `mirror::Document` translates on every save and read.

use crate::daemon::LOCAL_MACHINE;
use crate::layout::{Content, Node};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The stable ids of the machines this app knows, by its own names for them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MachineIds {
    own: Option<String>,
    linked: BTreeMap<String, String>,
}

impl MachineIds {
    /// An id of another shape is left out: a reader could not tell it from a machine's name.
    pub fn new(own: Option<String>, mut linked: BTreeMap<String, String>) -> Self {
        linked.retain(|_, id| is_machine_id(id));
        Self { own: own.filter(|id| is_machine_id(id)), linked }
    }

    fn id_of(&self, name: &str) -> Option<&str> {
        if name == LOCAL_MACHINE { self.own.as_deref() } else { self.linked.get(name).map(String::as_str) }
    }

    fn name_of(&self, id: &str) -> Option<&str> {
        if self.own.as_deref() == Some(id) {
            return Some(LOCAL_MACHINE);
        }
        self.linked.iter().find(|(_, linked)| *linked == id).map(|(name, _)| name.as_str())
    }

    /// The name as this app writes it: the search box takes `machine:Box` for `box`.
    fn spelled<'a>(&'a self, name: &'a str) -> &'a str {
        if name.eq_ignore_ascii_case(LOCAL_MACHINE) {
            return LOCAL_MACHINE;
        }
        self.linked.keys().find(|known| known.eq_ignore_ascii_case(name)).map_or(name, String::as_str)
    }
}

fn is_machine_id(text: &str) -> bool {
    text.strip_prefix("m-").is_some_and(|rest| rest.len() == 16 && rest.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()))
}

/// What the machine part of an id becomes.
enum Named {
    Keep,
    /// The machine that the reader of the id runs on.
    Own,
    As(String),
}

impl Named {
    fn machine(name: &str) -> Self {
        if name == LOCAL_MACHINE { Named::Own } else { Named::As(name.to_owned()) }
    }
}

/// How a prop names a machine, and how the machine's own app writes a record there.
#[derive(Clone, Copy)]
enum Form {
    /// `s-1`, `box/s-1`
    Bare,
    /// `local/in-a`, `box/in-a`
    Qualified,
    /// null, `box`
    Machine,
    /// `local`, `box`: a file link always names its machine, and an open tab is found by it.
    MachineWord,
    /// A Tasks search, whose `session:` and `machine:` tokens name machines.
    Query,
}

/// Every prop that names a machine or a record. A view that saves a new one adds it here.
fn forms(content: &Content) -> Vec<(&'static str, Form)> {
    use Form::*;
    match content {
        Content::View { view, props } => {
            let records: &[(&str, Form)] = match view.as_str() {
                crate::inbox_view::VIEW => &[("inbox", Qualified), ("session", Bare), ("open", Bare)],
                crate::diff_view::VIEW | crate::conversation_view::VIEW => &[("session", Bare)],
                crate::tasks_view::VIEW => &[("scope", Query), ("query", Query)],
                crate::drive_view::VIEW => &[("project", Qualified)],
                crate::run_view::VIEW => &[("run", Bare)],
                crate::workspace_view::VIEW => &[("workspace", Qualified)],
                crate::sharing::chat_view::VIEW | crate::sharing::people::VIEW | crate::sharing::documents::VIEW | crate::sharing::diff::VIEW | crate::sharing::tasks::VIEW => &[("share", Qualified)],
                _ => &[],
            };
            let machine = if props["file"].is_string() { MachineWord } else { Machine };
            records.iter().copied().chain([("machine", machine)]).collect()
        }
        // `space` is what `mod_view_context` always adds. Without it the props are the mod's own.
        Content::Mod { props, .. } if props["space"].is_string() => vec![("space", Bare), ("session", Bare), ("machine", Machine)],
        _ => Vec::new(),
    }
}

fn record(id: &str, form: Form, named: &impl Fn(Option<&str>) -> Named) -> String {
    let (machine, rest) = id.split_once('/').map_or((None, id), |(machine, rest)| (Some(machine), rest));
    match (named(machine), form) {
        (Named::Keep, _) => id.to_owned(),
        (Named::Own, Form::Qualified) => format!("{LOCAL_MACHINE}/{rest}"),
        (Named::Own, _) => rest.to_owned(),
        (Named::As(name), _) => format!("{name}/{rest}"),
    }
}

fn query_token(token: &str, ids: &MachineIds, named: &impl Fn(Option<&str>) -> Named) -> String {
    let Some((key, value)) = token.split_once(':').filter(|(_, value)| !value.is_empty()) else { return token.to_owned() };
    if key.eq_ignore_ascii_case("session") {
        return format!("{key}:{}", record(value, Form::Bare, named));
    }
    if !key.eq_ignore_ascii_case("machine") {
        return token.to_owned();
    }
    let machines = value.split(',').map(|machine| match named(Some(ids.spelled(machine))) {
        Named::Keep => machine.to_owned(),
        Named::Own => LOCAL_MACHINE.to_owned(),
        Named::As(name) => name,
    });
    format!("{key}:{}", machines.collect::<Vec<_>>().join(","))
}

fn translated(value: &Value, form: Form, ids: &MachineIds, named: &impl Fn(Option<&str>) -> Named) -> Option<Value> {
    match (form, value) {
        (Form::Machine | Form::MachineWord, Value::Null | Value::String(_)) => match (named(value.as_str()), form) {
            (Named::Keep, _) => None,
            (Named::Own, Form::MachineWord) => Some(json!(LOCAL_MACHINE)),
            (Named::Own, _) => Some(Value::Null),
            (Named::As(name), _) => Some(json!(name)),
        },
        (Form::Query, Value::String(text)) => Some(json!(
            text.split_inclusive(char::is_whitespace)
                .map(|part| {
                    let token = part.trim_end();
                    query_token(token, ids, named) + &part[token.len()..]
                })
                .collect::<String>()
        )),
        (Form::Bare | Form::Qualified, Value::String(id)) if !id.is_empty() => Some(json!(record(id, form, named))),
        _ => None,
    }
}

fn translate(content: &mut Content, ids: &MachineIds, named: &impl Fn(Option<&str>) -> Named) -> bool {
    let forms = forms(content);
    let (Content::View { props, .. } | Content::Mod { props, .. }) = content else { return false };
    let Some(props) = props.as_object_mut() else { return false };
    let mut changed = false;
    for (key, form) in forms {
        if let Some(value) = props.get_mut(key)
            && let Some(new) = translated(value, form, ids, named).filter(|new| new != value)
        {
            *value = new;
            changed = true;
        }
    }
    changed
}

/// Names the records of `content` as the layout of `machine` (None: this computer) stores them.
pub fn save(content: &mut Content, machine: Option<&str>, ids: &MachineIds) {
    let home = machine.unwrap_or(LOCAL_MACHINE);
    translate(content, ids, &|name| {
        let name = name.unwrap_or(LOCAL_MACHINE);
        if name == home {
            return if home == LOCAL_MACHINE { Named::Keep } else { Named::Own };
        }
        let id = if is_machine_id(name) { Some(name) } else { ids.id_of(name) };
        match id {
            Some(id) if ids.id_of(home) == Some(id) => Named::Own,
            Some(id) => Named::As(id.to_owned()),
            None => Named::Keep,
        }
    });
}

/// Names the records of `content`, stored in the layout of `machine`, as this app does. The id of a machine it does not
/// know stays, so the next save writes the same.
pub fn read(content: &mut Content, machine: Option<&str>, ids: &MachineIds) {
    let home = machine.unwrap_or(LOCAL_MACHINE);
    translate(content, ids, &|name| match name {
        None | Some(LOCAL_MACHINE) if home == LOCAL_MACHINE => Named::Keep,
        None | Some(LOCAL_MACHINE) => Named::As(home.to_owned()),
        Some(id) if is_machine_id(id) && ids.id_of(home) == Some(id) => Named::machine(home),
        Some(id) if is_machine_id(id) => ids.name_of(id).map_or(Named::Keep, Named::machine),
        Some(_) => Named::Keep,
    });
}

/// Follows a change of the known machines in content that was read before: a machine that is now known gets its name, one that
/// was renamed its new name, and one that is no longer linked its id. True: something changed.
fn renew(content: &mut Content, machine: Option<&str>, old: &MachineIds, new: &MachineIds) -> bool {
    translate(content, new, &|name| {
        let Some(name) = name.filter(|name| *name != LOCAL_MACHINE && Some(*name) != machine) else { return Named::Keep };
        let id = if is_machine_id(name) { Some(name) } else { old.id_of(name) };
        match id {
            Some(id) if new.id_of(name) != Some(id) => new.name_of(id).map_or_else(|| Named::As(id.to_owned()), Named::machine),
            _ => Named::Keep,
        }
    })
}

/// Whether `content` names a machine that this app has no name for.
pub fn names_unknown_machine(content: &Content) -> bool {
    let unknown = std::cell::Cell::new(false);
    let mut content = content.clone();
    translate(&mut content, &MachineIds::default(), &|name| {
        unknown.set(unknown.get() || name.is_some_and(is_machine_id));
        Named::Keep
    });
    unknown.get()
}

fn renew_node(node: &mut Node, machine: Option<&str>, old: &MachineIds, new: &MachineIds, changed: &mut Vec<String>) {
    if let crate::layout::Kind::Block { content } = &mut node.kind
        && renew(content, machine, old, new)
    {
        changed.push(node.id.clone());
    }
    for float in &mut node.floating {
        if renew(&mut float.content, machine, old, new) {
            changed.push(float.id.clone());
        }
    }
    for child in node.children_mut().into_iter().flatten() {
        renew_node(child, machine, old, new, changed);
    }
}

impl crate::model::Model {
    /// Takes the machines the daemon knows now. Answers the panes whose records changed their names.
    pub fn set_machine_ids(&mut self, ids: MachineIds) -> Vec<String> {
        let mut changed = Vec::new();
        if ids == self.machine_ids {
            return changed;
        }
        let old = std::mem::replace(&mut self.machine_ids, ids);
        for space in self.spaces.iter_mut().filter(|s| !s.is_window_space()) {
            for tab in &mut space.tabs {
                renew_node(&mut tab.root, space.machine.as_deref(), &old, &self.machine_ids, &mut changed);
            }
        }
        for closed in &mut self.closed {
            if let crate::closed_tabs::Closed::Tab(tab) = closed {
                renew_node(&mut tab.root, tab.space.machine.as_deref(), &old, &self.machine_ids, &mut Vec::new());
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HUB: &str = "m-hub0000000000000";
    const BOX: &str = "m-box0000000000000";
    const PI: &str = "m-pi00000000000000";

    fn ids(own: &str, linked: &[(&str, &str)]) -> MachineIds {
        MachineIds::new(Some(own.to_owned()), linked.iter().map(|(name, id)| ((*name).to_owned(), (*id).to_owned())).collect())
    }

    fn hub() -> MachineIds {
        ids(HUB, &[("box", BOX), ("pi", PI)])
    }

    fn view(view: &str, props: Value) -> Content {
        Content::View { view: view.into(), props }
    }

    fn props(content: &Content) -> Value {
        match content {
            Content::View { props, .. } | Content::Mod { props, .. } => props.clone(),
            other => panic!("no props: {other:?}"),
        }
    }

    fn saved(content: &Content, machine: Option<&str>, ids: &MachineIds) -> Content {
        let mut content = content.clone();
        save(&mut content, machine, ids);
        content
    }

    fn shown(content: &Content, machine: Option<&str>, ids: &MachineIds) -> Content {
        let mut content = content.clone();
        read(&mut content, machine, ids);
        content
    }

    /// What the hub shows in box's layout, what is stored, and what box's own app shows. Box calls the hub `desk`.
    #[test]
    fn every_view_names_the_same_records_on_both_machines() {
        let cases = [
            ("inbox", json!({ "inbox": "local/in-a", "open": "i-1" }), json!({ "inbox": format!("{HUB}/in-a"), "open": format!("{HUB}/i-1") }), json!({ "inbox": "desk/in-a", "open": "desk/i-1" })),
            ("inbox", json!({ "inbox": "box/in-b", "open": "box/i-2" }), json!({ "inbox": "local/in-b", "open": "i-2" }), json!({ "inbox": "local/in-b", "open": "i-2" })),
            ("inbox", json!({ "session": "box/s-1", "open": null }), json!({ "session": "s-1", "open": null }), json!({ "session": "s-1", "open": null })),
            ("diff", json!({ "session": "box/s-1", "machine": "box" }), json!({ "session": "s-1", "machine": null }), json!({ "session": "s-1", "machine": null })),
            ("conversation", json!({ "session": "s-9", "machine": null }), json!({ "session": format!("{HUB}/s-9"), "machine": HUB }), json!({ "session": "desk/s-9", "machine": "desk" })),
            ("share-chat", json!({ "share": "box/sh-1" }), json!({ "share": "local/sh-1" }), json!({ "share": "local/sh-1" })),
            ("run", json!({ "run": "box/r-1", "machine": "box" }), json!({ "run": "r-1", "machine": null }), json!({ "run": "r-1", "machine": null })),
            (
                "workspace",
                json!({ "workspace": "box/workspace/home", "machine": "box" }),
                json!({ "workspace": "local/workspace/home", "machine": null }),
                json!({ "workspace": "local/workspace/home", "machine": null }),
            ),
            (
                "drive",
                json!({ "project": "local/drive/a/app", "path": "a/b.md", "machine": "box" }),
                json!({ "project": format!("{HUB}/drive/a/app"), "path": "a/b.md", "machine": null }),
                json!({ "project": "desk/drive/a/app", "path": "a/b.md", "machine": null }),
            ),
            ("drive", json!({ "machine": "box", "file": "/srv/a.md" }), json!({ "machine": "local", "file": "/srv/a.md" }), json!({ "machine": "local", "file": "/srv/a.md" })),
            ("drive", json!({ "machine": "local", "file": "/srv/a.md" }), json!({ "machine": HUB, "file": "/srv/a.md" }), json!({ "machine": "desk", "file": "/srv/a.md" })),
            (
                "tasks",
                json!({ "machine": "box", "scope": "session:box/s-1", "query": "repo:a/app  machine:Box,local session:s-9 fix it " }),
                json!({ "machine": null, "scope": "session:s-1", "query": format!("repo:a/app  machine:local,{HUB} session:{HUB}/s-9 fix it ") }),
                json!({ "machine": null, "scope": "session:s-1", "query": "repo:a/app  machine:local,desk session:desk/s-9 fix it " }),
            ),
        ];
        let boxs = ids(BOX, &[("desk", HUB)]);
        for (kind, on_hub, stored, on_box) in cases {
            let document = saved(&view(kind, on_hub), Some("box"), &hub());
            assert_eq!(props(&document), stored, "{kind}: stored");
            let read_there = shown(&document, None, &boxs);
            assert_eq!(props(&read_there), on_box, "{kind}: on box");
            assert_eq!(saved(&read_there, None, &boxs), document, "{kind}: box saves what it read");
            assert_eq!(saved(&shown(&document, Some("box"), &hub()), Some("box"), &hub()), document, "{kind}: the hub saves what it read");
        }
    }

    #[test]
    fn a_layout_with_only_its_own_records_is_stored_as_before() {
        for props in [json!({ "session": "s-1", "machine": null }), json!({ "session": "local/s-1", "machine": "local" })] {
            assert_eq!(saved(&view("diff", props.clone()), None, &hub()), view("diff", props.clone()));
            assert_eq!(shown(&view("diff", props.clone()), None, &hub()), view("diff", props));
        }
    }

    #[test]
    fn a_layout_saved_before_the_fix_still_reads_and_settles_after_one_save() {
        for (kind, old, reads) in [
            ("diff", json!({ "session": "box/s-1", "machine": "box" }), json!({ "session": "box/s-1", "machine": "box" })),
            ("inbox", json!({ "inbox": "box/in-b" }), json!({ "inbox": "box/in-b" })),
            ("run", json!({ "run": "pi/r-1", "machine": "box" }), json!({ "run": "pi/r-1", "machine": "box" })),
            // The hub saved its own inbox here, or box saved its own: nothing tells them apart, and it reads as box's.
            ("inbox", json!({ "inbox": "local/in-a" }), json!({ "inbox": "box/in-a" })),
        ] {
            let read_here = shown(&view(kind, old), Some("box"), &hub());
            assert_eq!(props(&read_here), reads);
            let document = saved(&read_here, Some("box"), &hub());
            assert_eq!(saved(&shown(&document, Some("box"), &hub()), Some("box"), &hub()), document);
        }
        let own_layout = view("inbox", json!({ "inbox": "box/in-b" }));
        assert_eq!(shown(&own_layout, None, &hub()), own_layout, "this computer's layout named box as this app does");
    }

    #[test]
    fn an_unknown_machine_keeps_its_id_and_its_pane_shows_nothing() {
        let document = view("inbox", json!({ "inbox": format!("{PI}/in-c") }));
        let boxs = ids(BOX, &[("desk", HUB)]);
        let read_there = shown(&document, None, &boxs);
        assert!(names_unknown_machine(&read_there));
        assert_eq!(saved(&read_there, None, &boxs), document);
        assert!(!names_unknown_machine(&shown(&document, Some("box"), &hub())));
        assert!(names_unknown_machine(&view("tasks", json!({ "query": format!("session:{PI}/s-1") }))));
        assert!(names_unknown_machine(&view("diff", json!({ "machine": PI }))));
        assert!(!names_unknown_machine(&view("inbox", json!({ "inbox": "local/in-a", "title": format!("{PI}/x") }))));
    }

    #[test]
    fn an_id_stays_as_it_is_while_its_machine_has_no_known_id() {
        let none = MachineIds::default();
        for content in [view("inbox", json!({ "inbox": "local/in-a" })), view("run", json!({ "run": "pi/r-1", "machine": null }))] {
            assert_eq!(saved(&content, Some("box"), &none), content);
        }
        assert_eq!(props(&saved(&view("diff", json!({ "session": "box/s-1" })), Some("box"), &none)), json!({ "session": "s-1" }), "the layout's own machine needs no id");
    }

    #[test]
    fn a_mod_keeps_its_own_props_and_only_its_views_context_is_translated() {
        let own = Content::Mod { name: "test".into(), props: json!({ "session": "box/s-1", "terminal": "t1" }) };
        assert_eq!(saved(&own, Some("box"), &hub()), own);
        let context = Content::Mod { name: "test".into(), props: json!({ "space": "box/s-1", "session": "box/s-1", "machine": "box", "cwd": "/r/app", "item": "box/x" }) };
        let document = saved(&context, Some("box"), &hub());
        assert_eq!(props(&document), json!({ "space": "s-1", "session": "s-1", "machine": null, "cwd": "/r/app", "item": "box/x" }));
        assert_eq!(shown(&document, Some("box"), &hub()), context);
    }

    #[test]
    fn open_panes_follow_a_machine_that_is_linked_renamed_or_unlinked() {
        use crate::model::{Model, Tab};
        let mut model = Model::default();
        model.add_space("box/s-1", "", "/r", Tab::with_pane("box/a", "", Node::block("box/p", view("inbox", json!({ "inbox": format!("{PI}/in-c") })))));
        model.space_mut("box/s-1").unwrap().machine = Some("box".into());
        model.space_mut("box/s-1").unwrap().tabs.push(Tab::with_pane("box/b", "", Node::block("box/q", view("inbox", json!({ "inbox": "local/in-a" })))));
        model.space_mut("box/s-1").unwrap().tabs.push(Tab::with_pane("box/c", "", Node::block("box/r", view("inbox", json!({ "inbox": "box/in-b" })))));
        let inbox = |model: &Model, pane: &str| props(model.tab_of(pane).unwrap().root.find(pane).unwrap().content().unwrap())["inbox"].as_str().unwrap().to_owned();
        for (known, name) in [(hub(), "pi/in-c".to_owned()), (ids(HUB, &[("box", BOX), ("berry", PI)]), "berry/in-c".to_owned()), (ids(HUB, &[("box", BOX)]), format!("{PI}/in-c"))] {
            assert_eq!(model.set_machine_ids(known.clone()), ["box/p"]);
            assert_eq!(inbox(&model, "box/p"), name);
            assert!(model.set_machine_ids(known).is_empty(), "the same machines change nothing");
        }
        assert_eq!((inbox(&model, "box/q"), inbox(&model, "box/r")), ("local/in-a".into(), "box/in-b".into()));
        assert!(model.set_machine_ids(MachineIds::default()).is_empty(), "the layout's own machine keeps its name in it");
    }
}
