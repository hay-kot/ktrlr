//! Move to plugin... and Copy to plugin... of a workflow's and a workspace's menu: `workflow.to_plugin` and
//! `workspace.to_plugin`, over the daemon's `plugin.move` and `plugin.copy`. A person's call without `to` gets a menu of the
//! plugins the piece can go into, read from `plugin.list` of the piece's machine; an agent's call names `to`.

use serde_json::{Value, json};

use super::AppWindow;
use crate::inbox_view::panel::MenuRow;
use gpui::*;

/// The piece a command names, as `plugin.move` takes it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Piece {
    pub kind: &'static str,
    pub machine: String,
    /// The workflow id or the workspace key on its machine.
    pub id: String,
    /// The plugin that holds it now, if any: it is no target.
    pub plugin: Option<String>,
    /// What the command was given, for the menu's rows and for closing its tabs.
    pub given: String,
}

impl Piece {
    pub(super) fn workflow(given: &str) -> Result<Piece, String> {
        let full = crate::flow_view::normalize_workflow(given)?;
        let (machine, id) = full.split_once('/').expect("normalize_workflow gives <machine>/<id>");
        let plugin = id.split_once(':').map(|(plugin, _)| plugin.to_owned());
        Ok(Piece { kind: "workflow", machine: machine.to_owned(), id: id.to_owned(), plugin, given: full.clone() })
    }

    /// `<machine>/workspace/<key>`, as the Chats section names a workspace.
    pub(super) fn workspace(given: &str) -> Result<Piece, String> {
        let (machine, key) = given
            .split_once("/workspace/")
            .filter(|(m, k)| !m.is_empty() && !k.is_empty())
            .ok_or_else(|| format!("workspace {given:?} is <machine>/workspace/<key>, as `ktrl workspace list` shows it"))?;
        let plugin = key.split_once(':').map(|(plugin, _)| plugin.to_owned());
        Ok(Piece { kind: "workspace", machine: machine.to_owned(), id: key.to_owned(), plugin, given: given.to_owned() })
    }

    fn command(&self) -> &'static str {
        if self.kind == "workflow" { "workflow.to_plugin" } else { "workspace.to_plugin" }
    }

    fn arg(&self) -> &'static str {
        if self.kind == "workflow" { "workflow" } else { "id" }
    }
}

/// The menu of plugins `piece` can go into: the plugins of the machine's own collection that load there, less the one that holds it.
/// `plugin.list` answers every machine's rows; only the piece's machine counts, since a move stays on its machine.
pub(super) fn plugin_choices(list: &Value, piece: &Piece, copy: bool) -> Vec<MenuRow> {
    let rows = list["plugins"].as_array().map(Vec::as_slice).unwrap_or_default();
    rows.iter()
        .filter(|row| row["machine"] == piece.machine.as_str() && row["origin"] == "mine" && row["can_toggle"] == true)
        .filter_map(|row| row["name"].as_str())
        .filter(|name| piece.plugin.as_deref() != Some(*name))
        .map(|name| (name.to_owned(), "layers", piece.command(), json!({ piece.arg(): piece.given, "copy": copy, "to": name }), false))
        .collect()
}

/// What the toast says after a move or a copy: where it went, and what the person still has to see to.
pub(super) fn done_text(piece: &Piece, copy: bool, answer: &Value) -> (String, String) {
    let to = answer["to"].as_str().unwrap_or(&piece.id);
    let title = format!("{} {} to {to}", if copy { "Copied" } else { "Moved" }, piece.kind);
    let mut lines: Vec<String> = Vec::new();
    if copy {
        lines.push("The copy starts switched off.".to_owned());
    }
    for inbox in answer["inboxes"].as_array().map(Vec::as_slice).unwrap_or_default() {
        if let (Some(binding), Some(target)) = (inbox["binding"].as_str(), inbox["inbox"].as_str()) {
            lines.push(format!("{binding} points at {target}."));
        }
    }
    lines.extend(answer["notes"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(Value::as_str).map(str::to_owned));
    (title, lines.join(" "))
}

impl AppWindow {
    pub(super) fn piece_to_plugin(&mut self, name: &str, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let workflow = name == "workflow.to_plugin";
        let key = if workflow { "workflow" } else { "id" };
        let given = a.get(key).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| format!("{name} needs {key}"))?;
        let piece = if workflow { Piece::workflow(given)? } else { Piece::workspace(given)? };
        let copy = a.get("copy").and_then(Value::as_bool) == Some(true);
        let Some(to) = a.get("to").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned) else {
            if !person {
                return Err(format!("{name} needs to: a plugin of the machine's own collection (`ktrl plugin list`)"));
            }
            self.ask_plugin(piece.clone(), copy, window, cx);
            return Ok(json!({ "asked": "to" }));
        };
        let op = if copy { "plugin.copy" } else { "plugin.move" };
        let params = json!({ "machine": piece.machine, "kind": piece.kind, "piece": piece.id, "to": to });
        self.record_op(op, &params);
        let reply = json!({ if copy { "copying" } else { "moving" }: piece.given, "to": to });
        if !cfg!(test) {
            cx.spawn_in(window, async move |this, cx| {
                let result = cx.background_executor().spawn(async move { crate::daemon::call(op, params) }).await;
                let _ = this.update_in(cx, |this, window, cx| match result {
                    Ok(answer) => {
                        if !copy {
                            let (view, prop) = if piece.kind == "workflow" { (crate::flow_view::VIEW, "workflow") } else { (crate::workspace_view::VIEW, "workspace") };
                            this.close_view_panes(view, prop, &piece.given, window, cx);
                        }
                        let (title, body) = done_text(&piece, copy, &answer);
                        let spec = json!({ "kind": "toast", "notification": { "title": title, "body": body, "level": "success" } });
                        this.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
                    }
                    Err(e) => {
                        let body = if e.data.hint.is_empty() { e.message.clone() } else { format!("{} {}", e.message, e.data.hint) };
                        this.error_notice(if copy { "Couldn't copy it to the plugin" } else { "Couldn't move it to the plugin" }, &body, window, cx);
                    }
                });
            })
            .detach();
        }
        Ok(reply)
    }

    /// Reads the machine's plugins, then shows the ones the piece can go into as a menu.
    fn ask_plugin(&mut self, piece: Piece, copy: bool, window: &mut Window, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let params = json!({ "machine": piece.machine });
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_executor().spawn(async move { crate::daemon::call("plugin.list", params) }).await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(list) => {
                    let rows = plugin_choices(&list, &piece, copy);
                    if rows.is_empty() {
                        let body = format!(
                            "{} has no plugin of your own collection to take it. Make one with `ktrl plugin new <name> --machine {}`.",
                            crate::new_session::machine_label(&piece.machine),
                            piece.machine
                        );
                        this.error_notice("No plugin to put it in", &body, window, cx);
                    } else {
                        this.open_row_menu_of(&rows, None, window, cx);
                    }
                }
                Err(e) => this.error_notice("Couldn't list the plugins", &e.message, window, cx),
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Piece, done_text, plugin_choices};

    #[test]
    fn a_piece_names_its_machine_id_and_plugin() {
        assert_eq!(Piece::workflow("wf-1").unwrap(), Piece { kind: "workflow", machine: "local".into(), id: "wf-1".into(), plugin: None, given: "local/wf-1".into() });
        assert_eq!(Piece::workflow("box/lab:sweep").unwrap().plugin.as_deref(), Some("lab"));
        let ws = Piece::workspace("box/workspace/lab:ops").unwrap();
        assert_eq!((ws.machine.as_str(), ws.id.as_str(), ws.plugin.as_deref()), ("box", "lab:ops", Some("lab")));
        assert!(Piece::workspace("notes").is_err());
    }

    #[test]
    fn the_menu_lists_the_pieces_machines_own_plugins_that_load_less_its_own() {
        let list = json!({ "plugins": [
            { "machine": "box", "name": "lab", "origin": "mine", "can_toggle": true },
            { "machine": "box", "name": "homelab", "origin": "mine", "can_toggle": true },
            { "machine": "box", "name": "broken", "origin": "mine", "can_toggle": false },
            { "machine": "box", "name": "team", "origin": "collection", "can_toggle": true },
            { "machine": "box", "name": "graveyard", "origin": "installed", "can_toggle": true },
            { "machine": "local", "name": "mine-here", "origin": "mine", "can_toggle": true },
        ] });
        let rows = plugin_choices(&list, &Piece::workflow("box/lab:sweep").unwrap(), false);
        assert_eq!(rows.len(), 1);
        let (label, _, command, args, _) = &rows[0];
        assert_eq!((label.as_str(), *command), ("homelab", "workflow.to_plugin"));
        assert_eq!(args, &json!({ "workflow": "box/lab:sweep", "copy": false, "to": "homelab" }));
        let rows = plugin_choices(&list, &Piece::workspace("box/workspace/notes").unwrap(), true);
        assert_eq!(rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["lab", "homelab"]);
        assert_eq!(rows[0].3, json!({ "id": "box/workspace/notes", "copy": true, "to": "lab" }));
    }

    #[test]
    fn the_toast_says_where_it_went_and_what_is_left_to_do() {
        let piece = Piece::workflow("wf-1").unwrap();
        let answer = json!({ "to": "homelab:alerts", "inboxes": [{ "binding": "inbox.alerts", "inbox": "in-3", "added": true }], "notes": ["/srv/x.sh is outside the plugin."] });
        assert_eq!(done_text(&piece, false, &answer), ("Moved workflow to homelab:alerts".to_owned(), "inbox.alerts points at in-3. /srv/x.sh is outside the plugin.".to_owned()));
        assert_eq!(done_text(&piece, true, &json!({ "to": "homelab:alerts" })).1, "The copy starts switched off.");
    }
}
