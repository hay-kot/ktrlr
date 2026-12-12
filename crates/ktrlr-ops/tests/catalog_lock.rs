//! Locks the public op catalog in `api/ktrl-ops.json`. Outside clients build
//! on the ops, their schemas and their text, so every change to them shows in
//! a diff and is made on purpose. See docs/ktrl-protocol.md, "Versioning".

use std::path::PathBuf;

use ktrlr_ops::Catalog;

fn lock_file() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../api/ktrl-ops.json")
}

fn current() -> String {
    let mut text = serde_json::to_string_pretty(&Catalog::all().document()).unwrap();
    text.push('\n');
    text
}

#[test]
fn the_op_catalog_matches_its_lock() {
    let locked = std::fs::read_to_string(lock_file()).unwrap_or_default().replace("\r\n", "\n");
    assert!(
        locked == current(),
        "the op catalog changed: run `mise run ops-update` and review api/ktrl-ops.json. \
         Adding ops or optional input fields keeps the generation; removing or changing \
         an op, a field or a required input moves ktrlr_proto::GENERATION."
    );
}

#[test]
#[ignore = "writes api/ktrl-ops.json; run through `mise run ops-update`"]
fn update_catalog_lock() {
    std::fs::write(lock_file(), current()).unwrap();
}
