//! ktrlr carries no analytics and talks to herdr only to download the pinned herdr-core (Hayden, t-udef0zre; AGENTS.md "How we
//! build ktrlr"). The app's usage report, its Settings page and its mod API are gone, and this guard keeps them from coming back:
//! it fails on an analytics or telemetry identifier, or on a herdr host, anywhere in the code, the shipped defaults, the scripts
//! and the docs, outside the few places below, each with its reason.

mod source;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use regex::Regex;
use source::{files, test_lines};

/// `(file, text on the line, why)`: a herdr host where ktrlr reaches herdr-core's download, or links to herdr as credit.
const ALLOWED_HOSTS: &[(&str, &str, &str)] = &[
    ("src/core_bin.rs", "\"https://releases.herdr.dev\"", "the pinned herdr-core download, the one allowed contact"),
    ("src/setup.rs", "releases.herdr.dev/core/install.sh", "the Linux setup's herdr-core install, the same download"),
    ("docs/security.md", "releases.herdr.dev", "says which herdr server ktrlr reaches"),
    ("site/overrides/home.html", "https://herdr.dev", "the site credits herdr with a link to its home page"),
    ("site/overrides/home.html", ">herdr.dev<", "the site credits herdr with a link to its home page"),
];

/// `(file, text on the line, why)`: a line that names analytics to say ktrlr has none.
const ALLOWED_WORDS: &[(&str, &str, &str)] = &[("docs/security.md", "has no analytics or telemetry", "says ktrlr collects nothing")];

fn analytics() -> Regex {
    Regex::new(r"(?i)\b(telemetry|analytics|posthog|mixpanel|segment\.io|do_not_track|usage[ _-]?ping)\b").unwrap()
}

fn herdr_host() -> Regex {
    Regex::new(r"\b[a-z0-9.-]*herdr\.(dev|app)\b").unwrap()
}

fn allowed(list: &[(&str, &str, &str)], file: &str, line: &str) -> bool {
    list.iter().any(|(f, text, _)| *f == file && line.contains(text))
}

fn strays(file: &str, source: &str) -> Vec<String> {
    let (words, hosts) = (analytics(), herdr_host());
    let tests = if file.ends_with(".rs") { test_lines(source) } else { Vec::new() };
    source
        .lines()
        .enumerate()
        .filter(|(n, _)| !tests.get(*n).copied().unwrap_or(false))
        .filter(|(_, line)| (words.is_match(line) && !allowed(ALLOWED_WORDS, file, line)) || (hosts.is_match(line) && !allowed(ALLOWED_HOSTS, file, line)))
        .map(|(n, line)| format!("{file}:{}: {}", n + 1, line.trim()))
        .collect()
}

/// The files git tracks, so the scan skips build output and local tools under scanned folders (the site's
/// copy of the docs, a `site/.venv`, `node_modules`), whose text ktrlr does not ship.
fn tracked(root: &Path) -> HashSet<PathBuf> {
    let out = Command::new("git").arg("-C").arg(root).args(["ls-files", "-z"]).output().expect("git runs");
    assert!(out.status.success(), "git ls-files: {}", String::from_utf8_lossy(&out.stderr));
    out.stdout.split(|b| *b == 0).filter(|name| !name.is_empty()).map(|name| root.join(String::from_utf8_lossy(name).as_ref())).collect()
}

#[test]
fn no_analytics_and_no_herdr_host_but_the_core_download() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = Vec::new();
    for (dir, exts) in [
        ("src", &["rs"][..]),
        ("crates", &["rs"]),
        ("defaults", &["js", "ts", "json", "md"]),
        ("scripts", &["ts", "js", "sh", "md"]),
        ("docs", &["md"]),
        ("api", &["ts", "json"]),
        ("distribution", &["sh", "ps1", "json", "plist"]),
        ("site", &["md", "html", "toml", "js"]),
        ("deploy", &["md", "toml", "yaml", "yml"]),
    ] {
        for ext in exts {
            files(&root.join(dir), ext, &mut paths);
        }
    }
    let tracked = tracked(root);
    paths.retain(|path| tracked.contains(path));
    paths.extend(["README.md", "SECURITY.md", "justfile", "build.rs"].map(|file| root.join(file)));
    assert!(paths.len() > 300, "the scan found the sources: {}", paths.len());
    let found: Vec<String> = paths
        .iter()
        .flat_map(|path| {
            let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            strays(&file, &std::fs::read_to_string(path).unwrap_or_default())
        })
        .collect();
    assert!(
        found.is_empty(),
        "ktrlr collects no usage data and reaches herdr only for the herdr-core download (AGENTS.md); remove these, or add a line \
         with its reason above if it only names them:\n{}",
        found.join("\n")
    );
}

#[test]
fn a_planted_report_or_herdr_host_fails_the_guard() {
    assert_eq!(strays("src/x.rs", "crate::telemetry::count(\"core_lost\");").len(), 1);
    assert_eq!(strays("defaults/frame/settings/main.js", "const s = telemetry();").len(), 1);
    assert_eq!(strays("src/x.rs", "const URL: &str = \"https://telemetry.herdr.dev/v1\";").len(), 1);
    assert_eq!(strays("src/x.rs", "let key = url.strip_prefix(\"https://media.herdr.dev/\")?;").len(), 1);
    assert_eq!(strays("defaults/x.js", "posthog.capture('opened')").len(), 1);
    assert!(strays("src/core_bin.rs", "const RELEASES: &str = \"https://releases.herdr.dev\";").is_empty());
    assert!(strays("src/x.rs", "#[cfg(test)]\nmod tests {\n    const R: &str = \"https://herdr.dev\";\n}").is_empty(), "test code is not scanned");
    assert!(strays("src/x.rs", "// herdr-core runs every terminal").is_empty());
}
