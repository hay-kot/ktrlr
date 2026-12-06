//! The commands behind the Workflows and Inbox sections' menus and header buttons: make, rename, move and delete
//! a workflow, an inbox or a folder. Each is an app command over the daemon's ops (`workflow.create`, `inbox.update`,
//! `inbox_folder.delete` ...). A person's call that lacks what it needs asks for it on the name dialog or a confirm,
//! and an agent's call that lacks it fails, so nothing waits on a dialog nobody sees.

use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::AppWindow;
use crate::inbox_view::{normalize_folder, normalize_inbox};
use crate::name_dialog::{NameDialogEvent, NameSpec, machine_choices};
use crate::new_session::machine_label;
use crate::ui::{Icon, SelectItem};
use gpui::*;

/// What the + button of the Workflows section names a new workflow. Workflows keep their id when renamed, and the title is the file's `name:`.
pub(super) const NEW_WORKFLOW_TITLE: &str = "New workflow";

/// What to do about a refused `inbox.delete`.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum DeleteRefused {
    /// A person who has not forced it is asked once more, with the daemon's words, and the answer deletes anyway.
    AskForce(String),
    /// Everyone else sees the daemon's words.
    Notice,
}

/// The daemon refuses to delete an inbox that a workflow still delivers to with a conflict. Only a person's call that did
/// not force it gets the second question: a script that passed `force` or none has said what it wants.
pub(super) fn delete_refused(person: bool, forced: bool, error: &RpcError) -> DeleteRefused {
    if person && !forced && error.data.kind == ErrorKind::Conflict {
        DeleteRefused::AskForce(format!("{}. If you delete it anyway, the deliver nodes that name it show an error until they name another inbox.", error.message.trim_end_matches('.')))
    } else {
        DeleteRefused::Notice
    }
}

/// `args` with `machine` set, when the dialog asked for one.
fn with_machine(mut args: Value, machine: Option<String>) -> Value {
    if let Some(machine) = machine {
        args["machine"] = json!(machine);
    }
    args
}

fn text_arg(a: &Value, key: &str) -> Option<String> {
    a.get(key).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned)
}

/// The machine part of `<machine>/<id>`, for the words of a confirm.
fn machine_of(id: &str) -> &str {
    id.split_once('/').map_or(crate::new_session::LOCAL, |(machine, _)| machine)
}

/// Rows for the machine picker, or none while this computer is the only machine.
fn machine_rows() -> Vec<SelectItem> {
    machine_choices(&crate::daemon::with_machines(|m| m.list()))
}

impl AppWindow {
    /// Asks for a name on the shared dialog and hands it, with the machine the picker chose, to `then`.
    fn ask_title(&mut self, spec: NameSpec, then: impl Fn(&mut Self, String, Option<String>, &mut Window, &mut Context<Self>) + 'static, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| crate::name_dialog::NameDialog::new(spec, window, cx));
        let subscription = cx.subscribe_in(&dialog, window, move |this, _, event: &NameDialogEvent, window, cx| {
            this.close_name_dialog(window, cx);
            if let NameDialogEvent::Submit { name, machine } = event {
                then(this, name.clone(), machine.clone(), window, cx);
            }
        });
        self.name_dialog = Some((dialog, subscription));
        cx.notify();
    }

    pub(super) fn close_name_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.name_dialog.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    /// What a window test reads in place of a daemon call.
    pub(super) fn record_op(&mut self, _op: &str, _params: &Value) {
        #[cfg(test)]
        self.sent_ops.push((_op.to_owned(), _params.clone()));
    }

    /// One daemon write off the UI thread; a failure shows as a notice titled `failure`.
    fn section_write(&mut self, op: &'static str, params: Value, failure: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.record_op(op, &params);
        // A window test has no daemon to ask.
        if cfg!(test) {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let Err(e) = cx.background_executor().spawn(async move { crate::daemon::call(op, params) }).await else { return };
            let _ = this.update_in(cx, |this, window, cx| this.error_notice(failure, &e.message, window, cx));
        })
        .detach();
    }

    // ---- workflows

    /// `workflow.new`: with a machine or a title, or with this computer the only machine, it makes the workflow at once.
    /// A person's call on an app that knows other machines asks for the name and the machine first.
    pub(super) fn workflow_new(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) {
        let machine = text_arg(a, "machine");
        let title = text_arg(a, "title");
        let machines = if person && machine.is_none() && title.is_none() { machine_rows() } else { Vec::new() };
        if machines.is_empty() {
            return self.new_workflow(machine, title.unwrap_or_else(|| NEW_WORKFLOW_TITLE.to_owned()), window, cx);
        }
        let spec = NameSpec {
            title: "New workflow".to_owned(),
            icon: Icon::GitBranch,
            label: "workflow",
            value: NEW_WORKFLOW_TITLE.to_owned(),
            placeholder: "Workflow name".to_owned(),
            primary: "Create".to_owned(),
            machines,
        };
        self.ask_title(spec, |this, name, machine, window, cx| this.run("workflow.new", with_machine(json!({ "title": name }), machine), window, cx), window, cx);
    }

    pub(super) fn workflow_rename(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let workflow = crate::flow_view::normalize_workflow(&text_arg(a, "workflow").ok_or("workflow.rename needs workflow")?)?;
        if let Some(title) = text_arg(a, "title") {
            self.section_write("workflow.rename", json!({ "workflow": workflow, "title": title }), "Couldn't rename the workflow", window, cx);
            return Ok(json!({ "renaming": workflow }));
        }
        if !person {
            return Err("workflow.rename needs title".to_owned());
        }
        let current = self.workflows_panel.as_ref().and_then(|(p, _)| p.read(cx).title_of(&workflow)).unwrap_or_default();
        let target = workflow.clone();
        self.ask_title(rename_spec("Rename workflow", Icon::GitBranch, "workflow", current), move |this, name, _, window, cx| this.run("workflow.rename", json!({ "workflow": target, "title": name }), window, cx), window, cx);
        Ok(json!({ "asked": "name" }))
    }

    // ---- inboxes

    pub(super) fn inbox_new(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let (machine, folder) = (text_arg(a, "machine"), text_arg(a, "folder"));
        if let Some(title) = text_arg(a, "title") {
            let mut params = with_machine(json!({ "title": title }), machine);
            if let Some(folder) = folder {
                params["folder"] = json!(folder);
            }
            self.section_write("inbox.create", params, "Couldn't make the inbox", window, cx);
            return Ok(json!({ "creating": title }));
        }
        if !person {
            return Err("inbox.new needs title".to_owned());
        }
        // A folder or a machine from the caller already says where it goes.
        let machines = if machine.is_none() && folder.is_none() { machine_rows() } else { Vec::new() };
        let spec = NameSpec { title: "New inbox".to_owned(), icon: Icon::Inbox, label: "inbox", value: String::new(), placeholder: "Inbox name".to_owned(), primary: "Create".to_owned(), machines };
        self.ask_title(
            spec,
            move |this, name, picked, window, cx| {
                let mut args = with_machine(json!({ "title": name }), picked.or_else(|| machine.clone()));
                if let Some(folder) = &folder {
                    args["folder"] = json!(folder);
                }
                this.run("inbox.new", args, window, cx);
            },
            window,
            cx,
        );
        Ok(json!({ "asked": "name" }))
    }

    pub(super) fn inbox_rename(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let inbox = normalize_inbox(&text_arg(a, "inbox").ok_or("inbox.rename needs inbox")?)?;
        if let Some(title) = text_arg(a, "title") {
            self.section_write("inbox.update", json!({ "inbox": inbox, "title": title }), "Couldn't rename the inbox", window, cx);
            return Ok(json!({ "renaming": inbox }));
        }
        if !person {
            return Err("inbox.rename needs title".to_owned());
        }
        let current = self.inbox_panel.as_ref().and_then(|(p, _)| p.read(cx).title_of(&inbox)).unwrap_or_default();
        let target = inbox.clone();
        self.ask_title(rename_spec("Rename inbox", Icon::Inbox, "inbox", current), move |this, name, _, window, cx| this.run("inbox.rename", json!({ "inbox": target, "title": name }), window, cx), window, cx);
        Ok(json!({ "asked": "name" }))
    }

    /// `inbox.move`: an agent names the folder (an empty text means none), a person without one gets the menu of choices.
    pub(super) fn inbox_move(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let inbox = normalize_inbox(&text_arg(a, "inbox").ok_or("inbox.move needs inbox")?)?;
        if let Some(folder) = a.get("folder").and_then(Value::as_str) {
            self.section_write("inbox.update", json!({ "inbox": inbox, "folder": folder.trim() }), "Couldn't move the inbox", window, cx);
            return Ok(json!({ "moving": inbox }));
        }
        if !person {
            return Err("inbox.move needs folder (`<machine>/<id>`, or an empty text for no folder)".to_owned());
        }
        let Some((panel, _)) = &self.inbox_panel else { return Err("the inbox is not ready yet".to_owned()) };
        let panel = panel.read(cx);
        let entry = panel.inbox(&inbox).ok_or_else(|| format!("no inbox {inbox:?}"))?;
        let rows = crate::inbox_view::panel::folder_choices(&entry, &panel.folders_on(&entry.machine));
        if rows.is_empty() {
            return Err("there is no other folder to move it to".to_owned());
        }
        self.open_row_menu_of(&rows, None, window, cx);
        Ok(json!({ "asked": "folder" }))
    }

    pub(super) fn inbox_delete(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let inbox = normalize_inbox(&text_arg(a, "inbox").ok_or("inbox.delete needs inbox")?)?;
        let confirmed = a.get("confirmed").and_then(Value::as_bool) == Some(true);
        let force = a.get("force").and_then(Value::as_bool) == Some(true);
        if person && !confirmed {
            let name = self.inbox_panel.as_ref().and_then(|(p, _)| p.read(cx).title_of(&inbox)).unwrap_or_else(|| inbox.clone());
            let detail = format!("{name} is removed from {}, with its seen mark and tags. Its items stay in the store.", machine_label(machine_of(&inbox)));
            self.ask("Delete inbox?", &detail, "Delete inbox", "inbox.delete", json!({ "inbox": inbox, "confirmed": true }), window, cx);
            return Ok(json!({ "asked": true }));
        }
        let params = json!({ "inbox": inbox, "force": force });
        self.record_op("inbox.delete", &params);
        if !cfg!(test) {
            let target = inbox.clone();
            cx.spawn_in(window, async move |this, cx| {
                let result = cx.background_executor().spawn(async move { crate::daemon::call("inbox.delete", params) }).await;
                let _ = this.update_in(cx, |this, window, cx| this.inbox_delete_answered(&target, person, force, result.map(|_| ()), window, cx));
            })
            .detach();
        }
        Ok(json!({ "deleting": inbox }))
    }

    pub(super) fn inbox_delete_answered(&mut self, inbox: &str, person: bool, forced: bool, result: Result<(), RpcError>, window: &mut Window, cx: &mut Context<Self>) {
        match result {
            Ok(()) => self.close_view_panes(crate::inbox_view::VIEW, "inbox", inbox, window, cx),
            Err(e) => match delete_refused(person, forced, &e) {
                DeleteRefused::AskForce(message) => self.ask("Delete inbox anyway?", &message, "Delete anyway", "inbox.delete", json!({ "inbox": inbox, "confirmed": true, "force": true }), window, cx),
                DeleteRefused::Notice => self.error_notice("Couldn't delete the inbox", &e.message, window, cx),
            },
        }
    }

    /// "New inbox..." in a deliver node's picker: asks for a title, makes the inbox on the workflow's machine (the node
    /// can only name an inbox there) and hands its id back to the editor, which selects it.
    pub(super) fn new_inbox_for_node(&mut self, view: Entity<crate::flow_view::FlowView>, machine: String, node: usize, window: &mut Window, cx: &mut Context<Self>) {
        let spec = NameSpec { title: "New inbox".to_owned(), icon: Icon::Inbox, label: "inbox", value: String::new(), placeholder: "Inbox name".to_owned(), primary: "Create".to_owned(), machines: Vec::new() };
        self.ask_title(
            spec,
            move |this, title, _, window, cx| {
                let (view, params) = (view.clone(), json!({ "title": title, "machine": machine }));
                this.record_op("inbox.create", &params);
                if cfg!(test) {
                    return;
                }
                cx.spawn_in(window, async move |this, cx| {
                    let result = cx.background_executor().spawn(async move { crate::daemon::call("inbox.create", params) }).await;
                    let _ = this.update_in(cx, |this, window, cx| match result {
                        Ok(reply) => {
                            let id = reply["id"].as_str().and_then(|id| id.rsplit('/').next()).unwrap_or_default().to_owned();
                            view.update(cx, |view, cx| view.inbox_made(node, &id, cx));
                        }
                        Err(e) => this.error_notice("Couldn't make the inbox", &e.message, window, cx),
                    });
                })
                .detach();
            },
            window,
            cx,
        );
    }

    // ---- folders

    pub(super) fn folder_new(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let machine = text_arg(a, "machine");
        if let Some(name) = text_arg(a, "name") {
            self.section_write("inbox_folder.create", with_machine(json!({ "name": name }), machine), "Couldn't make the folder", window, cx);
            return Ok(json!({ "creating": name }));
        }
        if !person {
            return Err("inbox_folder.new needs name".to_owned());
        }
        let machines = if machine.is_none() { machine_rows() } else { Vec::new() };
        let spec = NameSpec { title: "New folder".to_owned(), icon: Icon::Folder, label: "folder", value: String::new(), placeholder: "Folder name".to_owned(), primary: "Create".to_owned(), machines };
        self.ask_title(spec, move |this, name, picked, window, cx| this.run("inbox_folder.new", with_machine(json!({ "name": name }), picked.or_else(|| machine.clone())), window, cx), window, cx);
        Ok(json!({ "asked": "name" }))
    }

    pub(super) fn folder_rename(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let folder = normalize_folder(&text_arg(a, "folder").ok_or("inbox_folder.rename needs folder")?)?;
        if let Some(name) = text_arg(a, "name") {
            self.section_write("inbox_folder.update", json!({ "folder": folder, "name": name }), "Couldn't rename the folder", window, cx);
            return Ok(json!({ "renaming": folder }));
        }
        if !person {
            return Err("inbox_folder.rename needs name".to_owned());
        }
        let current = self.inbox_panel.as_ref().and_then(|(p, _)| p.read(cx).folder(&folder)).map(|f| f.name).unwrap_or_default();
        let target = folder.clone();
        self.ask_title(rename_spec("Rename folder", Icon::Folder, "folder", current), move |this, name, _, window, cx| this.run("inbox_folder.rename", json!({ "folder": target, "name": name }), window, cx), window, cx);
        Ok(json!({ "asked": "name" }))
    }

    pub(super) fn folder_delete(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let folder = normalize_folder(&text_arg(a, "folder").ok_or("inbox_folder.delete needs folder")?)?;
        if person && a.get("confirmed").and_then(Value::as_bool) != Some(true) {
            let panel = self.inbox_panel.as_ref().map(|(p, _)| p.read(cx));
            let name = panel.and_then(|p| p.folder(&folder)).map_or_else(|| folder.clone(), |f| f.name);
            let inboxes = panel.map_or(0, |p| p.inbox_count_in(&folder));
            let stays = match inboxes {
                0 => "It holds no inbox.".to_owned(),
                1 => "Its inbox stays and moves out of the folder.".to_owned(),
                n => format!("Its {n} inboxes stay and move out of the folder."),
            };
            let detail = format!("{name} is removed from {}. {stays}", machine_label(machine_of(&folder)));
            self.ask("Delete folder?", &detail, "Delete folder", "inbox_folder.delete", json!({ "folder": folder, "confirmed": true }), window, cx);
            return Ok(json!({ "asked": true }));
        }
        self.section_write("inbox_folder.delete", json!({ "folder": folder }), "Couldn't delete the folder", window, cx);
        Ok(json!({ "deleting": folder }))
    }

    /// The commands that close the tabs showing one record (`prop` of the `view` pane is `target`), as a delete of that record asks.
    /// A tab alone in its own space goes through `tab.close` with `confirmed`: a person's `pane.close` would ask "Close 0 terminals?"
    /// about a space that holds only the view of the record that is gone.
    pub(super) fn closing_views(&self, view: &str, prop: &str, target: &str) -> Vec<(&'static str, Value)> {
        self.model
            .tabs()
            .flat_map(|t| t.root.panes().into_iter().map(move |n| (t, n)))
            .filter(|(_, n)| matches!(n.content(), Some(super::Content::View { view: v, props }) if v == view && props[prop] == target))
            .map(|(t, n)| if t.root.panes().len() == 1 { ("tab.close", json!({ "id": t.id, "confirmed": true })) } else { ("pane.close", json!({ "pane": n.id })) })
            .collect()
    }

    pub(super) fn close_view_panes(&mut self, view: &str, prop: &str, target: &str, window: &mut Window, cx: &mut Context<Self>) {
        for (command, args) in self.closing_views(view, prop, target) {
            self.run_as(command, args, false, window, cx);
        }
    }
}

fn rename_spec(title: &str, icon: Icon, label: &'static str, current: String) -> NameSpec {
    NameSpec { title: title.to_owned(), icon, label, value: current, placeholder: format!("{}{} name", label[..1].to_uppercase(), &label[1..]), primary: "Rename".to_owned(), machines: Vec::new() }
}

#[cfg(test)]
mod tests {
    use ktrlr_proto::{ErrorKind, RpcError};

    use super::{DeleteRefused, delete_refused};

    #[test]
    fn a_fed_inbox_leads_a_person_to_the_force_question_and_nobody_else() {
        let fed = RpcError::new(ErrorKind::Conflict, "inbox in-1 is delivered to by Triage (wf-1)").hint("pass force");
        let asked = delete_refused(true, false, &fed);
        assert!(matches!(&asked, DeleteRefused::AskForce(text) if text.starts_with("inbox in-1 is delivered to by Triage (wf-1). If you delete it anyway")), "{asked:?}");
        assert_eq!(delete_refused(false, false, &fed), DeleteRefused::Notice, "an agent that did not pass force is told, not asked");
        assert_eq!(delete_refused(true, true, &fed), DeleteRefused::Notice, "a forced delete that still fails is a plain error");
        assert_eq!(delete_refused(true, false, &RpcError::new(ErrorKind::NotFound, "no inbox in-1")), DeleteRefused::Notice, "only the fed refusal offers force");
    }
}
