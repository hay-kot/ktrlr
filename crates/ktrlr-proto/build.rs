// A new icon file in defaults/ui-icons must not need a hand-written name list, so the list is generated here.
use std::{env, fs, path::PathBuf};

fn main() {
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../defaults/ui-icons");
    println!("cargo:rerun-if-changed={}", dir.display());

    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "svg"))
        .map(|path| path.file_stem().unwrap().to_str().unwrap().to_owned())
        .collect();
    names.sort();

    let quoted: Vec<String> = names.iter().map(|name| format!("{name:?}")).collect();
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("ui_icons.rs");
    fs::write(out, format!("pub const UI_ICONS: &[&str] = &[{}];\n", quoted.join(", "))).unwrap();
}
