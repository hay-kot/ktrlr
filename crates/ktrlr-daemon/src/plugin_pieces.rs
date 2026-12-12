//! `plugin.pieces`: what one plugin adds, read from its folder and `plugin.yaml`, with the app command that opens each piece.

use std::path::Path;

use ktrlr_ops::agent::plugins::{PieceOpen, PluginPiece, PluginPiecesOut, PluginRef};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::RpcError;
use serde_json::{Value, json};

use crate::Inner;
use crate::plugin_mods::{PLUGIN_LAYOUTS, PLUGIN_MODS, valid_name};

const SWITCHED_OFF: &str = "The plugin is off on this machine: switch it on to open this";
const REMOVED: &str = "Removed on this machine: take it out of built_in.removed in plugins.json to bring it back";

pub(crate) fn pieces(inner: &Inner, input: &PluginRef) -> Result<PluginPiecesOut, RpcError> {
    crate::plugins::check_this_machine(&input.machine)?;
    let plugin = input.plugin.trim().to_owned();
    let Some(source) = crate::plugins::piece_source(inner, &plugin)? else {
        return Ok(PluginPiecesOut { machine: LOCAL.to_owned(), plugin, pieces: Vec::new() });
    };
    let (open_workspaces, workflows, titles) = {
        let state = inner.state();
        let mut titles: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        let open: Vec<String> = state
            .workspace_rows
            .iter()
            .filter_map(|row| {
                let id = row.get("id")?.as_str()?.to_owned();
                if let Some(name) = row.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
                    titles.insert(id.clone(), name.to_owned());
                }
                Some(id)
            })
            .collect();
        titles.extend(crate::inbox::workflow_titles(&state).into_iter().filter(|(_, title)| !title.is_empty()));
        (open, crate::inbox::plugin_workflow_ids(&state, &plugin), titles)
    };
    let name = |piece: &str| ::workspaces::store::plugin_key(&plugin, piece);
    let mut out = Vec::new();

    for workspace in folders(&source.folder.join(::workspaces::store::PLUGIN_WORKSPACES)) {
        if workspace.contains(':') || !source.folder.join(::workspaces::store::PLUGIN_WORKSPACES).join(&workspace).join(::workspaces::store::MANIFEST_FILE).is_file() {
            continue;
        }
        let key = name(&workspace);
        let id = format!("{LOCAL}/workspace/{key}");
        let open = open_workspaces.contains(&id).then(|| opener("workspace.open", json!({ "id": id })));
        let why = if source.removed.contains(&workspace) { REMOVED } else { SWITCHED_OFF };
        let note = open.is_none().then(|| why.to_owned());
        out.push(PluginPiece { title: titles.get(&id).cloned(), ..piece("workspace", key, open, note) });
    }
    // Workflows stay loaded, stopped, while their plugin is off, so they open either way.
    for id in sorted(workflows) {
        let open = Some(opener("workflow.open", json!({ "workflow": format!("{LOCAL}/{id}") })));
        out.push(PluginPiece { title: titles.get(&id).cloned(), ..piece("workflow", id, open, None) });
    }
    for skill in folders(&source.folder.join("skills")) {
        if source.folder.join("skills").join(&skill).join("SKILL.md").is_file() {
            out.push(piece("skill", name(&skill), None, None));
        }
    }
    for (package, skills) in crate::agent_workspaces::plugin_packages(inner, &source.folder) {
        out.push(PluginPiece { skills, ..piece("package", name(&package), None, None) });
    }
    if let Some(servers) = source.manifest.get("mcps").and_then(Value::as_object) {
        for server in sorted(servers.keys().cloned().collect()) {
            out.push(piece("mcp", server, None, None));
        }
    }
    let app_piece = |command: &str, arg: &str, key: String| {
        let open = source.enabled.then(|| opener(command, json!({ arg: key })));
        let note = open.is_none().then(|| SWITCHED_OFF.to_owned());
        (open, note)
    };
    for module in folders(&source.folder.join(PLUGIN_MODS)).into_iter().filter(|m| valid_name(m)) {
        let key = name(&module);
        let (open, note) = app_piece("mod.open", "name", key.clone());
        out.push(piece("mod", key, open, note));
    }
    for layout in sorted(files_with(&source.folder.join(PLUGIN_LAYOUTS), ".json")).into_iter().filter(|l| valid_name(l)) {
        let key = name(&layout);
        let (open, note) = app_piece("layout.switch", "name", key.clone());
        out.push(piece("layout", key, open, note));
    }
    if let Some(bin) = source.manifest.get("bin").and_then(Value::as_array) {
        for path in sorted(bin.iter().filter_map(Value::as_str).map(str::to_owned).collect()) {
            out.push(piece("bin", path, None, None));
        }
    }
    Ok(PluginPiecesOut { machine: LOCAL.to_owned(), plugin, pieces: out })
}

fn piece(kind: &str, id: String, open: Option<PieceOpen>, note: Option<String>) -> PluginPiece {
    PluginPiece { kind: kind.to_owned(), id, title: None, open, note, skills: Vec::new() }
}

fn opener(name: &str, args: Value) -> PieceOpen {
    PieceOpen { name: name.to_owned(), args }
}

fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort();
    names
}

/// The visible folders right under `dir`, sorted; none when it does not exist.
fn folders(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    sorted(entries.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !n.starts_with('.')).collect())
}

/// The stems of the visible files under `dir` that end in `suffix`.
fn files_with(dir: &Path, suffix: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries.flatten().filter(|e| e.path().is_file()).filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(suffix)).map(str::to_owned)).filter(|n| !n.starts_with('.')).collect()
}
