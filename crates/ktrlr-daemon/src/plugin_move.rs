//! `plugin.move` and `plugin.copy`: a workflow goes into a plugin of this machine's own collection (plugin design doc, "Moving
//! pieces"). Its file is rewritten so it holds nothing of this machine: inbox ids become `$inbox.<key>` keys the plugin declares and
//! this machine binds to the same inboxes, and paths into the plugin's folder become `$KTRLR_PLUGIN_PATH`. A move then moves the
//! piece's state with the rename primitive, so items and unread marks stay; a copy leaves the original and starts switched off.

use std::path::Path;
use std::sync::Arc;

use ::inbox::workflow::{NodeKind, Workflow};
use ktrlr_ops::agent::pieces::PieceKind;
use ktrlr_ops::agent::plugins::{MovedInbox, PieceMoveIn, PieceMoveOut, PluginCopy, PluginMove};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};

use crate::plugins::{self, Bindable};
use crate::{Inner, Router, lock};

const INBOX: &str = "inbox";
const PLUGIN_YAML: &str = "plugin.yaml";

pub fn handlers(router: &mut Router) {
    router.bind_free::<PluginMove>(|inner, _, input| run(inner, &input, true));
    router.bind_free::<PluginCopy>(|inner, _, input| run(inner, &input, false));
}

/// An inbox the rewritten file names by key, and whether plugin.yaml gains the key.
struct KeyedInbox {
    key: String,
    inbox: String,
    title: String,
    folder: Option<String>,
    added: bool,
}

/// The rewritten file and what it needs from the plugin.
struct Rewrite {
    text: String,
    inboxes: Vec<KeyedInbox>,
    notes: Vec<String>,
}

fn run(inner: &Arc<Inner>, input: &PieceMoveIn, moving: bool) -> Result<PieceMoveOut, RpcError> {
    if input.machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {:?}", input.machine)).hint("the hub forwards a plugin op to its machine"));
    }
    let from = input.piece.trim().strip_prefix(&format!("{LOCAL}/")).unwrap_or(input.piece.trim()).to_owned();
    let target = find_target(inner, input.to.trim())?;
    if input.kind == PieceKind::Workspace {
        return move_workspace(inner, &from, &target, moving);
    }
    let stem = from.rsplit_once(':').map_or(from.as_str(), |(_, stem)| stem);
    let to = format!("{}:{stem}", target.name);
    if to == from {
        return Err(RpcError::new(ErrorKind::Invalid, format!("workflow {from} is already in plugin {}; nothing changed", target.name)));
    }
    crate::inbox::check_writable(inner, &to)?;
    if moving {
        crate::inbox::check_writable(inner, &from)?;
        crate::pieces::refuse_live_sessions(inner, &from)?;
    }

    let (text, _) = crate::inbox::workflow_text(inner, &from)?;
    let workflow = crate::inbox::parse_workflow(&from, &text)?;
    let rewrite = rewrite(inner, &target, &workflow, &text)?;
    crate::inbox::parse_workflow(&to, &rewrite.text)?;

    let backup = if moving { Some(crate::pieces::back_up(inner, PieceKind::Workflow, &from)?) } else { None };
    declare_inboxes(inner, &target, &rewrite.inboxes)?;
    if moving {
        crate::inbox::rename_workflow_id(inner, &from, &to, Some(&rewrite.text))?;
        crate::pieces::move_job_switches(inner, PieceKind::Workflow, &from, &to)?;
    } else {
        crate::inbox::share_scope(inner, &to, &from)?;
        if let Err(e) = crate::inbox::write_new_workflow(inner, &to, &rewrite.text) {
            crate::inbox::forget_scope(inner, &to);
            return Err(e);
        }
    }
    Ok(PieceMoveOut {
        machine: LOCAL.to_owned(),
        kind: PieceKind::Workflow,
        from,
        to,
        backup: backup.map(|folder| folder.to_string_lossy().into_owned()),
        inboxes: rewrite.inboxes.into_iter().map(|keyed| MovedInbox { binding: format!("{INBOX}.{}", keyed.key), inbox: keyed.inbox, added: keyed.added }).collect(),
        notes: rewrite.notes,
    })
}

fn move_workspace(inner: &Arc<Inner>, from: &str, target: &Bindable, moving: bool) -> Result<PieceMoveOut, RpcError> {
    let from = crate::agent_workspaces::canonical_key(inner, from.strip_prefix("workspace/").unwrap_or(from));
    let (to, backup) = crate::agent_workspaces::move_into_plugin(inner, &from, &target.name, &target.folder, !moving)?;
    Ok(PieceMoveOut { machine: LOCAL.to_owned(), kind: PieceKind::Workspace, from, to, backup: backup.map(|folder| folder.to_string_lossy().into_owned()), inboxes: Vec::new(), notes: Vec::new() })
}

/// Moves a workflow file of the old loose-workflow folder into plugin `plugin` as `to`, for the drop-default migration: the deliver
/// nodes' inboxes become the plugin's keys as `plugin.move` does, and the rows move with it.
pub(crate) fn move_loose_workflow(inner: &Arc<Inner>, from: &str, file: &Path, plugin: &str, to: &str) -> Result<(), RpcError> {
    let target = find_target(inner, plugin)?;
    let text = std::fs::read_to_string(file).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot read {}: {e}", file.display())))?;
    let workflow = crate::inbox::parse_workflow(from, &text)?;
    let rewrite = rewrite(inner, &target, &workflow, &text)?;
    crate::inbox::parse_workflow(to, &rewrite.text)?;
    declare_inboxes(inner, &target, &rewrite.inboxes)?;
    crate::inbox::move_workflow_file(inner, (from, file), to, &rewrite.text)
}

/// The own plugin a create (`workspace.create`, `workflow.create`) puts its piece in. Every piece is in a plugin, so a create that names
/// none is refused, as is a plugin that is not this machine's own or that does not load, with the names of the own plugins that would do.
pub(crate) fn create_target(inner: &Inner, name: Option<&str>) -> Result<Bindable, RpcError> {
    let hint = || {
        let mut own: Vec<String> = plugins::workflow_folders(inner).into_iter().filter(|folder| folder.writable).map(|folder| folder.plugin).collect();
        own.sort();
        if own.is_empty() { "this machine has no plugin of its own yet: ktrl plugin new <name> makes one".to_owned() } else { format!("this machine's own plugins: {}", own.join(", ")) }
    };
    let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) else {
        return Err(RpcError::new(ErrorKind::Invalid, "name the plugin to make it in (plugin, --plugin); nothing changed").hint(hint()));
    };
    find_target(inner, name).map_err(|e| RpcError::new(ErrorKind::Invalid, e.message).hint(hint()))
}

fn find_target(inner: &Inner, name: &str) -> Result<Bindable, RpcError> {
    let writable = plugins::workflow_folders(inner).into_iter().any(|folder| folder.plugin == name && folder.writable);
    let found = plugins::bindable(inner).into_iter().find(|plugin| plugin.name == name);
    match found {
        Some(plugin) if writable => Ok(plugin),
        Some(_) => Err(RpcError::new(ErrorKind::Invalid, format!("plugin {name:?} is not in this machine's own collection, so ktrlr does not write into it; nothing changed"))
            .hint("move it into a plugin of your own: ktrl plugin new <name> makes one")),
        None => Err(RpcError::new(ErrorKind::NotFound, format!("no plugin {name:?} that loads on this machine; nothing changed")).hint("ktrl plugin list shows the plugins and their problems")),
    }
}

/// The file with every inbox id of this machine's deliver nodes as a key of `target`, and paths into its folder as `$KTRLR_PLUGIN_PATH`.
fn rewrite(inner: &Inner, target: &Bindable, workflow: &Workflow, text: &str) -> Result<Rewrite, RpcError> {
    let bindings = plugins::with_db(inner, |db| db.bindings()).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot read plugins.db: {e}")))?;
    let orphans = crate::plugin_bindings::orphans(inner, &bindings);
    let inboxes = crate::inbox::inboxes_and_folders(&inner.state()).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot read the inboxes: {e}")))?;
    let (records, folders) = inboxes;
    let mut keyed: Vec<KeyedInbox> = Vec::new();
    let mut notes = Vec::new();
    let mut out = text.to_owned();
    for node in &workflow.nodes {
        let NodeKind::Deliver(deliver) = &node.kind else { continue };
        if let Some(key) = deliver.binding() {
            if target.provides.inbox(key).is_none() {
                return Err(RpcError::new(ErrorKind::Invalid, format!("node {:?} delivers to $inbox.{key}, which plugin {} does not declare; nothing changed", node.id, target.name))
                    .hint(format!("add {key} to the inboxes: of {}'s plugin.yaml first", target.name)));
            }
            continue;
        }
        let (machine, id) = deliver.target();
        if machine.is_some_and(|machine| machine != LOCAL) {
            notes.push(format!("node {:?} delivers to {}, an inbox of another machine: it stays as written", node.id, deliver.inbox));
            continue;
        }
        let key = match keyed.iter().find(|known| known.inbox == id) {
            Some(known) => known.key.clone(),
            None => {
                let record = records.iter().find(|record| record.id == id).ok_or_else(|| {
                    RpcError::new(ErrorKind::NotFound, format!("node {:?} delivers to {id}, which is not an inbox of this machine; nothing changed", node.id)).hint("fix the deliver node first")
                })?;
                // Another plugin's orphaned binding holds nothing: declare_inboxes drops it when the key takes the inbox.
                let holder = bindings.iter().find(|binding| binding.kind == INBOX && binding.target == id && (binding.plugin == target.name || !orphans.contains(binding)));
                let (key, added) = match holder {
                    Some(binding) if binding.plugin == target.name => (binding.key.clone(), target.provides.inbox(&binding.key).is_none()),
                    Some(binding) => {
                        return Err(RpcError::new(
                            ErrorKind::Conflict,
                            format!("inbox {id} is bound to inbox.{} of plugin {}, so plugin {} cannot take it; nothing changed", binding.key, binding.plugin, target.name),
                        )
                        .hint("an inbox takes one key: move the workflow into that plugin, or bind the key elsewhere first"));
                    }
                    None => (unique_key(&record.title, target, &keyed), true),
                };
                let folder = record.folder.as_ref().and_then(|folder| folders.iter().find(|known| &known.id == folder)).map(|folder| folder.name.clone());
                keyed.push(KeyedInbox { key: key.clone(), inbox: id.to_owned(), title: record.title.clone(), folder, added });
                key
            }
        };
        out = replace_inbox(&out, &deliver.inbox, &format!("{}{key}", ::inbox::workflow::INBOX_REF));
    }
    let folder = target.folder.to_string_lossy();
    out = out.replace(folder.as_ref(), "$KTRLR_PLUGIN_PATH");
    notes.extend(absolute_paths(&out).into_iter().map(|path| format!("{path} is an absolute path outside the plugin: copy what it names into the plugin and refer to it as $KTRLR_PLUGIN_PATH/...")));
    Ok(Rewrite { text: out, inboxes: keyed, notes })
}

/// `raw` replaced where it is the value of an `inbox:` key, quoted or not, and nowhere else.
fn replace_inbox(text: &str, raw: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(raw) {
        let before = rest[..at].trim_end_matches(['"', '\'']).trim_end();
        let after = rest[at + raw.len()..].chars().next();
        let ends = after.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        out.push_str(&rest[..at]);
        out.push_str(if before.ends_with("inbox:") && ends { with } else { raw });
        rest = &rest[at + raw.len()..];
    }
    out.push_str(rest);
    out
}

/// A key from an inbox's title (`Open PRs` is `open_prs`), not taken by the plugin or by an earlier inbox of this move.
fn unique_key(title: &str, target: &Bindable, taken: &[KeyedInbox]) -> String {
    let mut base = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            base.push(c);
        } else if !base.ends_with('_') && !base.is_empty() {
            base.push('_');
        }
    }
    let base = base.trim_end_matches('_');
    let base = if base.starts_with(|c: char| c.is_ascii_lowercase()) { base.to_owned() } else { format!("inbox_{base}").trim_end_matches('_').to_owned() };
    let free = |key: &str| target.provides.inbox(key).is_none() && !taken.iter().any(|known| known.key == key);
    (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}_{n}") }).find(|key| free(key)).expect("some suffix is free")
}

/// Absolute paths the file still names, for the notes: a home folder path is this machine's alone.
fn absolute_paths(text: &str) -> Vec<String> {
    let Some(home) = std::env::home_dir() else { return Vec::new() };
    let home = home.to_string_lossy().into_owned();
    let mut found: Vec<String> = Vec::new();
    for (at, _) in text.match_indices(home.as_str()) {
        let path: String = text[at..].chars().take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | ',' | '}' | ']')).collect();
        if !found.contains(&path) {
            found.push(path);
        }
    }
    found
}

/// Adds the new keys to the plugin's plugin.yaml and binds them here to the inboxes they replace, before the file that names them is
/// written: the binding pass then finds each key bound and makes no inbox of its own.
fn declare_inboxes(inner: &Arc<Inner>, target: &Bindable, inboxes: &[KeyedInbox]) -> Result<(), RpcError> {
    let added: Vec<&KeyedInbox> = inboxes.iter().filter(|keyed| keyed.added).collect();
    if inboxes.is_empty() {
        return Ok(());
    }
    {
        let _turn = lock(&inner.plugins.binding_turn);
        let bindings = plugins::with_db(inner, |db| db.bindings()).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot read plugins.db: {e}; nothing changed")))?;
        let orphans = crate::plugin_bindings::orphans(inner, &bindings);
        for keyed in inboxes {
            for orphan in orphans.iter().filter(|orphan| orphan.kind == INBOX && orphan.target == keyed.inbox) {
                plugins::with_db(inner, |db| db.remove_binding(&orphan.plugin, &orphan.kind, &orphan.key)).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot write plugins.db: {e}")))?;
            }
            plugins::with_db(inner, |db| db.set_binding(&target.name, INBOX, &keyed.key, &keyed.inbox, true))
                .map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot write plugins.db: {e}; nothing changed")))?;
        }
    }
    if !added.is_empty() {
        add_to_plugin_yaml(&target.folder.join(PLUGIN_YAML), &added)?;
        plugins::reload(inner);
    }
    Ok(())
}

fn entry_line(keyed: &KeyedInbox) -> String {
    let quote = |text: &str| serde_json::to_string(text).expect("a string is JSON");
    match &keyed.folder {
        Some(folder) => format!("  - {{ key: {}, title: {}, folder: {} }}", keyed.key, quote(&keyed.title), quote(folder)),
        None => format!("  - {{ key: {}, title: {} }}", keyed.key, quote(&keyed.title)),
    }
}

/// Appends an `inboxes:` list when the file has none, so its comments and layout stay. A file that has one is rewritten only when it
/// holds no comment, which a rewrite would drop; otherwise the error gives the lines to add by hand.
fn add_to_plugin_yaml(path: &Path, added: &[&KeyedInbox]) -> Result<(), RpcError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "schema: 1\n".to_owned(),
        Err(e) => return Err(RpcError::new(ErrorKind::Unavailable, format!("cannot read {}: {e}; nothing changed", path.display()))),
    };
    let lines: Vec<String> = added.iter().map(|keyed| entry_line(keyed)).collect();
    let mut document: serde_yaml::Mapping = serde_yaml::from_str(&text).ok().flatten().unwrap_or_default();
    let new_text = match document.get_mut("inboxes") {
        None => format!("{}{}inboxes:\n{}\n", text, if text.ends_with('\n') || text.is_empty() { "" } else { "\n" }, lines.join("\n")),
        Some(serde_yaml::Value::Sequence(list)) if !text.lines().any(|line| line.trim_start().starts_with('#')) => {
            for line in &lines {
                let entry: serde_yaml::Value = serde_yaml::from_str(line.trim_start().trim_start_matches("- ")).expect("an entry line is YAML");
                list.push(entry);
            }
            serde_yaml::to_string(&document).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot write plugin.yaml: {e}")))?
        }
        Some(_) => {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{} has an inboxes: list and comments, which a rewrite would drop; nothing changed", path.display()))
                .hint(format!("add these lines to its inboxes: list, then run the move again:\n{}", lines.join("\n"))));
        }
    };
    let temporary = path.with_file_name(format!(".{PLUGIN_YAML}.tmp"));
    std::fs::write(&temporary, new_text).and_then(|()| std::fs::rename(&temporary, path)).map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        RpcError::new(ErrorKind::Unavailable, format!("cannot write {}: {e}; nothing changed", path.display()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inbox_id_is_replaced_only_as_the_value_of_an_inbox_key() {
        let text = "  - { id: a, type: deliver, inbox: in-abc }\n  - id: b\n    type: deliver\n    inbox: \"in-abc\"\n  - id: c\n    command: echo in-abc in-abcd\n";
        let out = replace_inbox(text, "in-abc", "$inbox.alerts");
        assert_eq!(out, "  - { id: a, type: deliver, inbox: $inbox.alerts }\n  - id: b\n    type: deliver\n    inbox: \"$inbox.alerts\"\n  - id: c\n    command: echo in-abc in-abcd\n");
    }

    #[test]
    fn a_plugin_yaml_without_inboxes_gets_them_appended_and_keeps_its_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PLUGIN_YAML);
        std::fs::write(&path, "# lab\nschema: 1").unwrap();
        let keyed = KeyedInbox { key: "open_prs".into(), inbox: "in-1".into(), title: "Open PRs".into(), folder: Some("infra".into()), added: true };
        add_to_plugin_yaml(&path, &[&keyed]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# lab\nschema: 1\ninboxes:\n  - { key: open_prs, title: \"Open PRs\", folder: \"infra\" }\n");

        std::fs::write(&path, "# lab\nschema: 1\ninboxes:\n  - { key: a, title: A }\n").unwrap();
        let refused = add_to_plugin_yaml(&path, &[&keyed]).unwrap_err();
        assert!(format!("{refused:?}").contains("key: open_prs"), "{refused:?}");

        std::fs::write(&path, "schema: 1\ninboxes:\n  - { key: a, title: A }\n").unwrap();
        add_to_plugin_yaml(&path, &[&keyed]).unwrap();
        let written: serde_yaml::Value = serde_yaml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["inboxes"][1]["key"], "open_prs");
    }
}
