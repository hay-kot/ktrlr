//! Architecture rules that the compiler does not check
//! (`.hive/design-docs/ktrlr-architecture.md`, AGENTS.md "Where code goes").

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

// Its `files` takes one extension; the one here takes several.
#[allow(dead_code)]
mod source;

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

// ---- Crate direction: each workspace crate links only the crates its role allows ----

/// The workspace crates each crate may link (normal dependencies; the app's dev
/// dependencies too). A crate missing here fails until someone places it.
/// `.hive/design-docs/ktrlr-architecture.md`, "Repo layout", gives the roles.
/// What a domain crate may link.
const DOMAIN: &[&str] = &["ktrlr-proto", "ktrlr-spawn", "ktrlr-gitdiff", "ktrlr-kernel"];

const ALLOWED_DEPS: &[(&str, &[&str])] = &[
    // App: view state only. Domain data comes through the daemon (AGENTS.md, "Where code goes").
    ("ktrlr", &["ktrlr-card", "ktrlr-chart", "ktrlr-client", "ktrlr-proto", "ktrlr-core-client", "ktrlr-shell", "ktrlr-spawn", "ghostty-sys", "ktrlr-vt"]),
    ("ktrl", &["ktrlr-client", "ktrlr-daemon", "ktrlr-ops", "ktrlr-proto"]),
    (
        "ktrlr-daemon",
        &[
            "ktrlr-cloud-proto",
            "ktrlr-config-watch",
            "ktrlr-core-client",
            "ktrlr-ops",
            "ktrlr-proto",
            "ktrlr-spawn",
            "ktrlr-drive",
            "ktrlr-flows",
            "ktrlr-gitdiff",
            "ktrlr-inbox",
            "ktrlr-kernel",
            "ktrlr-memories",
            "ktrlr-plugins",
            "ktrlr-table",
            "ktrlr-reviews",
            "ktrlr-runs",
            "ktrlr-sessions",
            "ktrlr-share",
            "ktrlr-tasks",
            "ktrlr-workspaces",
        ],
    ),
    (
        "ktrlr-ops",
        &[
            "ktrlr-proto",
            "ktrlr-drive",
            "ktrlr-flows",
            "ktrlr-gitdiff",
            "ktrlr-inbox",
            "ktrlr-kernel",
            "ktrlr-memories",
            "ktrlr-reviews",
            "ktrlr-runs",
            "ktrlr-sessions",
            "ktrlr-tasks",
            "ktrlr-workspaces",
        ],
    ),
    ("ktrlr-client", &["ktrlr-proto", "ktrlr-spawn"]),
    ("ktrlr-core-client", &["ktrlr-spawn"]),
    ("ktrlr-shell", &["ktrlr-spawn"]),
    ("ghostty-sys", &[]),
    ("ktrlr-vt", &["ghostty-sys"]),
    ("ktrlr-proto", &[]),
    ("ktrlr-spawn", &[]),
    // Dev-dependency only: test helpers every crate may share.
    ("ktrlr-test-support", &["ktrlr-spawn"]),
    ("ktrlr-gitdiff", &["ktrlr-spawn"]),
    // Domain crates: the shared kernel below them, never the daemon, ops, client or shell.
    ("ktrlr-kernel", &[]),
    ("ktrlr-tasks", &["ktrlr-kernel"]),
    ("ktrlr-flows", &[]),
    // How a card of an inbox reads: the Mac app and the iPhone app draw cards with it, and the inbox words their notifications.
    ("ktrlr-card", &[]),
    // What a chart says, checked: the app draws it and the inbox checks a chart card with it.
    ("ktrlr-chart", &[]),
    // Delimited text tables read in place: a leaf the daemon's Drive ops use.
    ("ktrlr-table", &[]),
    ("ktrlr-drive", DOMAIN),
    ("ktrlr-workspaces", DOMAIN),
    ("ktrlr-plugins", DOMAIN),
    ("ktrlr-memories", DOMAIN),
    ("ktrlr-reviews", DOMAIN),
    ("ktrlr-runs", DOMAIN),
    ("ktrlr-sessions", DOMAIN),
    // Inbox items come from flows: the one domain-to-domain edge.
    ("ktrlr-inbox", &["ktrlr-card", "ktrlr-chart", "ktrlr-proto", "ktrlr-spawn", "ktrlr-gitdiff", "ktrlr-kernel", "ktrlr-flows"]),
    // Ktrlr Cloud: a separate server the daemon calls over HTTP. It may link shared leaf crates, never the daemon,
    // ops or a domain store (.hive/design-docs/2026-12-07-ktrlr-cloud.md, "Crate placement").
    ("ktrlr-cloud-proto", &[]),
    ("ktrlr-cloud-server", &["ktrlr-cloud-proto", "ktrlr-config-watch", "ktrlr-share-mailbox"]),
    // The config file watch the daemon and the cloud server share: a leaf, no workspace crate.
    ("ktrlr-config-watch", &[]),
    // Session sharing: iroh, SPAKE2 and the share wire protocol, on top of the mailbox message types. Its network stack is
    // checked in one place; the app never links it, and neither does Ktrlr Cloud (`ktrlr_cloud_server_links_no_iroh`).
    ("ktrlr-share", &["ktrlr-share-mailbox"]),
    // The code server for session sharing, which Ktrlr Cloud mounts at /codes: the mailbox message types and the server
    // logic, with no iroh and no crypto of its own. A leaf, so the client and the server share one definition of the protocol.
    ("ktrlr-share-mailbox", &[]),
];

/// Outside crates that open a store. The app links none of them.
const APP_DENIED_EXTERNAL: &[&str] = &["rusqlite"];

struct Manifest {
    name: String,
    /// Workspace crates under `[dependencies]` and every `[target.*.dependencies]`.
    deps: BTreeSet<String>,
    dev_deps: BTreeSet<String>,
    build_deps: BTreeSet<String>,
}

/// Dependency names from a manifest's text: each `name = ...` line under a
/// dependency table. Good enough for this workspace's flat manifests.
fn manifest(path: &Path) -> Manifest {
    let text = read(path);
    let mut name = String::new();
    let (mut deps, mut dev_deps, mut build_deps) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let mut table = String::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            table = line.trim_matches(|c| c == '[' || c == ']').to_owned();
            continue;
        }
        let Some((key, _)) = line.split_once('=') else { continue };
        let key = key.trim().trim_matches('"').to_owned();
        if table == "package" && key == "name" {
            name = line.split_once('=').unwrap().1.trim().trim_matches('"').to_owned();
        } else if table == "dependencies" || (table.starts_with("target.") && table.ends_with(".dependencies")) {
            deps.insert(package_name(line, key));
        } else if table == "dev-dependencies" || (table.starts_with("target.") && table.ends_with(".dev-dependencies")) {
            dev_deps.insert(package_name(line, key));
        } else if table == "build-dependencies" || (table.starts_with("target.") && table.ends_with(".build-dependencies")) {
            build_deps.insert(package_name(line, key));
        }
    }
    Manifest { name, deps, dev_deps, build_deps }
}

/// The package a dependency line names: `alias = { package = "real", ... }` links `real`.
fn package_name(line: &str, key: String) -> String {
    line.split_once("package")
        .and_then(|(_, rest)| rest.trim_start().strip_prefix('='))
        .and_then(|rest| rest.trim_start().strip_prefix('"'))
        .and_then(|rest| rest.split_once('"'))
        .map_or(key, |(real, _)| real.to_owned())
}

fn workspace() -> Vec<Manifest> {
    let mut out = vec![manifest(&root().join("Cargo.toml"))];
    for entry in fs::read_dir(root().join("crates")).unwrap().flatten() {
        let path = entry.path().join("Cargo.toml");
        if path.is_file() && !path.to_string_lossy().contains("rquickjs-compat") && !path.to_string_lossy().contains("ktrlr-mobile") {
            out.push(manifest(&path));
        }
    }
    out
}

/// What each package in `Cargo.lock` depends on, by package name. A name with several versions merges them, which can
/// only make a walk reach more.
fn locked_dependencies() -> BTreeMap<String, BTreeSet<String>> {
    let mut locked: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let (mut package, mut listing) = (String::new(), false);
    for line in read(&root().join("Cargo.lock")).lines() {
        if let Some(name) = line.strip_prefix("name = ") {
            package = name.trim_matches('"').to_owned();
            locked.entry(package.clone()).or_default();
        } else if line == "dependencies = [" {
            listing = true;
        } else if listing && line == "]" {
            listing = false;
        } else if listing {
            let entry = line.trim().trim_end_matches(',').trim_matches('"');
            locked.get_mut(&package).expect("a dependency list follows its package's name").insert(entry.split(' ').next().unwrap_or(entry).to_owned());
        }
    }
    locked
}

/// Ktrlr Cloud serves the session sharing code server but is no sharing client: iroh and SPAKE2 live in `ktrlr-share`, which
/// the server may use in tests only. The walk starts at the server's own manifest and follows normal and build dependencies:
/// `Cargo.lock` lists a workspace member's dev-dependencies too, so for a member this reads its manifest, and for
/// everything else the lock file. No cargo call.
#[test]
fn ktrlr_cloud_server_links_no_iroh() {
    let locked = locked_dependencies();
    let members: BTreeMap<String, Manifest> = workspace().into_iter().map(|m| (m.name.clone(), m)).collect();
    let mut reached = BTreeSet::new();
    let mut pending = vec!["ktrlr-cloud-server".to_owned()];
    while let Some(package) = pending.pop() {
        if !reached.insert(package.clone()) {
            continue;
        }
        match members.get(&package) {
            Some(member) => pending.extend(member.deps.union(&member.build_deps).cloned()),
            None => pending.extend(locked.get(&package).into_iter().flatten().cloned()),
        }
    }
    for known in ["axum", "tokio", "ktrlr-share-mailbox", "tokio-websockets"] {
        assert!(reached.contains(known), "the walk from ktrlr-cloud-server never reached {known}: the scan is broken");
    }
    assert!(locked.keys().any(|name| name.starts_with("iroh")), "Cargo.lock holds no iroh: the scan is broken");
    let sharing: Vec<&String> = reached.iter().filter(|name| name.starts_with("iroh") || ["ktrlr-share", "spake2"].contains(&name.as_str())).collect();
    assert!(sharing.is_empty(), "ktrlr-cloud-server links the sharing client's network stack (normal dependencies, via Cargo.lock): {sharing:?}");
}

/// The workspace crates the iOS core may path-depend on. It is built for iOS with its own lockfile, outside the
/// workspace, so `ALLOWED_DEPS` and `workspace()` cannot see it and this check reads its manifest directly.
const MOBILE_ALLOWED_PATH_DEPS: &[&str] = &["ktrlr-proto", "ktrlr-vt", "ghostty-sys", "ktrlr-core-client", "ktrlr-card", "ktrlr-chart"];

#[test]
fn the_ios_core_path_depends_only_on_allowed_crates() {
    let text = read(&root().join("crates/ktrlr-mobile/Cargo.toml"));
    let path_deps: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("path =") && !line.starts_with('#') && !line.starts_with("path ="))
        .filter_map(|line| line.split_once('=').map(|(name, _)| name.trim()))
        .collect();
    assert!(path_deps.contains(&"ktrlr-proto"), "the manifest check found no path dependencies: {path_deps:?}");
    let denied: Vec<&&str> = path_deps.iter().filter(|name| !MOBILE_ALLOWED_PATH_DEPS.contains(name)).collect();
    assert!(denied.is_empty(), "crates/ktrlr-mobile may path-depend only on {MOBILE_ALLOWED_PATH_DEPS:?}: {denied:?}");
}

/// The `[env]` keys in mise.toml that hold the crates `mise run test` tests.
const PACKAGE_LISTS: [&str; 2] = ["KTRLR_KTRL_PKGS", "KTRLR_LIB_PKGS"];

/// Workspace crates that `mise run test` leaves out of its package lists, and why.
const NOT_IN_TEST_TASK: &[(&str, &str)] =
    &[("ktrlr-shell", "some of its tests fail on Windows; the test task names it itself on Linux and macOS"), ("ghostty-sys", "bindings to vendored ghostty, with no tests of their own")];

/// A crate in neither of mise.toml's package lists never runs its tests in `mise run test` or the gate.
#[test]
fn the_test_task_runs_every_workspace_crate() {
    let mise = read(&root().join("mise.toml"));
    let mut listed: BTreeSet<String> = BTreeSet::from(["ktrlr".to_owned()]);
    for line in mise.lines().filter(|line| PACKAGE_LISTS.iter().any(|list| line.starts_with(&format!("{list} =")))) {
        let value = line.split_once('=').unwrap().1.trim().trim_matches('"');
        listed.extend(value.split_whitespace().filter(|word| *word != "-p").map(str::to_owned));
    }
    let skipped: BTreeMap<&str, &str> = NOT_IN_TEST_TASK.iter().copied().collect();
    let missing: Vec<String> = workspace().into_iter().map(|m| m.name).filter(|name| !listed.contains(name) && !skipped.contains_key(name.as_str())).collect();
    assert!(missing.is_empty(), "add these to KTRLR_LIB_PKGS or KTRLR_KTRL_PKGS in mise.toml, or to NOT_IN_TEST_TASK with a reason: {missing:?}");
    for (name, _) in NOT_IN_TEST_TASK {
        assert!(!listed.contains(*name), "{name} is in a package list now; drop it from NOT_IN_TEST_TASK");
    }
}

/// CI tests what `mise run test` tests: both workflows take their crate list from mise.toml, so the guard above covers them
/// too, and no list kept by hand in a workflow falls behind (#175).
#[test]
fn the_workflows_take_their_test_crates_from_mise_toml() {
    for workflow in ["ci.yml", "release-platforms.yml"] {
        let text = read(&root().join(".github/workflows").join(workflow));
        for list in PACKAGE_LISTS {
            assert!(text.contains(&format!("package_list {list}")), "{workflow} does not take {list} from mise.toml");
        }
        for (n, line) in text.lines().enumerate() {
            assert!(line.matches("-p ").count() <= 2, "{workflow}:{}: a crate list kept in the workflow; take it from mise.toml: {line}", n + 1);
        }
    }
}

#[test]
fn every_crate_links_only_the_workspace_crates_its_role_allows() {
    let crates = workspace();
    let members: BTreeSet<&str> = crates.iter().map(|m| m.name.as_str()).collect();
    let allowed: BTreeMap<&str, &[&str]> = ALLOWED_DEPS.iter().copied().collect();
    let mut wrong = Vec::new();
    for m in &crates {
        let Some(ok) = allowed.get(m.name.as_str()) else {
            wrong.push(format!("{} has no entry in ALLOWED_DEPS: place it", m.name));
            continue;
        };
        // The app's tests run in its process: a domain crate there is still one the app links.
        let checked = if m.name == "ktrlr" { m.deps.union(&m.dev_deps).cloned().collect() } else { m.deps.clone() };
        for dep in checked.iter().filter(|d| members.contains(d.as_str())) {
            if !ok.contains(&dep.as_str()) {
                wrong.push(format!("{} links {dep}", m.name));
            }
        }
    }
    let app = crates.iter().find(|m| m.name == "ktrlr").expect("the root crate");
    for store in APP_DENIED_EXTERNAL {
        if app.deps.contains(*store) || app.dev_deps.contains(*store) {
            wrong.push(format!("ktrlr links {store}: the app reads domain data through daemon ops, never a store"));
        }
    }
    assert!(members.len() > 15, "found only {} workspace crates: the scan is broken", members.len());
    assert!(wrong.is_empty(), "crate direction (tests/architecture.rs ALLOWED_DEPS): {wrong:#?}");
}

// ---- Ratchets: known exceptions that may shrink, never grow ------------------

/// Test files that run git themselves and read the person's git config, how many times, and why. A fixture goes through
/// `test_support::git`, which reads no global or system config: a person's hook, signing key or locked signing agent broke
/// fixtures on one machine only (53e9b77b, 73a2e7b1). A call that sets `GIT_CONFIG_GLOBAL` is fine. These may only shrink.
const RAW_TEST_GIT: &[(&str, usize, &str)] =
    &[("src/files.rs", 3, "init and add only, nothing that commits, and the app has no test-support dependency"), ("tests/no_herdr_analytics.rs", 1, "lists the files of this checkout")];

fn raw_git_calls(text: &str) -> usize {
    let statement = |at: usize| &text[at..text[at..].find(';').map_or(text.len(), |end| at + end)];
    text.match_indices("Command::new(\"git\")").filter(|(at, _)| !statement(*at).contains("GIT_CONFIG_GLOBAL")).count()
}

#[test]
fn tests_run_git_without_the_persons_config() {
    let planted = r#"Command::new("git").args(["commit"]).status(); Command::new("git").env("GIT_CONFIG_GLOBAL", empty).output();"#;
    assert_eq!(raw_git_calls(planted), 1, "only the call that reads the person's config counts");
    let mut sources = Vec::new();
    for dir in ["src", "tests", "crates"] {
        files(&root().join(dir), &["rs"], &mut sources);
    }
    let mut wrong = Vec::new();
    for path in sources.iter().filter(|path| relative(path) != "tests/architecture.rs") {
        let file = relative(path);
        let count = raw_git_calls(&test_code(path));
        let cap = RAW_TEST_GIT.iter().find(|(f, _, _)| *f == file).map_or(0, |(_, n, _)| *n);
        if count != cap {
            wrong.push(format!("{file}: {count} test calls run git with the person's config, listed {cap}. Use test_support::git (ktrlr-test-support), or lower the entry when it shrinks"));
        }
    }
    wrong.extend(RAW_TEST_GIT.iter().filter(|(file, _, _)| !root().join(file).is_file()).map(|(file, _, _)| format!("{file}: listed but gone; drop the entry")));
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The source up to its inline `mod tests`, whatever `cfg(... test ...)` gates it.
fn without_unit_tests(path: &Path) -> String {
    let text = read(path);
    let Some(module) = text.find("\nmod tests {") else { return text };
    let attribute = text[..module].rfind("\n#[cfg(").filter(|at| text[*at..module].contains("test"));
    text[..attribute.unwrap_or(module)].to_owned()
}

/// Daemon modules of the controller core (`.hive/design-docs/ktrlr-architecture.md`, "Controller core").
const CORE_MODULES: &[&str] =
    &["drive.rs", "drive_comments.rs", "drive_tags.rs", "events.rs", "inbox.rs", "item_tags.rs", "kv.rs", "notifications.rs", "pins.rs", "tasks.rs", "terminals.rs", "machines/tasks.rs"];

/// Core modules that still reach into the agent layer, and why. Pay these down when the file
/// changes; the list may only shrink. The ops keep the boundary (`core/` imports nothing from `agent/`).
const CORE_TO_AGENT: &[(&str, &str)] = &[
    ("drive.rs", "checkout Drive paths resolve a session reference"),
    ("events.rs", "the snapshot carries sessions and workspaces"),
    ("item_tags.rs", "workspace and schedule tags check the workspace exists and publish its change"),
    ("terminals.rs", "terminal.hc is addressed by session"),
];

#[test]
fn daemon_core_modules_reach_the_agent_layer_only_where_listed() {
    let src = root().join("crates/ktrlr-daemon/src");
    let mut wrong = Vec::new();
    for module in CORE_MODULES {
        let text = without_unit_tests(&src.join(module));
        let reaches = text.contains("agent_sessions::") || text.contains("agent_workspaces::");
        let listed = CORE_TO_AGENT.iter().any(|(m, _)| m == module);
        match (reaches, listed) {
            (true, false) => wrong.push(format!("{module} now calls agent_sessions/agent_workspaces: keep core code off the agent layer")),
            (false, true) => wrong.push(format!("{module} no longer reaches the agent layer: drop it from CORE_TO_AGENT")),
            _ => {}
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Starts of a child process that bypass `ktrlr-spawn`. On macOS a child started outside its
/// lock can inherit another thread's pipe and hang the reader (9e111b6b). Tests count too: they start real children of
/// the daemon beside their own, and one plain call hung the daemon's whole test run (t-ah338krg).
fn raw_spawns(text: &str) -> usize {
    text.matches(".spawn()").count() + text.matches(".output()").count()
}

/// `Command::status()` calls: each `.status()` in a statement that names a command. Other types have a `status` method too.
fn raw_statuses(text: &str) -> usize {
    text.match_indices(".status()")
        .filter(|(at, _)| {
            let statement = text[..*at].rsplit([';', '{', '}']).next().unwrap_or_default();
            ["Command::new(", "command", "cmd"].iter().any(|name| statement.contains(name))
        })
        .count()
}

fn product_code(text: &str) -> String {
    text.lines().zip(source::test_lines(text)).filter(|(_, test)| !test).map(|(line, _)| format!("{line}\n")).collect()
}

/// The app starts programs from many threads, and some outlive it (the core's server), so its starts share the lock too (t-tg1bjckz).
/// These may only shrink.
const UNLOCKED_STARTS: &[(&str, usize, &str)] = &[
    ("src/ui_watch.rs", 1, "samples a stall that a slow start under the lock can cause; it makes no pipe and ends within 20 s"),
    ("src/mods/spawned.rs", 1, "taskkill, on Windows only, where a child inherits only the handles marked for it"),
];

#[test]
fn the_app_starts_processes_only_through_ktrlr_spawn() {
    assert_eq!(product_code("a\n#[cfg(all(test, unix))]\nmod tests {\n    x.spawn()\n}\nb\n"), "a\nb\n");
    assert_eq!(raw_statuses("Command::new(\"x\")\n    .arg(\"y\")\n    .status(); cmd.status(); session.status(); response.status()"), 2);
    let mut sources = Vec::new();
    for dir in ["src", "crates/ktrlr-shell/src", "crates/ktrlr-client/src"] {
        files(&root().join(dir), &["rs"], &mut sources);
    }
    let mut wrong = Vec::new();
    for path in sources.iter().filter(|p| !p.to_string_lossy().ends_with("tests.rs")) {
        let file = relative(path);
        let text = product_code(&read(path));
        let count = raw_spawns(&text) + raw_statuses(&text);
        let cap = UNLOCKED_STARTS.iter().find(|(f, _, _)| *f == file).map_or(0, |(_, n, _)| *n);
        if count != cap {
            wrong.push(format!("{file}: {count} starts outside the lock, listed {cap}. Use spawn::spawn or spawn::output (lower the entry when it shrinks)"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_daemon_starts_processes_only_through_ktrlr_spawn() {
    let mut sources = Vec::new();
    for dir in ["crates/ktrlr-daemon/src", "crates/ktrlr-daemon/tests", "crates/test-support/src", "crates/ktrl/tests"] {
        files(&root().join(dir), &["rs"], &mut sources);
    }
    let found: Vec<String> = sources.iter().filter(|p| raw_spawns(&read(p)) > 0).map(|p| relative(p)).collect();
    assert!(found.is_empty(), "start the process with spawn::spawn, spawn::output or capture_command: {found:#?}");
}

/// Mods that run a shell, and how many times. A mod that scans folders or repos asks the daemon
/// instead; these may only shrink.
const MOD_SHELLS: &[(&str, usize, &str)] = &[
    ("defaults/mods/files/main.js", 2, "the sh and PowerShell fallbacks of file.list, for machines with no daemon (Windows)"),
    ("defaults/mods/machine-add/main.js", 2, "probes a machine before ktrl is installed on it"),
    ("defaults/mods/win98/taskbar.js", 2, "local uptime and installed-program probes for the theme"),
];

fn shell_execs(text: &str) -> usize {
    ["sh", "powershell", "pwsh", "cmd", "bash"].iter().map(|s| text.matches(&format!("exec(\"{s}\"")).count() + text.matches(&format!("exec('{s}'")).count()).sum()
}

#[test]
fn mods_run_a_shell_only_where_listed() {
    let mut sources = Vec::new();
    files(&root().join("defaults"), &["js", "ts"], &mut sources);
    let mut wrong = Vec::new();
    for path in &sources {
        let file = relative(path);
        let count = shell_execs(&read(path));
        let cap = MOD_SHELLS.iter().find(|(f, _, _)| *f == file).map_or(0, |(_, n, _)| *n);
        if count != cap {
            wrong.push(format!("{file}: {count} shell exec calls, listed {cap} (lower the entry when it shrinks)"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Shipped mods and views that run `space.select` or `tab.select`, and how many times. Those change only the shown page
/// tab: right for a tab bar or a list inside the tab, wrong for a go-to from anywhere else, which runs `nav.go` so it
/// lands in the page tab that lists its target (t-ooy6fcav). These may only shrink.
const IN_PLACE_SELECTS: &[(&str, usize, &str)] = &[
    ("defaults/frame/palette/main.js", 3, "the command names in its hidden and named lists, not Go to rows"),
    ("defaults/mods/peek/main.js", 1, "shows the peeked terminal's space in the shown tab"),
    ("defaults/mods/session-tabs/main.js", 1, "the session's tab bar"),
    ("defaults/mods/sheet-tabs/main.js", 1, "the session's tab bar"),
    ("defaults/mods/sidebar/spaces.js", 2, "a row of the tab's own sidebar list"),
    ("defaults/mods/terminals-bar/main.js", 1, "the Terminals tab bar"),
    ("defaults/mods/toast/main.js", 1, "the button label of an older notification's action"),
    ("defaults/mods/win98/desktop.js", 2, "the theme's desktop icons for the shown page"),
    ("defaults/mods/win98/dialog.js", 1, "the theme's window list"),
    ("defaults/mods/win98/taskbar.js", 3, "the theme's taskbar buttons"),
];

fn in_place_selects(text: &str) -> usize {
    ["\"space.select\"", "\"tab.select\""].iter().map(|s| text.matches(s).count()).sum()
}

#[test]
fn a_go_to_runs_nav_go_and_in_place_selects_stay_where_listed() {
    let mut sources = Vec::new();
    files(&root().join("defaults"), &["js", "ts"], &mut sources);
    for dir in ["src/tasks_view", "src/inbox_view", "src/drive_view", "src/conversation_view", "src/flow_view", "src/diff_view"] {
        files(&root().join(dir), &["rs"], &mut sources);
    }
    let mut wrong = Vec::new();
    for path in &sources {
        let file = relative(path);
        let count = in_place_selects(&read(path));
        let cap = IN_PLACE_SELECTS.iter().find(|(f, _, _)| *f == file).map_or(0, |(_, n, _)| *n);
        if count != cap {
            wrong.push(format!("{file}: {count} space.select/tab.select, listed {cap} (a go-to runs nav.go; lower the entry when it shrinks)"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// App files that still name an agent program, and how many times. Which agent can do what is the daemon's to say
/// (`.hive/workflows/2026-12-08-agent-generic-review.md`); the app shows what it is sent. These may only shrink.
const APP_AGENT_NAMES: &[(&str, usize, &str)] =
    &[("src/conversation_view.rs", 1, "fallback for a daemon older than mode_info"), ("src/programs.rs", 3, "the new-session menu lists agents first, in this order")];

fn agent_names(text: &str) -> usize {
    text.lines().filter(|line| !line.trim_start().starts_with("//")).map(|line| ["\"claude\"", "\"codex\"", "\"pi\""].iter().map(|w| line.matches(w).count()).sum::<usize>()).sum()
}

/// Whether `text` has `path` as a whole path, not the tail of a longer name (`ShareEndpoint::bind(` is not `Endpoint::bind(`).
fn names(text: &str, path: &str) -> bool {
    text.match_indices(path).any(|(at, _)| !text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
}

/// Sharing reaches only the relay and code server the daemon's config names (Hayden, 2026-12-13: no n0 contact). iroh's
/// presets and its default and staging relay modes bring n0's relays and address lookup, and its default features bring
/// ring, which the workspace keeps out (rustls then cannot pick a provider).
#[test]
fn sharing_contacts_no_server_but_its_configured_ones() {
    let mut sources = Vec::new();
    files(&root().join("crates"), &["rs"], &mut sources);
    files(&root().join("src"), &["rs"], &mut sources);
    let n0: Vec<String> = sources
        .iter()
        .filter(|path| {
            let text = read(path);
            ["presets::N0", "presets::Minimal", "RelayMode::Default", "RelayMode::Staging", "Endpoint::builder(", "Endpoint::bind("].iter().any(|needle| names(&text, needle))
        })
        .map(|path| relative(path))
        .collect();
    assert!(n0.is_empty(), "build iroh endpoints with Builder::empty() and the configured relay only: {n0:?}");
    let manifest = read(&root().join("crates/share/Cargo.toml"));
    let iroh = manifest.lines().find(|line| line.starts_with("iroh =")).expect("crates/share depends on iroh");
    assert!(iroh.contains("default-features = false") && iroh.contains("tls-aws-lc-rs"), "iroh needs default-features = false and tls-aws-lc-rs: {iroh}");
}

#[test]
fn the_app_names_agent_programs_only_where_listed() {
    let mut sources = Vec::new();
    files(&root().join("src"), &["rs"], &mut sources);
    let mut wrong = Vec::new();
    for path in sources.iter().filter(|p| !p.to_string_lossy().ends_with("tests.rs")) {
        let file = relative(path);
        let count = agent_names(&without_unit_tests(path));
        let cap = APP_AGENT_NAMES.iter().find(|(f, _, _)| *f == file).map_or(0, |(_, n, _)| *n);
        if count != cap {
            wrong.push(format!("{file}: names an agent program {count} times, listed {cap}. Have the daemon say what the agent can do (lower the entry when it shrinks)"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Files that start a raw notify watcher, how many, and the stat look that catches what it misses. FSEvents drops or delays
/// events on a loaded Mac, and seven watchers were fixed one at a time for it (8e43c9b4, f731003a, 45173cc3, 99df811a,
/// 30064c6f, 957eca55, b33180e4). Watch through `config-watch`, or add a look by modified time and size next to the watcher and
/// list it here. These may only shrink.
const RAW_NOTIFY_WATCHERS: &[(&str, usize, &str)] = &[
    ("crates/ktrlr-daemon/src/drive.rs", 1, "follow scans the Drive root as often as its LookPace says and compares stamps"),
    ("crates/ktrlr-daemon/src/file_watch.rs", 1, "start_looking compares watched files' stamps every CHECK_EVERY"),
    ("crates/ktrlr-daemon/src/inbox.rs", 1, "the workflow watch compares workflow_files as often as its LookPace says"),
    ("crates/ktrlr-daemon/src/watch_roots.rs", 1, "its callers, plugins.rs and agent_workspaces.rs, each look every CHECK_EVERY"),
    ("src/files.rs", 2, "HomeLook and the watchFolder loop compare stamps every CHECK_EVERY"),
];

fn raw_notify_watchers(text: &str) -> usize {
    text.matches("recommended_watcher(").count() + text.matches("RecommendedWatcher::new(").count()
}

#[test]
fn a_raw_notify_watcher_is_listed_with_its_fallback() {
    let mut sources = Vec::new();
    files(&root().join("src"), &["rs"], &mut sources);
    files(&root().join("crates"), &["rs"], &mut sources);
    let mut wrong = Vec::new();
    let mut found = 0;
    for path in sources.iter().filter(|p| !p.starts_with(root().join("crates/config-watch"))) {
        let file = relative(path);
        let count = raw_notify_watchers(&without_unit_tests(path));
        found += count;
        let cap = RAW_NOTIFY_WATCHERS.iter().find(|(f, _, _)| *f == file).map_or(0, |(_, n, _)| *n);
        if count != cap {
            wrong.push(format!("{file}: starts {count} raw notify watchers, listed {cap}. Use config-watch, or add a stat look and list it (lower the entry when it shrinks)"));
        }
    }
    assert!(found > 0, "found no raw notify watcher: the scan is broken");
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Calls that only work on POSIX systems, outside the modules made for them (`POSIX_HOMES`), how many times, and what
/// keeps each off Windows. There is no Windows machine here, so such a call fails only after the push (t-24g3pnxt).
/// These may only shrink.
const POSIX_CALLS: &[(&str, usize, &str)] = &[
    ("crates/ktrlr-daemon/src/conversation/group.rs", 1, "cfg(unix); Windows ends the agent alone (Child::kill)"),
    ("crates/ktrlr-daemon/src/conversation/host.rs", 2, "cfg(unix); agents run hosted only on Unix"),
    ("crates/ktrlr-daemon/src/inbox.rs", 1, "cfg(not(windows)); Windows runs the line with cmd /C"),
    ("crates/ktrlr-daemon/src/machines/catalog.rs", 1, "cfg(unix) kill_group"),
    ("crates/ktrlr-daemon/src/machines/mod.rs", 2, "Windows returns before it and searches PATH itself"),
    ("crates/ktrlr-shell/src/process.rs", 1, "cfg(unix) process group"),
    ("src/core_bin.rs", 1, "cfg(unix); Windows kills the child alone"),
    ("src/macos_check.rs", 1, "macOS only"),
    ("src/mods/spawned.rs", 2, "cfg(unix); Windows kills the child alone"),
    ("src/update.rs", 1, "the Unix relaunch"),
];

const POSIX_HOMES: &[&str] = &["crates/spawn/", "crates/ktrlr-daemon/src/platform/"];

fn posix_calls(text: &str) -> usize {
    ["libc::kill(", "libc::killpg(", "Command::new(\"sh\")", "Command::new(\"tar\")", "Command::new(\"kill\")"].iter().map(|call| text.matches(call).count()).sum()
}

#[test]
fn posix_only_calls_stay_in_the_platform_modules_or_where_listed() {
    let mut sources = Vec::new();
    files(&root().join("src"), &["rs"], &mut sources);
    files(&root().join("crates"), &["rs"], &mut sources);
    let mut wrong = Vec::new();
    for path in &sources {
        let file = relative(path);
        let test_only = file.contains("/tests/") || file.contains("/examples/") || file.ends_with("tests.rs");
        if test_only || POSIX_HOMES.iter().any(|home| file.starts_with(home)) {
            continue;
        }
        let count = posix_calls(&without_unit_tests(path));
        let cap = POSIX_CALLS.iter().find(|(f, _, _)| *f == file).map_or(0, |(_, n, _)| *n);
        if count != cap {
            wrong.push(format!(
                "{file}: {count} POSIX-only calls (kill, killpg, or a start of sh, tar or kill), listed {cap}. Use ktrlr-spawn or the daemon's platform module, or gate it and list it with what Windows does (lower the entry when it shrinks)"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Daemon files that call `fs::rename` themselves, how many times, and why. A file write goes through
/// `paths::write_atomic`, which gives each write its own temporary name: e18fffca moved 11 writes that renamed a fixed
/// temporary name into place, where two writers could swap each other's half-written file. These may only shrink.
const RAW_DAEMON_RENAMES: &[(&str, usize, &str)] = &[
    ("crates/ktrlr-daemon/src/agent_workspaces.rs", 2, "moves a workspace folder, and moves it back when the rows fail"),
    ("crates/ktrlr-daemon/src/agent_trust.rs", 1, "renames only when the agent did not change the file since the read"),
    ("crates/ktrlr-daemon/src/cloud.rs", 1, "the staged token file has owner-only permissions"),
    ("crates/ktrlr-daemon/src/conversation/attachments.rs", 1, "moves a received tar aside so a folder of its name can take its place"),
    ("crates/ktrlr-daemon/src/conversation/write.rs", 1, "verifies the written file and never replaces one"),
    ("crates/ktrlr-daemon/src/daemon_update.rs", 2, "places a checked executable, and swaps a symlink"),
    ("crates/ktrlr-daemon/src/default_migrate.rs", 1, "moves a file to its new home"),
    ("crates/ktrlr-daemon/src/inbox.rs", 1, "moves a workflow file"),
    ("crates/ktrlr-daemon/src/inbox_migrate.rs", 2, "marks an old sheet migrated, and moves a staged folder into place"),
    ("crates/ktrlr-daemon/src/paths.rs", 1, "write_atomic itself"),
    ("crates/ktrlr-daemon/src/plugin_installs.rs", 2, "moves a staged plugin folder into place"),
];

#[test]
fn the_daemon_writes_files_through_write_atomic() {
    let mut sources = Vec::new();
    files(&root().join("crates/ktrlr-daemon/src"), &["rs"], &mut sources);
    let mut wrong = Vec::new();
    for path in &sources {
        let file = relative(path);
        let count = without_unit_tests(path).matches("fs::rename(").count();
        let cap = RAW_DAEMON_RENAMES.iter().find(|(f, _, _)| *f == file).map_or(0, |(_, n, _)| *n);
        if count != cap {
            wrong.push(format!("{file}: calls fs::rename {count} times, listed {cap}. Write files with paths::write_atomic, or list a move with its reason (lower the entry when it shrinks)"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ---- Tests wait on a condition, not on time ---------------------------------

/// Test files that still sleep a fixed time or set a deadline under 10 s, as (file, sleeps, short deadlines). A test
/// waits on a condition it can see, through `ktrlr_test_support::wait_for` and its kin, never on a sleep or a short
/// deadline: on a loaded machine both fail at random (345fead6, c1d8ad7c, t-spieig8w). A real timing check, such as
/// "nothing happens within this window" or a clock under test, says so with `// timing: <why>` on its line or the
/// line above, and then does not count. These may only shrink.
const TIMED_WAITS: &[(&str, usize, usize)] = &[
    ("crates/cloud-server/src/config.rs", 2, 0),
    ("crates/core-client/src/watch.rs", 1, 0),
    ("crates/gitdiff/src/run.rs", 1, 0),
    ("crates/gitdiff/tests/targets.rs", 1, 0),
    ("crates/ktrl/tests/box_ssh.rs", 1, 0),
    ("crates/ktrl/tests/common/mod.rs", 2, 0),
    ("crates/ktrl/tests/exit_with.rs", 3, 0),
    ("crates/ktrl/tests/start_race.rs", 1, 0),
    ("crates/ktrl/tests/stdio.rs", 1, 0),
    ("crates/ktrl/tests/two_machines.rs", 4, 0),
    ("crates/ktrlr-daemon/src/config.rs", 1, 0),
    ("crates/ktrlr-daemon/src/conversation/group.rs", 1, 0),
    ("crates/ktrlr-daemon/src/events.rs", 1, 0),
    ("crates/ktrlr-daemon/src/machines/install.rs", 2, 0),
    ("crates/ktrlr-daemon/src/op_ids.rs", 3, 0),
    ("crates/ktrlr-daemon/src/platform/mod.rs", 1, 1),
    ("crates/ktrlr-daemon/src/platform/unix.rs", 1, 0),
    ("crates/ktrlr-daemon/tests/cloud.rs", 1, 0),
    ("crates/ktrlr-daemon/tests/sessions.rs", 12, 0),
    ("crates/ktrlr-shell/src/engine/quickjs/sandbox.rs", 1, 0),
    ("crates/ktrlr-shell/src/engine/quickjs/standard/connect.rs", 1, 5),
    ("crates/ktrlr-shell/src/engine/quickjs/thread_cpu.rs", 1, 0),
    ("crates/ktrlr-shell/src/process.rs", 1, 0),
    ("crates/ktrlr-shell/src/tests/network.rs", 7, 0),
    ("crates/spawn/src/tree.rs", 1, 0),
    ("crates/workspaces/src/fsx.rs", 1, 0),
    ("crates/workspaces/src/generate.rs", 2, 0),
    ("src/files.rs", 7, 0),
    ("src/macos_check.rs", 4, 1),
    ("src/mods/lifecycle_tests.rs", 2, 4),
    ("src/mods/render_tests.rs", 2, 1),
    ("src/mods/spawned.rs", 3, 1),
    ("src/terminal.rs", 2, 2),
    ("tests/capture_guard.rs", 2, 0),
    ("tests/kitchen_sink.rs", 0, 2),
];

/// Files the scan skips: the wait helpers sleep between looks, and this file holds the scan's own examples.
const TIMED_WAIT_HELPERS: &[&str] = &["crates/test-support/src/lib.rs", "tests/architecture.rs"];

/// Files that name the system temp folder, how often, and why. A test that makes a folder takes a guard that removes it, also
/// when the test fails: `test_scratch` in the app, `tempfile::TempDir` in the crates and in `tests/`. A folder built by hand
/// and removed on the test's last line stays behind after a failure (t-kq1nf4ds). Whole files count, app code too: a search
/// for the test code in them missed helpers and folders bound to a variable first. The counts of test code may only shrink;
/// app code that needs the temp folder gets an entry with its reason.
const TEMP_FOLDER_USES: &[(&str, usize, &str)] = &[
    ("crates/gitdiff/src/lib.rs", 1, "not a test: ScratchDir, which removes itself"),
    ("crates/inbox/src/workflow.rs", 1, "an absolute path that is only parsed"),
    ("crates/ktrl/tests/common/mod.rs", 1, "the parent of a TempDir, short for its socket"),
    ("crates/ktrl/tests/lifecycle.rs", 1, "the parent of a TempDir, short for its socket"),
    ("crates/ktrl/tests/start_race.rs", 1, "the parent of a TempDir, short for its socket"),
    ("crates/ktrlr-client/src/sys.rs", 1, "a socket that must not exist"),
    ("crates/ktrlr-daemon/src/conversation/handoff.rs", 1, "not a test: Scratch, which removes itself"),
    ("crates/ktrlr-daemon/src/conversation/mod.rs", 1, "a folder that commands start in"),
    ("crates/ktrlr-daemon/src/conversation/pi/subagents/background.rs", 1, "not a test: where pi's subagents keep their runs"),
    ("crates/ktrlr-daemon/src/jobs.rs", 1, "a workspace path that is only compared"),
    ("crates/ktrlr-daemon/src/platform/mod.rs", 2, "socket paths whose length is checked"),
    ("crates/ktrlr-daemon/src/server.rs", 1, "the parent of a TempDir, short for its socket"),
    ("crates/ktrlr-daemon/tests/common/mod.rs", 1, "the parent of a TempDir, short for its socket"),
    ("crates/ktrlr-daemon/tests/plugins.rs", 2, "the parents of two TempDirs, short for their sockets"),
    ("crates/ktrlr-mobile/examples/demo_hub.rs", 1, "not a test: the demo hub keeps its home"),
    ("crates/ktrlr-mobile/tests/push.rs", 1, "ScratchHome, which removes itself"),
    ("crates/ktrlr-mobile/tests/ssh_terminal.rs", 2, "a folder that must not exist"),
    ("crates/ktrlr-shell/src/assets.rs", 2, "an app folder that must not exist, and one that is only read"),
    ("crates/ktrlr-shell/src/engine/quickjs/code_cache.rs", 2, "the parent of a TempDir, per platform"),
    ("crates/ktrlr-shell/src/engine/quickjs/mod.rs", 2, "module roots that are only registered"),
    ("crates/ktrlr-shell/src/engine/quickjs/sandbox.rs", 1, "a read root"),
    ("crates/ktrlr-shell/src/policy.rs", 2, "a read root, and a store that is never written"),
    ("crates/ktrlr-shell/src/storage.rs", 1, "a store that is never written"),
    ("crates/ktrlr-shell/src/watch.rs", 1, "a folder that must not exist"),
    ("crates/test-support/src/lib.rs", 1, "the empty git config on Windows, in a static that never drops"),
    ("src/drive_view/mod.rs", 1, "not a test: the copy that the browser opens"),
    ("src/macos_check.rs", 2, "the folder of a Job, which removes it when it drops, in the app and in a test"),
    ("src/main.rs", 3, "test_tmp and test_scratch themselves"),
    ("src/mods.rs", 2, "the test process's home, which an exit hook removes, and the sweep of old ones"),
    ("src/process_cwd.rs", 1, "a folder that a process starts in"),
    ("src/record.rs", 1, "an output path that is only parsed"),
    ("src/sound.rs", 1, "not a test: the bundled sound for the player"),
    ("src/terminal.rs", 3, "not a test: staged screenshots and pasted images, and a test that looks for a staged one"),
    ("src/terminal/drag_paths.rs", 1, "not a test: folders packed for an upload"),
    ("src/update.rs", 1, "a folder that a refused download never writes to"),
    ("src/window.rs", 2, "paths that are refused before anything is written"),
    ("src/wsl.rs", 4, "not a test: WSL's output files, which remove themselves, and tests that only read the folder"),
];

/// Every way the repo names the temp folder in code. A made-up path such as `/tmp/a.png` is test data and does not count.
fn temp_folder_uses(code: &str) -> usize {
    let packed: String = code.lines().filter(|line| !line.trim_start().starts_with("//")).flat_map(str::chars).filter(|c| !c.is_whitespace()).collect();
    ["temp_dir()", "test_tmp()", "\"/tmp/ktrlr", "\"/var/tmp/ktrlr", "from(\"/tmp\")", "from(\"/var/tmp\")"].iter().map(|name| packed.matches(name).count()).sum()
}

#[test]
fn tests_make_scratch_folders_through_a_guard_that_removes_them() {
    assert_eq!(temp_folder_uses("let a = std::env::temp_dir()\n    .join(name);\nlet b = crate::test_tmp();\n// temp_dir().join(name)"), 2);
    assert_eq!(temp_folder_uses("let a = format!(\"/tmp/ktrlr-{pid}\");\nlet b = PathBuf::from(\"/var/tmp\").join(name);\nlet c = \"/tmp/a.png\";"), 2);
    assert_eq!(temp_folder_uses("let dir = tempfile::tempdir().unwrap();\nlet file = dir.path().join(name);"), 0);

    let mut sources = Vec::new();
    for folder in ["src", "tests", "crates"] {
        files(&root().join(folder), &["rs"], &mut sources);
    }
    let mut wrong = Vec::new();
    for path in &sources {
        let file = relative(path);
        if file == "tests/architecture.rs" {
            continue;
        }
        let found = temp_folder_uses(&read(path));
        let listed = TEMP_FOLDER_USES.iter().find(|(f, _, _)| *f == file).map_or(0, |(_, count, _)| *count);
        if found != listed {
            wrong.push(format!("{file}: names the temp folder {found} times, listed {listed}. A test takes crate::test_scratch or tempfile::TempDir; lower the entry when it shrinks"));
        }
    }
    let gone: Vec<&str> = TEMP_FOLDER_USES.iter().map(|(file, _, _)| *file).filter(|file| !root().join(file).exists()).collect();
    assert!(wrong.is_empty() && gone.is_empty(), "{wrong:#?}\nlisted, but gone: {gone:?}");
}

/// The part of a Rust file that is test code: all of a file under `tests/` or named `*_tests.rs` or `tests.rs`, and the
/// `#[cfg(test)] mod tests` of any other.
fn test_code(path: &Path) -> String {
    let file = relative(path);
    let text = read(path);
    if file.starts_with("tests/") || file.contains("/tests/") || file.ends_with("_tests.rs") || file.ends_with("/tests.rs") || !file.ends_with(".rs") {
        return text;
    }
    let code = without_unit_tests(path).len();
    text[code..].to_owned()
}

fn sleeps_in(line: &str) -> usize {
    let mut count = 0;
    for (at, _) in line.match_indices("sleep(") {
        let before = &line[..at];
        let named = ["thread::", "time::", "Bun."].iter().any(|prefix| before.ends_with(prefix));
        let bare = before.chars().last().is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == ':' || c == '.'));
        if (named || bare) && !before.trim_end().ends_with("fn") {
            count += 1;
        }
    }
    for (at, _) in line.match_indices("setTimeout(") {
        let call = &line[at + "setTimeout(".len()..];
        let yields = call.starts_with("resolve)") || call.starts_with("r)") || call.split(')').take(2).any(|part| part.trim_end().ends_with(", 0"));
        if !yields {
            count += 1;
        }
    }
    count
}

fn short_deadlines_in(line: &str) -> usize {
    let mut count = 0;
    for (at, _) in line.match_indices("Instant::now() + ") {
        let rest = line[at + "Instant::now() + ".len()..].trim_start_matches("std::time::");
        let (unit, rest) = if let Some(rest) = rest.strip_prefix("Duration::from_secs(") {
            (1000, rest)
        } else if let Some(rest) = rest.strip_prefix("Duration::from_millis(") {
            (1, rest)
        } else {
            continue;
        };
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '_').filter(|c| *c != '_').collect();
        if digits.parse::<u64>().is_ok_and(|n| n * unit < 10_000) {
            count += 1;
        }
    }
    count
}

/// Sleeps and short deadlines in `text`, leaving out lines a `// timing:` comment excuses.
fn timed_waits(text: &str) -> (usize, usize) {
    let (mut sleeps, mut short) = (0, 0);
    let mut excused_next = false;
    for line in text.lines() {
        let comment = line.trim_start().starts_with("//");
        let excused = excused_next || line.contains("// timing:");
        excused_next = line.trim_start().starts_with("// timing:");
        if comment || excused {
            continue;
        }
        sleeps += sleeps_in(line);
        short += short_deadlines_in(line);
    }
    (sleeps, short)
}

#[test]
fn the_timed_waits_scan_tells_a_wait_from_a_yield_and_honours_timing_comments() {
    let text = "std::thread::sleep(Duration::from_millis(20));\n\
        tokio::time::sleep(d).await;\n\
        sleep(Duration::from_secs(1));\n\
        fn sleep(d: Duration) {}\n\
        // timing: nothing may happen inside this window\n\
        std::thread::sleep(Duration::from_millis(300));\n\
        std::thread::sleep(Duration::from_millis(300)); // timing: a clock under test\n\
        await new Promise(resolve => setTimeout(resolve));\n\
        await new Promise(r => setTimeout(r, 0));\n\
        await new Promise(r => setTimeout(r, 50));\n\
        await Bun.sleep(10);\n\
        let deadline = Instant::now() + Duration::from_secs(5);\n\
        let deadline = Instant::now() + Duration::from_millis(9_999);\n\
        let deadline = Instant::now() + Duration::from_secs(30);\n\
        let deadline = Instant::now() + TIMEOUT;\n";
    assert_eq!(timed_waits(text), (5, 2));
}

#[test]
fn tests_wait_on_a_condition_not_on_time() {
    let mut sources = Vec::new();
    files(&root().join("src"), &["rs"], &mut sources);
    files(&root().join("tests"), &["rs"], &mut sources);
    files(&root().join("crates"), &["rs"], &mut sources);
    for entry in fs::read_dir(root().join("scripts")).unwrap().flatten() {
        if entry.path().to_string_lossy().ends_with(".test.ts") {
            sources.push(entry.path());
        }
    }
    let mut wrong = Vec::new();
    let mut found = 0;
    for path in &sources {
        let file = relative(path);
        if TIMED_WAIT_HELPERS.contains(&file.as_str()) || file.contains("rquickjs-compat") {
            continue;
        }
        let (sleeps, short) = timed_waits(&test_code(path));
        found += sleeps;
        let (cap_sleeps, cap_short) = TIMED_WAITS.iter().find(|(f, _, _)| *f == file).map_or((0, 0), |(_, s, d)| (*s, *d));
        if (sleeps, short) != (cap_sleeps, cap_short) {
            wrong.push(format!(
                "{file}: {sleeps} sleeps and {short} deadlines under 10 s in test code, listed {cap_sleeps} and {cap_short}. Wait on a condition with ktrlr_test_support::wait_for, mark a real timing check `// timing: <why>`, or lower the entry when it shrinks"
            ));
        }
    }
    assert!(found > 0, "found no sleep in test code: the scan is broken");
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ---- Downloads: a redirect never leaves https --------------------------------

struct Download<'a> {
    line: &'a str,
    guarded: bool,
}

/// How far above its flags a call may name curl: rustfmt puts long arguments on lines of their own. A longer call is not seen.
const CALL_LINES: usize = 12;

/// The curl calls of `text` that follow redirects. A command shown to a person (`curl ... | sh` in a constant) is not a call.
fn downloads(text: &str) -> Vec<Download<'_>> {
    let words = |line: &str| line.split(|c: char| c.is_whitespace() || "\"'(),;[]{}`".contains(c)).map(str::to_owned).collect::<Vec<_>>();
    let is_curl = |word: &String| word == "curl" || word.starts_with("curl.");
    let follows = |word: &String| word.starts_with("--location") || word.strip_prefix('-').is_some_and(|flags| flags.contains('L') && flags.chars().all(|c| c.is_ascii_alphanumeric()));
    let guards = |line: &str| line.matches("--proto-redir").count() + line.matches("HTTPS_REDIRECTS").count();
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim_start().starts_with(['#', '/']) && !line.contains(": &str = \"curl ")).collect();
    let mut found = Vec::new();
    for (at, line) in lines.iter().enumerate().filter(|(_, line)| words(line).iter().any(follows)) {
        let Some(call) = (at.saturating_sub(CALL_LINES)..=at).rev().find(|n| words(lines[*n]).iter().any(is_curl)) else { continue };
        let calls = words(line).iter().filter(|word| is_curl(word)).count().max(1);
        let guarded = lines[call..=at].iter().map(|line| guards(line)).sum::<usize>() >= calls;
        found.push(Download { line: line.trim(), guarded });
    }
    found
}

#[test]
fn the_download_scan_knows_every_spelling_of_following_a_redirect() {
    for open in [
        r#"command("curl").args(["-fL", url])"#,
        r#"command("curl").arg("-L").arg(url)"#,
        r#"command("curl").args(["--location", url])"#,
        "command(\"curl\")\n    .args([\"-sSfL\", \"-o\"])",
        "curl -4fsSL \"$url\"",
        "curl --location-trusted \"$url\"",
        "command(\"curl\")\n.arg(a)\n.arg(b)\n.arg(c)\n.arg(d)\n.arg(e)\n.arg(\"-L\")",
        "if curl -fsSL \"$url\" -o app; then",
        "cd x && curl -LO \"$url\"",
        "curl --proto-redir =https -fsSL a || curl -fsSL a",
    ] {
        assert_eq!(downloads(open).iter().filter(|download| !download.guarded).count(), 1, "{open}");
    }
    for fine in [r#"command("curl").args(HTTPS_REDIRECTS).args(["-fL", url])"#, r#"command("curl").args(["-fsS", url])"#, r#"command("ssh").args(["-L", forward])"#, "# curl -fsSL x | sh"] {
        assert!(downloads(fine).iter().all(|download| download.guarded), "{fine}");
    }
}

/// A server that answers with a redirect to plain http would hand the download to the network.
#[test]
fn every_download_refuses_a_redirect_to_plain_http() {
    let mut sources = vec![root().join("distribution/install.sh"), root().join("distribution/install.ps1")];
    for dir in ["src", "crates"] {
        files(&root().join(dir), &["rs"], &mut sources);
    }
    let (mut seen, mut wrong) = (0, Vec::new());
    for path in &sources {
        let text = read(path);
        for download in downloads(&text) {
            seen += 1;
            if !download.guarded {
                wrong.push(format!("{}: {}", relative(path), download.line));
            }
        }
    }
    assert!(seen >= 10, "the scan found {seen} downloads and misses some");
    assert!(wrong.is_empty(), "pass --proto-redir =https: {wrong:#?}");
}
