//! Mods and layouts of plugins. The daemon only names the folders: the app on this computer reads the files and runs the mods. It also
//! checks what it can without running anything, so a broken mod is a problem row on its plugin and the rest load.

use std::path::Path;

use ktrlr_ops::agent::plugins::{ModRoot, ModRootsIn, ModRootsOut, PluginModRoots};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};

use crate::{Inner, Router};

pub(crate) const PLUGIN_MODS: &str = "mods";
pub(crate) const PLUGIN_LAYOUTS: &str = "layouts";
/// Piece names of mod problems start with this, layout problems with [`LAYOUT_PIECE`].
const MOD_PIECE: &str = "mod:";
const LAYOUT_PIECE: &str = "layout:";

fn existing(dir: &Path) -> Option<String> {
    dir.is_dir().then(|| dir.to_string_lossy().into_owned())
}

fn roots(inner: &Inner) -> Vec<ModRoot> {
    crate::plugins::workspace_folders(inner)
        .into_iter()
        .filter(|folder| !folder.folder.as_os_str().is_empty())
        .map(|folder| ModRoot {
            mods: existing(&folder.folder.join(PLUGIN_MODS)),
            layouts: existing(&folder.folder.join(PLUGIN_LAYOUTS)),
            plugin: folder.plugin,
            bare: folder.default,
        })
        .filter(|root| root.mods.is_some() || root.layouts.is_some())
        .collect()
}

/// Same rule as the app's mod and layout names.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// What is wrong with one mod folder, as the app would load it.
fn mod_problem(dir: &Path) -> Option<String> {
    let has_code = dir.join("main.js").is_file() || dir.join("link.js").is_file();
    match std::fs::read_to_string(dir.join("mod.json")) {
        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(manifest) if !manifest.is_object() => return Some("mod.json: expected a top-level object".to_owned()),
            Ok(_) => {}
            Err(e) => return Some(format!("mod.json: {e}")),
        },
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Some(format!("mod.json: {e}")),
        Err(_) => {}
    }
    (!has_code).then(|| "has no main.js or link.js".to_owned())
}

/// (plugin, piece, message) for every broken mod and layout of `root`.
fn root_problems(root: &ModRoot) -> Vec<(String, String, String)> {
    let mut problems = Vec::new();
    let mut note = |piece: String, message: String| problems.push((root.plugin.clone(), piece, message));
    if let Some(mods) = &root.mods {
        match std::fs::read_dir(mods) {
            Err(e) => note(format!("{MOD_PIECE}*"), format!("cannot read {mods}: {e}")),
            Ok(entries) => {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with('.') || !entry.path().is_dir() {
                        continue;
                    }
                    if !valid_name(&name) {
                        note(format!("{MOD_PIECE}{name}"), "a mod's folder name uses letters, digits, - or _".to_owned());
                    } else if let Some(message) = mod_problem(&entry.path()) {
                        note(format!("{MOD_PIECE}{name}"), message);
                    }
                }
            }
        }
    }
    if let Some(layouts) = &root.layouts {
        match std::fs::read_dir(layouts) {
            Err(e) => note(format!("{LAYOUT_PIECE}*"), format!("cannot read {layouts}: {e}")),
            Ok(entries) => {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Some(name) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".json")).map(str::to_owned) else { continue };
                    if name.starts_with('.') {
                        continue;
                    }
                    if !valid_name(&name) {
                        note(format!("{LAYOUT_PIECE}{name}"), "a layout's file name uses letters, digits, - or _".to_owned());
                        continue;
                    }
                    let read = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|text| serde_json::from_str::<serde_json::Value>(&text).map_err(|e| e.to_string()));
                    if let Err(e) = read {
                        note(format!("{LAYOUT_PIECE}{name}"), format!("{name}.json: {e}"));
                    }
                }
            }
        }
    }
    problems
}

/// Checks the mods and layouts of every enabled plugin and replaces their problem rows. Runs after each plugin reload and each
/// `plugin.mod_roots`, so a fixed mod clears when the app next asks.
pub(crate) fn check(inner: &Inner) -> Vec<ModRoot> {
    let roots = roots(inner);
    let problems: Vec<_> = roots.iter().flat_map(root_problems).collect();
    let (mods, layouts): (Vec<_>, Vec<_>) = problems.into_iter().partition(|(_, piece, _)| piece.starts_with(MOD_PIECE));
    crate::plugins::set_piece_problems(inner, MOD_PIECE, mods);
    crate::plugins::set_piece_problems(inner, LAYOUT_PIECE, layouts);
    roots
}

fn mod_roots(inner: &Inner, input: &ModRootsIn) -> Result<ModRootsOut, RpcError> {
    if input.machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("mods and layouts load only from this computer's plugins, not {:?}", input.machine))
            .hint("a headless machine's mods do not load anywhere: put the mod in a plugin on this computer"));
    }
    Ok(ModRootsOut { machine: LOCAL.to_owned(), roots: check(inner) })
}

pub fn handlers(router: &mut Router) {
    router.bind_free::<PluginModRoots>(|inner, _, input| mod_roots(inner, &input));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(dir: &Path) -> ModRoot {
        ModRoot { plugin: "lab".into(), bare: false, mods: existing(&dir.join("mods")), layouts: existing(&dir.join("layouts")) }
    }

    #[test]
    fn a_broken_mod_or_layout_is_a_problem_and_good_ones_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let mods = dir.path().join("mods");
        for (name, files) in [
            ("good", &[("main.js", "export default 1"), ("mod.json", "{}")][..]),
            ("link-only", &[("link.js", "")][..]),
            ("bad-json", &[("main.js", ""), ("mod.json", "{")][..]),
            ("not-object", &[("main.js", ""), ("mod.json", "[]")][..]),
            ("empty", &[][..]),
            ("bad name", &[("main.js", "")][..]),
            (".hidden", &[][..]),
        ] {
            std::fs::create_dir_all(mods.join(name)).unwrap();
            for (file, text) in files {
                std::fs::write(mods.join(name).join(file), text).unwrap();
            }
        }
        std::fs::write(mods.join("loose.txt"), "").unwrap();
        let layouts = dir.path().join("layouts");
        std::fs::create_dir_all(&layouts).unwrap();
        std::fs::write(layouts.join("fine.json"), "{}").unwrap();
        std::fs::write(layouts.join("broken.json"), "{").unwrap();
        std::fs::write(layouts.join("notes.md"), "").unwrap();

        let mut problems: Vec<(String, String)> = root_problems(&root(dir.path())).into_iter().map(|(plugin, piece, message)| {
            assert_eq!(plugin, "lab");
            (piece, message)
        }).collect();
        problems.sort();
        let pieces: Vec<&str> = problems.iter().map(|(piece, _)| piece.as_str()).collect();
        assert_eq!(pieces, ["layout:broken", "mod:bad name", "mod:bad-json", "mod:empty", "mod:not-object"], "{problems:?}");
        assert!(problems[3].1.contains("no main.js"), "{problems:?}");
    }

    #[test]
    fn a_plugin_without_mods_or_layouts_has_no_problems() {
        let dir = tempfile::tempdir().unwrap();
        assert!(root_problems(&root(dir.path())).is_empty());
    }
}
