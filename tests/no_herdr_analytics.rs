//! ktrlr talks to herdr only to download the pinned herdr-core, and carries no usage report (Hayden, t-udef0zre; AGENTS.md
//! "How we build ktrlr"). Its one collector is the daily active count in src/daily_count.rs (Hayden, t-c8v1udtj): one
//! anonymous event a day to his own Plausible. This guard keeps anything else from coming back: it fails on an analytics or
//! telemetry identifier, or on a herdr host, anywhere in the code, the shipped defaults, the scripts and the docs, outside
//! the few places below, each with its reason.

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
    ("scripts/test_distribution.py", "assertNotIn(\"herdr.dev\"", "the installer test checks that no herdr server is named"),
    (GTM_AGENTS, "herdr-app and herdr.dev", "the marketing workspace reads herdr's site to compare honestly"),
    (GTM_MESSAGING, "a link to herdr.dev", "the marketing copy credits herdr with a link"),
    (GTM_MESSAGING, "checked on herdr.dev", "the marketing copy says where its herdr facts come from"),
    (GTM_SITE_DESIGN, "linking to herdr.dev", "the site design credits herdr with a link"),
    (GTM_WHY_FORK, "Checked on herdr.dev", "the fork story says where its herdr facts come from"),
    (GTM_WHY_FORK, "`herdr.dev` URLs for core releases", "the fork story names the one herdr contact kept"),
    (GTM_MESSAGING, "checked against herdr.dev and the herdr-app repo", "the comparison says where its herdr facts come from"),
    (GTM_MESSAGING, "- https://herdr.dev", "the comparison lists the herdr pages it was checked against"),
    (GTM_OPEN_QUESTIONS, "herdr facts checked on herdr.dev", "the open question says where the comparison's herdr facts must come from"),
    ("site/overrides/home.html", "Checked against herdr.dev and the herdr-app README", "a template comment says where the comparison's herdr facts come from"),
    ("site/overrides/home.html", "checked against herdr.dev and the herdr-app docs", "the comparison section says where its herdr facts come from"),
];

const GTM_AGENTS: &str = "plugins/ktrlr-gtm/workspaces/gtm/AGENTS.md";
const GTM_MESSAGING: &str = "plugins/ktrlr-gtm/workspaces/gtm/docs/messaging.md";
const GTM_SITE_DESIGN: &str = "plugins/ktrlr-gtm/workspaces/gtm/docs/site-design.md";
const GTM_WHY_FORK: &str = "plugins/ktrlr-gtm/workspaces/gtm/docs/why-fork.md";
const GTM_HOSTING: &str = "plugins/ktrlr-gtm/workspaces/gtm/docs/decisions/hosting.md";
const GTM_OPEN_QUESTIONS: &str = "plugins/ktrlr-gtm/workspaces/gtm/docs/open-questions.md";

/// `(file, text on the line, why)`: a line that names analytics or telemetry on purpose.
const ALLOWED_WORDS: &[(&str, &str, &str)] = &[
    // Hayden asked for page view counts on the website (t-gtwjgpez) and a daily active count from installed apps
    // (t-c8v1udtj), both on his self-hosted Plausible. src/daily_count.rs is the one collector the app may have:
    // a second file that names the endpoint or the off switch fails here.
    ("src/daily_count.rs", "https://analytics.hay-kot.dev/api/event", "the daily active count's one endpoint (t-c8v1udtj)"),
    ("src/daily_count.rs", "DO_NOT_TRACK", "the daily active count honors the standard off switch (t-c8v1udtj)"),
    ("docs/security.md", "`https://analytics.hay-kot.dev/api/event`", "says where the daily active count goes"),
    ("docs/security.md", "set `DO_NOT_TRACK=1` or `KTRLR_DAILY_COUNT=0`", "says how to turn the daily active count off for one run"),
    ("defaults/AGENTS.md", "`DO_NOT_TRACK=1`,", "tells agents how to turn the daily active count off for one run"),
    ("site/overrides/partials/plausible.html", "<!-- Privacy-friendly analytics by Plausible -->", "the website's page view script, Hayden's own Plausible"),
    ("site/overrides/partials/plausible.html", "https://analytics.hay-kot.dev/js/", "the website's page view script, Hayden's own Plausible"),
    ("docs/security.md", "The website, ktrlr.app, uses Plausible too: a cookieless analytics script", "says the website counts page views"),
    ("site/drafts/privacy.md", "It has no account, no ads, no analytics and no tracking.", "the privacy policy says the iPhone app has none"),
    ("site/drafts/privacy.md", "If you share analytics with app developers in the iOS settings", "the privacy policy names Apple's own crash report switch"),
    (GTM_WHY_FORK, "Usage telemetry (a daily anonymous report) is on by default in its releases", "the fork story describes herdr-app"),
    (GTM_HOSTING, "Never call the site free of analytics", "the hosting decision says the site counts page views"),
    (GTM_MESSAGING, "One anonymous count a day (since 0.1.231)", "the marketing copy says what the daily active count sends"),
];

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

/// Every tracked file the guard reads: the code, defaults, scripts and docs by extension, and, whatever their extension,
/// everything under `.github/` and `plugins/`, Python files and extensionless scripts (a `#!` first line).
fn scanned(root: &Path) -> Vec<PathBuf> {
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
    paths.extend(["README.md", "SECURITY.md", "mise.toml", "build.rs"].map(|file| root.join(file)));
    paths.extend(tracked.into_iter().filter(|path| {
        let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        let script = || path.extension().is_none() && std::fs::read(path).is_ok_and(|bytes| bytes.starts_with(b"#!"));
        !file.starts_with("vendor/") && (file.starts_with(".github/") || file.starts_with("plugins/") || path.extension().is_some_and(|e| e == "py") || script())
    }));
    paths.sort();
    paths.dedup();
    paths
}

#[test]
fn no_analytics_and_no_herdr_host_but_the_core_download() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let paths = scanned(root);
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

#[test]
fn only_the_daily_count_module_may_name_its_endpoint() {
    let sender = r#"const ENDPOINT: &str = "https://analytics.hay-kot.dev/api/event";"#;
    assert!(strays("src/daily_count.rs", sender).is_empty());
    assert_eq!(strays("src/second_count.rs", sender).len(), 1, "a second collector must fail the guard");
    assert_eq!(strays("src/second_count.rs", r#"std::env::var("DO_NOT_TRACK")"#).len(), 1);
}

#[test]
fn the_guard_reads_workflows_plugins_python_and_extensionless_scripts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scanned: Vec<String> = scanned(root).iter().map(|path| path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")).collect();
    for file in [".github/workflows/release-platforms.yml", ".githooks/pre-push", "scripts/release", "scripts/test_distribution.py", GTM_AGENTS] {
        assert!(scanned.iter().any(|f| f == file), "{file} is not scanned");
    }
    assert!(!scanned.iter().any(|f| f.starts_with("vendor/")), "vendored code is herdr's own");
}
