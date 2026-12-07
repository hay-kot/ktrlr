//! Architecture rules that the compiler does not check
//! (`.hive/design-docs/ktrlr-architecture.md`, AGENTS.md "Where code goes").

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn files(dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, exts, out);
        } else if path.extension().is_some_and(|e| exts.iter().any(|x| e == *x)) && !path.to_string_lossy().ends_with(".d.ts") {
            out.push(path);
        }
    }
}

fn relative(path: &Path) -> String {
    path.strip_prefix(root()).unwrap().to_string_lossy().replace('\\', "/")
}

// ---- Op names: the app and mods call only catalog ops ------------------------

/// Methods the daemon serves outside the catalog (docs/ktrl-protocol.md, "Daemon methods").
const PROTOCOL_METHODS: &[&str] = &["hello", "events.subscribe", "daemon.status", "daemon.stop"];

/// Receivers that hold a herdr-core connection: their calls are core's methods, not daemon ops.
const CORE_RECEIVERS: &[&str] = &["core.", "connected."];

/// herdr-core calls made through a passed-in closure, which the receiver check cannot see.
const CORE_CALLS: &[(&str, &str, &str)] = &[
    ("src/window.rs", "terminal.get", "`ready_to_adopt` takes the core call as a closure so tests can stub it"),
    ("src/window.rs", "terminal.keep", "`ready_to_adopt` takes the core call as a closure so tests can stub it"),
];

fn catalog_ops() -> BTreeSet<String> {
    let catalog: serde_json::Value = serde_json::from_str(&read(&root().join("api/ktrl-ops.json"))).unwrap();
    catalog["ops"].as_array().unwrap().iter().map(|op| op["name"].as_str().unwrap().to_owned()).collect()
}

/// Each `<something>call("a.b"` or `<something>Call("a.b"` in `text` whose
/// receiver is not a core handle: the method names the app and mods send to
/// the daemon with a literal name.
fn daemon_call_names(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for (at, _) in text.match_indices('(') {
        let before = &text[..at];
        let ident_start = before.char_indices().rev().find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_')).map_or(0, |(i, c)| i + c.len_utf8());
        let ident = &before[ident_start..];
        if !(ident.ends_with("call") || ident.ends_with("Call") || ident.ends_with("call_timeout")) {
            continue;
        }
        if CORE_RECEIVERS.iter().any(|r| before[..ident_start].ends_with(r)) {
            continue;
        }
        let rest = text[at + 1..].trim_start();
        let Some(rest) = rest.strip_prefix('"') else { continue };
        let Some(end) = rest.find('"') else { continue };
        let name = &rest[..end];
        let shaped = name.contains('.') && name.chars().all(|c| c.is_ascii_lowercase() || c == '.' || c == '_');
        if shaped {
            names.push(name.to_owned());
        }
    }
    names
}

#[test]
fn the_app_and_mods_call_only_catalog_ops() {
    let known: BTreeSet<String> = catalog_ops().into_iter().chain(PROTOCOL_METHODS.iter().map(|m| (*m).to_owned())).collect();
    let mut sources = Vec::new();
    files(&root().join("src"), &["rs"], &mut sources);
    files(&root().join("defaults"), &["js", "ts"], &mut sources);
    let mut seen = 0;
    let mut unknown: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for path in &sources {
        for name in daemon_call_names(&read(path)) {
            seen += 1;
            let core_call = CORE_CALLS.iter().any(|(file, method, _)| *file == relative(path) && *method == name);
            if !known.contains(&name) && !core_call {
                unknown.entry(name).or_default().insert(relative(path));
            }
        }
    }
    assert!(seen > 50, "found only {seen} daemon calls: the scan is broken");
    assert!(unknown.is_empty(), "these methods are not catalog ops (api/ktrl-ops.json) or protocol methods: {unknown:#?}");
}

#[test]
fn daemon_call_names_skip_core_handles_and_variables() {
    let text = r#"daemon::call("task.list", json!({})); core.call("terminal.get", p); daemonCall(op, input); daemonCall( "run.show", {}); self.call("conversation.send", v); x.call("nodot")"#;
    assert_eq!(daemon_call_names(text), ["task.list", "run.show", "conversation.send"]);
}
