//! The commands behind the Workflows and Inbox sections' menus and header buttons: make, move and delete
//! a workflow, an inbox or a folder. Each is an app command over the daemon's ops (`workflow.create`, `inbox.update`,
//! `inbox_folder.delete` ...). A person's call that lacks what it needs asks for it on the create dialog or a confirm,
//! and an agent's call that lacks it fails, so nothing waits on a dialog nobody sees.

use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::AppWindow;
use crate::create_dialog::{CreateDialogEvent, CreateSpec, PluginChoices, machine_choices};
use crate::inbox_view::{normalize_folder, normalize_inbox};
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
/// Rows for the machine picker, or none while this computer is the only machine.
fn machine_rows() -> Vec<SelectItem> {
    machine_choices(&crate::daemon::with_machines(|m| m.list()))
}

impl AppWindow {
    /// Asks for a name on the create dialog and hands it, with the machine and the plugin the pickers chose, to `then`.
    fn ask_title(
        &mut self,
        spec: CreateSpec,
        then: impl Fn(&mut Self, String, Option<String>, Option<String>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_plugin_picker = spec.plugins.is_some();
        let dialog = cx.new(|cx| crate::create_dialog::CreateDialog::new(spec, window, cx));
        let subscription = cx.subscribe_in(&dialog, window, move |this, dialog, event: &CreateDialogEvent, window, cx| {
            if let CreateDialogEvent::NewPlugin { machine, name, title } = event {
                this.make_plugin_for(dialog.clone(), machine.clone(), name.clone(), title.clone(), window, cx);
                return;
            }
            this.close_create_dialog(window, cx);
            if let CreateDialogEvent::Submit { name, machine, plugin } = event {
                if has_plugin_picker {
                    this.remember_plugin(machine.as_deref().unwrap_or(crate::daemon::LOCAL_MACHINE), plugin.clone());
                }
                then(this, name.clone(), machine.clone(), plugin.clone(), window, cx);
            }
        });
        self.create_dialog = Some((dialog, subscription));
        cx.notify();
    }

    /// A choice on the Plugin picker is the plugin that machine's next create starts on.
    pub(super) fn remember_plugin(&mut self, machine: &str, plugin: Option<String>) {
        match plugin {
            Some(plugin) => self.model.last_plugin.insert(machine.to_owned(), plugin),
            None => self.model.last_plugin.remove(machine),
        };
    }

    /// The dialog's "New plugin..." row: `plugin.new` on the machine, then the picker lists the new plugin and chooses it.
    fn make_plugin_for(&mut self, dialog: Entity<crate::create_dialog::CreateDialog>, machine: String, name: String, title: String, window: &mut Window, cx: &mut Context<Self>) {
        let params = json!({ "machine": machine, "name": name, "title": title });
        self.record_op("plugin.new", &params);
        // A window test has no daemon to ask.
        if cfg!(test) {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let made = cx.background_executor().spawn(async move { crate::daemon::call("plugin.new", params) }).await;
            let _ = this.update_in(cx, |_, window, cx| {
                dialog.update(cx, |dialog, cx| match made {
                    Ok(row) => dialog.plugin_made(&machine, row["name"].as_str().unwrap_or(&name), window, cx),
                    Err(e) => dialog.plugin_failed(if e.data.hint.is_empty() { e.message } else { format!("{} {}", e.message, e.data.hint) }, cx),
                });
            });
        })
        .detach();
    }

    /// The New workflow dialog: its machine picker, and the Plugin picker with each machine's own plugins from `plugin.list`.
    /// A daemon that cannot list them still opens the dialog, with only "No plugin (loose)" and "New plugin...".
    fn ask_workflow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ask = |this: &mut Self, plugins: Vec<(String, String)>, window: &mut Window, cx: &mut Context<Self>| {
            let spec = CreateSpec {
                title: "New workflow".to_owned(),
                icon: Icon::GitBranch,
                label: "workflow",
                value: NEW_WORKFLOW_TITLE.to_owned(),
                placeholder: "Workflow name".to_owned(),
                machines: machine_rows(),
                plugins: Some(PluginChoices { plugins, remembered: this.model.last_plugin.clone() }),
            };
            this.ask_title(
                spec,
                |this, name, machine, plugin, window, cx| {
                    let mut args = with_machine(json!({ "title": name }), machine);
                    if let Some(plugin) = plugin {
                        args["plugin"] = json!(plugin);
                    }
                    this.run("workflow.new", args, window, cx)
                },
                window,
                cx,
            );
        };
        if cfg!(test) {
            return ask(self, Vec::new(), window, cx);
        }
        cx.spawn_in(window, async move |this, cx| {
            let listed = cx.background_executor().spawn(async move { crate::daemon::call("plugin.list", json!({})) }).await;
            let plugins = listed.map(|list| crate::plugin_picker::own_plugins(&list)).unwrap_or_else(|e| {
                tracing::warn!("cannot list the plugins for the New workflow dialog: {}", e.message);
                Vec::new()
            });
            let _ = this.update_in(cx, |this, window, cx| ask(this, plugins, window, cx));
        })
        .detach();
    }

    pub(super) fn close_create_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.create_dialog.take().is_some() {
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

    /// `workflow.new`: with a machine or a title it makes the workflow at once, in `plugin` when the call names one. A person's call
    /// with neither asks for the name, the machine and the plugin first.
    pub(super) fn workflow_new(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) {
        let machine = text_arg(a, "machine");
        let title = text_arg(a, "title");
        let plugin = text_arg(a, "plugin");
        if person && machine.is_none() && title.is_none() && plugin.is_none() {
            return self.ask_workflow(window, cx);
        }
        self.new_workflow(machine, title.unwrap_or_else(|| NEW_WORKFLOW_TITLE.to_owned()), plugin, window, cx);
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
        let spec = CreateSpec { title: "New inbox".to_owned(), icon: Icon::Inbox, label: "inbox", value: String::new(), placeholder: "Inbox name".to_owned(), machines, plugins: None };
        self.ask_title(
            spec,
            move |this, name, picked, _, window, cx| {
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

    /// The arguments of a `tab.new` or `pane.split` that shows an inbox, with the inbox in them. One that names none gets the only
    /// inbox, or for an agent the one `inbox.open` shows; a person picks from a menu, which runs `command` again (None). The menu starts
    /// with the session's own inbox, which the sidebar does not list, and with no other inbox that one opens.
    pub(super) fn choose_inbox(&mut self, command: &'static str, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Option<Value>, String> {
        if a["view"] != crate::inbox_view::VIEW || a["props"]["inbox"].is_string() || a["props"]["session"].is_string() {
            return Ok(Some(a.clone()));
        }
        let (panel, _) = self.inbox_panel.as_ref().ok_or("the inbox is not ready yet")?;
        let (choices, default) = panel.read_with(cx, |p, _| (p.choices(), p.default_inbox()));
        let mut args = a.clone();
        if !args["props"].is_object() {
            args["props"] = json!({});
        }
        // The menu takes the keyboard, so the pane is settled before it opens.
        if command == "pane.split"
            && a["pane"].is_null()
            && let Some(pane) = self.model.focused_pane()
        {
            args["pane"] = json!(pane);
        }
        let with = |inbox: &str| {
            let mut args = args.clone();
            args["props"]["inbox"] = json!(inbox);
            args
        };
        let own = self.session_of_split(command, &args).map(|session| {
            let mut args = args.clone();
            args["props"]["session"] = json!(session);
            args
        });
        match (choices.as_slice(), default) {
            ([], _) if own.is_some() => Ok(own),
            ([], _) => Err("there is no inbox yet: `ktrl inbox create` makes one".to_owned()),
            ([(_, only)], _) if !person || own.is_none() => Ok(Some(with(only))),
            (_, Some(inbox)) if !person => Ok(Some(with(&inbox))),
            // Every inbox sits in a folded folder. A menu would wait on a dialog nobody asked for.
            _ if !person => Err("name the inbox in props.inbox: `ktrl inbox list` shows them".to_owned()),
            (many, _) => {
                let divided = own.is_some();
                let own = own.map(|args| {
                    let chat = args["props"]["session"].as_str().is_some_and(super::session_tree::is_chat);
                    (if chat { "This chat's inbox" } else { "This session's inbox" }.to_owned(), "inbox", command, args, false)
                });
                let others = many.iter().enumerate().map(|(n, (name, id))| (name.clone(), "inbox", command, with(id), divided && n == 0));
                let rows: Vec<crate::inbox_view::panel::MenuRow> = own.into_iter().chain(others).collect();
                let anchor = self.inbox_choice_anchor(command, &args);
                self.open_row_menu_of(&rows, anchor, window, cx);
                Ok(None)
            }
        }
    }

    /// The session or chat that a `tab.new` or `pane.split` lands in.
    fn session_of_split(&self, command: &str, args: &Value) -> Option<String> {
        let space = if command == "pane.split" { self.model.space_of(args["pane"].as_str()?) } else { args["space"].as_str().map_or_else(|| self.model.active_space(), |id| self.model.space(id)) }?;
        (!space.is_window_space() && !space.holds_plain_terminals()).then(|| space.id.clone())
    }

    /// Where the menu of the inboxes opens. A key or the palette leaves the pointer anywhere, so the menu goes to the pane that is
    /// split, as `pane.menu` does, and for a tab it hangs from the tab bar. None keeps it at the pointer: the + of a session row
    /// makes a tab in a space whose tab bar does not show.
    fn inbox_choice_anchor(&mut self, command: &str, args: &Value) -> Option<Bounds<Pixels>> {
        if command == "pane.split" {
            let pane = self.bounds.borrow().get(args["pane"].as_str()?).copied()?;
            // The row that was just clicked could lie over the new place, and the menu would hang from it.
            ktrlr_shell::clicked::take(self.pointer);
            self.pointer = pane.origin + point(px(24.0), px(24.0));
            return None;
        }
        if args["space"].as_str().is_some_and(|space| self.model.active.as_deref() != Some(space)) {
            return None;
        }
        let bar = self.tab_bar_bounds()?;
        self.pointer = point(self.pointer.x.clamp(bar.left(), bar.right() - px(1.0)), bar.center().y);
        Some(Bounds::new(point(self.pointer.x, bar.top()), size(px(1.0), bar.size.height)))
    }

    pub(super) fn inbox_delete(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let inbox = normalize_inbox(&text_arg(a, "inbox").ok_or("inbox.delete needs inbox")?)?;
        let confirmed = a.get("confirmed").and_then(Value::as_bool) == Some(true);
        let force = a.get("force").and_then(Value::as_bool) == Some(true);
        if person && !confirmed {
            let name = self.inbox_panel.as_ref().and_then(|(p, _)| p.read(cx).title_of(&inbox)).unwrap_or_else(|| inbox.clone());
            let detail = format!("{name} is removed from {}, with its tags. Its items stay in the store.", machine_label(crate::address::machine_name(&inbox)));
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
                DeleteRefused::AskForce(message) => {
                    self.ask("Delete inbox anyway?", &message, "Delete anyway", "inbox.delete", json!({ "inbox": inbox, "confirmed": true, "force": true }), window, cx)
                }
                DeleteRefused::Notice => self.error_notice("Couldn't delete the inbox", &e.message, window, cx),
            },
        }
    }

    // ---- folders

    /// `inbox_folder.new`: a `parent` makes it inside that folder, on the parent's machine.
    pub(super) fn folder_new(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let parent = text_arg(a, "parent").map(|p| normalize_folder(&p)).transpose()?;
        let machine = text_arg(a, "machine").or_else(|| parent.as_deref().map(|p| crate::address::machine_name(p).to_owned()));
        let args = move |name: &str, machine: Option<String>| {
            let mut args = with_machine(json!({ "name": name }), machine);
            if let Some(parent) = &parent {
                args["parent"] = json!(parent);
            }
            args
        };
        if let Some(name) = text_arg(a, "name") {
            self.section_write("inbox_folder.create", args(&name, machine), "Couldn't make the folder", window, cx);
            return Ok(json!({ "creating": name }));
        }
        if !person {
            return Err("inbox_folder.new needs name".to_owned());
        }
        let machines = if machine.is_none() { machine_rows() } else { Vec::new() };
        let spec = CreateSpec { title: "New folder".to_owned(), icon: Icon::Folder, label: "folder", value: String::new(), placeholder: "Folder name".to_owned(), machines, plugins: None };
        self.ask_title(
            spec,
            move |this, name, picked, _, window, cx| {
                let mut again = args(&name, picked.or_else(|| machine.clone()));
                again.as_object_mut().expect("args are an object").insert("name".to_owned(), json!(name));
                this.run("inbox_folder.new", again, window, cx)
            },
            window,
            cx,
        );
        Ok(json!({ "asked": "name" }))
    }

    /// `inbox_folder.move`: an agent names the parent (an empty text means the top), a person without one gets the menu of choices.
    pub(super) fn folder_move(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let folder = normalize_folder(&text_arg(a, "folder").ok_or("inbox_folder.move needs folder")?)?;
        if let Some(parent) = a.get("parent").and_then(Value::as_str) {
            self.section_write("inbox_folder.update", json!({ "folder": folder, "parent": parent.trim() }), "Couldn't move the folder", window, cx);
            return Ok(json!({ "moving": folder }));
        }
        if !person {
            return Err("inbox_folder.move needs parent (`<machine>/<id>`, or an empty text for the top)".to_owned());
        }
        let Some((panel, _)) = &self.inbox_panel else { return Err("the inbox is not ready yet".to_owned()) };
        let panel = panel.read(cx);
        let entry = panel.folder(&folder).ok_or_else(|| format!("no folder {folder:?}"))?;
        let rows = crate::inbox_view::panel::folder_move_choices(&entry, &panel.folders_on(&entry.machine));
        if rows.is_empty() {
            return Err("there is no other folder to move it to".to_owned());
        }
        self.open_row_menu_of(&rows, None, window, cx);
        Ok(json!({ "asked": "parent" }))
    }

    pub(super) fn folder_delete(&mut self, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let folder = normalize_folder(&text_arg(a, "folder").ok_or("inbox_folder.delete needs folder")?)?;
        if person && a.get("confirmed").and_then(Value::as_bool) != Some(true) {
            let panel = self.inbox_panel.as_ref().map(|(p, _)| p.read(cx));
            let name = panel.and_then(|p| p.folder(&folder)).map_or_else(|| folder.clone(), |f| f.name);
            let (inboxes, folders) = panel.map_or((0, 0), |p| p.contents_of(&folder));
            let up = if panel.and_then(|p| p.folder(&folder)).and_then(|f| f.parent).is_some() { "into the folder around it" } else { "out of the folder" };
            let stays = match (inboxes, folders) {
                (0, 0) => "It holds nothing.".to_owned(),
                (1, 0) => format!("Its inbox stays and moves {up}."),
                (0, 1) => format!("Its folder stays and moves {up}."),
                (i, 0) => format!("Its {i} inboxes stay and move {up}."),
                (0, f) => format!("Its {f} folders stay and move {up}."),
                (i, f) => format!("Its {} and {} stay and move {up}.", count(i, "inbox", "inboxes"), count(f, "folder", "folders")),
            };
            let detail = format!("{name} is removed from {}. {stays}", machine_label(crate::address::machine_name(&folder)));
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

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}
