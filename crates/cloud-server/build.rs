//! Embeds the web app (`web/cloud/dist`, built by `mise run cloud-web`) into the binary. Release builds serve only
//! this copy. Debug builds serve the checkout's dist from disk instead when it exists (`src/dev_web.rs`), so a
//! rebuilt web app shows without rebuilding the server, even though its hashed file names change.

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dist = manifest.join("../../web/cloud/dist");
    println!("cargo::rerun-if-changed={}", dist.display());
    // `cargo test` and `cargo check` must work in a checkout that never ran bun, so a missing build gets a
    // page that says how to make one instead of failing the build.
    let dir = if dist.join("index.html").is_file() {
        dist
    } else {
        let placeholder = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("web-not-built");
        std::fs::create_dir_all(&placeholder).unwrap();
        std::fs::write(placeholder.join("index.html"), PLACEHOLDER).unwrap();
        placeholder
    };
    // memory-serve prints every file as a cargo warning on each build; the server logs them when it starts.
    // SAFETY: the build script is single-threaded.
    unsafe { std::env::set_var("MEMORY_SERVE_QUIET", "1") };
    // A debug build serves memory-serve's files from disk, through a path it writes with `{:?}` into a raw string: the
    // backslashes of a Windows path come out doubled and every file answers 404. Embedding never reads that path.
    let embed = !cfg!(debug_assertions) || std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    memory_serve::load_directory_with_embed(dir, embed);
}

const PLACEHOLDER: &str = "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>ktrlr cloud</title></head>\n<body><p>This ktrlr-cloud was built without its web app. Run <code>mise run cloud-web</code>, then build the server again.</p></body></html>\n";
