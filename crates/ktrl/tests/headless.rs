//! ktrl must stay free of the app's UI stack, on every OS.

use std::path::Path;
use std::process::Command;

#[test]
fn ktrl_does_not_depend_on_the_app_or_its_ui_stack() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new(env!("CARGO"))
        .args([
            "tree",
            "-p",
            "ktrl",
            "-e",
            "normal,build",
            "--prefix",
            "none",
            "--locked",
        ])
        .current_dir(workspace)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let forbidden = ["gpui", "ghostty", "quickjs", "wgpu", "ktrlr-shell"];
    let offenders: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| *name == "ktrlr" || forbidden.iter().any(|bad| name.contains(bad)))
        .map(str::to_string)
        .collect();
    assert!(offenders.is_empty(), "ktrl depends on {offenders:?}");
}
