//! The window. The chrome (`layouts/<name>.json`) is a tree of the locked
//! primitives; a `{ "tab": "active" }` block shows the selected
//! tab's terminals as it arranges them. Every visible part that isn't a
//! terminal is a mod. Commands (commands.rs) are the one way to change
//! anything: keys, mods, menus and agents all run them.

use core_client::Core;
mod corners;
mod empty_view;
mod floats;
mod layout_facts;
mod movable;
mod pane_drag;
mod pane_size;
mod row_window;
mod section_drag;
mod section_size;
mod session_tree;
mod titlebar;

use crate::layout::{Axis, Background as Paint, Content, Divider, Fit, HeaderContent, Kind, Line, Node, PaneFrame, Size as Span};
use crate::model::{self, Tab, Model};
use crate::mods::{self, Found, Instance, Request};
use crate::settings;
use crate::layout_sync;
use crate::terminal::{TerminalEvent, TerminalView, scroll_target};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use ktrlr_shell::action::ShellAction;
use ktrlr_shell::{ShellRoot, ShellRuntime, Watcher};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const HEADER_HEIGHT: f32 = 30.0;
const HANDLE: f32 = 6.0;
/// How long a risk check runs before its dialog shows loading: a quick answer opens no loading state at all.
const RISK_LOADING_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

// The three native buttons plus their trailing breathing room (also used by the tabs mod).
const TRAFFIC_LIGHT_WIDTH: f32 = 64.0;

fn traffic_light_divider_inset(n: &Node, axis: Axis, index: usize, macos: bool, zoom: f32) -> f32 {
    if !macos || axis != Axis::Row || n.titlebar != Some(crate::layout::Titlebar::Layout) {
        return 0.0;
    }
    let Some([x, _]) = n.traffic_lights else { return 0.0 };
    let shown: Vec<_> = n.children().iter().filter(|child| !child.hidden).collect();
    let mut edge = n.padding.map_or(0.0, |padding| padding.axes().1)
        + index as f32 * (n.gap.unwrap_or(0.0) + n.divider.as_ref().map_or(0.0, |line| line.width));
    for child in shown.iter().take(index + 1) {
        let Some(Span::Px { px }) = child.size else { return 0.0 };
        edge += px;
    }
    if edge * zoom < x || edge * zoom > x + TRAFFIC_LIGHT_WIDTH {
        return 0.0;
    }
    // Keep the toolbar continuous above the rail; the divider starts with the content.
    shown.iter().skip(index).take(2).filter_map(|column| {
        let header = column.children().iter().find(|child| !child.hidden)?;
        match header.size {
            Some(Span::Px { px }) if header.window_drag => Some(px),
            _ => None,
        }
    }).reduce(f32::min).unwrap_or(0.0)
}

/// The plain spaces' colors, with any entry for a daemon session dropped from
/// shared state. A daemon session keeps its color in its props, so an entry
/// here is one the palette and spaces mods assigned without asking (t-rd1ourhx)
/// or a leftover null from a removed color.
fn drop_daemon_session_colors(daemon_sessions: &HashSet<String>) -> Option<Value> {
    let mut colors = mods::shared(crate::sessions::SPACE_COLORS)?;
    let map = colors.as_object_mut()?;
    let before = map.len();
    map.retain(|id, _| !daemon_sessions.contains(id));
    if map.len() != before {
        mods::set_shared(crate::sessions::SPACE_COLORS.into(), colors.clone());
    }
    Some(colors)
}

fn separator_line(row: bool, width: f32, color: Hsla, top: f32) -> Div {
    div().bg(color)
        .when(row, |d| d.w(px(width)))
        .when(row && top == 0.0, |d| d.h_full())
        .when(row && top > 0.0, |d| d.absolute().top(px(top)).bottom_0())
        .when(!row, |d| d.h(px(width)).w_full())
}

fn c(name: &str) -> Hsla {
    settings::color_or_literal(name)
}

fn file(name: &str) -> PathBuf {
    mods::app_dir().join(name)
}

fn is_dark(a: gpui::WindowAppearance) -> bool {
    matches!(a, gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark)
}

/// A layout's theme after picking `name`: it takes the half of its own
/// lightness; the other half stays (a single theme of the other lightness
/// becomes that half).
fn with_theme(was: Option<crate::layout::ThemeChoice>, name: String) -> crate::layout::ThemeChoice {
    use crate::layout::ThemeChoice::{One, Pair};
    let light = settings::theme_is_light(&name);
    let (l, d) = match was {
        Some(Pair { light, dark }) => (light, dark),
        Some(One(x)) if settings::theme_is_light(&x) == light => return One(name),
        Some(One(x)) => (x.clone(), x),
        None => (settings::DEFAULT_LIGHT.into(), settings::DEFAULT_DARK.into()),
    };
    if light { Pair { light: name, dark: d } } else { Pair { light: l, dark: name } }
}

fn mtime(p: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(p).ok()?.modified().ok()
}

pub fn shell() -> String {
    if let Some(sh) = crate::wsl::shell() {
        return sh;
    }
    if cfg!(windows) {
        let path = std::env::var_os("PATH").unwrap_or_default();
        return std::env::split_paths(&path)
            .map(|dir| dir.join("pwsh.exe"))
            .find(|exe| exe.is_file())
            .map_or_else(|| "powershell.exe".into(), |exe| exe.to_string_lossy().into_owned());
    }
    std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into())
}

fn unix_agent_argv(sh: String, cmd: Vec<String>, login: bool) -> Vec<String> {
    let name = std::path::Path::new(&sh).file_name().and_then(|s| s.to_str());
    if !matches!(name, Some("sh" | "bash" | "zsh" | "dash" | "ksh" | "fish")) {
        // Other shells cannot parse our wrapper: sh uses the same runtime PATH as the
        // installed check (`programs::installed_here`), then the person's shell takes over.
        // Under WSL, keep the inherited guest PATH instead of exporting the Windows PATH.
        let path = if crate::wsl::active().is_some() {
            String::new()
        } else {
            std::env::var("PATH").map(|p| format!("PATH='{}' ", p.replace('\'', "'\\''"))).unwrap_or_default()
        };
        let mut run = vec!["/bin/sh".into(), "-c".into(), format!("{path}\"$@\"; exec \"$0\" -i"), sh];
        run.extend(cmd);
        return run;
    }
    let fish = name == Some("fish");
    let script = match (fish, login) {
        (true, true) => "command $argv[2..]; exec $argv[1] -li",
        (true, false) => "command $argv[2..]; exec $argv[1] -i",
        (false, true) => "\"$@\"; exec \"$0\" -li",
        (false, false) => "\"$@\"; exec \"$0\" -i",
    };
    let mut run = vec![sh.clone(), if login { "-lic" } else { "-ic" }.into(), script.into(), sh];
    run.extend(cmd);
    run
}

fn launch_failure(record: &Value, output: &str) -> Option<String> {
    let code = record["exit_code"].as_i64().filter(|c| *c != 0)?;
    let elapsed = record["finished_ms"].as_u64()?.checked_sub(record["created_ms"].as_u64()?)?;
    if record["reason"].as_str() != Some("exited") || elapsed > 2000 {
        return None;
    }
    let lines = output.lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>();
    let tail = lines[lines.len().saturating_sub(5)..].join("\n");
    Some(if tail.is_empty() { format!("Exit code {code}") } else { format!("Exit code {code}\n{tail}") })
}

/// The shipped layouts (defaults/layouts): `main` is Ktrlr's window (spaces
/// sidebar, tab bar).
const LAYOUTS: &[(&str, &str)] = &[
    ("main", include_str!("../defaults/layouts/main.json")),
    ("code", include_str!("../defaults/layouts/code.json")),
    ("tasks", include_str!("../defaults/layouts/tasks.json")),
    ("runs", include_str!("../defaults/layouts/runs.json")),
    ("drive", include_str!("../defaults/layouts/drive.json")),
    ("terminals", include_str!("../defaults/layouts/terminals.json")),
    ("win98", include_str!("../defaults/layouts/win98.json")),
];

/// Pictures shipped layouts name as their `preview`, written beside them.
const LAYOUT_PREVIEWS: &[(&str, &str)] = &[("win98.svg", include_str!("../defaults/layouts/win98.svg"))];

/// A toast from a history row alone: the daemon's title and body, for a terminal the window no longer holds and for rows no agent raised.
fn row_notification(row: &Value, level: &str) -> Value {
    json!({ "title": row["title"], "body": row["body"], "level": level })
}

/// Marks history rows read (`notification.read` params) off the UI thread. A failure leaves them unread, which the history shows.
fn read_notifications(params: Value) {
    #[cfg(test)]
    crate::daemon::READ_CALLS_FOR_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(params);
    #[cfg(not(test))]
    std::thread::spawn(move || {
        if let Err(e) = crate::daemon::call("notification.read", params) {
            tracing::info!("notification.read: {}", e.message);
        }
    });
}

pub fn shipped_layouts() -> Vec<&'static str> {
    LAYOUTS.iter().map(|(n, _)| *n).collect()
}

fn shipped_layout(name: &str) -> &'static str {
    LAYOUTS.iter().find(|(n, _)| *n == name).unwrap_or(&LAYOUTS[0]).1
}

/// A layout as shipped (main for names Ktrlr doesn't ship).
fn default_layout(name: &str) -> Node {
    serde_json::from_str(shipped_layout(name)).expect("defaults/layouts are valid")
}

/// `Name key = value`, built rather than parsed: gpui's parser never returns
/// on a value with a character like `.` (a mod folder `a.b`), so names go in whole.
fn key_context(name: &'static str, key: &'static str, value: &str) -> KeyContext {
    let mut context = KeyContext::default();
    context.add(name);
    context.set(key, value.to_owned());
    context
}

pub(crate) fn layout_path(name: &str) -> PathBuf {
    file(&format!("layouts/{name}.json"))
}

/// Layout names on disk, in order: main first, then the rest alphabetically.
/// A layout whose mods are gone (Zen after the update) isn't offered;
/// `layout.switch {name}` still reaches it.
/// Why a command can't run while a feature is off: the command, or the mod
/// or layout it names, belongs to a disabled feature.
fn feature_refusal(name: &str, args: &Value) -> Option<String> {
    use crate::features::{command_owner, mod_owner, refusal};
    let arg = |k: &str| args.get(k).and_then(Value::as_str);
    refusal(command_owner(name))
        .or_else(|| match name {
            "tab.new" | "pane.split" => arg("mod").and_then(|m| refusal(mod_owner(m))),
            "mod.open" => arg("name").and_then(|m| refusal(mod_owner(m))),
            "layout.switch" | "layout.clone" => arg("name").filter(|n| !crate::features::layout_enabled(n))
                .map(|n| format!("the layout {n} belongs to a feature that is turned off (Settings > Features)")),
            _ => None,
        })
}

/// Whether a page of `page_kind` (its tab `page_tab`) may show `space`. Each page shows its own
/// content, so one page's session or form never turns up in another.
/// The workspace's chats that can show a space (active or stopped), active
/// ones first, newest first within each.
fn workspace_chats(workspace: &str) -> Vec<String> {
    let mut chats: Vec<(bool, String, String)> = crate::daemon::with_sessions(|d| {
        d.items
            .iter()
            .filter(|(_, s)| s["kind"] == "chat" && s["workspace"] == workspace && matches!(s["state"].as_str(), Some("active" | "stopped")))
            .map(|(id, s)| (s["state"] == "active", s["created_at"].as_str().unwrap_or_default().to_owned(), id.clone()))
            .collect()
    });
    chats.sort_by(|a, b| (b.0, &b.1).cmp(&(a.0, &a.1)));
    chats.into_iter().map(|(_, _, id)| id).collect()
}

fn page_fits(page_kind: &str, page_tab: &str, space: &str) -> bool {
    if model::is_page_space(space) {
        return space == model::page_space(page_tab);
    }
    page_kind == "code"
}

pub(crate) fn layout_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(file("layouts"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").map(str::to_owned))
        .filter(|n| missing_mods(n).is_empty() && crate::features::layout_enabled(n))
        .collect();
    names.sort_by_key(|n| (n != "main", n.clone()));
    names
}

/// The layouts that are page kinds now, Code first (features.rs `pages`).
pub(crate) fn page_layouts() -> Vec<String> {
    crate::pages::kinds().into_iter().map(|k| k.layout).collect()
}

/// Where the window opens: the saved layout, except `main` (the default
/// before pages) and nothing saved, which open the first page. People move
/// between pages; another saved layout is one they switched to on purpose.
/// With no page (every page's feature off) it is main.
fn start_layout(saved: Option<&str>) -> String {
    pick_start(saved, &page_layouts())
}

fn pick_start(saved: Option<&str>, pages: &[String]) -> String {
    saved.filter(|s| *s != "main").or(pages.first().map(String::as_str)).unwrap_or("main").to_owned()
}

/// Where a page tab's sidebar was when another tab took over: its trees' folds and cursors and their
/// scroll. Each tab keeps its own, so going Code A, Chats, Code B and back finds each as it was left
/// (t-ce8idf4j). The sort order is a preference, not a place: every tab follows the current one.
#[derive(Default)]
struct SidebarPlace {
    session_tree: crate::sessions::tree::TreeState,
    chats_tree: crate::sessions::tree::TreeState,
    pinned_tree: crate::sessions::tree::TreeState,
    sessions_scroll: ScrollHandle,
    chats_scroll: ScrollHandle,
    /// The keyboard was in the tree, by keys, when the tab was left: it goes back there, not to a terminal.
    tree_keyboard: bool,
}

fn state_path(name: &str) -> PathBuf {
    file(&format!("layouts/.state/{name}.json"))
}

/// Whose clicks a layout shows: a page tab of several (two Code tabs) keeps
/// its own, `code@code-2`; a layout or a page of one tab, the layout's.
fn state_key(layout: &str, tabs: &crate::pages::Tabs) -> String {
    tabs.active_tab().filter(|t| t.kind == layout).map_or_else(|| layout.to_owned(), tab_state_key)
}

fn tab_state_key(tab: &crate::pages::Tab) -> String {
    if tab.id == tab.kind { tab.kind.clone() } else { format!("{}@{}", tab.kind, tab.id) }
}

/// The clicks under `key`; a page tab with none yet starts from its layout's.
fn read_tab_state(key: &str, layout: &str) -> layout_sync::State {
    if state_path(key).exists() { read_state(key) } else { read_state(layout) }
}

/// Removes a layout's clicks and those of every page tab on it.
fn remove_states(layout: &str) {
    let _ = std::fs::remove_file(state_path(layout));
    let prefix = format!("{layout}@");
    for entry in std::fs::read_dir(file("layouts/.state")).into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".json")) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The clicks on a layout (layout_sync.rs), none if unreadable.
fn read_state(name: &str) -> layout_sync::State {
    std::fs::read_to_string(state_path(name)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn state_text(s: &layout_sync::State) -> String {
    serde_json::to_string_pretty(s).unwrap_or_default() + "\n"
}

/// Where to set `path` aside: `<path>.<tag>-<time>`, with `-2`, `-3` ... when
/// that's taken, so an older one is never replaced.
pub(crate) fn aside(path: &std::path::Path, tag: &str) -> PathBuf {
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    (1..).map(|i| path.with_file_name(if i == 1 { format!("{name}.{tag}-{stamp}") } else { format!("{name}.{tag}-{stamp}-{i}") })).find(|p| !p.exists()).unwrap_or_else(|| path.to_path_buf())
}

/// Writes through a temporary file and a rename, so a reader never sees half
/// a file. Says whether it worked.
fn write_atomic(path: &std::path::Path, text: &str) -> bool {
    match crate::persist::write_atomic(path, text) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!("cannot write {}: {error}", path.display());
            false
        }
    }
}

/// The mods a layout file names that aren't in mods/ (frame mods are always there).
fn missing_mods(name: &str) -> Vec<String> {
    let Some(facts) = layout_facts::layout_facts(name) else { return vec![] };
    let dir = mods::mods_dir();
    facts.mods.iter().filter(|m| !dir.join(m).is_dir()).cloned().collect()
}

/// A layout's `page` object (Null when it has none, None when it can't be read).
pub(crate) fn layout_page(name: &str) -> Option<Value> {
    layout_facts::layout_facts(name).map(|f| f.page.clone())
}

fn install_layouts() {
    if let Err(e) = mods::sync_layouts(&mods::app_dir(), LAYOUTS) {
        tracing::warn!("cannot install layouts: {e}");
    }
    for (name, text) in LAYOUT_PREVIEWS {
        let _ = std::fs::write(file(&format!("layouts/{name}")), text);
    }
}

fn clone_destination(home: &std::path::Path, source: &str, requested: Option<String>, last_good: &Value) -> std::io::Result<String> {
    if !mods::valid_name(source) {
        return Err(std::io::Error::other("names use letters, digits, - or _"));
    }
    let saved = settings::saved_layout_names(home);
    let reserved = |name: &str| match &saved {
        Some(names) => names.contains(name),
        None => last_good.get(name).is_some(),
    };
    if let Some(name) = requested {
        if reserved(&name) {
            return Err(settings::layout_options_taken(&name));
        }
        return Ok(name);
    }
    Ok(mods::available_name(&home.join("layouts"), &format!("{source}-copy"), ".json", reserved))
}

fn clone_layout(home: &std::path::Path, name: &str, to: &str) -> std::io::Result<Option<settings::CopyLayoutOptionsError>> {
    if !mods::valid_name(name) || !mods::valid_name(to) {
        return Err(std::io::Error::other("names use letters, digits, - or _"));
    }
    let dir = home.join("layouts");
    let destination = dir.join(format!("{to}.json"));
    let clicks = dir.join(".state").join(format!("{to}.json"));
    let previous_clicks = match std::fs::read(&clicks) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut node: Node = serde_json::from_str(&std::fs::read_to_string(dir.join(format!("{name}.json")))?)?;
    node.cloned_from = Some(crate::layout::ClonedFrom { name: name.into(), version: env!("CARGO_PKG_VERSION").into() });
    let text = layout_sync::text_of(&node);
    use std::io::Write;
    let dest = std::fs::OpenOptions::new().write(true).create_new(true).open(&destination)?;
    let result = (|| {
        let mut dest = dest;
        dest.write_all(text.as_bytes())?;
        mods::copy_layout_state(home, name, to)?;
        match settings::copy_layout_options(home, name, to) {
            Ok(()) => Ok(None),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Err(error.error),
            Err(error) => Ok(Some(error)),
        }
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(destination);
        if let Some(previous) = previous_clicks {
            let _ = crate::persist::write_atomic(&clicks, previous);
        } else {
            let _ = std::fs::remove_file(clicks);
        }
    }
    result
}

struct Term {
    view: Entity<TerminalView>,
    address: String,
    focus: FocusHandle,
    _sub: Subscription,
}

enum TerminalChange {
    Keep { space: String, tab: String, pane: String, name: String, target: Option<String>, axis: Axis },
    Park,
}

struct PendingTerminalChange {
    change: TerminalChange,
    reply: std::sync::mpsc::Receiver<Result<(), String>>,
}

/// The slot of a terminal shown in a pane in place of its own (`<pane>#swap`).
const SWAP: &str = "#swap";

/// The share of the script VM's heap ceiling past which a mod edit starts a
/// new VM instead of reloading into the old one (`files_changed`).
const RESTART_MODS_AT: f64 = 0.75;

/// QuickJS reports allocation failures both as exceptions and as host errors.
fn out_of_memory(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        let message = cause.to_string();
        message.contains("out of memory") || message.contains("Allocation failed while creating object")
    })
}

struct Copy {
    inst: Instance,
    /// Its number for commands (`mods::prepare_load`); 0 if it never loaded.
    id: u64,
    root: Option<Entity<ShellRoot>>,
    _watch: Option<Watcher>,
    error: Option<String>,
}

/// A launcher popup's overlay id: this, then its terminal's address.
const LAUNCHER_OVERLAY: &str = "launcher:";

#[derive(Clone, Copy, PartialEq)]
enum OverlayKind {
    Dialog,
    Popup,
    Toast,
    /// Stays until closed, moves where it's dropped, comes to the front when
    /// pressed (`movable.rs`). Never holds the keyboard on its own.
    Window,
}

impl OverlayKind {
    /// Dialogs and popups hold the keyboard while open (Esc closes them).
    fn modal_keys(self) -> bool {
        matches!(self, OverlayKind::Dialog | OverlayKind::Popup)
    }
}

const ERROR_TOAST_TIME: Duration = Duration::from_millis(8000);

/// One overlay id per error text, so a repeat finds the toast already up.
fn error_toast_id(title: &str, body: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (title, body).hash(&mut hash);
    format!("error-{:016x}", hash.finish())
}

struct Overlay {
    id: String,
    kind: OverlayKind,
    slot: String,
    at: Point<Pixels>,
    /// As designed; drawn at the current zoom. Up to 1: a share of the window.
    size: Size<f32>,
    expires: Option<Instant>,
    /// How long an expiring toast stays up once the person can see it: its
    /// clock starts over when the window comes back to the front.
    lasts: Option<Duration>,
    focus: FocusHandle,
    /// Blocks instead of one mod (terminals too), ids prefixed with the overlay's.
    layout: Option<Node>,
    /// `at: "top"`: centered, this far below the window's top.
    top: Option<f32>,
    /// As tall as its content (size.height is the most).
    fit: bool,
    /// A click beside it doesn't close it (the first-run welcome).
    modal: bool,
    /// `frame: "none"`: no border, corners, shadow or background; the mod draws its own.
    bare: bool,
    /// A window: where its top left is (None: centered) and its name (`key`).
    place: Option<Point<Pixels>>,
    key: Option<String>,
    /// The app's own screen (a `frame-` mod: What's new, the welcome): only
    /// its own close ends it, never a layout switch.
    frame: bool,
    /// A popup a click on a mod's button opened hangs from that button.
    anchor: Option<Bounds<Pixels>>,
}

impl Overlay {
    fn holds_terminal(&self) -> bool {
        self.layout.as_ref().is_some_and(|l| !l.terminals().is_empty())
    }
}

enum DividerResize {
    Before,
    After,
    Both,
}

struct Drag {
    container: String,
    index: usize,
    axis: Axis,
}

#[derive(Default)]
struct Watched {
    settings: Option<SystemTime>,
    keys: Option<SystemTime>,
    programs: Option<SystemTime>,
    features: Option<SystemTime>,
}

fn notifications_value() -> Value {
    let state = crate::daemon::notification_state();
    json!({ "unread": state.unread, "changed": state.changed })
}

/// What of the daemon's state the published model is built from: the sessions' change count and the pins' seq.
fn published_daemon_state() -> (u64, u64) {
    (crate::daemon::with_sessions(|d| d.changes), crate::daemon::with_pins(|p| p.seq))
}

pub struct AppWindow {
    core: Arc<Core>,
    runtime: Option<Rc<ShellRuntime>>,
    restarting_mods: bool,
    load_recovery: Option<Instant>,
    failed_loads: HashSet<String>,
    mod_stamps: RefCell<HashMap<String, crate::files::ModStamp>>,
    chrome: Node,
    /// Which layout `chrome` is (`layouts/<name>.json`).
    layout_name: String,
    /// Where the shown layout's clicks live (`state_key`).
    state_key: String,
    /// The agent an `{ "agent": "focused" }` block shows (by address); any core
    /// terminal, so sub-agents outside workspaces work too.
    agent: Option<String>,
    /// The agent view that has the keyboard, so it's only taken on change.
    agent_focused: Option<String>,
    /// Panes showing another terminal for now (pane → address), e.g. a sub-agent
    /// looked at in place of its parent. Not saved; the pane keeps its own.
    swapped: HashMap<String, String>,
    float_drag: Option<floats::FloatDrag>,
    pane_drag: Option<pane_drag::PaneDrag>,
    section_drag: Option<section_drag::SectionDrag>,
    pane_grip_hover: Option<String>,
    /// Each pane's top row the grip sits centered in: its top header, else a strip.
    pane_grip_rows: RefCell<HashMap<String, f32>>,
    /// A window (`kind: "window"` overlay) being pressed or dragged.
    win_drag: Option<movable::WinDrag>,
    float_anims: HashMap<String, floats::FloatAnim>,
    float_reveal: HashMap<String, floats::Reveal>,
    float_hover: HashSet<String>,
    /// Bumped on every hover change, so a delayed leave knows it's still current.
    float_leave: HashMap<String, u64>,
    divider_hover: HashSet<(String, usize)>,
    divider_hover_epoch: u64,
    divider_window_hovered: bool,
    model: Model,
    /// Terminal views by block id (panes and chrome terminal blocks).
    terms: HashMap<String, Term>,
    /// Mod copies by slot (block id, `<stack>#header`, or `overlay:<id>`).
    copies: HashMap<String, Copy>,
    overlays: Vec<Overlay>,
    machine_prompt: crate::machine_prompt::MachinePrompt,
    /// The machine-update dialog while it may be open.
    machine_prompt_overlay: Option<String>,
    toast_scroll: ScrollHandle,
    /// The sessions and chats trees' scroll positions: they build only the rows in view (`row_window`).
    sessions_scroll: ScrollHandle,
    chats_scroll: ScrollHandle,
    folders: BTreeMap<String, Found>,
    link_handlers: Rc<RefCell<crate::links::Handlers>>,
    failed_link_enrollments: HashSet<String>,
    link_errors: BTreeMap<String, String>,
    link_tasks: HashMap<String, Task<()>>,
    /// View placements and link enrollments already offered to a layout.
    seen: BTreeSet<String>,
    bounds: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    /// How tall each sidebar section's rows are on their own (window px), reported by its view.
    section_content: Rc<RefCell<HashMap<String, f32>>>,
    hidden_fit: pane_size::HiddenFit,
    drag: Option<Drag>,
    written_layout: String,
    /// The shown layout as its file has it; `chrome` is this plus the clicks
    /// (layout_sync.rs).
    file_chrome: Node,
    // The authored tree with clicks is kept in chrome. Only the projection is rendered.
    option_projection: Option<crate::layout::Projection>,
    /// The option projection with disabled features hidden (features.rs).
    feature_tree: Option<Node>,
    /// Features changed since the last config read.
    features_dirty: bool,
    /// Features offered to the person this run (feature.used).
    feature_offers: HashSet<String>,
    option_projection_dirty: bool,
    /// Blocks whose mod reports nothing to show (see `Node::hide_when_empty`).
    empty_blocks: HashSet<String>,
    written_state: String,
    picked_theme: Option<crate::layout::ThemeChoice>,
    /// Whether the shown layout's file read and parsed (or is simply
    /// missing): a broken one is never written over.
    layout_file_ok: bool,
    written_view: String,
    /// settings.json: zoom and sounds.
    person: settings::Person,
    /// What the last command made or why it didn't (for callers that wait for it).
    reply: Option<Value>,
    /// The `where` label last written per terminal address.
    written_where: HashMap<String, String>,
    /// `ktrlr.seen` turns written but not yet back from the core.
    written_seen: HashMap<String, u64>,
    /// Agents the person is looking at, and the turn they were shared as seen at.
    looked: HashMap<String, u64>,
    /// Terminals with a desktop notification up (or a per-row key for one without a terminal), taken back once seen.
    notified: HashSet<String>,
    /// Terminals with delivered notification rows the daemon still holds unread: seeing the terminal reads them.
    unread_terminals: HashSet<String>,
    watched: Watched,
    /// Core's terminal records by address.
    live: HashMap<String, Value>,
    /// Live folders by address (from the shell process).
    cwds: HashMap<String, String>,
    /// When each terminal's repo and branch were last read, and what it was doing.
    folders_checked: HashMap<String, FolderCheck>,
    /// When Ktrlr started each terminal: a listing already in flight can't know them yet.
    born: RefCell<HashMap<String, Instant>>,
    /// Connection epoch: ignore replies from an old connection.
    core_generation: u64,
    checking_closed: bool,
    checking_adoptions: HashSet<String>,
    documents_watching: bool,
    draining: bool,
    changing_terminals: HashSet<String>,
    /// Closed terminals stay excluded until kill completes and a listing drops them.
    closing_terminals: HashMap<String, bool>,
    pending_terminals: std::collections::BTreeMap<String, PendingTerminalChange>,
    /// Each machine owns a document; the empty key is this core.
    documents: std::collections::BTreeMap<String, crate::mirror_sync::Slot>,
    initial_view: Option<crate::mirror::View>,
    pointer: Point<Pixels>,
    /// The button of a popup that a press on that button just closed. The same press's click then asks for the popup
    /// again; this turns that into a toggle (t-42umx3v5): a page-bar button closes its own popup.
    closed_from: Option<(Bounds<Pixels>, Instant)>,
    /// A workspace delete its machine did not answer, by workspace id: the key the next delete of it repeats, so a delete
    /// that did apply answers with its first reply instead of not_found (t-5bu7d5ay).
    unanswered_workspace_deletes: HashMap<String, String>,
    /// Where a press on a `window_drag` node started, until it moves the window.
    drag_from: Option<Point<Pixels>>,
    /// Title bar double-clicks acted on: the test platform's zoom does nothing to observe.
    #[cfg(test)]
    title_double_clicks: usize,
    titlebar_applied: Option<(crate::layout::Titlebar, Option<[f32; 2]>)>,
    blur_applied: bool,
    focused_pane: Option<String>,
    /// The mod block holding the keyboard for directional navigation.
    focused_block: Option<String>,
    synced_model_pane: Option<String>,
    /// A terminal block in a window (an overlay's layout) holding the keyboard.
    /// `focused()` reports it like a layout terminal block; the focused pane stays.
    window_terminal: Option<String>,
    /// Running launcher popups by launcher id: one each, shown or hidden.
    launcher_popups: BTreeMap<String, crate::launchers::Popup>,
    /// Programs a launcher found on a machine, by (machine, program): it is not looked for again.
    launcher_found: std::collections::HashSet<(String, String)>,
    /// Whether the last sync showed the tab, to hand it the keyboard back when a stack shows it again.
    tab_shown: bool,
    pane_history: Vec<String>,
    window_active: bool,
    /// The system's appearance; a layout with a light and a dark theme follows it.
    system_dark: bool,
    /// The OS tells us when files change (`files.rs`); else the disk is polled.
    file_events: Option<crate::files::FileEvents>,
    polls: u64,
    /// The downloaded update the frame's pill offers, and the one closed for now.
    /// What's waiting, in words (`update_label`).
    update_ready: Option<String>,
    update_dismissed: Option<String>,
    core_update_error_dismissed: Option<String>,
    update_success: bool,
    update_status: String,
    focus: FocusHandle,
    _tasks: Vec<Task<()>>,
    /// The tasks pane (`{ "view": "tasks" }`); one per window, so every block
    /// showing it shares the selection.
    tasks_view: Entity<crate::tasks_view::TasksView>,
    /// Per page tab (pages.rs), so each Tasks tab keeps its own state.
    tasks_views: HashMap<String, Entity<crate::tasks_view::TasksView>>,
    /// The tasks view of each tasks pane in a tab, by pane id.
    pane_views: HashMap<String, Entity<crate::tasks_view::TasksView>>,
    /// The run view of each run pane in a tab, by pane id, with the subscription that carries its Cancel and Retry.
    run_views: HashMap<String, (Entity<crate::run_view::RunView>, Subscription)>,
    diff_views: HashMap<String, (Entity<crate::diff_view::DiffView>, Subscription)>,
    /// A Runs view per Runs pane in a tab, narrowed to the session the pane's props name.
    /// The workspace editor of each workspace pane in a tab, by pane id, with the subscription that carries its Delete and its renames.
    workspace_views: HashMap<String, (Entity<crate::workspace_view::WorkspaceView>, Subscription)>,
    /// The diagram view of each `diagram` block (the full-screen overlay's), by block id, with the subscription that carries its Close.
    diagram_views: HashMap<String, (Entity<crate::drive_view::mermaid::view::DiagramView>, Subscription)>,
    /// Drive panes in tabs, by pane id.
    drive_views: HashMap<String, (Entity<crate::drive_view::DriveView>, Subscription)>,
    /// The Drive page's view: made the first time a page shows it, and kept, so switching pages keeps its place.
    drive_page: Option<(Entity<crate::drive_view::DriveView>, Subscription)>,
    /// The Runs page (`{ "view": "runs" }`): one per window, as the page has a single tab.
    runs_view: Entity<crate::runs_view::RunsView>,
    /// The inbox section of Code's sidebar; made while the inbox feature is on, so a window without it never asks the daemon.
    inbox_panel: Option<(Entity<crate::inbox_view::panel::InboxPanel>, Vec<Subscription>)>,
    /// The inbox view of each inbox pane in a tab, by pane id, with the subscription that carries its Refresh.
    inbox_views: HashMap<String, (Entity<crate::inbox_view::InboxView>, Subscription)>,
    /// The sidebar sections a Code tab showed before the inbox panel took its place, by tab id (in memory: a restart falls back to every section).
    sections_before_inbox: HashMap<String, Vec<String>>,
    /// Sessions whose create failed, waiting for their run to say why before the toast opens.
    failed_creates: Vec<(String, Instant)>,
    /// The new-session dialog (`session.new`) with the subscription that closes it.
    new_session: Option<(Entity<crate::new_session::NewSession>, Subscription)>,
    session_risk: Option<(Entity<crate::session_risk::SessionRisk>, Subscription)>,
    /// The risk check a person's Delete is waiting on, by its dialog's id. A new ask or a close drops it.
    risk_waiting: Option<gpui::EntityId>,
    /// The tag editor of a session (`session.tags` with no tags) with the subscription that answers it.
    item_edit: Option<(Entity<crate::item_edit::ItemEdit>, Subscription)>,
    /// A yes/no question (`ask`) with the subscription that answers it.
    question: Option<(Entity<crate::confirm::Confirm>, Subscription)>,
    /// Stops, recycles and deletes in flight, by session id. The tree and the
    /// spaces list read them before the daemon's own state catches up.
    pending: HashMap<String, crate::sessions::pending::Pending>,
    /// Calls that failed, until the session changes state or the person retries.
    failures: HashMap<String, crate::sessions::pending::Failure>,
    /// Sessions a recycle or delete removed whose space the window still holds.
    gone_sessions: HashSet<String>,
    /// The daemon's sessions and pins as of the last published model. The spaces and panes mods read carry
    /// session props (notify, color, state) and pins, so a change to either publishes again.
    sessions_published: (u64, u64),
    session_calls: std::sync::Arc<dyn crate::sessions::calls::SessionCalls>,
    /// A space to show once it exists: a created session's terminals reach
    /// the app later than session.create answers, and adoption makes its space.
    pending_space: Option<(String, std::time::Instant)>,
    /// The session row picked while it had no open tabs: the tab area shows its empty view.
    empty_session: Option<empty_view::EmptySession>,
    /// The empty session view's focus, so Enter starts its agent.
    empty_focus: FocusHandle,
    /// Gives the keyboard back when what had it leaves the screen (`restore_focus`).
    _focus_lost: Option<Subscription>,
    /// Remembers where the window is (`place.rs`); the write waiting to settle.
    _place: Option<Subscription>,
    place_write: Option<Task<()>>,
    /// Tells mods when the window stops or starts being shown (`window().visible`).
    _visibility: Option<Subscription>,
    session_tree: crate::sessions::tree::TreeState,
    /// The Chats section's own tree: its folds and cursor do not follow the Code tree's.
    chats_tree: crate::sessions::tree::TreeState,
    /// The Pinned list's own tree: its rows start folded, and its folds and cursor do not follow the Sessions tree's.
    pinned_tree: crate::sessions::tree::TreeState,
    /// The sidebar places of the page tabs not shown, by tab id; the live fields above hold `sidebar_tab`'s.
    sidebar_places: HashMap<String, SidebarPlace>,
    sidebar_tab: Option<String>,
    /// The tab just shown was left with the keyboard in its tree: `switch_layout` puts it back there.
    tree_keyboard_back: bool,
    /// Pin keys in the order a drag just chose, tagged with the pins seq it was made against: rows keep it until the daemon's next `pins` event (a new seq) so they do not snap back while `pin.move` runs.
    pending_pin_order: Option<(u64, Vec<String>)>,
    /// Back and forward for each page tab (or layout off pages), `nav.back`.
    histories: HashMap<String, crate::history::History>,
    session_tree_focus: FocusHandle,
    chats_focus: FocusHandle,
    pinned_focus: FocusHandle,
    /// The shown page tab's filter for its sidebar (`sessions::filter`), and its edits.
    code_filter: Entity<crate::ui::QueryField>,
    code_filter_events: Option<Subscription>,
    /// The person opened the Code tab's search from its icon or a key. A non-empty filter shows the field either way.
    /// The tree holds the keyboard (read at the frame's start: blocks render without the window).
    session_tree_keys: bool,
    /// The Chats library holds the keyboard (read at the frame's start, like `session_tree_keys`).
    chats_keys: bool,
    /// The Pinned list holds the keyboard (read at the frame's start, like `session_tree_keys`).
    pinned_keys: bool,
    /// The keyboard, not a click, put the tree's focus where it is: only then
    /// does the cursor show (focus-visible, ui-design skill).
    session_tree_by_keyboard: bool,
    /// The tree row being renamed in place.
    tree_rename: Option<session_tree::TreeRename>,
    /// Where each terminal row of the session tree was drawn, so a drag can lift the whole row.
    tree_rows: crate::ui::Anchors,
}

/// The id `drive.diagram` gives the Drive page's view in its overlay id: it is no pane.
const DRIVE_PAGE: &str = "page";

/// `drive.diagrams --out`: each SVG as `diagram-<index>.svg` in `out`, which is made if missing.
fn write_diagram_files(out: &std::path::Path, svgs: &[(usize, Arc<str>)]) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    for (index, svg) in svgs {
        let file = out.join(format!("diagram-{index}.svg"));
        std::fs::write(&file, svg.as_bytes())
            .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    }
    Ok(())
}

impl AppWindow {
    pub fn new(core: Arc<Core>, requests: async_channel::Receiver<Request>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let file_events = crate::files::watch(&mods::app_dir(), #[cfg(test)] cx.background_executor().clone());
        Self::with_file_events(core, requests, file_events, window, cx)
    }

    fn with_file_events(core: Arc<Core>, requests: async_channel::Receiver<Request>, file_events: Option<crate::files::FileEvents>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let runtime = ShellRuntime::new(cx).map_err(|e| tracing::error!("script runtime failed, mods are off: {e:#}")).ok();
        if let (Some(runtime), Some(events)) = (&runtime, &file_events) {
            runtime.set_source_revision_provider(events.revision_provider());
        }
        mods::note_fonts(cx);
        let seen = std::fs::read_to_string(file("seen.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let mut w = AppWindow {
            core,
            runtime,
            restarting_mods: false,
            load_recovery: None,
            failed_loads: HashSet::new(),
            mod_stamps: RefCell::new(HashMap::new()),
            chrome: default_layout("main"),
            layout_name: "main".into(),
            state_key: "main".into(),
            agent: None,
            agent_focused: None,
            swapped: HashMap::new(),
            float_drag: None,
            pane_drag: None,
            section_drag: None,
            pane_grip_hover: None,
            pane_grip_rows: RefCell::default(),
            win_drag: None,
            float_anims: HashMap::new(),
            float_reveal: HashMap::new(),
            float_hover: HashSet::new(),
            float_leave: HashMap::new(),
            divider_hover: HashSet::new(),
            divider_hover_epoch: 0,
            divider_window_hovered: true,
            model: Model::default(),
            terms: HashMap::new(),
            copies: HashMap::new(),
            overlays: Vec::new(),
            machine_prompt: Default::default(),
            machine_prompt_overlay: None,
            toast_scroll: ScrollHandle::new(),
            sessions_scroll: ScrollHandle::new(),
            chats_scroll: ScrollHandle::new(),
            folders: mods::scan(&BTreeMap::new()),
            link_handlers: Rc::default(),
            failed_link_enrollments: HashSet::new(),
            link_errors: BTreeMap::new(),
            link_tasks: HashMap::new(),
            seen,
            bounds: Default::default(),
            section_content: Default::default(),
            hidden_fit: Default::default(),
            drag: None,
            written_layout: String::new(),
            file_chrome: default_layout("main"),
            option_projection: None,
            feature_tree: None,
            features_dirty: false,
            feature_offers: HashSet::new(),
            option_projection_dirty: false,
            empty_blocks: HashSet::new(),
            written_state: String::new(),
            picked_theme: None,
            layout_file_ok: true,
            written_view: String::new(),
            person: settings::Person::default(),
            reply: None,
            written_where: HashMap::new(),
            written_seen: HashMap::new(),
            looked: HashMap::new(),
            notified: HashSet::new(),
            unread_terminals: HashSet::new(),
            watched: Watched::default(),
            live: HashMap::new(),
            cwds: HashMap::new(),
            folders_checked: HashMap::new(),
            born: RefCell::new(HashMap::new()),
            core_generation: 0,
            checking_closed: false,
            checking_adoptions: HashSet::new(),
            documents_watching: false,
            draining: false,
            changing_terminals: HashSet::new(),
            closing_terminals: HashMap::new(),
            pending_terminals: Default::default(),
            documents: {
                let mut local = crate::mirror_sync::Slot::default();
                local.connection(true, None, None);
                [(String::new(), local)].into()
            },
            initial_view: std::fs::read_to_string(file("view.json")).ok().and_then(|s| serde_json::from_str(&s).ok()),
            pointer: Point::default(),
            closed_from: None,
            unanswered_workspace_deletes: HashMap::new(),
            drag_from: None,
            #[cfg(test)]
            title_double_clicks: 0,
            titlebar_applied: None,
            // Windows open opaque: leave the platform alone until a layout asks for blur.
            blur_applied: false,
            focused_pane: None,
            focused_block: None,
            synced_model_pane: None,
            window_terminal: None,
            launcher_popups: BTreeMap::new(),
            launcher_found: Default::default(),
            tab_shown: true,
            pane_history: Vec::new(),
            window_active: true,
            system_dark: is_dark(window.appearance()),
            file_events,
            polls: 0,
            update_ready: None,
            update_dismissed: None,
            core_update_error_dismissed: None,
            update_success: false,
            update_status: String::new(),
            focus: cx.focus_handle(),
            _tasks: Vec::new(),
            tasks_view: Self::new_tasks_view("page", window, cx),
            tasks_views: HashMap::new(),
            pane_views: HashMap::new(),
            run_views: HashMap::new(),
            diff_views: HashMap::new(),
            diagram_views: HashMap::new(),
            workspace_views: HashMap::new(),
            drive_views: HashMap::new(),
            drive_page: None,
            runs_view: Self::new_runs_view(window, cx),
            inbox_panel: None,
            inbox_views: HashMap::new(),
            sections_before_inbox: HashMap::new(),
            failed_creates: Vec::new(),
            new_session: None,
            session_risk: None,
            risk_waiting: None,
            item_edit: None,
            question: None,
            pending: HashMap::new(),
            failures: HashMap::new(),
            gone_sessions: HashSet::new(),
            sessions_published: (0, 0),
            session_calls: std::sync::Arc::new(crate::sessions::calls::DaemonCalls),
            pending_space: None,
            empty_session: None,
            empty_focus: cx.focus_handle(),
            _focus_lost: None,
            _place: None,
            place_write: None,
            _visibility: None,
            // The sort the Sessions section's menu picked, kept like agents.sort.
            session_tree: crate::sessions::tree::TreeState::new(crate::mods::shared("sessions.sort").and_then(|v| v.as_str().and_then(crate::sessions::tree::Order::from_key)).unwrap_or_default()),
            histories: HashMap::new(),
            chats_tree: crate::sessions::tree::TreeState::default(),
            pinned_tree: crate::sessions::tree::TreeState::folded(),
            pending_pin_order: None,
            session_tree_focus: cx.focus_handle(),
            chats_focus: cx.focus_handle(),
            pinned_focus: cx.focus_handle(),
            code_filter: cx.new(|cx| crate::ui::QueryField::new("code-filter", "Filter", &crate::sessions::filter::GRAMMAR, window, cx).sidebar("Filter by name, or by machine: repo: tag: status: kind:")),
            code_filter_events: None,
            session_tree_keys: false,
            chats_keys: false,
            pinned_keys: false,
            session_tree_by_keyboard: false,
            sidebar_places: HashMap::new(),
            sidebar_tab: None,
            tree_keyboard_back: false,
            tree_rename: None,
            tree_rows: Default::default(),
        };
        w._focus_lost = Some(cx.on_focus_lost(window, |this, window, cx| this.restore_focus(window, cx)));
        w._place = Some(cx.observe_window_bounds(window, |this, window, cx| {
            if let Some(t) = crate::place::changed(window, cx) {
                this.place_write = Some(t);
            }
        }));
        // A hidden window draws no frames, so publish here rather than in render:
        // a mod's timer can see it and stop work nobody can see.
        w._visibility = Some(cx.observe_window_visibility(window, |this, _, window, cx| {
            if mods::publish_window(this.window_json(window)) {
                this.refresh_snapshot_mods(cx);
            }
        }));
        let closing = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            // macOS: the red button hides the app instead, so alerts keep ringing;
            // the Dock icon or a new launch brings it back, Cmd+Q quits.
            if cfg!(target_os = "macos") {
                cx.hide();
                return false;
            }
            let _ = closing.update(cx, |this, cx| {
                this.drain_documents(window, cx);
                this.close_mods_now(std::time::Instant::now() + Duration::from_millis(250), window, cx);
            });
            crate::place::save(window, cx);
            true
        });
        settings::install_themes();
        crate::programs::install_icons();
        install_layouts();
        let missing = w.load_initial_layout(window, cx);
        #[cfg(target_os = "macos")]
        crate::macos::refresh_menus(cx);
        w.publish(cx);
        w.publish_layout_options();
        w.show_layout_notes(window, cx);
        if let Some((n, gone)) = missing {
            let note = json!({ "title": format!("{n} needs mods that aren't here"), "body": format!("Showing Ktrlr instead. Missing: {}. Your {n} layout file is still there.", gone.join(", ")), "level": "info", "timeout": 12000 });
            w.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": note }), window, cx);
        }

        w._tasks.push(cx.spawn_in(window, async move |this, cx| {
            loop {
                if this.update_in(cx, |this, window, cx| this.poll(window, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(400)).await;
            }
        }));
        // ktrlr:// links the system handed the app, from a browser or another app.
        let links = crate::file_link::incoming();
        w._tasks.push(cx.spawn_in(window, async move |this, cx| {
            while let Ok(url) = links.recv().await {
                if this.update_in(cx, |this, window, cx| this.open_link_from_system(&url, window, cx)).is_err() {
                    break;
                }
            }
        }));
        // The sessions tree draws the daemon's sessions: redraw when they move.
        let daemon_changes = crate::daemon::watch();
        w._tasks.push(cx.spawn_in(window, async move |this, cx| {
            while daemon_changes.recv().await.is_ok() {
                if this.update_in(cx, |this, window, cx| {
                    let workspaces = mods::publish_workspaces(startable_workspaces());
                    let notifications = mods::publish_notifications(notifications_value());
                    if mods::publish_daemon_machines(Value::Array(crate::daemon::with_machines(|m| m.list()))) || workspaces || notifications {
                        this.refresh_snapshot_mods(cx);
                    }
                    this.settle_sessions(cx);
                    this.toast_failed_creates(window, cx);
                    this.toast_config_error(window, cx);
                    this.open_drive_shows(window, cx);
                    this.deliver_notifications(window, cx);
                    this.prompt_machine_updates(window, cx);
                    cx.notify();
                }).is_err() {
                    break;
                }
            }
        }));
        if let Some(events) = w.file_events.clone() {
            w._tasks.push(cx.spawn_in(window, async move |this, cx| {
                while let Ok(mut changed) = events.changes.recv().await {
                    // An editor's save is several events: take them together.
                    cx.background_executor().timer(Duration::from_millis(80)).await;
                    while let Ok(more) = events.changes.try_recv() {
                        changed.extend(more);
                    }
                    if this.update_in(cx, |this, window, cx| this.files_changed(changed, window, cx)).is_err() {
                        break;
                    }
                }
            }));
        }
        w._tasks.push(cx.spawn_in(window, async move |this, cx| {
            while let Ok(req) = requests.recv().await {
                let req = match req {
                    Request::Control { cmd, reply } => {
                        if let Some(path) = cmd.get("shot").and_then(Value::as_str) {
                            if this.upgrade().is_none() {
                                break;
                            }
                            (**cx).update(crate::terminal::flush_output_clock);
                            let body = match crate::control::save_shot(
                                cx.window_handle(),
                                cx,
                                std::path::Path::new(path),
                            ) {
                                Ok(()) => json!({ "path": path }),
                                Err(error) => {
                                    json!({ "error": format!("cannot save screenshot: {error:#}") })
                                }
                            };
                            let _ = reply.send(body);
                            continue;
                        }
                        // The PNG is written after WebKit finishes the snapshot, and a Drive write after the daemon answers:
                        // the reply waits for it.
                        if let Some(name) = cmd.get("do").and_then(Value::as_str).filter(|n| crate::commands::replies_later(n)) {
                            let name = name.to_owned();
                            let args = cmd.get("args").cloned().unwrap_or(Value::Null);
                            let person = match crate::control::person_call(&cmd) {
                                Ok(person) => person,
                                Err(error) => {
                                    let _ = reply.send(json!({ "error": error }));
                                    continue;
                                }
                            };
                            let done: DriveReply = Box::new(move |result| {
                                let _ = reply.send(result.unwrap_or_else(|e| json!({ "error": e })));
                            });
                            if this.update_in(cx, |this, window, cx| if name == "file.edit" { this.file_edit(&args, false, done, window, cx) } else { this.drive_command(&name, &args, person, false, done, window, cx) }).is_err() {
                                break;
                            }
                            continue;
                        }
                        Request::Control { cmd, reply }
                    }
                    other => other,
                };
                if this.update_in(cx, |this, window, cx| this.handle(req, window, cx)).is_err() {
                    break;
                }
            }
        }));
        w._tasks.push(cx.spawn_in(window, async move |this, cx| {
            // The terminals come from the core's events (a snapshot, then each
            // change), not from listing them all every tick; machines, which
            // send no events, are asked now and then.
            let mut subscription = None;
            let mut subscribed_generation = u64::MAX;
            let mut event_lines = crate::events::EventLines::default();
            let mut known_machines = Value::Null;
            let (mut tick, mut relist) = (0u64, false);
            loop {
                let Ok((core, generation)) = this.update(cx, |this, _| {
                    (this.core.clone(), this.core_generation)
                }) else { break };
                if generation != subscribed_generation {
                    drop(subscription.take());
                    event_lines = crate::events::EventLines::default();
                    subscribed_generation = generation;
                    let local_core = core.clone();
                    let (sub, result) = cx.background_executor().spawn(async move {
                        let sub = local_core.subscribe().ok();
                        let result = crate::mirror_sync::round(&local_core, crate::mirror_sync::Work {
                            machine: String::new(), version: 0, write: None,
                        });
                        (sub, result)
                    }).await;
                    subscription = sub.map(|(channel, events, snapshot)| {
                        event_lines = crate::events::EventLines::new(&snapshot);
                        (channel, events)
                    });
                    (tick, relist) = (0, true);
                    if this.update_in(cx, |this, window, cx| {
                        if generation != this.core_generation { return; }
                        this.documents.entry(String::new()).or_default().connection(true, None, None);
                        this.documents_updated(None, vec![result], window, cx);
                        this.sync(window, cx);
                    }).is_err() { break; }
                }
                let ask_machines = tick.is_multiple_of(5);
                tick += 1;
                let relisting = std::mem::take(&mut relist);
                let (sub, machines, refresh, listed, lines, machine_names) = cx.background_executor().spawn(async move {
                    // The local stream forwards remote doc events too.
                    let mut sub = subscription;
                    let (mut refresh, mut terminals) = (false, relisting);
                    if sub.is_none() && let Ok((channel, events, snapshot)) = core.subscribe() {
                        event_lines = crate::events::EventLines::new(&snapshot);
                        sub = Some((channel, events));
                        (refresh, terminals) = (true, true);
                    }
                    let mut closed = false;
                    if let Some((channel, events)) = &sub {
                        while let Ok(event) = events.try_recv() {
                            if let core_client::Stream::Data(bytes) = event {
                                let pushed = event_lines.push(&bytes);
                                refresh |= pushed.docs;
                                terminals |= pushed.terminals;
                                core.credit(*channel, bytes.len());
                            } else { (refresh, closed) = (true, true); }
                        }
                    }
                    // A stream that ended is subscribed to again, with a fresh snapshot.
                    if closed { sub = None; }
                    let machines = if ask_machines || terminals { core.call("machine.list", json!({})).ok() } else { None };
                    let machines_changed = machines.as_ref().is_some_and(|m| m != &known_machines);
                    if let Some(m) = &machines { known_machines = m.clone(); }
                    let listed = (terminals || machines_changed).then(|| event_lines.live_for(&core.hello, &known_machines));
                    (sub, machines, refresh, listed, event_lines, known_machines)
                }).await;
                let watching = sub.is_some();
                subscription = sub;
                event_lines = lines;
                known_machines = machine_names;
                let (seen, resynced) = event_lines.take_seen();
                if this.update_in(cx, |this, window, cx| {
                    if generation != this.core_generation { return; }
                    // Our seen writes the core has applied (or, after a fresh
                    // snapshot, can't tell): its labels decide again.
                    if resynced {
                        this.written_seen.clear();
                    } else {
                        this.written_seen.retain(|a, w| seen.get(a).is_none_or(|s| s < w));
                    }
                    this.documents_watching = watching;
                    if watching { this.documents.entry(String::new()).or_default().connection(true, None, None); }
                    let changed = this.documents_updated(machines, vec![], window, cx);
                    match listed {
                        Some(v) => this.terminals_listed(v, window, cx),
                        None => this.tend_terminals(false, window, cx),
                    }
                    if changed { this.sync(window, cx); }
                    this.fit_hidden_tabs(window, cx);
                    this.flush_documents(refresh, window, cx);
                }).is_err() { break; }
                cx.background_executor().timer(Duration::from_millis(500)).await;
            }
        }));
        w._tasks.push(cx.spawn_in(window, async move |this, cx| {
            // Cores restart (upgrades, crashes) and their programs survive: keep
            // the panes, reconnect, reattach the same terminals.
            loop {
                let Ok(core) = this.update(cx, |this, _| this.core.clone()) else { break };
                core.closed().await;
                tracing::warn!("lost the core; reconnecting");
                crate::telemetry::count("core_lost");
                let mut failures = 0u32;
                let notice = crate::wsl::active().map(|_| mods::new_overlay_id());
                let fresh = loop {
                    let (delay, message) = reconnect_wait(crate::wsl::active(), failures);
                    if failures == 3 && let (Some(message), Some(id)) = (message, notice.as_ref()) {
                        if this.update_in(cx, |this, window, cx| {
                            this.open_overlay(id.clone(), json!({"kind":"toast", "notification":{
                                "title":message, "body":"Ktrlr will reconnect automatically. Your last layout is kept.", "level":"warning"
                            }}), window, cx);
                        }).is_err() { return; }
                    }
                    cx.background_executor().timer(delay).await;
                    if let Ok(core) = cx.background_executor().spawn(async { crate::core_bin::connect() }).await {
                        break core;
                    }
                    failures = failures.saturating_add(1);
                };
                if this.update_in(cx, |this, window, cx| {
                    if let Some(id) = &notice { this.close_overlay(id, window, cx); }
                    this.reconnected(fresh, cx);
                }).is_err() {
                    break;
                }
            }
        }));
        Self::note_core(&w.core);
        w.sync(window, cx);
        w.restore_focus(window, cx);
        // The first time the app opens: the frame's welcome (it sets
        // "frame.welcomed" when you start or skip).
        cx.defer_in(window, |this, window, cx| this.open_kept_windows(window, cx));
        // 0.1.0 kept space colors under its own word.
        if mods::shared("space.colors").is_none()
            && let Some(c) = mods::shared("project.colors")
        {
            mods::set_shared("space.colors".into(), c);
        }
        let first_install = mods::shared("frame.welcomed").is_none();
        crate::update_notes::started(first_install);
        if first_install {
            cx.defer_in(window, |this, window, cx| this.open_welcome(window, cx));
        } else if !crate::update_notes::spotlights().is_empty() {
            cx.defer_in(window, |this, window, cx| this.open_whats_new(false, window, cx));
        } else {
            w.update_success = crate::update_notes::changed();
        }
        crate::telemetry::window_open();
        w
    }

    /// What telemetry.rs counts: how much is open, never what's in it.
    fn observe(&self) {
        if !crate::telemetry::collecting() {
            return;
        }
        let m = &self.model;
        let agents: Vec<&model::Agent> = m.agents.iter().filter(|(a, _)| self.live.contains_key(*a) && m.status(a).is_some()).map(|(_, a)| a).collect();
        crate::telemetry::observe(crate::telemetry::Observation {
            foreground: self.window_active,
            agents_working: agents.iter().filter(|a| a.word.as_deref() == Some("working")).count(),
            agents: agents.iter().map(|a| a.app.clone()).collect(),
            spaces: m.spaces.len(),
            tabs: m.spaces.iter().map(|p| p.tabs.len()).sum(),
            terminals: m.spaces.iter().flat_map(|p| &p.tabs).map(|c| model::addresses(&c.root).len()).sum(),
            layout: self.layout_name.clone(),
            mods: self.visible().1.into_iter().map(|(_, i)| i.name).collect(),
            theme: settings::get().theme.clone(),
            welcome: mods::shared("frame.welcomed").and_then(|v| v.as_str().map(str::to_owned)),
        });
    }

    /// After an update: unseen spotlights. Asked for: the pending range, or this version's notes.
    fn open_whats_new(&mut self, asked: bool, window: &mut Window, cx: &mut Context<Self>) {
        let notes = if asked { crate::update_notes::notes(crate::update::ready().as_deref()) } else { crate::update_notes::spotlights() };
        if notes.is_empty() {
            self.run("app.settings", json!({ "section": "updates" }), window, cx);
            return;
        }
        let viewport = window.viewport_size();
        let width = 880.0_f32.min((f32::from(viewport.width) / settings::zoom() - 24.0).max(1.0));
        let height = 760.0_f32.min((f32::from(viewport.height) / settings::zoom() - 24.0).max(1.0));
        let spec = json!({ "mod": "frame-whatsnew", "kind": "window", "width": width, "height": height, "props": { "notes": notes } });
        self.open_overlay(mods::new_overlay_id(), spec, window, cx);
    }

    fn open_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A window over the live app (nothing dims), centered and movable:
        // each step changes what's behind it, and a click beside it doesn't end it.
        let spec = json!({ "mod": "frame-welcome", "kind": "window", "width": 660, "height": 600 });
        self.open_overlay(mods::new_overlay_id(), spec, window, cx);
    }

    /// Tells the updater which core this is and who owns it (off the UI thread).
    fn note_core(core: &Arc<Core>) {
        let core = core.clone();
        std::thread::spawn(move || {
            if let Ok(s) = core.call("server.status", json!({})) {
                let text = |k: &str| s.get(k).and_then(Value::as_str).map(str::to_owned);
                crate::update::set_core(text("version").map(|v| v.trim_start_matches("hc ").to_owned()), text("installed_by"));
            }
        });
    }

    fn reconnected(&mut self, core: Arc<Core>, cx: &mut Context<Self>) {
        tracing::info!("reconnected to the core");
        self.core_generation += 1;
        self.documents_watching = false;
        for (machine, slot) in &mut self.documents {
            slot.available = false;
            slot.connected = machine.is_empty();
            slot.read_attempted = false;
            slot.pending = None;
            slot.blocked = false;
        }
        Self::note_core(&core);
        self.core = core.clone();
        self.publish(cx);
        for t in self.terms.values() {
            t.view.update(cx, |v, cx| v.reattach(core.clone(), cx));
        }
        cx.notify();
    }

    fn report(&self, what: &str, message: &str) {
        tracing::warn!("{what}.json not applied: {message}");
        let _ = std::fs::write(file(&format!("{what}.error")), format!("{what}.json was not applied: {message}\n"));
    }

    // ---- config files ------------------------------------------------------

    /// Changes settings.json from inside the app (the zoom keys). If the file
    /// is broken mid-edit, the change applies for now without touching it.
    fn write_person(&mut self, change: impl FnOnce(&mut settings::Person), window: &mut Window, cx: &mut Context<Self>) {
        let broken = settings::load_person().is_err();
        change(&mut self.person);
        if !broken {
            match settings::write_person(&self.person) {
                Ok(()) => {
                    self.watched.settings = None;
                    self.reload_config(window, cx);
                    return;
                }
                Err(e) => tracing::warn!("cannot write settings.json: {e}"),
            }
        }
        self.apply_look(window, cx);
    }

    fn shown_chrome(&self) -> &Node {
        self.feature_tree.as_ref().unwrap_or_else(|| self.option_projection.as_ref().map_or(&self.chrome, |projection| &projection.tree))
    }

    /// The mods that fill a layout slot: shown mods whose feature is on, by name.
    fn slot_mods(&self, slot: &str) -> Vec<(String, f32)> {
        self.folders
            .iter()
            .filter(|(name, f)| f.has_view && f.hint.slot.as_deref() == Some(slot) && crate::features::mod_enabled(name))
            .map(|(name, f)| (name.clone(), f.hint.slot_size.filter(|px| px.is_finite() && *px > 0.0).unwrap_or(mods::SLOT_SIZE)))
            .collect()
    }

    /// Records whether the block a mod copy fills has nothing to show. Only a block whose
    /// layout node says `hide_when_empty` goes away.
    fn set_section_empty(&mut self, copy: u64, empty: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slot) = self.copies.iter().find(|(_, c)| c.id == copy).map(|(slot, _)| slot.clone()) else { return };
        if !self.chrome.find(&slot).is_some_and(|n| n.hide_when_empty) {
            return;
        }
        let changed = if empty { self.empty_blocks.insert(slot) } else { self.empty_blocks.remove(&slot) };
        if changed {
            self.option_projection_dirty = true;
            self.sync(window, cx);
            cx.notify();
        }
    }

    fn set_section_height(&mut self, copy: u64, height: f32, cx: &mut Context<Self>) {
        let Some(slot) = self.copies.iter().find(|(_, c)| c.id == copy).map(|(slot, _)| slot.clone()) else { return };
        let old = self.section_content.borrow_mut().insert(slot, height);
        if old.is_none_or(|old| (old - height).abs() > 0.5) {
            cx.notify();
        }
    }

    fn hide_features(&self, tree: &Node) -> Option<Node> {
        let mod_off = |name: &str| !crate::features::mod_enabled(name);
        let node_off = |id: &str| !crate::features::node_enabled(id) || self.empty_blocks.contains(id);
        tree.hide_features(&mod_off, &node_off)
    }

    /// A node the person can't show because a disabled feature owns it or all
    /// it holds: shown, it would still be hidden.
    fn feature_hides(&self, id: &str) -> bool {
        let mut base = self.option_projection.as_ref().map_or(&self.chrome, |p| &p.tree).clone();
        let Some(node) = base.find_mut(id) else { return false };
        node.hidden = false;
        self.hide_features(&base).and_then(|t| t.find(id).map(|n| n.hidden)).unwrap_or(false)
    }

    fn chrome_mut(&mut self) -> &mut Node {
        self.option_projection_dirty = true;
        &mut self.chrome
    }

    fn refresh_option_projection(&mut self) -> bool {
        if !std::mem::take(&mut self.option_projection_dirty) {
            return false;
        }
        let next = self.chrome.project_options(
            &self.file_chrome,
            &self.chrome.resolve_options(&self.person.layouts[&self.layout_name]),
            |name| self.folders.get(name).is_some_and(|folder| folder.has_view),
        );
        let previous = self.option_projection.as_ref();
        let next_tree = next.as_ref();
        let effects_changed = crate::layout::Projection::effects_changed(previous, next_tree);
        let feature_tree = self.hide_features(next_tree.map_or(&self.chrome, |p| &p.tree));
        let slotted = feature_tree.as_ref().unwrap_or_else(|| next_tree.map_or(&self.chrome, |p| &p.tree)).expand_slots(&|slot| self.slot_mods(slot));
        let feature_tree = slotted.or(feature_tree);
        let changed = effects_changed || next_tree.map(|p| &p.tree) != previous.map(|p| &p.tree) || feature_tree != self.feature_tree;
        if effects_changed {
            // A terminal launched during sync must wait for the next measured context.
            let mut bounds = self.bounds.borrow_mut();
            for tree in [self.shown_chrome(), next.as_ref().map_or(&self.chrome, |p| &p.tree)] {
                for node in tree.walk().into_iter().filter(|node| matches!(node.content(), Some(Content::Context { .. }))) {
                    bounds.remove(&node.id);
                }
            }
            self.hidden_fit = Default::default();
        }
        self.option_projection = next;
        self.feature_tree = feature_tree;
        changed
    }

    fn option_binds(&self, id: &str, field: &str) -> bool {
        self.option_projection.as_ref().is_some_and(|projection| projection.binds(id, field))
    }

    /// Runs with the shown layout's look (its root node) at the person's zoom.
    fn apply_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_option_projection();
        // A layout's fonts arrive with its mod: added since the start, they load now.
        if settings::load_home_fonts(cx) {
            mods::note_fonts(cx);
        }
        let s = settings::Settings::compose(&self.person, &self.shown_chrome().look, self.system_dark);
        let problems = s.problems();
        if !problems.is_empty() {
            self.report_layout(&problems.join("; "));
        }
        if settings::set(s) {
            for term in self.terms.values() {
                term.view.read(cx).refresh_theme();
            }
            self.sync_terminal_padding(cx);
            mods::apply_theme(cx);
            self.refresh_mods(cx);
            window.refresh();
        }
    }

    fn read_config(&mut self, cx: &mut Context<Self>) -> (bool, bool) {
        let s_time = mtime(&settings::path());
        let settings_changed = s_time.is_none() || s_time != self.watched.settings;
        if settings_changed {
            let loaded = settings::load_person();
            crate::telemetry::set_setting(settings::telemetry_setting(&loaded));
            match loaded {
                Ok(p) => {
                    self.option_projection_dirty = true;
                    crate::launchers::publish(&p.launchers);
                    crate::views::publish(&p.views);
                    crate::drive_view::reader::publish(p.drive.reader);
                    self.person = p;
                    let _ = std::fs::remove_file(file("settings.error"));
                }
                Err(e) => self.report("settings", &e),
            }
            self.watched.settings = s_time;
        }
        let k_time = mtime(&crate::keys::path());
        if k_time.is_none() || k_time != self.watched.keys {
            match crate::keys::load(cx) {
                Ok(bindings) => {
                    crate::keys::install(bindings, cx);
                    let _ = std::fs::remove_file(file("keys.error"));
                }
                Err(e) => {
                    self.report("keys", &e);
                    if self.watched.keys.is_none() {
                        crate::keys::install(vec![], cx);
                    }
                }
            }
            self.watched.keys = mtime(&crate::keys::path());
        }
        let p_time = mtime(&crate::programs::path());
        let programs_changed = p_time != self.watched.programs;
        if programs_changed {
            match crate::programs::load() {
                Ok(()) => {
                    let _ = std::fs::remove_file(file("programs.error"));
                }
                Err(e) => self.report("programs", &e),
            }
            self.watched.programs = p_time;
        }
        let f_time = mtime(&crate::features::path());
        if f_time.is_none() || f_time != self.watched.features {
            // A first read publishes even when the file is broken: mods must
            // see the defaults the window runs with.
            let first = self.watched.features.is_none();
            match crate::features::load() {
                Ok(changed) => {
                    let _ = std::fs::remove_file(file("features.error"));
                    if changed || first {
                        self.features_changed();
                    }
                }
                Err(e) => {
                    self.report("features", &e);
                    if first {
                        self.features_changed();
                    }
                }
            }
            self.watched.features = mtime(&crate::features::path());
        }
        (settings_changed || std::mem::take(&mut self.features_dirty), programs_changed)
    }

    /// An agent used a feature (the daemon client will call this when, say, a
    /// task is made with `ktrl`). When it's off, offer to turn it on, once per
    /// run so a busy agent doesn't keep asking.
    pub(crate) fn feature_used(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::features::registry().iter().any(|f| f.id == id) {
            return self.fail(format!("{id:?} is not a feature"));
        }
        if crate::features::enabled(id) || !self.feature_offers.insert(id.to_owned()) {
            return;
        }
        let title = crate::features::title(id);
        let detail = format!("An agent used {title}, which is turned off. Turn it on to see it here?");
        self.ask(&format!("Turn on {title}?"), &detail, "Turn on", "feature.set", json!({ "id": id, "enabled": true }), window, cx);
    }

    /// Mods that name their feature, or declare view kinds, in mod.json.
    /// Returns whether that changed.
    fn sync_feature_owners(&self) -> bool {
        let owners = self.folders.iter()
            .filter_map(|(name, found)| Some((name.clone(), found.hint.feature.clone()?)))
            .collect();
        let views = self.folders.iter()
            .filter(|(_, found)| found.has_view)
            .flat_map(|(name, found)| found.hint.views.iter().map(|v| crate::features::SessionView { mod_name: Some(name.clone()), view: String::new(), ..v.clone() }))
            .collect();
        let page_groups = self.folders.iter()
            .flat_map(|(_, found)| found.hint.pages.iter().filter_map(|p| Some((p.layout.clone(), p.group.clone()?))))
            .collect();
        let owners_changed = crate::features::set_manifest_owners(owners);
        let groups_changed = crate::features::set_mod_page_groups(page_groups);
        crate::features::set_mod_views(views) || owners_changed || groups_changed
    }

    /// What's shown follows the features that are on: the layout is projected
    /// again and mods see the new list.
    fn features_changed(&mut self) {
        self.option_projection_dirty = true;
        self.features_dirty = true;
        mods::publish_features(crate::features::snapshot());
    }

    fn reload_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (settings_changed, programs_changed) = self.read_config(cx);
        if !crate::features::layout_enabled(&self.layout_name) {
            self.switch_layout(Some(&start_layout(None)), window, cx);
        }
        if settings_changed {
            let changed = self.refresh_option_projection();
            self.apply_look(window, cx);
            if changed {
                self.reset_divider_interaction();
                self.sync(window, cx);
            } else if self.publish_layout_options() {
                self.refresh_snapshot_mods(cx);
            }
            // features() readers, when only features changed.
            self.refresh_snapshot_mods(cx);
        }
        if programs_changed {
            self.publish(cx);
        }
    }

    fn load_initial_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<(String, Vec<String>)> {
        // The start page and the page tabs depend on which features are on:
        // read features.json before either, or the tabs of features that are
        // on look gone and are parked off the bar. read_config reads it again
        // and reports a broken file.
        let _ = crate::features::load();
        let saved = mods::shared("layout").and_then(|v| v.as_str().map(str::to_owned)).filter(|n| layout_path(n).exists());
        let name = start_layout(saved.as_deref());
        // A layout whose mods are gone starts on Ktrlr's instead of a wall of errors.
        let gone = missing_mods(&name);
        let name_shown = if gone.is_empty() { name.clone() } else { "main".to_owned() };
        self.load_layout(&name_shown);
        self.show_page_tab(&name_shown, window, cx);
        // Prepare the look without mounting mods. The first sync uses these
        // options and the saved clicks on the selected layout.
        self.sync_feature_owners();
        self.read_config(cx);
        self.apply_look(window, cx);
        (!gone.is_empty()).then_some((name, gone))
    }

    fn reset_divider_interaction(&mut self) {
        self.drag = None;
        self.divider_hover.clear();
        // Recheck hover under a stationary pointer even if the new tree reuses node ids.
        self.divider_hover_epoch += 1;
    }

    /// Makes `name` the shown layout (its file, or its default if missing or
    /// broken), with the person's clicks on it.
    fn load_layout(&mut self, name: &str) {
        self.reset_divider_interaction();
        self.layout_name = name.to_owned();
        self.state_key = state_key(name, &crate::pages::load(&crate::pages::kinds()));
        self.failed_link_enrollments.clear();
        self.written_layout.clear();
        let mut from_file = false;
        // A file that's there but broken or unreadable is shown as shipped for
        // now and never written to (nor its clicks) until it's fixed.
        self.layout_file_ok = true;
        let mut chrome = match std::fs::read_to_string(layout_path(name)) {
            Ok(text) => match serde_json::from_str::<Node>(&text) {
                Ok(n) => {
                    self.written_layout = text;
                    from_file = true;
                    self.report_skipped_layout_options(&n);
                    n
                }
                Err(e) => {
                    self.report_layout(&e.to_string());
                    self.layout_file_ok = false;
                    default_layout(name)
                }
            },
            Err(e) => {
                self.layout_file_ok = e.kind() == std::io::ErrorKind::NotFound;
                default_layout(name)
            }
        };
        if from_file {
            self.keep_ids(&mut chrome);
        } else {
            fill_ids(&mut chrome, &mut self.model);
        }
        self.file_chrome = chrome.clone();
        let mut state = read_tab_state(&self.state_key, name);
        if self.layout_file_ok {
            // Clicks on fields the file changed since (an edit while the app
            // was closed or another layout showed, an update) give way.
            state.forget_since_saved(&chrome);
        }
        self.picked_theme = state.theme.clone();
        state.apply(&mut chrome);
        *self.chrome_mut() = chrome;
        self.refresh_option_projection();
        self.written_state.clear();
        if self.layout_file_ok {
            self.write_state(&state);
        }
        mods::set_shared("layout".into(), json!(name));
    }

    fn report_skipped_layout_options(&self, layout: &Node) {
        let path = file("layout.error");
        let skipped: Vec<_> = layout.skipped_options().collect();
        if skipped.is_empty() {
            let _ = std::fs::remove_file(path);
        } else {
            let message = format!("layouts/{}.json: {}\n", self.layout_name, skipped.join("; "));
            tracing::warn!("{}", message.trim_end());
            let _ = std::fs::write(path, message);
        }
    }

    fn report_layout(&self, message: &str) {
        let name = &self.layout_name;
        tracing::warn!("layouts/{name}.json not applied: {message}");
        let _ = std::fs::write(file("layout.error"), format!("layouts/{name}.json was not applied: {message}\n"));
    }

    /// The view blocks of `kind` (id and props): the panes of every tab and the
    /// blocks of every overlay layout. Each view kind's entities come from here,
    /// so a view block works wherever a layout can put one.
    fn view_blocks(&self, kind: &str) -> Vec<(String, Value)> {
        let in_tabs = self.model.tabs().flat_map(|t| t.root.panes());
        let in_overlays = self.overlays.iter().filter_map(|o| o.layout.as_ref()).flat_map(Node::panes);
        in_tabs
            .chain(in_overlays)
            .filter_map(|n| match n.content() {
                Some(Content::View { view, props }) if view == kind => Some((n.id.clone(), props.clone())),
                _ => None,
            })
            .collect()
    }

    /// Gives each tasks pane in a tab its own tasks view, scoped as its props
    /// say, and drops the views of panes that are gone.
    fn sync_pane_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panes = self.view_blocks(crate::tasks_view::VIEW);
        self.pane_views.retain(|id, _| panes.iter().any(|(p, _)| p == id));
        for (pane, props) in panes {
            if self.pane_views.contains_key(&pane) {
                continue;
            }
            let scope = props["scope"].as_str().map(str::to_owned);
            let view = Self::new_tasks_view("pane", window, cx);
            if scope.is_some() {
                view.update(cx, |v, cx| v.show(None, scope, false, window, cx));
            }
            self.pane_views.insert(pane, view);
        }
        let runs: Vec<(String, String)> = self.view_blocks(crate::run_view::VIEW).into_iter().filter_map(|(id, props)| Some((id, props["run"].as_str()?.to_owned()))).collect();
        self.run_views.retain(|id, _| runs.iter().any(|(p, _)| p == id));
        for (pane, run) in runs {
            if self.run_views.contains_key(&pane) {
                continue;
            }
            let view = cx.new(|cx| crate::run_view::RunView::new(run, cx));
            let subscription = cx.subscribe_in(&view, window, |this, view, event: &crate::run_view::RunViewEvent, window, cx| {
                let id = view.read(cx).run_id().to_owned();
                let name = match event {
                    crate::run_view::RunViewEvent::Cancel => "run.cancel",
                    crate::run_view::RunViewEvent::Retry => "run.retry",
                };
                this.run(name, json!({ "id": id }), window, cx);
            });
            self.run_views.insert(pane, (view, subscription));
        }
        let diffs = self.view_blocks(crate::diff_view::VIEW);
        self.diff_views.retain(|id, _| diffs.iter().any(|(p, _)| p == id));
        for (pane, props) in diffs {
            if self.diff_views.contains_key(&pane) {
                continue;
            }
            let source: std::sync::Arc<dyn crate::diff_view::data::DiffSource> = if cfg!(test) { std::sync::Arc::new(crate::diff_view::data::NoDaemon) } else { std::sync::Arc::new(crate::diff_view::data::DaemonSource) };
            let view = cx.new(|cx| crate::diff_view::DiffView::from_props(&props, source, window, cx));
            let subscription = cx.subscribe_in(&view, window, |this, view, event: &crate::diff_view::DiffEvent, window, cx| {
                match event {
                    crate::diff_view::DiffEvent::Keep(key, value) => {
                        let Some(pane) = this.diff_views.iter().find(|(_, (v, _))| v == view).map(|(pane, _)| pane.clone()) else { return };
                        this.keep_diff_prop(&pane, key, value.clone(), window, cx);
                    }
                    crate::diff_view::DiffEvent::Toast(notification) => {
                        this.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx);
                    }
                    crate::diff_view::DiffEvent::Run(name, args) => {
                        let Some(pane) = this.diff_views.iter().find(|(_, (v, _))| v == view).map(|(pane, _)| pane.clone()) else { return };
                        let mut args = args.clone();
                        args["pane"] = json!(pane);
                        this.run(name, args, window, cx);
                    }
                }
            });
            self.diff_views.insert(pane, (view, subscription));
        }
        let workspaces = self.view_blocks(crate::workspace_view::VIEW);
        self.workspace_views.retain(|id, _| workspaces.iter().any(|(p, _)| p == id));
        for (pane, props) in workspaces {
            if self.workspace_views.contains_key(&pane) {
                continue;
            }
            let target = crate::workspace_view::Target::from_props(&props);
            let backend: std::sync::Arc<dyn crate::workspace_view::Backend> = if cfg!(test) { std::sync::Arc::new(crate::workspace_view::NoDaemon) } else { std::sync::Arc::new(crate::workspace_view::DaemonBackend) };
            let view = cx.new(|cx| crate::workspace_view::WorkspaceView::new(backend, target, window, cx));
            let subscription = cx.subscribe_in(&view, window, move |this, view, event: &crate::workspace_view::WorkspaceViewEvent, window, cx| {
                let pane = this.workspace_views.iter().find(|(_, (v, _))| v == view).map(|(pane, _)| pane.clone());
                match event {
                    crate::workspace_view::WorkspaceViewEvent::Changed { id, name } => {
                        if let Some(pane) = pane {
                            this.workspace_changed(&pane, id, name, window, cx);
                        }
                    }
                    crate::workspace_view::WorkspaceViewEvent::Delete(id) => this.run("workspace.delete", json!({ "id": id }), window, cx),
                }
            });
            self.workspace_views.insert(pane, (view, subscription));
        }
        self.sync_drive_views(window, cx);
        self.sync_diagram_views(window, cx);
        self.sync_inbox(window, cx);
    }

    /// The inbox panel exists while the feature is on, and each inbox pane in a tab gets its own view.
    fn sync_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::inbox_view::{InboxView, InboxViewEvent, panel::{InboxPanel, PanelEvent}};
        if !crate::features::enabled("inbox") {
            self.inbox_panel = None;
        } else if self.inbox_panel.is_none() {
            let panel = cx.new(InboxPanel::new);
            let opened = cx.subscribe_in(&panel, window, |this, _, event: &PanelEvent, window, cx| {
                let PanelEvent::Open { inbox } = event;
                this.run("inbox.open", json!({ "inbox": inbox }), window, cx);
            });
            let redraw = cx.observe(&panel, |_, _, cx| cx.notify());
            self.inbox_panel = Some((panel, vec![opened, redraw]));
        }
        let panes = self.view_blocks(crate::inbox_view::VIEW);
        self.inbox_views.retain(|id, _| panes.iter().any(|(p, _)| p == id));
        for (pane, props) in panes {
            if self.inbox_views.contains_key(&pane) {
                continue;
            }
            let view = cx.new(|cx| InboxView::from_props(&props, cx));
            let subscription = cx.subscribe_in(&view, window, |this, view, _: &InboxViewEvent, window, cx| {
                let inbox = view.read_with(cx, |v, _| v.inbox().to_owned());
                this.run("inbox.refresh", json!({ "inbox": inbox }), window, cx);
            });
            self.inbox_views.insert(pane, (view, subscription));
        }
    }

    /// The inbox's tab: the one that shows it already, else a new tab in the shown space. It goes around `view_content`, as the
    /// workspace editor does, because the kind is for its own commands and fits no space.
    fn open_inbox(&mut self, inbox: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let kind = crate::inbox_view::VIEW;
        crate::inbox_view::check_inbox(inbox)?;
        let shown = self.model.tabs().find_map(|t| {
            let pane = t.root.panes().into_iter().find(|n| matches!(n.content(), Some(Content::View { view, props }) if view == kind && props["inbox"] == inbox))?;
            Some((t.id.clone(), pane.id.clone()))
        });
        if let Some((panel, _)) = &self.inbox_panel {
            panel.update(cx, |p, cx| p.select(Some(inbox.to_owned()), cx));
        }
        if let Some((tab, pane)) = shown {
            self.model.select_tab(&tab);
            return Ok(json!({ "tab": tab, "pane": pane }));
        }
        let name = self.inbox_panel.as_ref().and_then(|(p, _)| p.read(cx).title_of(inbox)).unwrap_or_else(|| inbox.rsplit('/').next().unwrap_or(inbox).to_owned());
        let space = self.tab_target(None)?;
        let space_machine = self.machine_of(&space);
        self.require_document(space_machine.as_deref())?;
        let (tab, pane) = (self.model.fresh_id_on("tb", space_machine.as_deref()), self.model.fresh_id_on("p", space_machine.as_deref()));
        let content = Content::View { view: kind.to_owned(), props: json!({ "inbox": inbox }) };
        let folder = self.folder_for(&space);
        if !self.model.place_tab(&space, Tab::with_pane(&tab, &name, Node::block(pane.clone(), content)), &folder, true) {
            return Err(format!("cannot open the inbox in {space:?}"));
        }
        self.sync_pane_views(window, cx);
        Ok(json!({ "space": space, "tab": tab, "pane": pane }))
    }

    /// Swaps the Code sidebar between the sessions' sections and the inbox section alone. `inbox`: None flips.
    fn swap_inbox_panel(&mut self, inbox: Option<bool>, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let sections = self.sidebar_sections();
        if !sections.iter().any(|(id, _)| id == crate::inbox_view::SECTION) {
            return Err("this page's sidebar has no inbox section".to_owned());
        }
        let shown: Vec<String> = sections.iter().filter(|(_, on)| *on).map(|(id, _)| id.clone()).collect();
        let showing = shown == [crate::inbox_view::SECTION];
        let want = inbox.unwrap_or(!showing);
        if want != showing {
            let tab = self.code_page().unwrap_or_default();
            if want {
                self.sections_before_inbox.insert(tab, shown);
                self.show_sections(&[crate::inbox_view::SECTION.to_owned()], window, cx);
            } else {
                let back = self.sections_before_inbox.remove(&tab).filter(|s| !s.is_empty()).unwrap_or_else(|| sections.iter().map(|(id, _)| id.clone()).filter(|id| id != crate::inbox_view::SECTION).collect());
                self.show_sections(&back, window, cx);
            }
        }
        Ok(json!({ "panel": if want { "inbox" } else { "sessions" } }))
    }

    fn sync_diagram_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::drive_view::mermaid::view::{DiagramView, DiagramViewEvent, VIEW};
        let blocks = self.view_blocks(VIEW);
        self.diagram_views.retain(|id, _| blocks.iter().any(|(b, _)| b == id));
        for (block, props) in blocks {
            if self.diagram_views.contains_key(&block) {
                continue;
            }
            let view = cx.new(|_| DiagramView::from_props(&props));
            let subscription = cx.subscribe_in(&view, window, |this, view, _: &DiagramViewEvent, window, cx| {
                let Some(block) = this.diagram_views.iter().find(|(_, (v, _))| v == view).map(|(block, _)| block.clone()) else { return };
                let overlay = this.overlays.iter().find(|o| o.layout.as_ref().is_some_and(|l| l.panes().iter().any(|n| n.id == block))).map(|o| o.id.clone());
                if let Some(id) = overlay {
                    this.close_overlay(&id, window, cx);
                }
            });
            self.diagram_views.insert(block, (view, subscription));
        }
    }

    fn drive_backend() -> std::sync::Arc<dyn crate::drive_view::Backend> {
        if cfg!(test) { std::sync::Arc::new(crate::drive_view::NoDaemon) } else { std::sync::Arc::new(crate::drive_view::DaemonBackend) }
    }

    fn sync_drive_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_drive = |n: &Node| matches!(n.content(), Some(Content::View { view, .. }) if view == crate::drive_view::VIEW);
        let panes = self.view_blocks(crate::drive_view::VIEW);
        self.drive_views.retain(|id, _| panes.iter().any(|(p, _)| p == id));
        for (pane, props) in panes {
            if self.drive_views.contains_key(&pane) {
                continue;
            }
            let view = cx.new(|cx| crate::drive_view::DriveView::new(Self::drive_backend(), &props, window, cx));
            let subscription = cx.subscribe_in(&view, window, |this, view, event: &crate::drive_view::DriveEvent, window, cx| {
                let Some(pane) = this.drive_views.iter().find(|(_, (v, _))| v == view).map(|(pane, _)| pane.clone()) else { return };
                match event {
                    crate::drive_view::DriveEvent::Opened { project, path, title } => this.drive_pane_opened(&pane, project, path.as_deref(), title.as_deref(), window, cx),
                    crate::drive_view::DriveEvent::Gone { .. } => this.drive_document_gone(&pane, window, cx),
                    crate::drive_view::DriveEvent::Focused => this.take_pane_focus(&pane, cx),
                    crate::drive_view::DriveEvent::ShowDiagram { index, source } => this.show_diagram(&pane, view, *index, Some(source.clone()), window, cx),
                    crate::drive_view::DriveEvent::Run { name, args } => this.drive_view_runs(&pane, name, args, window, cx),
                    crate::drive_view::DriveEvent::Notice { title, body, error } => this.drive_view_notice(title, body, *error, window, cx),
                    crate::drive_view::DriveEvent::Toast(notification) => this.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx),
                }
            });
            self.drive_views.insert(pane, (view, subscription));
        }
        if self.drive_page.is_none() && self.shown_chrome().visible_blocks().iter().any(|n| is_drive(n)) {
            self.ensure_drive_page(window, cx);
        }
    }

    fn ensure_drive_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<crate::drive_view::DriveView> {
        if let Some((view, _)) = &self.drive_page {
            return view.clone();
        }
        let view = cx.new(|cx| crate::drive_view::DriveView::new(Self::drive_backend(), &Value::Null, window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, view, event: &crate::drive_view::DriveEvent, window, cx| {
            match event {
                crate::drive_view::DriveEvent::ShowDiagram { index, source } => this.show_diagram(DRIVE_PAGE, view, *index, Some(source.clone()), window, cx),
                crate::drive_view::DriveEvent::Run { name, args } => this.drive_view_runs(DRIVE_PAGE, name, args, window, cx),
                crate::drive_view::DriveEvent::Notice { title, body, error } => this.drive_view_notice(title, body, *error, window, cx),
                crate::drive_view::DriveEvent::Toast(notification) => this.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx),
                _ => {}
            }
        });
        self.drive_page = Some((view.clone(), subscription));
        view
    }

    /// The dialog a Drive view has open, for the window root: the shared shell fills its parent with a scrim, so
    /// drawn inside the pane it would dim only the pane. A person opens one at a time; a view on screen wins.
    fn drive_dialog(&self, cx: &App) -> Option<AnyView> {
        let all = self.drive_views.values().chain(&self.drive_page).map(|(view, _)| view.clone());
        self.drive_views_on_screen().into_iter().chain(all).find_map(|view| view.read(cx).open_dialog())
    }

    /// The Drive views that are on screen: the open tab's Drive panes, then the Drive page when its block is shown.
    fn drive_views_on_screen(&self) -> Vec<Entity<crate::drive_view::DriveView>> {
        let in_tab = self.model.active_tab().into_iter().flat_map(|t| t.root.panes());
        let in_overlays = self.overlays.iter().filter_map(|o| o.layout.as_ref()).flat_map(Node::visible_blocks);
        let panes = in_tab.chain(in_overlays).filter_map(|n| self.drive_views.get(&n.id).map(|(view, _)| view.clone()));
        let page = self.drive_page.iter().filter(|_| self.shown_chrome().visible_blocks().iter().any(|n| matches!(n.content(), Some(Content::View { view, .. }) if view == crate::drive_view::VIEW))).map(|(view, _)| view.clone());
        panes.chain(page).collect()
    }

    /// `drive.snapshot`: a PNG of an HTML document's page in a Drive pane. `done` runs once the file is written, or at once with why not.
    fn drive_snapshot(&mut self, args: &Value, cx: &mut Context<Self>, done: DriveReply) {
        let out = match Self::arg(args, "out").map(std::path::PathBuf::from) {
            Some(out) if out.is_absolute() && out.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) => out,
            _ => return done(Err("drive.snapshot needs out: an absolute path ending in .png".to_owned())),
        };
        let view = match Self::arg(args, "pane") {
            Some(pane) => match self.drive_views.get(pane) {
                Some((view, _)) => Some(view.clone()),
                None => return done(Err(format!("no Drive pane {pane:?}"))),
            },
            None => self.drive_views_on_screen().into_iter().find(|view| view.read(cx).shows_web_view()),
        };
        let Some(view) = view else { return done(Err("no HTML document on screen".to_owned())) };
        let written = out.display().to_string();
        view.update(cx, |view, cx| view.snapshot(out, cx, Box::new(move |result| done(result.map(|()| json!({ "snapshot": written }))))));
    }

    /// A Drive view's menu asks for a command, which runs for the person in that view.
    fn drive_view_runs(&mut self, pane: &str, name: &str, args: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let mut args = args.clone();
        args["pane"] = json!(pane);
        self.run(name, args, window, cx);
    }

    fn drive_view_notice(&mut self, title: &str, body: &str, error: bool, window: &mut Window, cx: &mut Context<Self>) {
        if error {
            self.notice_error(title, body, window, cx);
        } else {
            self.layout_notice(title, body, window, cx);
        }
    }

    /// The Drive view, project and explicit path a `drive.*` command means. `pane` is a pane id or `page`; without it the
    /// first Drive view on screen. The project defaults to the one the view shows; the path is only what the caller gave,
    /// since each command has its own default.
    fn drive_target(&self, args: &Value, cx: &App) -> Result<(Entity<crate::drive_view::DriveView>, String, Option<String>), String> {
        let view = match Self::arg(args, "pane") {
            Some(DRIVE_PAGE) => self.drive_page.as_ref().map(|(view, _)| view.clone()).ok_or("the Drive page is not open")?,
            Some(pane) => self.drive_views.get(pane).map(|(view, _)| view.clone()).ok_or_else(|| format!("no Drive pane {pane:?}"))?,
            None => self.drive_views_on_screen().into_iter().next().ok_or("no Drive view on screen")?,
        };
        let project = Self::owned(args, "project").or_else(|| view.read(cx).project().map(str::to_owned)).ok_or("the Drive view shows no project: pass project (see drive.projects)")?;
        Ok((view, project, Self::owned(args, "path")))
    }

    fn drive_pane_id(&self, view: &Entity<crate::drive_view::DriveView>) -> String {
        self.drive_views.iter().find(|(_, (v, _))| v == view).map_or_else(|| DRIVE_PAGE.to_owned(), |(pane, _)| pane.clone())
    }

    /// `drive.reveal` and `drive.copy_path`: the item (default: the open document, else the project folder) as a path.
    fn drive_path_command(&mut self, name: &str, args: &Value, cx: &mut Context<Self>) -> Result<Value, String> {
        let (view, project, path) = self.drive_target(args, cx)?;
        let path = path.or_else(|| view.read(cx).open_document().map(str::to_owned)).unwrap_or_default();
        if name == "drive.reveal" {
            view.read(cx).reveal(&project, &path)
        } else {
            view.update(cx, |view, cx| view.copy_path(&project, &path, cx))
        }
    }

    /// The Drive commands that answer after a call: `done` gets the reply once, now or when the daemon has answered.
    /// A person's call with the name missing opens the dialog and answers `{ asked }`; `drive.delete` asks first.
    fn drive_command(&mut self, name: &str, args: &Value, person: bool, toast: bool, done: DriveReply, window: &mut Window, cx: &mut Context<Self>) {
        if name == "drive.snapshot" {
            return self.drive_snapshot(args, cx, done);
        }
        let (view, project, path) = match self.drive_target(args, cx) {
            Ok(target) => target,
            Err(e) => return done(Err(e)),
        };
        let open_path = path.clone().or_else(|| view.read(cx).open_document().map(str::to_owned));
        let shows = view.read(cx).project() == Some(project.as_str());
        match name {
            "drive.mkdir" => match path {
                Some(path) => view.update(cx, |view, cx| view.make_folder(project, path, done, toast, window, cx)),
                None if person && shows => {
                    view.update(cx, |view, cx| view.open_new_folder(Self::owned(args, "in"), window, cx));
                    done(Ok(json!({ "asked": "name" })));
                }
                None if person => done(Err("the pane shows another project: leave project out to be asked for a name".to_owned())),
                None => done(Err("drive.mkdir needs path: the folder to make, like plans/new".to_owned())),
            },
            "drive.rename" => {
                let Some(path) = open_path else { return done(Err("drive.rename needs path: no document is open".to_owned())) };
                match Self::owned(args, "name") {
                    Some(new_name) => view.update(cx, |view, cx| view.rename(project, path, new_name, done, toast, window, cx)),
                    None if person && shows => {
                        view.update(cx, |view, cx| view.open_rename(path, window, cx));
                        done(Ok(json!({ "asked": "name" })));
                    }
                    None if person => done(Err("the pane shows another project: leave project out to be asked for a name".to_owned())),
                    None => done(Err("drive.rename needs name".to_owned())),
                }
            }
            "drive.move" => {
                let Some(path) = open_path.filter(|p| !p.is_empty()) else { return done(Err("drive.move needs path: no document is open".to_owned())) };
                match Self::owned(args, "to") {
                    Some(to) => view.update(cx, |view, cx| view.move_to(project, path, to, done, toast, window, cx)),
                    None if person && shows => {
                        view.update(cx, |view, cx| view.open_move(path, window, cx));
                        done(Ok(json!({ "asked": "folder" })));
                    }
                    None if person => done(Err("the pane shows another project: leave project out to be asked for a folder".to_owned())),
                    None => done(Err("drive.move needs to: the new path, including the name".to_owned())),
                }
            }
            "drive.send" => {
                let Some(path) = open_path.filter(|p| !p.is_empty()) else { return done(Err("drive.send needs path: no document is open".to_owned())) };
                if view.read(cx).is_folder(&path) {
                    return done(Err(format!("drive.send sends a document: {path} is a folder")));
                }
                match Self::owned(args, "session") {
                    Some(session) => view.update(cx, |view, cx| view.send(project, path, session, done, toast, window, cx)),
                    None if person && shows => {
                        view.update(cx, |view, cx| view.open_send(path, window, cx));
                        done(Ok(json!({ "asked": "session" })));
                    }
                    None if person => done(Err("the pane shows another project: leave project out to be asked for a session".to_owned())),
                    None => done(Err("drive.send needs session: the agent to send to".to_owned())),
                }
            }
            "drive.comment" => {
                let text = Self::owned(args, "text");
                if person && text.is_none() && !shows {
                    return done(Err("the pane shows another project: leave project out to be asked for a comment".to_owned()));
                }
                view.update(cx, |view, cx| view.comment_command(project, path, text, Self::owned(args, "quote"), person, done, toast, window, cx));
            }
            "drive.send_comments" => {
                if person && Self::owned(args, "session").is_none() && !shows {
                    return done(Err("the pane shows another project: leave project out to be asked for a session".to_owned()));
                }
                view.update(cx, |view, cx| view.send_comments_command(project, path, Self::owned(args, "session"), person, done, toast, window, cx));
            }
            "drive.delete" => {
                let Some(path) = open_path.filter(|p| !p.is_empty()) else { return done(Err("drive.delete needs path: no document is open".to_owned())) };
                if person && args.get("confirmed").and_then(Value::as_bool) != Some(true) {
                    let (title, detail) = if view.read(cx).is_folder(&path) {
                        ("Delete folder", format!("Delete the empty folder {path}? It is removed for every chat and session that shares this project."))
                    } else {
                        ("Delete document", format!("Delete {path}? The file is removed for every chat and session that shares this project. This cannot be undone."))
                    };
                    let again = json!({ "pane": self.drive_pane_id(&view), "project": project, "path": path, "confirmed": true });
                    self.ask(title, &detail, title, "drive.delete", again, window, cx);
                    return done(Ok(json!({ "asked": "confirm" })));
                }
                view.update(cx, |view, cx| view.delete(project, path, done, toast, window, cx));
            }
            _ => done(Err(format!("{name} is not a Drive write command"))),
        }
    }

    /// The Drive view a diagram command means: `pane`, else the first Drive view on screen that shows a Markdown document.
    fn markdown_drive_view(&self, args: &Value, cx: &App) -> Result<Entity<crate::drive_view::DriveView>, String> {
        match Self::arg(args, "pane") {
            Some(pane) => self.drive_views.get(pane).map(|(view, _)| view.clone()).ok_or_else(|| format!("no Drive pane {pane:?}")),
            None => self.drive_views_on_screen().into_iter().find(|view| view.read(cx).shows_markdown()).ok_or_else(|| "no Markdown document on screen".to_owned()),
        }
    }

    /// `drive.diagram`: a document's `index`-th diagram full screen.
    fn drive_diagram(&mut self, args: &Value, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let index = args.get("index").and_then(Value::as_u64).ok_or("drive.diagram needs index: the diagram's number from 0 (see drive.diagrams)")? as usize;
        let view = self.markdown_drive_view(args, cx)?;
        let pane = self.drive_views.iter().find(|(_, (v, _))| *v == view).map_or_else(|| DRIVE_PAGE.to_owned(), |(pane, _)| pane.clone());
        let overlay = self.open_diagram(&pane, &view, index, None, window, cx)?;
        Ok(json!({ "overlay": overlay }))
    }

    /// A Drive view's card asked for full screen.
    fn show_diagram(&mut self, pane: &str, view: &Entity<crate::drive_view::DriveView>, index: usize, source: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = self.open_diagram(pane, view, index, source, window, cx) {
            tracing::warn!("full screen diagram: {error}");
        }
    }

    fn open_diagram(&mut self, pane: &str, view: &Entity<crate::drive_view::DriveView>, index: usize, source: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Result<String, String> {
        let props = view.read(cx).diagram_props(index, source)?;
        Ok(self.open_diagram_overlay(pane, props, window, cx))
    }

    /// Opens a modal overlay holding one `diagram` view block with `props`, replacing the one open for the same pane and diagram. Answers the overlay's id.
    fn open_diagram_overlay(&mut self, pane: &str, props: Value, window: &mut Window, cx: &mut Context<Self>) -> String {
        let id = format!("diagram:{pane}:{}", props["index"].as_u64().unwrap_or(0));
        self.remove_overlay(&id, window, cx);
        let spec = json!({ "kind": "dialog", "width": 0.94, "height": 0.94, "layout": { "type": "block", "content": { "view": crate::drive_view::mermaid::view::VIEW, "props": props } } });
        self.open_overlay(id.clone(), spec, window, cx);
        id
    }

    /// `drive.diagrams`: the Mermaid fences of a Drive pane's Markdown document, and with `out` their SVG files.
    fn drive_diagrams(&mut self, args: &Value, cx: &mut Context<Self>) -> Result<Value, String> {
        let out = match Self::arg(args, "out").map(std::path::PathBuf::from) {
            Some(out) if !out.is_absolute() => {
                return Err("drive.diagrams needs out to be an absolute folder".to_owned());
            }
            out => out,
        };
        let view = self.markdown_drive_view(args, cx)?;
        let (report, svgs) = view.update(cx, |view, cx| view.diagrams(cx))?;
        if let Some(out) = out {
            write_diagram_files(&out, &svgs)?;
        }
        Ok(report)
    }

    /// A Drive pane opened a document: the pane names it, so a restart reopens it, and its tab takes the document's title.
    fn drive_pane_opened(&mut self, pane: &str, project: &str, path: Option<&str>, title: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.model.tab_of(pane).map(|t| t.id.clone()) else { return };
        let Some(tab) = self.model.tab_mut(&tab) else { return };
        let Some(props) = tab.root.find_mut(pane).and_then(Node::view_props_mut) else { return };
        let name = title.unwrap_or("Drive");
        // Props the view does not own, like `document`, stay: only the project and path follow the view.
        let mut want = if props.is_object() { props.clone() } else { json!({}) };
        want["project"] = json!(project);
        want["path"] = json!(path);
        if *props == want && tab.name == name {
            return;
        }
        *props = want;
        tab.name = name.to_owned();
        self.flush_documents(false, window, cx);
        self.publish_model(cx);
        cx.notify();
    }

    /// A Drive pane's document no longer exists. A pane that `drive.show` made for the document closes with it; a
    /// pane the person browses in stays on its tree, which the view has already cleared.
    fn drive_document_gone(&mut self, pane: &str, window: &mut Window, cx: &mut Context<Self>) {
        let made_for_document = self.model.tab_of(pane).and_then(|t| t.root.find(pane)).and_then(Node::content).is_some_and(|c| matches!(c, Content::View { props, .. } if props["document"] == true));
        if made_for_document {
            self.run("pane.close", json!({ "pane": pane }), window, cx);
        }
    }

    /// A workspace pane made or renamed its workspace: the pane now names it, so a restart reopens the editor on it, and its tab carries its name.
    fn workspace_changed(&mut self, pane: &str, id: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.model.tab_of(pane).map(|t| t.id.clone()) else { return };
        let Some(tab) = self.model.tab_mut(&tab) else { return };
        if let Some(props) = tab.root.find_mut(pane).and_then(Node::view_props_mut) {
            if !props.is_object() {
                *props = json!({});
            }
            props["workspace"] = json!(id);
            props.as_object_mut().map(|p| (p.remove("existing"), p.remove("machine")));
        }
        if !name.is_empty() {
            tab.name = name.to_owned();
        }
        self.flush_documents(false, window, cx);
        self.publish_model(cx);
        cx.notify();
    }

    /// The editor's tab for a workspace: the one that shows it already, else a new tab in the shown space. `None` opens the create form.
    fn open_workspace(&mut self, workspace: Option<&str>, props: Value, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let kind = crate::workspace_view::VIEW;
        if let Some(id) = workspace {
            let shown = self.model.tabs().find_map(|t| {
                let pane = t.root.panes().into_iter().find(|n| matches!(n.content(), Some(Content::View { view, props }) if view == kind && props["workspace"] == id))?;
                Some((t.id.clone(), pane.id.clone()))
            });
            if let Some((tab, pane)) = shown {
                self.model.select_tab(&tab);
                return Ok(json!({ "tab": tab, "pane": pane }));
            }
        }
        let name = match workspace {
            Some(id) => crate::daemon::with_workspaces(|w| w.items.get(id).and_then(|r| r["name"].as_str().map(str::to_owned))).unwrap_or_else(|| id.rsplit('/').next().unwrap_or(id).to_owned()),
            None if props["existing"] == true => crate::workspace_view::strings::add_title(),
            None => crate::workspace_view::strings::new_item(),
        };
        let space = self.workspace_target(workspace)?;
        let machine = self.machine_of(&space);
        self.require_document(machine.as_deref())?;
        let (tab, pane) = (self.model.fresh_id_on("tb", machine.as_deref()), self.model.fresh_id_on("p", machine.as_deref()));
        let content = Content::View { view: kind.to_owned(), props };
        let folder = self.folder_for(&space);
        if !self.model.place_tab(&space, Tab::with_pane(&tab, &name, Node::block(pane.clone(), content)), &folder, true) {
            return Err(format!("cannot open the editor in {space:?}"));
        }
        self.sync_pane_views(window, cx);
        Ok(json!({ "space": space, "tab": tab, "pane": pane }))
    }

    /// Where a workspace's editor goes: the shown space when it is one of the
    /// workspace's chats, else the space of the workspace's newest chat that
    /// has one (active first), else a space that is no session (the shown
    /// page's own, or the plain terminals). Never another session's space:
    /// Hayden found the editor of a workspace whose chat had stopped inside
    /// another chat's tabs (t-rcj6xe8u). A stopped chat has no space (it has no
    /// terminals), and the editor does not need one.
    fn workspace_target(&self, workspace: Option<&str>) -> Result<String, String> {
        let shown = self.tab_target(None)?;
        let chats = workspace.map(workspace_chats).unwrap_or_default();
        if chats.contains(&shown) {
            return Ok(shown);
        }
        if let Some(chat) = chats.into_iter().find(|chat| self.model.space(chat).is_some()) {
            return Ok(chat);
        }
        if self.session_item(&shown).is_none() {
            return Ok(shown);
        }
        Ok(model::terminals_space(None))
    }

    /// Asks before `workspace.delete`; a confirmed call deletes through the daemon and closes the workspace's editor panes.
    fn delete_workspace(&mut self, id: String, confirmed: bool, person: bool, window: &mut Window, cx: &mut Context<Self>) {
        if person && !confirmed {
            let (name, machine, external, chats) = crate::daemon::with_workspaces(|w| {
                let row = w.items.get(&id);
                (
                    row.and_then(|r| r["name"].as_str()).unwrap_or(&id).to_owned(),
                    row.and_then(|r| r["machine"].as_str()).unwrap_or(crate::new_session::LOCAL).to_owned(),
                    row.is_some_and(|r| r["external"] == true),
                    row.and_then(|r| r["chats"].as_u64()).unwrap_or(0),
                )
            });
            let detail = crate::workspace_view::strings::delete_detail(&name, &crate::new_session::machine_label(&machine), external, chats);
            let title = crate::workspace_view::strings::delete_title();
            return self.ask(&title, &detail, &crate::workspace_view::strings::delete_item(), "workspace.delete", json!({ "id": id, "confirmed": true }), window, cx);
        }
        let mut params = json!({ "workspace": id, "confirmed": confirmed });
        if let Some(key) = self.unanswered_workspace_deletes.get(&id) {
            params["op_id"] = json!(key);
        }
        let call = cx.background_executor().spawn(async move { crate::daemon::call("workspace.delete", params) });
        cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| {
                match result.as_ref().err().and_then(|e| e.retry_op_id()) {
                    Some(key) => this.unanswered_workspace_deletes.insert(id.clone(), key.to_owned()),
                    None => this.unanswered_workspace_deletes.remove(&id),
                };
                match result {
                Ok(_) => {
                    let panes: Vec<String> = this
                        .model
                        .tabs()
                        .flat_map(|t| t.root.panes())
                        .filter(|n| matches!(n.content(), Some(Content::View { view, props }) if view == crate::workspace_view::VIEW && props["workspace"] == id.as_str()))
                        .map(|n| n.id.clone())
                        .collect();
                    for pane in panes {
                        this.run("pane.close", json!({ "pane": pane }), window, cx);
                    }
                }
                Err(e) => this.error_notice(&format!("{} not deleted", crate::workspace_view::strings::WORKSPACE_LABEL), &e.message, window, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// A run's own tab: the one that shows it already, else a new one in the
    /// run's session when it has a space, else in the shown space.
    fn open_run(&mut self, run: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let shown = self.model.tabs().find_map(|t| {
            let pane = t.root.panes().into_iter().find(|n| matches!(n.content(), Some(Content::View { view, props }) if view == crate::run_view::VIEW && props["run"] == run))?;
            Some((t.id.clone(), pane.id.clone()))
        });
        if let Some((tab, pane)) = shown {
            self.model.select_tab(&tab);
            return Ok(json!({ "tab": tab, "pane": pane }));
        }
        let (title, session) = crate::daemon::with_runs(|r| {
            let record = r.run(run);
            (record.and_then(|r| r["title"].as_str()).map(str::to_owned), record.and_then(|r| r["links"]["session_id"].as_str()).map(str::to_owned))
        });
        let space = match session.filter(|s| self.model.space(s).is_some()) {
            Some(space) => space,
            None => self.tab_target(None)?,
        };
        let machine = self.machine_of(&space);
        self.require_document(machine.as_deref())?;
        let (tab, pane) = (self.model.fresh_id_on("tb", machine.as_deref()), self.model.fresh_id_on("p", machine.as_deref()));
        let content = Content::View { view: crate::run_view::VIEW.to_owned(), props: json!({ "run": run, "machine": machine }) };
        let folder = self.folder_for(&space);
        let name = title.unwrap_or_else(|| format!("Run {run}"));
        self.model.place_tab(&space, Tab::with_pane(&tab, &name, Node::block(pane.clone(), content)), &folder, true);
        self.sync_pane_views(window, cx);
        Ok(json!({ "space": space, "tab": tab, "pane": pane }))
    }

    /// Keeps a diff pane's view state (its comparison, split) in its props, so the tab reopens with it.
    fn keep_diff_prop(&mut self, pane: &str, key: &str, value: Value, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.model.tab_of(pane).map(|t| t.id.clone()) else { return };
        let Some(tab) = self.model.tab_mut(&tab) else { return };
        if let Some(props) = tab.root.find_mut(pane).and_then(Node::view_props_mut) {
            if !props.is_object() {
                *props = json!({});
            }
            props[key] = value;
        }
        self.flush_documents(false, window, cx);
        self.publish_model(cx);
    }

    /// The diff pane a `diff.*` command acts on: `pane` when given, else the focused pane, else the only one.
    fn diff_view_for(&self, a: &Value) -> Result<Entity<crate::diff_view::DiffView>, String> {
        if let Some(pane) = a["pane"].as_str() {
            return self.diff_views.get(pane).map(|(v, _)| v.clone()).ok_or_else(|| format!("pane {pane:?} is not a diff"));
        }
        let focused = self.model.focused_pane().and_then(|p| self.diff_views.get(&p));
        let only = (self.diff_views.len() == 1).then(|| self.diff_views.values().next()).flatten();
        focused.or(only).map(|(v, _)| v.clone()).ok_or_else(|| "no diff pane has the keyboard: open one with diff.open, or name its pane".to_owned())
    }

    /// A session's diff tab: the one its space shows already, else a new one in its space.
    /// Without a session, the shown space's.
    fn open_diff(&mut self, session: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let space = match session {
            Some(session) => session,
            None => self.shown_space().ok_or("diff.open: no space is shown; name a session")?,
        };
        let shown = self.model.space(&space).and_then(|s| {
            s.tabs.iter().find_map(|t| {
                let pane = t.root.panes().into_iter().find(|n| matches!(n.content(), Some(Content::View { view, props }) if view == crate::diff_view::VIEW && props["session"] == space.as_str()))?;
                Some((t.id.clone(), pane.id.clone()))
            })
        });
        if let Some((tab, pane)) = shown {
            self.model.select_tab(&tab);
            return Ok(json!({ "space": space, "tab": tab, "pane": pane }));
        }
        let opened = self.new_view_tab(Some(space), "Diff", crate::diff_view::VIEW, json!({}), true)?;
        self.sync_pane_views(window, cx);
        Ok(opened)
    }

    /// `file.edit`: a file of a session's checkout, at a line, in the person's editor (settings.json `editor`).
    /// The session's own daemon finds the file, so a remote session's file opens on its machine.
    fn file_edit(&mut self, args: &Value, toast: bool, done: DriveReply, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(path)) = (Self::owned(args, "session"), Self::owned(args, "path")) else {
            return done(Err("file.edit needs session and path".into()));
        };
        let line = match args.get("line") {
            None | Some(Value::Null) => None,
            Some(v) => match v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()).and_then(|l| u32::try_from(l).ok()).filter(|l| *l > 0) {
                Some(l) => Some(l),
                None => return done(Err(format!("file.edit line is a number from 1, not {v}"))),
            },
        };
        let pane = Self::owned(args, "pane");
        let editor = self.person.editor;
        let calls = self.session_calls.clone();
        cx.spawn_in(window, async move |this, cx| {
            let found = cx.background_executor().spawn(async move { locate_for_editor(calls.as_ref(), &session, &path, editor) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let r = found.and_then(|found| this.open_in_editor(editor, found, line, pane, window, cx));
                if toast && let Err(e) = &r {
                    this.notice_error("Cannot open the file", e, window, cx);
                }
                done(r);
            });
        })
        .detach();
    }

    fn open_in_editor(&mut self, editor: crate::editor::Editor, found: Located, line: Option<u32>, pane: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        if let Some(url) = crate::editor::gui_url(editor, found.ssh.as_deref(), &found.file, line) {
            cx.open_url(&url);
            return Ok(json!({ "url": url }));
        }
        let target = pane.or_else(|| self.editor_beside(&found.session)).ok_or_else(|| format!("open session {} first: the editor opens in a pane of its tab", found.session))?;
        let line_of_shell = crate::editor::shell_line(&crate::editor::terminal_argv(self.person.editor_line, line, &found.path));
        // Unlike an agent's argv, no shell of ours waits after the editor: it ends as an editor's tab would.
        let program = Program { argv: Some(crate::remote_shell::run_line(&line_of_shell)), env: BTreeMap::new(), name: "editor".into(), role: "shell" };
        let opened = self.split_program(target, Axis::Row, program, Some(found.folder), window)?;
        self.sync_pane_views(window, cx);
        Ok(opened)
    }

    /// The pane an editor for a session's file splits: the session's diff pane, else the focused pane when it is in the
    /// session's space, else the first pane of the space's first tab.
    fn editor_beside(&self, session: &str) -> Option<String> {
        // The window names this machine's sessions without `local/`, as their spaces are named.
        let session = session.strip_prefix(&format!("{}/", crate::daemon::LOCAL_MACHINE)).unwrap_or(session);
        let space = self.model.space(session)?;
        let diff = space.tabs.iter().find_map(|t| {
            t.root.panes().into_iter().find(|n| matches!(n.content(), Some(Content::View { view, props }) if view == crate::diff_view::VIEW && props["session"] == session)).map(|n| n.id.clone())
        });
        let focused = self.model.focused_pane().filter(|p| self.model.space_of(p).is_some_and(|s| s.id == session));
        diff.or(focused).or_else(|| space.tabs.first().and_then(|t| t.root.panes().first().map(|n| n.id.clone())))
    }

    /// `run.cancel` or `run.retry` off the UI thread. A retry opens the run it starts.
    fn run_call(&mut self, name: &'static str, run: String, window: &mut Window, cx: &mut Context<Self>) {
        let calls = self.session_calls.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_executor().spawn(async move { calls.lifecycle(name, json!({ "run": run })) }).await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(answer) if name == "run.retry" => {
                    if let Some(id) = answer["run"]["id"].as_str() {
                        // On the Runs page the new run is selected in the list, not opened as a tab.
                        let open = if this.layout_name == "runs" { "runs.open" } else { "run.open" };
                        this.run(open, json!({ "id": id }), window, cx);
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    let hint = if e.data.hint.is_empty() { String::new() } else { format!(" ({})", e.data.hint) };
                    this.command_error(name, &format!("{}{hint}", e.message), window, cx);
                }
            });
        })
        .detach();
    }

    /// Shows each Drive document an agent asked for in the background of its session's space, marked unseen. The same
    /// document already open in that space is marked unseen again instead of opening twice.
    fn open_drive_shows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;
        for show in crate::daemon::take_drive_shows() {
            let Some(space) = self.model.space(&show.session) else {
                tracing::debug!("drive.show for {}: this window has no space for it", show.session);
                continue;
            };
            let open = space.tabs.iter().find(|t| {
                t.root.panes().into_iter().any(|n| matches!(n.content(), Some(Content::View { view, props }) if view == crate::drive_view::VIEW && props["project"] == show.project.as_str() && props["path"] == show.path.as_str()))
            });
            let tab = match open.map(|t| t.id.clone()) {
                Some(tab) => tab,
                None => {
                    let props = json!({ "project": show.project, "path": show.path, "document": true });
                    match self.new_view_tab(Some(show.session.clone()), show.title.as_deref().unwrap_or("Drive"), crate::drive_view::VIEW, props, false) {
                        Ok(added) => match added["tab"].as_str() {
                            Some(tab) => tab.to_owned(),
                            None => continue,
                        },
                        Err(e) => {
                            tracing::debug!("drive.show for {}: {e}", show.session);
                            continue;
                        }
                    }
                }
            };
            // A visible tab in the active window is already seen: the refresh would clear the mark at once.
            let shown = self.window_active && self.visible_tab_ids().contains(&tab);
            if !shown && let Some(t) = self.model.tab_mut(&tab) {
                t.unseen = true;
                t.settled = None;
            }
            changed = true;
        }
        if changed {
            self.sync_pane_views(window, cx);
            self.publish_model(cx);
            self.save();
        }
    }

    /// Opens the failure toast of each session whose create failed, once its
    /// run has ended and says why. The session event comes before the run's
    /// own, so the headline is not there yet when the failure is first seen.
    fn toast_failed_creates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for id in crate::daemon::take_failed_creates() {
            self.failed_creates.push((id, Instant::now()));
        }
        let pending = std::mem::take(&mut self.failed_creates);
        for (id, since) in pending {
            let item = crate::daemon::with_sessions(|d| d.items.get(&id).cloned());
            // Retried, deleted or moved on since.
            let Some(item) = item.filter(|s| s["state"] == "failed") else { continue };
            let run = item["run_id"].as_str().unwrap_or_default().to_owned();
            let (ended, headline) = crate::daemon::with_runs(|r| {
                let record = r.run(&run);
                (record.is_some_and(|r| r["status"] != "running" && r["status"] != "queued"), record.and_then(|r| r["error"].as_str()).filter(|e| !e.is_empty()).map(str::to_owned))
            });
            if !ended && since.elapsed() < Duration::from_secs(5) {
                self.failed_creates.push((id, since));
                continue;
            }
            let name = item["name"].as_str().unwrap_or_default();
            let body = headline.unwrap_or_else(|| "Open the log to see why.".to_owned());
            let notification = json!({
                "title": format!("Could not create session \"{name}\""),
                "body": body,
                "level": "error",
                "sticky": true,
                "actions": [
                    { "label": "Open log", "name": "run.open", "args": { "id": run } },
                    { "label": "Retry", "name": "run.retry", "args": { "id": run } },
                    { "label": "Dismiss" },
                ],
            });
            self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx);
        }
    }

    /// One toast per new daemon.json error, at start too. The daemon keeps the last good config, so nothing stops working.
    fn toast_config_error(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(error) = crate::daemon::take_config_error() else { return };
        let notification = json!({
            "title": "daemon.json has an error",
            "body": format!("The last good settings still apply. {error}"),
            "level": "error",
            "sticky": true,
            "actions": [
                { "label": "Open Setup", "name": "app.settings", "args": { "section": "setup" } },
                { "label": "Dismiss" },
            ],
        });
        self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx);
    }

    /// The tasks view the keyboard is on: the focused pane's, else the page's.
    fn focused_tasks_view(&self) -> Entity<crate::tasks_view::TasksView> {
        self.model.focused_pane().and_then(|p| self.pane_views.get(&p).cloned()).unwrap_or_else(|| self.shown_tasks_view())
    }

    /// A view pane's content: a kind the feature registry offers, with props
    /// that name the machine and, for a session, its repo as the scope.
    fn view_content(&self, space: &str, view: &str, props: Value) -> Result<Content, String> {
        let Some(kind) = crate::features::views().into_iter().find(|v| v.kind == view) else {
            return Err(format!("no view kind {view:?} (see viewKinds())"));
        };
        let plain = model::is_page_space(space) || self.model.space(space).map_or(space == model::terminals_space(self.machine_of(space).as_deref()), |s| s.holds_plain_terminals());
        let daemon: Option<HashSet<String>> = crate::daemon::with_sessions(|d| d.loaded.then(|| d.items.keys().cloned().collect()));
        if !kind.fits(crate::sessions::is_session(space, plain, daemon.as_ref())) {
            return Err(match kind.places.iter().any(|w| w == "commands") {
                true => format!("{} opens only from its own commands", kind.title),
                false => format!("{} opens only in a coding session", kind.title),
            });
        }
        let mut props = if props.is_object() { props } else { json!({}) };
        // A diff reads its space's session: a session's space id is its session id.
        if view == crate::diff_view::VIEW && props.get("session").is_none() {
            props["session"] = json!(space);
        }
        if props.get("machine").is_none() {
            props["machine"] = json!(self.machine_of(space));
        }
        if props.get("scope").is_none()
            && let Some(slug) = crate::daemon::with_sessions(|d| d.items.get(space).and_then(|s| s["repo"].as_str().filter(|r| !r.is_empty()).map(str::to_owned)))
        {
            props["scope"] = json!(format!("repo:{slug}"));
        }
        if let Some(name) = kind.mod_name {
            if self.view_mod(&name).is_none() {
                return Err(format!("{} needs the mod {name:?}, which is not in mods/", kind.title));
            }
            mod_view_context(&mut props, space);
            return Ok(Content::Mod { name, props });
        }
        Ok(Content::View { view: view.to_owned(), props })
    }

    /// Keeps the page tabs in step with the layout shown: a page kind's
    /// layout shows one of its tabs (opening one if none is open). Each tab
    /// gets its own tasks view, so two Tasks tabs keep their own filter.
    fn show_page_tab(&mut self, layout: &str, window: &mut Window, cx: &mut Context<Self>) {
        let kinds = crate::pages::kinds();
        let mut tabs = crate::pages::load(&kinds);
        let leaving = tabs.active.clone();
        if kinds.iter().any(|k| k.layout == layout) {
            tabs.show_kind(layout, &kinds);
        }
        // `layout.switch` by name arrives here without the callers that remember the page it leaves.
        if tabs.active != leaving
            && let Some(left) = leaving
        {
            let arrived = tabs.active.replace(left);
            self.remember_space(&mut tabs);
            tabs.active = arrived;
        }
        crate::pages::save(&tabs);
        self.fit_active_space(&tabs, layout, true);
        self.swap_sidebar_place(tabs.active.clone(), window);
        self.sync_code_filter(&tabs, window, cx);
        self.tasks_views.retain(|id, _| tabs.get(id).is_some());
        if let Some(tab) = tabs.active_tab().filter(|t| t.kind == layout) {
            let id = tab.id.clone();
            if !self.tasks_views.contains_key(&id) {
                let view = Self::new_tasks_view("page", window, cx);
                if tab.kind == crate::tasks_view::PAGE {
                    let (mode, query) = (tab.mode.clone(), tab.query.clone());
                    view.update(cx, |view, cx| {
                        view.set_page(id.clone());
                        view.show(mode.as_deref(), query, false, window, cx);
                    });
                }
                self.tasks_views.insert(id, view);
            }
        }
        cx.notify();
    }

    /// Puts the shown sidebar's place away under the tab that had it, and takes out `arriving`'s,
    /// or a fresh one (Pinned folded) for a tab not shown yet.
    fn swap_sidebar_place(&mut self, arriving: Option<String>, window: &Window) {
        if arriving == self.sidebar_tab {
            return;
        }
        let leaving_keyboard = self.session_tree_by_keyboard && (self.session_tree_focus.is_focused(window) || self.chats_focus.is_focused(window));
        let order = self.session_tree.order;
        let mut place = self.sidebar_places.remove(arriving.as_deref().unwrap_or_default()).unwrap_or_else(|| SidebarPlace {
            session_tree: crate::sessions::tree::TreeState::new(order),
            pinned_tree: crate::sessions::tree::TreeState::folded(),
            ..SidebarPlace::default()
        });
        place.session_tree.order = order;
        std::mem::swap(&mut self.session_tree, &mut place.session_tree);
        std::mem::swap(&mut self.chats_tree, &mut place.chats_tree);
        std::mem::swap(&mut self.pinned_tree, &mut place.pinned_tree);
        std::mem::swap(&mut self.sessions_scroll, &mut place.sessions_scroll);
        std::mem::swap(&mut self.chats_scroll, &mut place.chats_scroll);
        self.tree_keyboard_back = std::mem::replace(&mut place.tree_keyboard, leaving_keyboard);
        if let Some(left) = std::mem::replace(&mut self.sidebar_tab, arriving) {
            self.sidebar_places.insert(left, place);
        }
        let open = crate::pages::load(&crate::pages::kinds());
        self.sidebar_places.retain(|id, _| open.get(id).is_some());
    }

    /// Notes on the shown page tab which space it shows, before another tab takes over.
    fn remember_space(&self, tabs: &mut crate::pages::Tabs) {
        let layout = self.layout_name.clone();
        let active = self.model.active.clone();
        if let Some(tab) = tabs.active.clone().and_then(|id| tabs.open.iter_mut().find(|t| t.id == id)).filter(|t| t.kind == layout) {
            tab.space = active;
        }
    }

    /// Makes the active space one the shown page tab may show: the space it showed when it was left
    /// (`prefer_remembered`) or the one shown now, else the tab's page space, else none.
    fn fit_active_space(&mut self, tabs: &crate::pages::Tabs, layout: &str, prefer_remembered: bool) {
        let Some(tab) = tabs.active_tab().filter(|t| t.kind == layout) else { return };
        let usable = |id: &String| self.model.space(id).is_some() && !self.space_hidden(id) && self.page_shows(tab, id);
        let remembered = tab.space.clone().filter(usable);
        let kept = self.model.active.clone().filter(usable);
        let own = model::page_space(&tab.id);
        let own = self.model.space(&own).map(|_| own);
        self.model.active = if prefer_remembered { remembered.or(kept) } else { kept.or(remembered) }.or(own);
    }

    /// Whether a page tab may show a space. Sessions the daemon has not listed yet fit, so a restart keeps what the window restored.
    fn page_shows(&self, tab: &crate::pages::Tab, space: &str) -> bool {
        let loaded = crate::daemon::with_sessions(|d| d.loaded);
        !loaded && !model::is_page_space(space) || page_fits(&tab.kind, &tab.id, space)
    }

    /// Puts the shown page tab's filter in the sidebar's filter field, and
    /// saves the field's edits to that tab.
    fn sync_code_filter(&mut self, tabs: &crate::pages::Tabs, window: &mut Window, cx: &mut Context<Self>) {
        if self.code_filter_events.is_none() {
            self.code_filter_events = Some(cx.subscribe_in(&self.code_filter, window, |this, _, event: &crate::ui::QueryEvent, window, cx| match event {
                crate::ui::QueryEvent::Change(text) => this.run("page.filter", json!({ "filter": text }), window, cx),
                crate::ui::QueryEvent::MenuClosed => {
                    let tree = this.tree_focus().clone();
                    window.focus(&tree, cx)
                }
                crate::ui::QueryEvent::Escape => this.code_search_escape(window, cx),
            }));
        }
        let want = tabs.active_tab().filter(|t| t.kind != crate::tasks_view::PAGE).and_then(|t| t.query.clone()).unwrap_or_default();
        self.code_filter.update(cx, |q, cx| q.set_text(want, false, window, cx));
        // spaces()[].listed follows the shown tab's filter.
        self.publish(cx);
    }

    /// The one machine the shown Code tab's filter names, where new things
    /// start: None for every machine or several, which start on this computer.
    pub(super) fn scoped_machine(&self) -> Option<String> {
        let tabs = crate::pages::load(&crate::pages::kinds());
        let query = tabs.active_tab().filter(|t| t.kind != crate::tasks_view::PAGE).and_then(|t| t.query.clone()).unwrap_or_default();
        crate::sessions::filter::scoped_machine(&query)
    }

    /// The shown page tab's sidebar filter.
    pub(super) fn code_filter(&self) -> crate::sessions::filter::Filter {
        let tabs = crate::pages::load(&crate::pages::kinds());
        crate::sessions::filter::Filter::parse(tabs.active_tab().filter(|t| t.kind != crate::tasks_view::PAGE).and_then(|t| t.query.as_deref()).unwrap_or_default())
    }

    /// The tasks view of the page tab shown, or the window's own off pages.
    /// Whose history the shown page writes: its page tab, else the layout.
    fn history_key(&self) -> String {
        let tabs = crate::pages::load(&crate::pages::kinds());
        tabs.active_tab().filter(|t| t.kind == self.layout_name).map_or_else(|| self.layout_name.clone(), |t| t.id.clone())
    }

    /// The tasks view people look at now: the focused tasks pane, else one the layout shows.
    fn visible_tasks_view(&self) -> Option<Entity<crate::tasks_view::TasksView>> {
        if let Some(view) = self.model.focused_pane().and_then(|p| self.pane_views.get(&p)) {
            return Some(view.clone());
        }
        let shown = self.shown_chrome().visible_blocks().iter().any(|n| matches!(n.content(), Some(Content::View { view, .. }) if view == crate::tasks_view::VIEW));
        shown.then(|| self.shown_tasks_view())
    }

    fn location(&self, cx: &App) -> crate::history::Location {
        let task = self.visible_tasks_view().and_then(|v| v.read(cx).selected().map(str::to_owned));
        crate::history::Location { space: self.model.active.clone(), task }
    }

    /// Notes where the shown page is, once a frame: every way of selecting a
    /// task or showing a session ends up here, so none has to call it.
    fn note_location(&mut self, cx: &App) {
        let at = self.location(cx);
        if at.space.is_some() || at.task.is_some() {
            self.histories.entry(self.history_key()).or_default().visit(at);
        }
    }

    /// `nav.back` / `nav.forward`: shows the session and selects the task the page had then.
    fn navigate(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.note_location(cx);
        let history = self.histories.entry(self.history_key()).or_default();
        let Some(to) = (if back { history.back() } else { history.forward() }) else { return };
        if let Some(space) = to.space.filter(|s| self.model.space(s).is_some() && self.model.active.as_deref() != Some(s.as_str())) {
            self.run_as("space.select", json!({ "id": space }), false, window, cx);
        }
        if let (Some(task), Some(view)) = (to.task, self.visible_tasks_view()) {
            view.update(cx, |v, cx| v.select(task, cx));
        }
        cx.notify();
    }

    pub(super) fn shown_tasks_view(&self) -> Entity<crate::tasks_view::TasksView> {
        let kinds = crate::pages::kinds();
        let tabs = crate::pages::load(&kinds);
        tabs.active_tab()
            .filter(|t| t.kind == self.layout_name)
            .and_then(|t| self.tasks_views.get(&t.id))
            .unwrap_or(&self.tasks_view)
            .clone()
    }

    /// Shows the layout `name`, or the next one after the current.
    fn switch_layout(&mut self, name: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let names = layout_names();
        let next = match name {
            Some(n) if mods::valid_name(n) && layout_path(n).exists() => n.to_owned(),
            Some(n) => {
                tracing::warn!("no layout {n:?} in layouts/");
                return;
            }
            None => {
                // The key cycles the page tabs; with none, every layout.
                let kinds = crate::pages::kinds();
                let mut tabs = crate::pages::load(&kinds);
                if let Some(at) = tabs.active.as_ref().and_then(|a| tabs.open.iter().position(|t| &t.id == a)) {
                    self.remember_space(&mut tabs);
                    let tab = tabs.open[(at + 1) % tabs.open.len()].clone();
                    tabs.active = Some(tab.id);
                    crate::pages::save(&tabs);
                    tab.kind
                } else {
                    let i = names.iter().position(|n| *n == self.layout_name).map_or(0, |i| i + 1);
                    match names.get(i % names.len().max(1)) {
                        Some(n) => n.clone(),
                        None => return,
                    }
                }
            }
        };
        self.show_page_tab(&next, window, cx);
        self.save();
        self.float_drag = None;
        self.pane_drag = None;
        self.float_anims.clear();
        self.float_reveal.clear();
        self.float_hover.clear();
        let other = next != self.layout_name;
        if other {
            self.close_windows(window, cx);
            self.drop_layout_copies(window, cx);
        }
        self.load_layout(&next);
        #[cfg(target_os = "macos")]
        crate::macos::refresh_menus(cx);
        self.apply_look(window, cx);
        // Whatever the new layout shows takes the keyboard.
        self.focused_pane = None;
        self.agent_focused = None;
        self.sync(window, cx);
        // sync moves the keyboard only to a pane the page shows; without one, the old page's terminal would keep it and pull its session back.
        if std::mem::take(&mut self.tree_keyboard_back) {
            self.session_tree_by_keyboard = true;
            let tree = self.tree_focus().clone();
            window.focus(&tree, cx);
        } else if self.model.focused_pane().is_none() {
            self.restore_focus(window, cx);
        }
        if other {
            self.open_kept_windows(window, cx);
        }
    }

    fn check_layout_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(text) = std::fs::read_to_string(layout_path(&self.layout_name)) else { return };
        if text == self.written_layout {
            return;
        }
        self.failed_link_enrollments.clear();
        match serde_json::from_str::<Node>(&text) {
            Ok(mut n) => {
                self.written_layout = text;
                let was_broken = !self.layout_file_ok;
                self.layout_file_ok = true;
                self.keep_ids(&mut n);
                // What the file now sets on purpose wins over a click on it.
                // Coming back from a broken file, the clicks are the saved ones
                // (what showed meanwhile was only the shipped stand-in).
                let state = if was_broken {
                    let mut s = read_tab_state(&self.state_key, &self.layout_name);
                    s.forget_since_saved(&n);
                    s
                } else {
                    let mut s = layout_sync::State::between(&self.file_chrome, &self.chrome);
                    s.theme = self.picked_theme.clone();
                    s.forget_edited(&self.file_chrome, &n);
                    s
                };
                self.reset_divider_interaction();
                self.file_chrome = n.clone();
                *self.chrome_mut() = n;
                self.picked_theme = state.theme.clone();
                state.apply(self.chrome_mut());
                self.write_state(&state);
                self.report_skipped_layout_options(&self.chrome);
                self.apply_look(window, cx);
                self.sync(window, cx);
            }
            Err(e) => {
                self.written_layout = text;
                self.layout_file_ok = false;
                self.report_layout(&e.to_string());
            }
        }
    }

    /// Live folders used for unnamed spaces; not restart state.
    fn note_pane_folders(&mut self) {
        let panes: Vec<(String, String)> =
            self.model.tabs().flat_map(|c| c.root.terminals()).filter_map(|n| Some((n.id.clone(), n.terminal()?.to_owned()))).collect();
        self.model.pane_folders.retain(|p, _| panes.iter().any(|(id, _)| id == p));
        for (pane, addr) in panes {
            if let Some(cwd) = self.cwds.get(&addr) {
                self.model.pane_folders.insert(pane, cwd.clone());
            }
        }
    }

    /// Writes the clicks to the layout's state file and, only when something
    /// else changed (a mod docked, `layout.set`), the layout file.
    fn save(&mut self) {
        // Quitting (also the OS ending the session): programs may end in any
        // order now. Their panes aren't closing; the next start brings them back.
        if QUITTING.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        self.note_pane_folders();
        let mut state = layout_sync::State::between(&self.file_chrome, &self.chrome);
        state.theme = self.picked_theme.clone();
        if self.layout_file_ok {
            self.write_state(&state);
        }
        self.save_layout();
        self.save_view();
    }

    fn save_layout(&mut self) {
        let edited = layout_sync::without_clicks(&self.file_chrome, &self.chrome);
        if edited != self.file_chrome && self.layout_file_ok && !shipped_layouts().contains(&self.layout_name.as_str()) {
            let path = layout_path(&self.layout_name);
            // Someone (an agent) changed the file since we read it: theirs
            // wins; the watcher loads it next.
            let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
            if !self.written_layout.is_empty() && on_disk != self.written_layout {
                tracing::info!("layouts/{}.json changed meanwhile: not overwritten", self.layout_name);
            } else {
                let layout = layout_sync::text_of(&edited);
                if write_atomic(&path, &layout) {
                    self.written_layout = layout;
                    self.file_chrome = edited;
                }
            }
        }
    }

    fn save_view(&mut self) {
        let mut view = crate::mirror::View::capture(&self.model);
        if let Some(saved) = &self.initial_view {
            view.preserve_unloaded(saved, |machine| self.documents.get(machine.unwrap_or("")).is_some_and(|s| s.document.is_some()));
        }
        let view = serde_json::to_string_pretty(&view).unwrap_or_default() + "\n";
        if self.documents.values().any(|s| s.document.is_some()) && view != self.written_view && write_atomic(&file("view.json"), &view) {
            self.written_view = view;
        }
    }

    /// What installing layouts kept of the person's own, as toasts.
    fn show_layout_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for clone in mods::take_sync_notes() {
            let n = json!({ "title": format!("Your edits are in {clone}"), "body": "Ktrlr's own layouts and mods can't be changed: clone one to make it yours.", "level": "info", "timeout": 12000 });
            self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": n }), window, cx);
        }
    }

    /// Writes the clicks, with the file they were made on (so a later change
    /// to the file can win over them).
    fn write_state(&mut self, state: &layout_sync::State) {
        let mut state = state.clone();
        if !state.is_empty() {
            state.file = serde_json::to_value(&self.file_chrome).ok();
        }
        let text = state_text(&state);
        if text == self.written_state {
            return;
        }
        let path = state_path(&self.state_key);
        // A page tab keeps an empty file: without one it would start over from the layout's clicks.
        let ok = if state.is_empty() && self.state_key == self.layout_name {
            std::fs::remove_file(&path).is_ok() || !path.exists()
        } else {
            let _ = std::fs::create_dir_all(file("layouts/.state"));
            write_atomic(&path, &text)
        };
        if ok {
            self.written_state = text;
        }
    }

    /// Gives nodes without an id one and writes it into the file, so clicks
    /// on them (keyed by id) still find them next time.
    fn keep_ids(&mut self, n: &mut Node) {
        let before = n.clone();
        // Never one the tree (or yesterday's generated ids in it) already has.
        let taken: std::collections::HashSet<String> = n.walk().iter().map(|x| x.id.clone()).collect();
        let mut i = 0;
        n.fill_ids(&mut || loop {
            i += 1;
            let id = format!("node-{i}");
            if !taken.contains(&id) {
                break id;
            }
        });
        if *n != before {
            let text = layout_sync::text_of(n);
            if write_atomic(&layout_path(&self.layout_name), &text) {
                self.written_layout = text;
            }
        }
    }

    // ---- making the screen match the model ---------------------------------

    /// Visible slots: terminal blocks (id → address) and mod slots (key → instance).
    fn visible(&self) -> (Vec<(String, String)>, Vec<(String, Instance)>) {
        let mut terms = Vec::new();
        let mut mods = Vec::new();
        let visit = |n: &Node, terms: &mut Vec<(String, String)>, mods: &mut Vec<(String, Instance)>| match n.content() {
            Some(Content::Terminal { terminal }) => terms.push((n.id.clone(), terminal.clone())),
            Some(Content::Mod { name, props }) => mods.push((n.id.clone(), Instance { name: name.clone(), props: props.clone() })),
            _ => {}
        };
        let stacks = |root: &Node, mods: &mut Vec<(String, Instance)>| {
            for n in visible_nodes(root) {
                if let Kind::Stack { header: Some(h), .. } = &n.kind
                    && let HeaderContent::Mod { name, props } = &h.content
                {
                    mods.push((format!("{}#header", n.id), Instance { name: name.clone(), props: props.clone() }));
                }
            }
        };
        for n in self.shown_chrome().visible_blocks() {
            visit(n, &mut terms, &mut mods);
            // An agent block with an agent outside every tab gets its own view.
            if matches!(n.content(), Some(Content::Agent { .. }))
                && let Some(addr) = self.shown_agent()
                && self.model.pane_of(&addr).is_none()
            {
                terms.push((n.id.clone(), addr));
            }
        }
        stacks(self.shown_chrome(), &mut mods);
        for n in visible_nodes(self.shown_chrome()) {
            for f in n.floating.iter().filter(|f| !f.hidden) {
                match &f.content {
                    Content::Mod { name, props } => mods.push(float_mod(&f.id, name, props)),
                    Content::Terminal { terminal } => terms.push((floats::slot(&f.id), terminal.clone())),
                    _ => {}
                }
            }
        }
        if self.shows_tab()
            && let Some(c) = self.model.active_tab()
        {
            let header = self.pane_frame().and_then(|f| f.style.header.as_ref()).and_then(|h| match &h.content {
                HeaderContent::Mod { name, props } => Some((name.clone(), props.clone())),
                HeaderContent::Builtin(_) => None,
            });
            for n in c.shown().visible_blocks() {
                if let Some((name, props)) = &header
                    && n.is_pane()
                {
                    mods.push(pane_header_mod(n, name, props));
                }
                visit(n, &mut terms, &mut mods);
                if let Some(a) = self.swapped.get(&n.id) {
                    terms.push((format!("{}{SWAP}", n.id), a.clone()));
                }
            }
        }
        for o in &self.overlays {
            if let Some(c) = self.copies.get(&o.slot) {
                mods.push((o.slot.clone(), c.inst.clone()));
            }
            if let Some(l) = &o.layout {
                for n in l.visible_blocks() {
                    visit(n, &mut terms, &mut mods);
                }
            }
        }
        (terms, mods)
    }

    /// Mod slots whose copy may stay alive: every one in the layout (hidden
    /// nodes, inactive stack children, hidden floats), every pane mod of every
    /// tab (zoomed or not shown), and the overlays.
    fn owned_mods(&self) -> HashMap<String, Instance> {
        let mut out = HashMap::new();
        let inst = |name: &String, props: &Value| Instance { name: name.clone(), props: props.clone() };
        for n in self.chrome.walk() {
            if let Some(Content::Mod { name, props }) = n.content() {
                out.insert(n.id.clone(), inst(name, props));
            }
            if let Kind::Stack { header: Some(h), .. } = &n.kind
                && let HeaderContent::Mod { name, props } = &h.content
            {
                out.insert(format!("{}#header", n.id), inst(name, props));
            }
            for f in &n.floating {
                if let Content::Mod { name, props } = &f.content {
                    let (slot, i) = float_mod(&f.id, name, props);
                    out.insert(slot, i);
                }
            }
        }
        // Slot mods exist only in the shown tree, where the slot was expanded.
        for n in self.shown_chrome().walk() {
            if let Some(Content::Mod { name, props }) = n.content() {
                out.entry(n.id.clone()).or_insert_with(|| inst(name, props));
            }
        }
        // The layout's pane header, shown or not (`pane_frame` says what's drawn now).
        let header = self
            .chrome
            .walk()
            .into_iter()
            .find_map(|n| match n.content() {
                Some(Content::Context { pane: Some(f), .. }) => f.header.as_ref(),
                _ => None,
            })
            .and_then(|h| match &h.content {
                HeaderContent::Mod { name, props } => Some((name.clone(), props.clone())),
                HeaderContent::Builtin(_) => None,
            });
        for c in self.model.tabs() {
            for n in c.root.walk() {
                if let Some(Content::Mod { name, props }) = n.content() {
                    out.insert(n.id.clone(), inst(name, props));
                }
                if let Some((name, props)) = &header
                    && n.is_pane()
                {
                    let (slot, i) = pane_header_mod(n, name, props);
                    out.insert(slot, i);
                }
            }
        }
        for o in &self.overlays {
            if let Some(c) = self.copies.get(&o.slot) {
                out.insert(o.slot.clone(), c.inst.clone());
            }
            if let Some(l) = &o.layout {
                for n in l.visible_blocks() {
                    if let Some(Content::Mod { name, props }) = n.content() {
                        out.insert(n.id.clone(), inst(name, props));
                    }
                }
            }
        }
        out
    }

    /// Another layout: its mods start fresh. Pane mods (they belong to their
    /// tab) and overlays stay.
    fn drop_layout_copies(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let gone: Vec<_> = self.copies.keys().filter(|s| {
            self.model.tab_of(s).is_none() && !self.overlays.iter().any(|o| o.slot == **s || o.layout.as_ref().is_some_and(|l| l.find(s).is_some()))
        }).cloned().collect();
        for slot in gone {
            self.remove_copy(&slot, window, cx);
        }
    }

    fn remove_copy(&mut self, slot: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.empty_blocks.remove(slot) {
            self.option_projection_dirty = true;
        }
        if let Some(copy) = self.copies.remove(slot)
            && let (Some(runtime), Some(root)) = (&self.runtime, copy.root)
        {
            runtime.close(&root, std::time::Instant::now() + Duration::from_millis(250), window, cx).detach();
        }
    }

    pub(crate) fn close_mods_now(&self, deadline: std::time::Instant, window: &mut Window, cx: &mut Context<Self>) {
        let Some(runtime) = &self.runtime else { return };
        mods::final_cleanup(self.core.clone(), deadline, || {
            for root in self.copies.values().filter_map(|copy| copy.root.as_ref()) {
                runtime.close_now(root, deadline, window, cx);
            }
        });
    }

    fn shows_tab(&self) -> bool {
        self.shown_chrome().visible_blocks().iter().any(|n| matches!(n.content(), Some(Content::Context { .. })))
    }

    fn agent_block(&self) -> Option<String> {
        self.shown_chrome().visible_blocks().iter().find(|n| matches!(n.content(), Some(Content::Agent { .. }))).map(|n| n.id.clone())
    }

    fn shows_agent(&self) -> bool {
        self.agent_block().is_some()
    }

    /// The mod listing agents chooses navigation order; model order is the fallback.
    fn agent_order(&self) -> Vec<String> {
        let m = &self.model;
        mods::agent_order(m.all_addresses().into_iter().filter(|a| m.status(a).is_some()).collect())
    }

    /// The agent an agent block shows: the chosen one while it lives, else the
    /// focused pane if it's an agent, else the first agent.
    fn shown_agent(&self) -> Option<String> {
        let focused = self.model.focused_pane().and_then(|p| self.model.address_of(&p));
        self.agent
            .clone()
            .filter(|a| self.live.contains_key(a))
            .or_else(|| focused.filter(|a| self.model.status(a).is_some()))
            .or_else(|| self.agent_order().into_iter().next())
    }

    /// The terminal view showing `addr` in an agent block: its pane's, or the block's own.
    fn agent_view(&self, block: &str, addr: &str) -> Option<&Term> {
        self.model.pane_of(addr).and_then(|p| self.terms.get(&p)).or_else(|| self.terms.get(block).filter(|t| t.address == addr))
    }

    /// The tabs the screen draws: the selected tab when a `tab` block shows it.
    fn visible_tab_ids(&self) -> Vec<String> {
        self.model.active_tab().filter(|_| self.shows_tab()).map(|c| c.id.clone()).into_iter().collect()
    }

    /// What's on screen now, for done-vs-seen.
    fn visible_addresses(&self) -> Vec<String> {
        let (terms, _) = self.visible();
        // A swapped-in terminal is drawn instead of its pane's own.
        let covered: HashSet<&str> = terms.iter().filter_map(|(slot, _)| slot.strip_suffix(SWAP)).collect();
        let mut out: Vec<String> = terms.iter().filter(|(slot, _)| !covered.contains(slot.as_str())).map(|(_, a)| a.clone()).collect();
        if self.shows_agent() {
            out.extend(self.shown_agent());
        }
        out
    }

    /// Makes `addr` the shown agent; a pane showing it also becomes the focused pane.
    fn focus_agent(&mut self, addr: &str) {
        if let Some(p) = self.model.pane_of(addr) {
            self.model.focus_pane(&p);
        }
        self.focused_pane = None;
        self.agent = Some(addr.to_owned());
    }

    fn session_notify_mode(&self, id: &str) -> crate::sessions::notify::Mode {
        let daemon = crate::daemon::with_sessions(|d| d.items.get(id).map(|item| item["props"].clone()));
        crate::sessions::notify::session_mode(daemon.as_ref(), mods::shared(crate::sessions::notify::SESSION_FLAGS).as_ref(), id)
    }

    /// The agent's own mode, else the mode of the session it lives in.
    fn agent_notify_mode(&self, addr: &str, row_session: Option<&str>) -> crate::sessions::notify::Mode {
        let space = self.model.pane_of(&self.root_agent(addr)).and_then(|p| self.model.space_of(&p)).map(|s| s.id.clone());
        let session = space.as_deref().or(row_session).map_or(Default::default(), |id| self.session_notify_mode(id));
        crate::sessions::notify::agent_mode(mods::shared(crate::sessions::notify::AGENT_FLAGS).as_ref(), addr, session)
    }

    /// What the agent's own flag says, as the menu shows it.
    fn agent_own_notify(&self, addr: &str) -> &'static str {
        crate::sessions::notify::agent_mode(mods::shared(crate::sessions::notify::AGENT_FLAGS).as_ref(), addr, Default::default()).name()
    }

    /// What settings and the item's own mode let through for one history row. The daemon keeps the
    /// row either way: this only decides how the person is told.
    fn delivery_for(&self, row: &Value, address: Option<&str>, looking: bool) -> crate::sessions::notify::Delivery {
        use crate::sessions::notify::{self, Kind};
        let machine = row["machine"].as_str().filter(|m| !m.is_empty() && *m != crate::daemon::LOCAL_MACHINE);
        let session = row["session"].as_str().map(|s| crate::mirror::qualify(s, machine));
        let item = session.as_deref().and_then(|id| crate::daemon::with_sessions(|d| d.items.get(id).cloned()));
        let kind = match (&item, &session, address) {
            _ if machine.is_some() && (session.is_some() || address.is_some()) => Some(Kind::Remote),
            (Some(item), _, _) if item["kind"] == "chat" => Some(Kind::Chat),
            (Some(_), _, _) => Some(Kind::Code),
            (None, Some(_), _) | (None, None, Some(_)) => Some(Kind::Terminal),
            _ => None,
        };
        let mode = match address {
            Some(addr) => self.agent_notify_mode(addr, session.as_deref()),
            None => session.as_deref().map_or(Default::default(), |id| self.session_notify_mode(id)),
        };
        let mut tags = item.as_ref().map(|i| crate::session_tags::tags_of(&i["tags"])).unwrap_or_default();
        if let Some(addr) = address {
            tags.extend(crate::daemon::with_terminal_tags(|t| t.of(addr).to_vec()));
        }
        let settings = settings::get();
        notify::delivery(
            &settings.notifications,
            &notify::Row { event: notify::Event::from_row(row["event"].as_str().unwrap_or_default()), needs: row["level"] == "needs", kind, mode, tags: &tags },
            &notify::Moment { minutes: crate::ui::time::local_minutes(), window_active: self.window_active, looking, sounds: settings.sounds.enabled },
        )
    }

    fn root_agent(&self, addr: &str) -> String {
        let mut cur = addr.to_owned();
        for _ in 0..32 {
            let parent = self.live.get(&cur).and_then(|r| r.get("parent")).and_then(Value::as_str);
            match parent {
                Some(p) if self.live.contains_key(p) => cur = p.to_owned(),
                _ => break,
            }
        }
        cur
    }

    fn unseen_link_handlers(&self) -> impl Iterator<Item = &String> {
        let eligible = self.runtime.is_some() && self.layout_file_ok && !shipped_layouts().contains(&self.layout_name.as_str());
        self.folders.iter().filter(move |(id, found)| {
            eligible && !found.link_rules.is_empty()
                && !self.failed_link_enrollments.contains(*id)
                && !self.seen.contains(&format!("links:{id}"))
        }).map(|(id, _)| id)
    }

    fn enroll_link_handlers(&mut self) {
        let pending: Vec<_> = self.unseen_link_handlers().cloned().collect();
        if pending.is_empty() || QUITTING.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let added: Vec<_> = pending.iter().filter(|id| !self.chrome.link_handlers.contains(id)).cloned().collect();
        if !added.is_empty() {
            self.chrome_mut().link_handlers.extend(added.iter().cloned());
            self.save_layout();
        }

        // A write can fail or lose to an external edit. Remove any unsaved
        // additions and retry those IDs when the layout changes or reopens.
        let persisted = std::fs::read_to_string(layout_path(&self.layout_name)).ok()
            .and_then(|text| serde_json::from_str::<Node>(&text).ok())
            .map(|layout| layout.link_handlers)
            .unwrap_or_default();
        self.chrome.link_handlers.retain(|id| !added.contains(id) || persisted.contains(id));
        let seen_before = self.seen.len();
        for id in pending {
            if persisted.contains(&id) {
                self.seen.insert(format!("links:{id}"));
            } else {
                self.failed_link_enrollments.insert(id);
            }
        }
        if self.seen.len() != seen_before {
            write_atomic(&file("seen.json"), &serde_json::to_string(&self.seen).unwrap_or_default());
        }
    }

    fn refresh_link_handlers(&self) {
        *self.link_handlers.borrow_mut() = self.chrome.link_handlers.iter().filter_map(|id| {
            let rules = &self.folders.get(id)?.link_rules;
            (!rules.is_empty()).then(|| (id.clone(), rules.clone()))
        }).collect();
    }

    /// Creates what's visible, drops what isn't, publishes state, saves, focuses.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.enroll_link_handlers();
        if self.option_projection_dirty {
            let look = self.shown_chrome().look.clone();
            self.refresh_option_projection();
            if self.shown_chrome().look != look {
                self.apply_look(window, cx);
            }
        }
        let changed = self.publish_layout_options() | mods::publish_layout(&self.chrome);
        if changed {
            self.refresh_snapshot_mods(cx);
        }
        self.refresh_link_handlers();
        self.model.order_spaces();
        let (model, live) = (&self.model, &self.live);
        self.swapped.retain(|p, a| model.address_of(p).is_some() && live.contains_key(a));
        let (mut terms, mods_visible) = self.visible();
        let covered: HashSet<&str> = terms.iter().filter_map(|(slot, _)| slot.strip_suffix(SWAP)).collect();
        let mut displayed: HashSet<String> = terms.iter().filter(|(slot, _)| !covered.contains(slot.as_str())).map(|(slot, _)| slot.clone()).collect();
        // Agent blocks reuse their agent's pane view even when its tab isn't shown.
        if self.shows_agent()
            && let Some(addr) = self.shown_agent()
            && let Some(pane) = self.model.pane_of(&addr)
        {
            displayed.insert(pane);
        }
        for (id, t) in &self.terms {
            if !displayed.contains(id) {
                t.view.update(cx, |v, _| v.blur());
            }
        }
        // Every tab's terminals stay attached (only visible ones are drawn): tab
        // switches are instant and kitty images survive, which a repaint can't bring back.
        for c in self.model.tabs() {
            for n in c.root.terminals() {
                if let Some(a) = n.terminal()
                    && !terms.iter().any(|(id, _)| *id == n.id)
                {
                    terms.push((n.id.clone(), a.to_owned()));
                }
            }
        }
        let want_terms: HashSet<String> = terms.iter().map(|(id, _)| id.clone()).collect();
        for (id, address) in terms {
            if self.terms.get(&id).is_some_and(|t| t.address == address) {
                continue;
            }
            let rec = self.live.get(&address);
            let dim = |k: &str, d: u64| rec.and_then(|r| r.get(k)).and_then(Value::as_u64).unwrap_or(d) as u16;
            let size_hint = (dim("cols", 120), dim("rows", 40));
            let view = cx.new(|cx| {
                let mut view = TerminalView::attach(self.core.clone(), address.clone(), size_hint, cx);
                if !displayed.contains(&id) {
                    view.blur();
                }
                view
            });
            self.tell_term(&view, &address, cx);
            mods::track_pane_view(id.clone(), &view);
            let (block, addr) = (id.clone(), address.clone());
            let sub = cx.subscribe_in(&view, window, move |this, _, ev: &TerminalEvent, window, cx| match ev {
                TerminalEvent::Peek(address) => this.peek_terminal(address, window, cx),
                TerminalEvent::Link(click) => this.handle_link(&block, &addr, click, window, cx),
                TerminalEvent::TitleChanged => this.publish(cx),
                TerminalEvent::ScrollChanged => {
                    mods::panes_scrolled();
                    this.refresh_snapshot_mods(cx);
                }
                TerminalEvent::SelectionChanged => this.publish_selection(&addr, window, cx),
                TerminalEvent::Ended => this.terminal_ended(&block, window, cx),
                TerminalEvent::ContextMenu(at) => {
                    this.open_menu("pane", json!({ "pane": block.trim_end_matches(SWAP), "terminal": addr }), Some(*at), window, cx)
                }
                TerminalEvent::Notice { title, body } => this.error_notice(title, body, window, cx),
            });
            let focus = view.read(cx).focus_handle().clone();
            if let Some(previous) = self.terms.insert(id, Term { view, address, focus, _sub: sub }) {
                self.publish_selection(&previous.address, window, cx);
            }
        }
        let gone: Vec<String> = self.terms.keys().filter(|id| !want_terms.contains(*id)).cloned().collect();
        for id in gone {
            if let Some(t) = self.terms.remove(&id) {
                mods::untrack_pane_view(&id);
                t.view.read(cx).detach();
                self.publish_selection(&t.address, window, cx);
            }
        }

        // A mod copy lives while its slot is in the layout, hidden or not (an
        // inactive stack child, a hidden column, a pane in another tab), so it
        // keeps its place; only shown slots start a copy. Gone or changed: dropped.
        let owned = self.owned_mods();
        let gone: Vec<_> = self.copies.iter().filter(|(slot, copy)| owned.get(*slot).is_none_or(|inst| *inst != copy.inst)).map(|(slot, _)| slot.clone()).collect();
        for slot in gone {
            self.remove_copy(&slot, window, cx);
        }
        let want: HashMap<String, Instance> = mods_visible.into_iter().collect();
        for (slot, inst) in want {
            if !self.copies.contains_key(&slot) {
                let copy = self.load(inst, window, cx);
                if slot.starts_with("float:")
                    && let Some(root) = &copy.root
                {
                    root.update(cx, |r, cx| r.set_fit_content(true, cx));
                }
                self.copies.insert(slot, copy);
            }
        }
        self.publish_shown_copies();

        // Keyboard to the focused pane when it changes (never steal it from an open dialog).
        let model_pane = self.model.focused_pane();
        let block = terminal_block(self.shown_chrome(), self.focused_pane.as_deref());
        let focused = if block.is_some() && model_pane == self.synced_model_pane {
            self.focused_pane.clone()
        } else {
            model_pane.clone()
        };
        let pane_changed = focused != self.focused_pane;
        // A pane focused some other way, or the block leaving, ends it.
        if (pane_changed && self.focused_block != focused) || self.focused_block.as_ref().is_some_and(|b| !self.mod_block_shown(b)) {
            self.focused_block = None;
        }
        // Mod blocks too, so `pane.go` goes back to a mod it came from.
        self.pane_history.retain(|id| {
            self.copies.contains_key(id) || self.model.spaces.iter().any(|s| s.tabs.iter().any(|t| t.root.find(id).is_some()))
        });
        if let Some(id) = self.focused_block.as_ref().or(model_pane.as_ref()) {
            remember_pane(&mut self.pane_history, id);
        }
        self.synced_model_pane = model_pane;
        self.focused_pane = focused.clone();
        let no_dialog = !self.overlays.iter().any(|o| o.kind.modal_keys());
        // The tab shown again (`layout.select` back from another stack child): its
        // focused pane gets the keyboard, which went to the window while it was hidden.
        let tab_shown = self.shows_tab();
        let revealed = tab_shown && !self.tab_shown;
        self.tab_shown = tab_shown;
        if terminal_block(self.shown_chrome(), focused.as_deref()).is_some() {
            if pane_changed && no_dialog && let Some(f) = focused.as_deref().and_then(|p| self.pane_focus(p, cx)) {
                f.focus(window, cx);
            }
        } else if let Some(block) = self.agent_block() {
            let shown = self.shown_agent();
            if shown != self.agent_focused || pane_changed {
                self.agent_focused = shown.clone();
                if no_dialog && let Some(t) = shown.and_then(|a| self.agent_view(&block, &a)) {
                    t.focus.focus(window, cx);
                }
            }
        } else if pane_changed {
            // Outside an agent view, the agent shown later follows the focused pane.
            self.agent = None;
            // A mod pane takes the keyboard on a click; until then the window holds
            // it, so another tab's terminal can't keep it (and pull its tab back).
            if no_dialog {
                focused.and_then(|p| self.pane_focus(&p, cx)).unwrap_or_else(|| self.focus.clone()).focus(window, cx);
            }
        } else if revealed {
            self.refocus_pane(window, cx);
        }
        if self.window_active {
            let visible = self.visible_addresses();
            let seen: Vec<String> = visible.iter().filter(|a| self.notified.remove(*a)).cloned().collect();
            crate::desktop_notify::clear(&seen);
            for addr in visible.iter().filter(|a| self.unread_terminals.remove(*a)) {
                let (machine, terminal) = addr.split_once('/').unwrap_or((crate::daemon::LOCAL_MACHINE, addr));
                read_notifications(json!({ "machine": machine, "terminal": terminal }));
            }
            self.model.mark_seen(&visible);
            let visible_tabs = self.visible_tab_ids();
            self.model.mark_tabs_seen(&visible_tabs);
        }
        self.share_seen(cx);
        self.publish_model(cx);
        self.save();
        cx.notify();
    }

    /// Shares what the person looks at as `ktrlr.seen` (docs/labels.md): an
    /// agent on screen in the active window, once per turn while it stays
    /// there, so a phone marking it unread isn't undone by a screen nobody
    /// watches. Only ever raises it. True when a status changed.
    fn share_seen(&mut self, cx: &mut Context<Self>) -> bool {
        let looking: HashSet<String> = if self.window_active { self.visible_addresses().into_iter().collect() } else { HashSet::new() };
        self.looked.retain(|a, _| looking.contains(a));
        let mut changed = false;
        for addr in looking {
            let Some(a) = self.model.agents.get(&addr) else { continue };
            let turn = a.turn;
            if a.word.is_none() || !self.live.contains_key(&addr) || self.looked.get(&addr) == Some(&turn) {
                continue;
            }
            self.looked.insert(addr.clone(), turn);
            if a.seen_turn.is_some_and(|s| s >= turn) {
                continue;
            }
            // Shown as seen now, not after the core's round trip.
            changed |= self.model.set_turn(&addr, turn, Some(turn));
            self.written_seen.insert(addr.clone(), turn);
            let core = self.core.clone();
            cx.spawn(async move |this, cx| {
                let params = json!({ "terminal": addr, "labels": { "ktrlr.seen": turn.to_string() } });
                let Err(e) = cx.background_executor().spawn(async move { core.call("terminal.label", params) }).await else { return };
                tracing::warn!("seen label for {addr}: {e:#}");
                let _ = this.update(cx, |this, _| {
                    if this.written_seen.get(&addr) == Some(&turn) {
                        this.written_seen.remove(&addr);
                        this.looked.remove(&addr);
                    }
                });
            })
            .detach();
        }
        changed
    }

    /// The keyboard never ends up nowhere. When what had it leaves the screen (a
    /// mod hidden but kept alive, a closed pane, a hidden mod focusing itself on a
    /// reload), it goes to the top dialog, else the shown agent or focused pane,
    /// else the window, where the app's keys work.
    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = self.overlays.iter().rev().find(|o| o.kind.modal_keys()).map(|o| o.focus.clone());
        // A dialog whose mod already focused something inside it (its input) keeps that:
        // handing the keyboard to the frame would leave typing with nowhere to go.
        if dialog.as_ref().is_some_and(|d| d.contains_focused(window, cx)) {
            return;
        }
        // An explicit handoff ends the mod block's turn with the keyboard.
        if dialog.is_none() && window.focus_was_yielded() {
            self.focused_block = None;
        }
        // A mod block holding the keyboard gets it back (a popup over it closed).
        if dialog.is_none() && self.focused_block.as_ref().is_some_and(|b| self.mod_block_shown(b)) {
            self.focus.focus(window, cx);
            return self.hand_keyboard();
        }
        let shown = if terminal_block(self.shown_chrome(), self.focused_pane.as_deref()).is_some() {
            self.focused_pane.as_deref().and_then(|p| self.pane_focus(p, cx))
        } else if let Some(block) = self.agent_block() {
            self.shown_agent().and_then(|a| self.agent_view(&block, &a)).map(|t| t.focus.clone())
        } else if self.shows_tab() {
            self.model.focused_pane().and_then(|p| self.pane_focus(&p, cx))
        } else {
            None
        };
        dialog.or(shown).unwrap_or_else(|| self.focus.clone()).focus(window, cx);
    }

    /// The terminal view a pane shows: the swapped-in one, else its own.
    fn pane_term(&self, pane: &str) -> Option<&Term> {
        self.swapped.get(pane).and_then(|_| self.terms.get(&format!("{pane}{SWAP}"))).or_else(|| self.terms.get(pane))
    }

    /// Key path for `terminal.copy`. Copies and clears when there is a selection.
    /// Returns whether it copied. False means the key should reach the program.
    fn copy_key(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(t) = self.focused_terminal(window, cx) else { return true };
        t.view.update(cx, |v, cx| {
            if !v.copy(cx) {
                return false;
            }
            v.clear_selection(cx);
            true
        })
    }

    /// Peeks, floats and swapped-in views own keyboard focus without changing the model pane.
    fn focused_terminal(&self, window: &Window, cx: &App) -> Option<&Term> {
        self.terms.values().find(|t| t.view.read(cx).owns_keyboard_focus(window, cx))
            .or_else(|| self.focused_pane.as_deref().and_then(|p| self.pane_term(p)))
            .or_else(|| self.model.focused_pane().and_then(|p| self.pane_term(&p)))
    }

    fn shown_terminal_view(&self, address: &str, window: &Window, cx: &App) -> Result<Entity<TerminalView>, String> {
        if !self.live.contains_key(address) {
            return Err(format!("no running terminal {address:?}"));
        }

        let own_pane = self.model.pane_of(address);
        // The view the person sees wins over a hidden one, such as a peek over its own tab's pane.
        let best = self.terms.iter().filter(|(_, t)| t.address == address).max_by_key(|(pane, t)| {
            let view = t.view.read(cx);
            (view.owns_keyboard_focus(window, cx), view.on_screen_this_frame(), own_pane.as_deref() == Some(pane.as_str()))
        });
        best.map(|(_, t)| t.view.clone()).ok_or_else(|| format!("terminal {address:?} is running but not shown in this window, so it has no view"))
    }

    fn publish_selection(&self, address: &str, window: &Window, cx: &mut Context<Self>) {
        let selection = self.shown_terminal_view(address, window, cx).ok().and_then(|view| view.read(cx).selection());
        let changed = mods::publish_selection(address, json!(selection));
        self.publish_focused_selection(window, cx);
        if changed {
            self.refresh_snapshot_mods(cx);
        }
    }

    fn publish_focused_selection(&self, window: &Window, cx: &mut Context<Self>) {
        let selection = self.focused_terminal(window, cx).and_then(|t| t.view.read(cx).selection());
        if mods::publish_focused_selection(json!(selection)) {
            self.refresh_snapshot_mods(cx);
        }
    }

    fn scroll_terminal(&self, args: &Value, window: &Window, cx: &mut Context<Self>) -> Result<(), String> {
        let target = scroll_target(args)?;

        let view = match Self::owned(args, "terminal") {
            Some(address) => self.shown_terminal_view(&address, window, cx)?,
            None => self.focused_terminal(window, cx).map(|t| t.view.clone()).ok_or("no focused terminal to scroll")?,
        };

        view.update(cx, |view, cx| view.scroll_history(target, cx));
        Ok(())
    }

    /// Gives the focused pane the keyboard, unless something other than the
    /// window holds it: a dialog, a mod block, an input.
    fn refocus_pane(&self, window: &mut Window, cx: &mut App) {
        let dialog = self.overlays.iter().any(|o| o.kind.modal_keys());
        let window_holds_keys = window.focused(cx).is_none() || self.focus.is_focused(window);
        if dialog || self.focused_block.is_some() || !window_holds_keys {
            return;
        }
        if let Some(f) = self.focused_pane.as_ref().and_then(|p| self.pane_focus(p, cx)) {
            f.focus(window, cx);
        }
    }

    fn pane_focus(&self, pane: &str, cx: &App) -> Option<FocusHandle> {
        self.pane_term(pane).map(|t| t.view.read(cx).focus_target(cx))
    }

    fn view_mod(&self, name: &str) -> Option<&Found> {
        self.folders.get(name).filter(|folder| folder.has_view)
    }

    fn load(&self, inst: Instance, window: &mut Window, cx: &mut Context<Self>) -> Copy {
        let mut copy = Copy { inst, id: 0, root: None, _watch: None, error: None };
        let (Some(runtime), Some(folder)) = (&self.runtime, self.view_mod(&copy.inst.name)) else {
            copy.error = Some(format!("no mod folder ~/.config/ktrlr/mods/{}", copy.inst.name));
            return copy;
        };
        copy.id = mods::prepare_load(&copy.inst);
        self.mod_stamps.borrow_mut().entry(copy.inst.name.clone()).or_insert_with(|| crate::files::mod_stamp(&folder.dir));
        match runtime.try_load(&folder.dir, window, cx) {
            Ok(root) => {
                if self.file_events.is_none() {
                    copy._watch = runtime.watch(&root, window, cx).map_err(|e| tracing::warn!("{}: no hot reload: {e:#}", copy.inst.name)).ok();
                }
                copy.root = Some(root);
            }
            Err(e) => {
                tracing::warn!("mod {} failed to load: {e:#}", copy.inst.name);
                copy.error = Some(format!("{e:#}"));
                if !self.restarting_mods && (out_of_memory(&e) || runtime.memory_share() >= RESTART_MODS_AT) {
                    // Finish mounting before retrying all copies. Other failures on
                    // this VM must not restart the replacement again.
                    let failed = Rc::downgrade(runtime);
                    let name = copy.inst.name.clone();
                    cx.defer_in(window, move |this, window, cx| {
                        if failed.upgrade().is_some_and(|failed| this.runtime.as_ref().is_some_and(|current| Rc::ptr_eq(&failed, current))) {
                            this.recover_mods(&BTreeSet::from([name]), window, cx);
                        }
                    });
                }
            }
        }
        copy
    }

    fn refresh_mods(&self, cx: &mut Context<Self>) {
        self.refresh_mods_matching(|_| true, None, cx);
    }

    fn refresh_snapshot_mods(&self, cx: &mut Context<Self>) {
        self.refresh_mods_matching(mods::snapshot_changed, None, cx);
    }

    fn refresh_mods_matching(&self, changed: impl Fn(u64) -> bool, mut window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(runtime) = &self.runtime {
            for c in self.copies.values() {
                if let Some(root) = &c.root
                    && changed(c.id)
                {
                    let _ = runtime.refresh(root, cx);
                    if let Some(window) = window.as_deref_mut() {
                        let view = root.read(cx).content().entity_id();
                        window.refresh_view_in_prepaint(view);
                        // A mod earlier in the frame may already have used the prior value.
                        cx.defer(move |cx| cx.notify(view));
                    }
                }
            }
        }
    }

    /// How a terminal shows (`program` for mods): its agent, else what it runs.
    /// The agents of daemon sessions and chats whose terminals the window has no pane for (a chat
    /// nobody opened here, a space without its agent's tab, another machine), so the agent lists
    /// cover every session the daemon runs. They carry no pane or tab: a row for one opens its session by address.
    fn unplaced_agents(&self, listed: &[Value]) -> Vec<Value> {
        let m = &self.model;
        let known: HashSet<&str> = listed.iter().filter_map(|a| a["address"].as_str()).collect();
        let pins = crate::daemon::with_pins(|p| p.clone());
        let candidates: Vec<(String, String, String, Option<String>)> = crate::daemon::with_sessions(|d| {
            d.items.iter().filter(|(id, item)| item["state"] == "active" && !self.space_hidden(id))
                .flat_map(|(id, item)| {
                    let name = item["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(id).to_owned();
                    item["terminals"].as_array().into_iter().flatten().filter(|t| t["role"] == "agent").filter_map(move |t| {
                        Some((id.clone(), name.clone(), t["address"].as_str()?.to_owned(), t["status"].as_str().map(str::to_owned)))
                    })
                })
                .collect()
        });
        let mut out = Vec::new();
        for (id, name, addr, daemon_status) in candidates.into_iter().filter(|c| !known.contains(c.2.as_str())) {
            // The window's word knows who looked; the daemon's is the fallback until it has one.
            let Some(status) = m.status(&addr).or_else(|| crate::sessions::static_status(daemon_status.as_deref())) else { continue };
            let a = m.agents.get(&addr);
            out.push(json!({
                "address": addr, "pane": "", "space": id, "space_name": name,
                "tab": "", "tab_index": 0, "tab_name": "", "pane_name": null,
                "status": status, "app": a.and_then(|a| a.app.clone()), "program": self.program(&addr), "title": name,
                "seq": a.map(|a| a.seq).unwrap_or(0),
                "since": self.live.get(&addr).and_then(crate::events::agent_since),
                "notify": self.agent_own_notify(&addr),
                "pinned": pins.is_pinned(crate::daemon::PinKind::Terminal, &addr),
                "focused": false,
            }));
        }
        out
    }

    /// The name the Terminals section, Pinned and pane titles show (`terminal_name`).
    fn terminal_display(&self, pane: &Node, tab: &Tab, addr: &str, program: &Value, home: &str) -> String {
        let renamed = pane.title.clone().or_else(|| (tab.root.terminals().len() == 1).then(|| tab.name.clone()));
        let program_name = program.get("name").and_then(Value::as_str).filter(|_| !program.get("shell").and_then(Value::as_bool).unwrap_or(false));
        crate::terminal_name::display_name(&crate::terminal_name::Facts { renamed: renamed.as_deref(), program: program_name, cwd: self.cwds.get(addr).map(String::as_str) }, home)
    }

    fn program(&self, addr: &str) -> Value {
        let rec = self.live.get(addr).and_then(Value::as_object);
        program_of(rec.and_then(|r| r.get("report")).unwrap_or(&Value::Null), rec.and_then(running_argv))
    }

    fn publish_layout_options(&self) -> bool {
        let values = self.chrome.resolve_options(&self.person.layouts[&self.layout_name]);
        let unavailable = self.option_projection.as_ref().map_or_else(|| json!({}), |p| p.unavailable.clone());
        mods::publish_layout_options(values) | mods::publish_unavailable_layout_options(unavailable)
    }

    /// Tells mods what changed (they re-render only if something did).
    fn publish(&mut self, cx: &mut Context<Self>) {
        if mods::publish_layout(&self.chrome) {
            self.refresh_snapshot_mods(cx);
        }
        self.publish_model(cx);
    }

    fn publish_model(&mut self, cx: &mut Context<Self>) {
        self.sessions_published = published_daemon_state();
        self.sync_terminal_padding(cx);
        let model = &self.model;
        self.gone_sessions.retain(|id| model.space(id).is_some());
        let m = &self.model;
        let home = home();
        let view_kinds = crate::features::views();
        let sessions: HashMap<String, crate::sessions::Session> = self.sessions(cx).into_iter().map(|s| (s.id.clone(), s)).collect();
        let daemon_sessions: Option<HashSet<String>> = crate::daemon::with_sessions(|d| d.loaded.then(|| d.items.keys().cloned().collect()));
        let space_colors = daemon_sessions.as_ref().map_or_else(|| mods::shared(crate::sessions::SPACE_COLORS), drop_daemon_session_colors).unwrap_or_default();
        let pins = crate::daemon::with_pins(|p| p.clone());
        let filter = self.code_filter();
        let terminal_tags = crate::daemon::with_terminal_tags(|t| t.clone());
        let spaces: Vec<Value> = m
            .spaces
            .iter()
            .enumerate()
            .filter(|(_, p)| !self.space_hidden(&p.id))
            .map(|(i, p)| {
                // The branch of the terminal the space shows first.
                let first = p.active_tab().and_then(|c| c.focused_pane()).and_then(|pane| m.address_of(&pane));
                let session = sessions.get(&p.id);
                let branch = first.and_then(|a| m.folder_info.get(&a)).and_then(|f| f.branch.clone()).or_else(|| session.and_then(|s| s.branch.clone()));
                let mut json = model::space_json(m, p, i, branch.as_deref(), &home);
                // A tab that is one view pane says which, so a tab bar can show its title and icon.
                for (tab, out) in p.tabs.iter().zip(json["tabs"].as_array_mut().into_iter().flatten()) {
                    let only = tab.root.panes();
                    if let [pane] = only.as_slice()
                        && let Some(kind) = pane.content().and_then(|c| crate::features::view_kind_of(&view_kinds, c))
                    {
                        out["view"] = json!({ "kind": kind.kind, "title": kind.title, "icon": kind.icon });
                    }
                }
                json["color"] = match session {
                    Some(s) => s.color.as_ref().map_or(Value::Null, |c| json!(c)),
                    None => space_colors.get(&p.id).filter(|c| c.is_string()).cloned().unwrap_or(Value::Null),
                };
                // What people call it: a space's id or folder name is never a session's name.
                json["title"] = session.map(|s| s.name.as_str()).filter(|n| !n.is_empty()).map_or_else(|| json["name"].clone(), |n| json!(n));
                json["repo"] = session.and_then(|s| s.repo.as_ref()).map_or(Value::Null, |r| json!(r.name));
                let is_session = !p.is_page_space() && crate::sessions::is_session(&p.id, p.holds_plain_terminals(), daemon_sessions.as_ref());
                json["session"] = json!(is_session);
                // Whether the shown page tab's filter can list its terminals under Terminals; each pane's `listed` says which it does.
                json["listed"] = json!(is_session || !p.is_page_space() && filter.shows(crate::sessions::filter::Kind::Terminal) && filter.shows_machine(p.machine.as_deref()));
                json["notify"] = json!(self.session_notify_mode(&p.id).name());
                json["pinned"] = json!(pins.is_pinned(crate::daemon::PinKind::Session, &p.id));
                json["sessionState"] = crate::daemon::with_sessions(|d| d.items.get(&p.id).map(|s| s["state"].clone())).unwrap_or(Value::Null);
                json["refuses"] = crate::daemon::with_sessions(|d| d.items.get(&p.id).map(|s| s["refuses"].clone())).filter(Value::is_array).unwrap_or_else(|| json!([]));
                json["git"] = crate::daemon::with_sessions(|d| d.items.get(&p.id).map(|s| s["git"].clone())).filter(Value::is_object).unwrap_or(Value::Null);
                json["pr"] = crate::daemon::with_sessions(|d| d.items.get(&p.id).map(|s| s["pr"].clone())).filter(Value::is_object).unwrap_or(Value::Null);
                json["tags"] = crate::daemon::with_sessions(|d| d.items.get(&p.id).map(|s| s["tags"].clone())).filter(Value::is_array).unwrap_or_else(|| json!([]));
                json
            })
            .collect();
        // A window's terminal with the keyboard first, then a layout terminal block.
        let block = overlay_terminal_block(&self.overlays, self.window_terminal.as_deref())
            .or_else(|| terminal_block(self.shown_chrome(), self.focused_pane.as_deref()));
        let focused_pane = if block.is_some() { None } else { m.focused_pane() };
        let mut agents = Vec::new();
        let mut panes = Vec::new();
        for pr in m.spaces.iter().filter(|p| !self.space_hidden(&p.id)) {
            for (ci, ctx) in pr.tabs.iter().enumerate() {
                for p in ctx.root.panes() {
                    let focused = m.active.as_deref() == Some(pr.id.as_str()) && focused_pane.as_deref() == Some(p.id.as_str());
                    let zoomed = ctx.zoomed.as_deref() == Some(p.id.as_str());
                    // A mod pane: what it shows, no terminal.
                    if let Some(content @ Content::Mod { name, .. }) = p.content() {
                        let kind = crate::features::view_kind_of(&view_kinds, content);
                        panes.push(json!({
                            "pane": p.id, "terminal": null, "mod": name, "view": kind.map(|k| k.kind.clone()), "icon": kind.map(|k| k.icon.clone()), "tab": ctx.id,
                            "title": kind.map_or(name.as_str(), |k| k.title.as_str()), "name": p.title, "focused": focused, "zoomed": zoomed, "movable": self.pane_movable(&p.id), "pinned": false,
                        }));
                        continue;
                    }
                    // A view pane: its kind's title and icon, so a pane header names it as a tab does.
                    if let Some(Content::View { view, .. }) = p.content() {
                        let kind = view_kinds.iter().find(|k| &k.kind == view);
                        panes.push(json!({
                            "pane": p.id, "terminal": null, "view": view, "icon": kind.map(|k| k.icon.clone()), "tab": ctx.id,
                            "title": kind.map_or(view.as_str(), |k| k.title.as_str()), "name": p.title, "focused": focused, "zoomed": zoomed, "movable": self.pane_movable(&p.id), "pinned": false,
                        }));
                        continue;
                    }
                    let Some(addr) = p.terminal() else { continue };
                    let a = m.agents.get(addr);
                    let title = self.terms.get(&p.id).map(|t| t.view.read(cx).title.clone()).or_else(|| {
                        self.live.get(addr).and_then(|r| r.get("title")).and_then(Value::as_str).map(str::to_owned)
                    });
                    let program = self.program(addr);
                    let display = self.terminal_display(&p, ctx, addr, &program, &home);
                    let tags = terminal_tags.of(addr);
                    let plain = !pr.is_page_space() && !crate::sessions::is_session(&pr.id, pr.holds_plain_terminals(), daemon_sessions.as_ref());
                    let listed = !plain || filter.matches_terminal(pr.machine.as_deref(), tags, &display);
                    panes.push(json!({
                        "pane": p.id, "terminal": addr, "tab": ctx.id, "title": title.clone().unwrap_or_default(), "name": p.title, "display": display,
                        "tags": tags, "listed": listed,
                        "cwd": self.cwds.get(addr), "branch": m.folder_info.get(addr).and_then(|f| f.branch.clone()),
                        "status": m.status(addr), "app": a.and_then(|a| a.app.clone()), "program": program,
                        "focused": focused, "zoomed": zoomed, "movable": self.pane_movable(&p.id),
                        "pinned": pins.is_pinned(crate::daemon::PinKind::Terminal, addr),
                    }));
                    let Some(status) = m.status(addr) else { continue };
                    agents.push(json!({
                        "address": addr, "pane": p.id, "space": pr.id, "space_name": m.space_name(pr, &home),
                        "tab": ctx.id, "tab_index": ci + 1, "tab_name": Model::tab_name(pr, ctx), "pane_name": p.title,
                        "status": status, "app": a.and_then(|a| a.app.clone()), "program": self.program(addr), "title": title.unwrap_or_default(),
                        "seq": a.map(|a| a.seq).unwrap_or(0),
                        "since": self.live.get(addr).and_then(crate::events::agent_since),
                        "notify": self.agent_own_notify(addr),
                        "pinned": pins.is_pinned(crate::daemon::PinKind::Terminal, addr),
                        "focused": m.active.as_deref() == Some(pr.id.as_str()) && focused_pane.as_deref() == Some(p.id.as_str()),
                    }));
                }
            }
        }
        agents.extend(self.unplaced_agents(&agents));
        let focused = m.active_space().and_then(|p| {
            let ctx = p.active_tab()?;
            if let Some(block) = block {
                let address = block.terminal()?;
                return Some(json!({ "space": p.id, "tab": ctx.id, "pane": null, "terminal": address,
                    "shown": null, "agent": self.shown_agent(), "cwd": self.cwds.get(address) }));
            }
            let pane = ctx.focused_pane()?;
            let cwd = (if self.shows_agent() { self.shown_agent() } else { m.address_of(&pane) }).and_then(|a| self.cwds.get(&a).cloned());
            Some(json!({ "space": p.id, "tab": ctx.id, "terminal": m.address_of(&pane), "shown": self.swapped.get(&pane),
                "pane": pane, "agent": self.shown_agent(), "cwd": cwd }))
        });
        let machines = self.documents.iter().map(|(name, slot)| json!({
            "name": (!name.is_empty()).then_some(name), "layout": slot.layout(),
        })).collect();
        let mut changed = mods::publish_machines(Value::Array(machines));
        changed |= mods::publish_daemon_machines(Value::Array(crate::daemon::with_machines(|m| m.list())));
        changed |= mods::publish_workspaces(startable_workspaces());
        changed |= mods::publish_notifications(notifications_value());
        changed |= mods::publish_spaces(Value::Array(spaces));
        changed |= mods::publish_agents(Value::Array(agents));
        let named: Vec<usize> = (0..panes.len()).filter(|&i| panes[i].get("display").is_some()).collect();
        let rows: Vec<_> = named
            .iter()
            .map(|&i| {
                let text = |key: &str| panes[i].get(key).and_then(Value::as_str).map(str::to_owned);
                (text("display").unwrap_or_default(), text("cwd"), text("machine"))
            })
            .collect();
        for (&i, detail) in named.iter().zip(crate::terminal_name::details(&rows, &home)) {
            panes[i]["detail"] = json!(detail);
        }
        changed |= mods::publish_panes(Value::Array(panes));
        changed |= mods::publish_focused(focused.unwrap_or(Value::Null));
        changed |= mods::publish_floats(self.float_placements());
        if changed {
            self.refresh_snapshot_mods(cx);
        }
        self.write_where(cx);
    }

    /// Tells the core where each terminal lives, in words: the `where` label,
    /// `<space> / <tab>`, which hc shows in its picker and `ls`.
    /// Sub-agents get their parent's. The ids (`ktrlr.space`,
    /// `ktrlr.tab`) are what the app groups by; only this follows renames
    /// and moves. Written only when it changes.
    fn write_where(&mut self, cx: &mut Context<Self>) {
        let m = &self.model;
        let home = home();
        let mut want: HashMap<String, String> = HashMap::new();
        for p in &m.spaces {
            let name = m.space_name(p, &home);
            for c in &p.tabs {
                for a in model::addresses(&c.root) {
                    want.insert(a, format!("{name} / {}", Model::tab_name(p, c)));
                }
            }
        }
        for addr in self.live.keys() {
            if want.contains_key(addr) {
                continue;
            }
            let mut cur = addr.clone();
            for _ in 0..32 {
                let Some(p) = self.live.get(&cur).and_then(|r| r.get("parent")).and_then(Value::as_str) else { break };
                if let Some(place) = want.get(p).cloned() {
                    want.insert(addr.clone(), place);
                    break;
                }
                cur = p.to_owned();
            }
        }
        self.written_where.retain(|a, _| self.live.contains_key(a));
        for (addr, place) in want {
            if self.written_where.get(&addr) == Some(&place) || !self.live.contains_key(&addr) {
                continue;
            }
            // Off the UI thread (a terminal on a slow machine answers late); a
            // failed write is forgotten so the next publish tries again.
            self.written_where.insert(addr.clone(), place.clone());
            let core = self.core.clone();
            cx.spawn(async move |this, cx| {
                let params = json!({ "terminal": addr, "labels": { "where": place } });
                let Err(e) = cx.background_executor().spawn(async move { core.call("terminal.label", params) }).await else { return };
                tracing::warn!("where label for {addr}: {e:#}");
                let _ = this.update(cx, |this, _| {
                    if this.written_where.get(&addr) == Some(&place) {
                        this.written_where.remove(&addr);
                    }
                });
            })
            .detach();
        }
    }

    fn flush_documents(&mut self, refresh: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.draining || !self.documents_watching { return; }
        let generation = self.core_generation;
        for (machine, slot) in &mut self.documents {
            slot.dirty |= refresh;
            if !slot.ready() { continue; }
            let doc = crate::mirror::Document::capture(&self.model, (!machine.is_empty()).then_some(machine.as_str()));
            let write = (self.drag.is_none() && slot.available && slot.document.as_ref() != Some(&doc)).then_some(doc);
            if write.is_none() && slot.available && !slot.dirty { continue; }
            let (tx, rx) = std::sync::mpsc::channel();
            slot.pending = Some(rx);
            slot.dirty = false;
            let work = crate::mirror_sync::Work { machine: machine.clone(), version: slot.version, write };
            let core = self.core.clone();
            // Quit can block the foreground before the continuation gets a turn.
            let job = cx.background_executor().spawn(async move {
                let (machine, outcome) = crate::mirror_sync::round(&core, work);
                let _ = tx.send(outcome);
                machine
            });
            cx.spawn_in(window, async move |this, cx| {
                let machine = job.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if generation != this.core_generation || this.draining { return; }
                    let result = this.documents.get_mut(&machine).and_then(|s| s.pending.take()).and_then(|rx| rx.try_recv().ok());
                    if let Some(result) = result
                        && this.documents_updated(None, vec![(machine, result)], window, cx) { this.sync(window, cx); }
                });
            }).detach();
        }
    }

    fn layout_notice(&mut self, title: &str, body: &str, window: &mut Window, cx: &mut Context<Self>) {
        let spec = json!({"kind":"toast", "notification":{"title":title,"body":body,"level":"info"}});
        self.open_overlay(mods::new_overlay_id(), spec, window, cx);
    }

    /// Finish the accepted edit and any newer projection before the window goes.
    pub fn drain_documents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.draining { return; }
        self.save();
        self.draining = true;
        QUITTING.store(true, std::sync::atomic::Ordering::SeqCst);
        while let Some(address) = self.pending_terminals.keys().next().cloned() {
            let pending = self.pending_terminals.remove(&address).unwrap();
            let timeout = Duration::from_secs(if address.contains('/') { 2 } else { 10 });
            let result = pending.reply.recv_timeout(timeout).unwrap_or_else(|e| Err(format!("terminal change did not finish before quit: {e}")));
            self.apply_terminal_change(address, pending.change, result, window, cx);
        }
        let machines = self.documents.keys().cloned().collect::<Vec<_>>();
        for machine in machines {
            let timeout = Duration::from_secs(if machine.is_empty() { 10 } else { 2 });
            let deadline = Instant::now() + timeout;
            let pending = self.documents.get_mut(&machine).and_then(|s| s.pending.take());
            if let Some(pending) = pending {
                match pending.recv_timeout(timeout) {
                    Ok(result) => { self.documents_updated(None, vec![(machine.clone(), result)], window, cx); }
                    Err(e) => {
                        tracing::error!("layout on {machine:?} could not finish saving before quit: {e}");
                        continue;
                    }
                }
            }
            let slot = &self.documents[&machine];
            let doc = crate::mirror::Document::capture(&self.model, (!machine.is_empty()).then_some(machine.as_str()));
            if slot.document.as_ref() == Some(&doc) { continue; }
            if !slot.available {
                tracing::error!("layout on {machine:?} could not save before quit: {}", slot.error.as_deref().unwrap_or("machine unavailable"));
                continue;
            }
            let work = crate::mirror_sync::Work { machine: machine.clone(), version: slot.version, write: Some(doc) };
            let result = crate::mirror_sync::round_timeout(&self.core, work, deadline.saturating_duration_since(Instant::now()));
            self.documents_updated(None, vec![result], window, cx);
        }
        self.save_view();
    }

    fn documents_updated(&mut self, machines: Option<Value>, results: Vec<(String, crate::mirror_sync::Outcome)>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        use crate::mirror_sync::Outcome;
        let mut changed = false;
        // The listing every 500 ms brings the machines alone: redraw only when
        // one's state moved, or the whole window draws twice a second for nothing.
        let shown = |d: &std::collections::BTreeMap<String, crate::mirror_sync::Slot>| {
            d.iter().map(|(m, s)| (m.clone(), s.connected, s.available, s.blocked, s.error.clone(), s.layout())).collect::<Vec<_>>()
        };
        let (listing, was) = (results.is_empty(), shown(&self.documents));
        for (machine, result) in results {
            let Some(slot) = self.documents.get_mut(&machine) else { continue };
            let first = slot.document.is_none();
            slot.read_attempted = true;
            let (document, version, replace, conflict) = match result {
                Outcome::Read(d, v) => {
                    let replace = !slot.available || slot.version != v || slot.document.is_none();
                    let projection = crate::mirror::Document::capture(&self.model, (!machine.is_empty()).then_some(machine.as_str()));
                    let unsent = slot.document.as_ref().is_some_and(|old| old != &projection);
                    let conflict = replace && unsent && projection != d;
                    (d, v, replace, conflict)
                }
                Outcome::Written(d, v) => (d, v, false, false),
                Outcome::Conflict(d, v) => {
                    let projection = crate::mirror::Document::capture(&self.model, (!machine.is_empty()).then_some(machine.as_str()));
                    let conflict = projection != d;
                    (d, v, true, conflict)
                }
                error @ (Outcome::Unavailable(_) | Outcome::Undecodable(_) | Outcome::Blocked(_)) => {
                    let blocked = !matches!(&error, Outcome::Unavailable(_));
                    let error = match error {
                        Outcome::Unavailable(e) | Outcome::Undecodable(e) | Outcome::Blocked(e) => e,
                        _ => unreachable!(),
                    };
                    let notify = slot.connected && blocked && slot.notified_error.as_ref() != Some(&error);
                    slot.available = false;
                    slot.blocked = blocked;
                    if slot.connected || slot.error.is_none() { slot.error = Some(error.clone()); }
                    if notify {
                        tracing::warn!("layout on {machine:?} unavailable: {error}");
                        slot.notified_error = Some(error.clone());
                        self.layout_notice("Layout unavailable", &format!("{}: {error}", if machine.is_empty() { "This machine" } else { &machine }), window, cx);
                    }
                    continue;
                }
            };
            slot.version = version;
            slot.available = slot.connected;
            slot.blocked = false;
            if slot.connected { slot.error = None; slot.notified_error = None; }
            slot.document = Some(document.clone());
            if replace {
                let on = (!machine.is_empty()).then_some(machine.as_str());
                document.replace(&mut self.model, on);
                if first && let Some(view) = &self.initial_view { view.apply_machine(&mut self.model, on); }
                // The view's fallback picks the first space, which another page may not show.
                let tabs = crate::pages::load(&crate::pages::kinds());
                self.fit_active_space(&tabs, &self.layout_name.clone(), false);
                changed = true;
            }
            if conflict {
                self.layout_notice("Layout changed elsewhere", "The other screen's layout is shown.", window, cx);
            }
        }
        if let Some(machines) = machines {
            // Temporary machines are agents' short-lived sandboxes: the app leaves them out.
            let kept = || machines["machines"].as_array().into_iter().flatten().filter(|m| m["temporary"] != true);
            let states = kept().filter_map(|m| Some((m["name"].as_str()?, m["state"].as_str()?))).collect::<HashMap<_, _>>();
            for machine in kept() {
                let Some(name) = machine["name"].as_str() else { continue };
                let state = machine["state"].as_str().unwrap_or("unavailable");
                let reason = (state != "connected").then(|| machine["why"].as_str().map(str::to_owned).unwrap_or_else(|| match state {
                    "needs_update" => format!("{name} needs a core update; run hc machine update {name}"),
                    "needs_login" => format!("{name} needs login; run hc machine login {name}"),
                    _ => format!("{name} is {state}"),
                }));
                let slot = self.documents.entry(name.to_owned()).or_default();
                slot.connection(state == "connected", machine["since_ms"].as_u64(), reason);
                slot.legacy_child_lifetime = core_client::compat::legacy_child_lifetime(&machine["version"]);
            }
            if self.model.spaces.iter().any(|s| s.machine.as_deref().is_some_and(|m| !states.contains_key(m))) {
                let mut view = crate::mirror::View::capture(&self.model);
                if let Some(saved) = &self.initial_view {
                    view.preserve_unloaded(saved, |m| self.documents.get(m.unwrap_or("")).is_some_and(|s| s.document.is_some()));
                }
                self.initial_view = Some(view);
            }
            self.documents.retain(|m, _| m.is_empty() || states.contains_key(m.as_str()));
            let before = self.model.spaces.len();
            self.model.spaces.retain(|s| s.machine.as_deref().is_none_or(|m| states.contains_key(m)));
            changed |= before != self.model.spaces.len();
        }
        if !listing || changed || shown(&self.documents) != was {
            self.publish(cx);
            cx.notify();
        }
        changed
    }

    // ---- core facts --------------------------------------------------------

    /// Opens a link no mod took. A loopback web link from another machine's terminal names that
    /// machine's port: it is forwarded here first (`port.forward`), then opened on the forward.
    fn open_native(&mut self, target: crate::links::Target, machine: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let remote = match (&target, machine) {
            (crate::links::Target::Url(url), Some(machine)) if machine != crate::daemon::LOCAL_MACHINE => crate::links::Loopback::parse(url).map(|l| (l, machine)),
            _ => None,
        };
        let Some((loopback, machine)) = remote else {
            crate::links::open(&target);
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let port = loopback.port;
            let on = machine.clone();
            let reply = cx.background_executor().spawn(async move { crate::daemon::call("port.forward", json!({ "machine": on, "port": port })) }).await;
            match reply.map(|r| r["local_port"].as_u64().and_then(|p| u16::try_from(p).ok())) {
                Ok(Some(local)) => crate::links::open(&crate::links::Target::Url(loopback.here(local))),
                failed => {
                    let body = match failed {
                        Err(e) if e.data.hint.is_empty() => e.message,
                        Err(e) => format!("{}\n\n{}", e.message, e.data.hint),
                        Ok(_) => "port.forward answered no local port".to_owned(),
                    };
                    let _ = this.update_in(cx, |this, window, cx| this.error_notice(&format!("Couldn't open port {port} of {machine}"), &body, window, cx));
                }
            }
        })
        .detach();
    }

    fn handle_link(&mut self, block: &str, address: &str, click: &crate::links::Click, window: &mut Window, cx: &mut Context<Self>) {
        let pane = block.strip_suffix(SWAP).unwrap_or(block);
        let tab = self.model.tab_of(pane);
        let space = self.model.space_of(pane).or_else(|| self.model.active_space());
        let source = json!({
            "terminal": address,
            "machine": address.split_once('/').map(|(machine, _)| machine),
            "cwd": self.cwds.get(address),
            "pane": tab.map(|_| pane),
            "tab": tab.or_else(|| self.model.active_tab()).map(|t| &t.id),
            "space": space.map(|s| &s.id),
        });
        let handlers: Vec<_> = click.handlers.iter().map(|(id, link)| {
            (id.clone(), (self.folders.get(id).map(|f| f.dir.clone()), link.clone()))
        }).collect();
        let native = click.native.clone();
        let machine = address.split_once('/').map(|(machine, _)| machine.to_owned());
        let id = mods::new_overlay_id();
        let task_id = id.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = crate::links::dispatch(handlers, |name, (dir, link)| {
                let call = this.update_in(cx, |this, window, cx| {
                    this.link_errors.remove(name);
                    let dir = dir.ok_or_else(|| anyhow::anyhow!("no mod folder {name:?}"))?;
                    let payload = json!({ "link": link, "source": source });
                    Ok::<_, anyhow::Error>(mods::handle_link(name, &dir, &payload, window, cx))
                });
                async move {
                    let call = call.map_err(|e| e.to_string())?.map_err(|e| format!("{e:#}"))?;
                    call.await.map_err(|e| format!("{e:#}"))
                }
            }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(task) = this.link_tasks.remove(&task_id) {
                    task.detach();
                }
                match result {
                    Ok(false) => {
                        if let Some(target) = native {
                            this.open_native(target, machine, window, cx);
                        }
                    }
                    Ok(true) => {}
                    Err((name, error)) => {
                        tracing::warn!(mod_name = %name, "link.js: {error}");
                        this.error_notice(&format!("Link handler {name} failed"), &error, window, cx);
                        this.link_errors.insert(name, error);
                    }
                }
            });
        });
        self.link_tasks.insert(id, task);
    }

    fn tell_term(&self, view: &Entity<TerminalView>, addr: &str, cx: &mut Context<Self>) {
        let cwd = self.cwds.get(addr).map(std::path::PathBuf::from);
        let record = self.live.get(addr);
        let to_program = record.and_then(|r| r.pointer("/labels/ktrlr.right-click")).and_then(Value::as_str) == Some("program");
        view.update(cx, |v, _| {
            v.cwd = cwd;
            v.link_handlers = self.link_handlers.clone();
            v.right_click_to_program = to_program;
        });
    }

    fn terminals_listed(&mut self, v: Value, window: &mut Window, cx: &mut Context<Self>) {
        let mut list = v.get("terminals").cloned().unwrap_or(Value::Array(vec![]));
        let mut live = HashMap::new();
        for t in list.as_array_mut().into_iter().flatten() {
            let Some(obj) = t.as_object_mut() else { continue };
            let report = obj.remove("status").unwrap_or(Value::Null);
            let word = crate::events::status_word(&report).clone();
            obj.insert("status".into(), word);
            obj.insert("program".into(), program_of(&report, running_argv(obj)));
            obj.insert("report".into(), report);
            // As the panes show it: a spinning title would change every listing.
            if let Some(title) = obj.get("title").and_then(Value::as_str).map(|t| crate::terminal::shown_title(t).into_owned()) {
                obj.insert("title".into(), title.into());
            }
            if let Some(a) = obj.get("address").and_then(Value::as_str) {
                live.insert(a.to_owned(), Value::Object(obj.clone()));
            }
            obj.remove(crate::events::AGENT_SINCE);
        }
        self.live = live;
        self.closing_terminals.retain(|addr, completed| !*completed || self.live.contains_key(addr));
        // A new sub-agent changes only this list; mods that show teams need to redraw.
        let terminals_changed = mods::publish_terminals(list);
        self.tend_terminals(true, window, cx);
        if terminals_changed {
            self.refresh_snapshot_mods(cx);
        }
    }

    /// Every tick, with or without news from the core: where the terminals go
    /// (a layout that arrived late can place one now), what they mean now (a
    /// finished agent you're looking at is no longer news), their folders, their
    /// streams. `listed`: the list itself changed.
    fn tend_terminals(&mut self, listed: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Place newly labeled terminals first, so a delivered alert finds its pane.
        let mut changed = self.reconcile(window, cx);
        let visible: HashSet<String> = self.visible_addresses().into_iter().collect();
        for (addr, rec) in &self.live {
            let word = rec.get("status").and_then(Value::as_str).map(str::to_owned);
            let app = rec.get("report").and_then(|r| r.get("app")).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
            let looking = visible.contains(addr) && self.window_active;
            changed |= self.model.set_word(addr, word, app, looking);
            let turn = rec.get("turn").and_then(Value::as_u64).unwrap_or(0);
            let label = rec.pointer("/labels/ktrlr.seen").and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
            changed |= self.model.set_turn(addr, turn, label.max(self.written_seen.get(addr).copied()));
        }
        self.written_seen.retain(|a, _| self.live.contains_key(a));
        self.notified.retain(|a| self.live.contains_key(a));
        self.unread_terminals.retain(|a| self.live.contains_key(a));
        changed |= self.share_seen(cx);
        self.track_folders(cx);
        for t in self.terms.values() {
            if self.live.get(&t.address).is_some_and(|r| r["pid"].as_u64().is_some()) {
                t.view.update(cx, |v, cx| v.reattach_if_needed(self.core.clone(), cx));
            }
            self.tell_term(&t.view, &t.address, cx);
        }
        if changed {
            self.sync(window, cx);
        } else if listed {
            self.publish(cx);
        }
    }

    /// Opens "Update your machines" when the daemon marks a machine outdated that
    /// the person was not asked about since the app started (`machine_prompt`).
    fn prompt_machine_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.machine_prompt_overlay.as_ref().is_some_and(|id| self.overlays.iter().any(|o| &o.id == id));
        let machines = crate::daemon::with_machines(|m| m.list());
        if !self.machine_prompt.due(&machines, settings::get().machine_update_prompt, open) {
            return;
        }
        let id = mods::new_overlay_id();
        self.machine_prompt_overlay = Some(id.clone());
        self.open_overlay(id, json!({ "mod": "machine-update", "kind": "dialog", "width": 520 }), window, cx);
    }

    /// Delivers the rows the daemon appended to its notification history. This is the one path to the
    /// person: the daemon sees every agent whether or not the window is open, so the app only decides
    /// how to show a row (sound, toast, desktop, Dock) from where the person is looking.
    fn deliver_notifications(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for row in crate::daemon::take_notifications() {
            if !row["read_at"].is_null() {
                continue;
            }
            let machine = row["machine"].as_str().filter(|m| !m.is_empty()).unwrap_or(crate::daemon::LOCAL_MACHINE);
            let address = row["terminal"].as_str().map(|t| if machine == crate::daemon::LOCAL_MACHINE { t.to_owned() } else { crate::mirror::qualify(t, Some(machine)) });
            let alert = match (row["kind"].as_str(), row["event"].as_str()) {
                (Some("agent"), Some("needs_you")) => Some(model::Alert::Blocked),
                (Some("agent"), Some("finished")) => Some(model::Alert::Done),
                (Some("agent"), Some("stopped")) => Some(model::Alert::Exited),
                _ => None,
            };
            match (alert, address) {
                (Some(alert), Some(addr)) => self.alert(&addr, alert, &row, window, cx),
                (_, address) => self.raised(&row, address, window, cx),
            }
        }
    }

    /// Tells the person an agent needs them or finished: Ktrlr's sounds, and a
    /// toast (drawn by the `toast` mod; click it to go there) unless they're
    /// looking at that agent, whose row is then read at once.
    fn alert(&mut self, addr: &str, alert: model::Alert, row: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let looking = self.window_active && self.visible_addresses().iter().any(|a| a == addr);
        let delivery = self.delivery_for(row, Some(addr), looking);
        if delivery.sound {
            crate::sound::play(if alert == model::Alert::Blocked { crate::sound::Alert::Blocked } else { crate::sound::Alert::Done });
        }
        if delivery.bounce {
            crate::desktop_notify::attention();
        }
        // Needing the person brings a settled tab back.
        if !delivery.is_silent()
            && (alert == model::Alert::Blocked || !looking)
            && let Some(ctx) = self.model.pane_of(&self.root_agent(addr)).and_then(|p| self.model.tab_of(&p)).map(|c| c.id.clone())
            && self.model.unsettle(&ctx)
        {
            self.save();
            self.publish(cx);
        }
        if looking {
            read_notifications(json!({ "ids": [row["id"]] }));
            return;
        }
        self.unread_terminals.insert(addr.to_owned());
        if delivery.is_silent() {
            return;
        }
        let rec = self.live.get(addr);
        let mut notification = if rec.is_some() { self.agent_notification(addr, alert) } else { row_notification(row, if alert == model::Alert::Blocked { "error" } else { "info" }) };
        if delivery.desktop {
            self.send_desktop(addr, &notification);
        }
        notification["action"] = json!({ "name": "agent.focus", "args": { "terminal": addr } });
        notification["read"] = json!({ "ids": [row["id"]] });
        if delivery.toast {
            self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx);
        }
    }

    /// A row raised by `ktrl notify` or a mod: its own title and body, and a click goes to what it is about.
    fn raised(&mut self, row: &Value, address: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let needs = row["level"] == "needs";
        let mut notification = row_notification(row, if needs { "error" } else { "info" });
        let machine = row["machine"].as_str().filter(|m| !m.is_empty() && *m != crate::daemon::LOCAL_MACHINE);
        let session = row["session"].as_str().map(|s| crate::mirror::qualify(s, machine));
        match (&address, session) {
            (Some(addr), _) if self.live.contains_key(addr) => notification["action"] = json!({ "name": "agent.focus", "args": { "terminal": addr } }),
            (_, Some(id)) if self.model.space(&id).is_some() => notification["action"] = json!({ "name": "space.select", "args": { "id": id } }),
            _ => {}
        }
        let delivery = self.delivery_for(row, address.as_deref(), false);
        if delivery.sound {
            crate::sound::play(if needs { crate::sound::Alert::Blocked } else { crate::sound::Alert::Done });
        }
        if delivery.bounce {
            crate::desktop_notify::attention();
        }
        if delivery.desktop {
            let key = address.clone().unwrap_or_else(|| format!("notification-{}", row["id"]));
            self.send_desktop(&key, &notification);
        }
        if let Some(addr) = address {
            self.unread_terminals.insert(addr);
        }
        notification["read"] = json!({ "ids": [row["id"]] });
        if delivery.toast {
            self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx);
        }
    }

    /// One desktop notification per key: a later one for the same terminal replaces it.
    fn send_desktop(&mut self, key: &str, notification: &Value) {
        let line = |k: &str| notification[k].as_str().unwrap_or_default().to_owned();
        let body = [line("body"), line("detail")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
        crate::desktop_notify::send(key, &line("title"), &body);
        self.notified.insert(key.to_owned());
    }

    /// The rich toast for an agent the window knows: its session by name, its task, what it waits on, where it is.
    fn agent_notification(&self, addr: &str, alert: model::Alert) -> Value {
        let rec = self.live.get(addr);
        let reported = |key: &str| rec.and_then(|r| r.pointer(key)).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        let app = self.model.agents.get(addr).and_then(|a| a.app.clone()).or_else(|| reported("/status/app")).or_else(|| reported("/report/app"));
        let name = rec
            .and_then(|r| r.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned))
            .or_else(|| app.as_deref().map(crate::programs::name))
            .unwrap_or_else(|| "An agent".into());
        // A sub-agent lives where its top agent does.
        let home = self.root_agent(addr);
        let place = self.model.pane_of(&home).and_then(|pane| {
            let (p, c) = (self.model.space_of(&pane)?, self.model.tab_of(&pane)?);
            Some(format!("{} / {}", self.model.space_name(p, &self::home()), Model::tab_name(p, c)))
        });
        let machine = addr.split_once('/').map(|(m, _)| m);
        let top = self.live.get(&home).or(rec);
        let (session, task) = crate::agent_toast::session_and_task(top, machine);
        let text = |r: Option<&Value>, key: &str| r.and_then(|r| r.pointer(key)).and_then(Value::as_str).map(str::to_owned);
        let (msg, topic) = (text(rec, "/status/msg"), text(top, "/title"));
        let facts = crate::agent_toast::Facts {
            agent: &name, session: session.as_ref(), task: task.as_deref(), msg: msg.as_deref(), topic: topic.as_deref(), place: place.as_deref(), machine,
        };
        crate::agent_toast::notification(alert, &facts)
    }

    /// Keeps the model true to core, on every listing: drops panes whose terminal
    /// is gone (ended while hidden, or while the app was closed) and places
    /// terminals labeled `ktrlr.space` that aren't shown (started by an
    /// agent, a script, or before a restart). Returns whether anything changed.
    fn reconcile(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // No fresh shells while quitting: the next start brings them back.
        if QUITTING.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        let missing = self.model.tabs().flat_map(|c| c.root.terminals()).chain(self.chrome.terminals())
            .filter_map(|n| n.terminal().filter(|a| !self.live.contains_key(*a) && !self.just_born(a)).map(|a| (n.id.clone(), a.to_owned())))
            .collect::<Vec<_>>();
        if !missing.is_empty() && !self.checking_closed {
            self.check_closed(missing, window, cx);
        }
        let mut orphans = BTreeMap::<String, Vec<Adoption>>::new();
        for (addr, record) in &self.live {
            let machine = addr.split_once('/').map(|(m, _)| m);
            let key = machine.unwrap_or("");
            if self.checking_adoptions.contains(key)
                || !self.documents.get(key).is_some_and(|s| s.available)
                || self.model.pane_of(addr).is_some()
                || self.changing_terminals.contains(addr)
                || self.closing_terminals.contains_key(addr)
            {
                continue;
            }
            let Some(space) = record.pointer("/labels/ktrlr.space").and_then(Value::as_str).filter(|s| !s.is_empty()) else { continue; };
            let tab = record.pointer("/labels/ktrlr.tab").and_then(Value::as_str).filter(|s| !s.is_empty());
            orphans.entry(key.to_owned()).or_default().push((
                addr.clone(), crate::mirror::qualify(space, machine), tab.map(|t| crate::mirror::qualify(t, machine)),
            ));
        }
        for (machine, orphans) in orphans {
            self.start_adoptions(machine, orphans, window, cx);
        }
        false
    }

    /// Shows the pending space when it exists. A session whose terminals never
    /// arrive stops waiting after a minute, so a later adoption does not jump.
    fn show_pending_space(&mut self, cx: &mut Context<Self>) {
        let Some((id, since)) = self.pending_space.clone() else { return };
        match pending_space(&self.model, &id, since.elapsed()) {
            Pending::Show => {
                self.model.active = Some(id);
                self.pending_space = None;
                cx.notify();
            }
            Pending::GiveUp => self.pending_space = None,
            Pending::Wait => {}
        }
    }

    fn start_adoptions(&mut self, machine: String, orphans: Vec<Adoption>, window: &mut Window, cx: &mut Context<Self>) {
        self.checking_adoptions.insert(machine.clone());
        let generation = self.core_generation;
        let mut checks = Vec::with_capacity(orphans.len());
        for (addr, space, tab) in orphans {
            self.changing_terminals.insert(addr.clone());
            let core = self.core.clone();
            checks.push(cx.background_executor().spawn(async move {
                let ready = ready_to_adopt(|method, params| core.call(method, params), &addr, &space, tab.as_deref());
                ((addr, space, tab), matches!(ready, Ok(true)))
            }));
        }
        cx.spawn_in(window, async move |this, cx| {
            let mut checked = Vec::with_capacity(checks.len());
            for check in checks {
                checked.push(check.await);
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.checking_adoptions.remove(&machine);
                for ((addr, _, _), _) in &checked {
                    this.changing_terminals.remove(addr);
                }
                let on = (!machine.is_empty()).then_some(machine.as_str());
                if generation != this.core_generation || this.draining || this.require_document(on).is_err() { return; }
                let verified = checked.into_iter().filter_map(|((addr, space, tab), ready)| {
                    (ready && this.model.pane_of(&addr).is_none()
                        && this.live.get(&addr).is_some_and(|r| adoptable(r, &space, tab.as_deref(), on)))
                        .then_some((addr, space, tab))
                }).collect::<Vec<_>>();
                if !verified.is_empty() {
                    this.adopt(verified);
                    this.show_pending_space(cx);
                    this.sync(window, cx);
                    this.flush_documents(false, window, cx);
                }
            });
        }).detach();
    }

    fn adopt(&mut self, verified: Vec<Adoption>) {
        adopt_layouts(&mut self.model, verified, |addr| {
            // Its live folder may not be read yet: the core's record has it.
            let rec = self.live.get(addr);
            self.cwds
                .get(addr)
                .cloned()
                .or_else(|| rec.and_then(|r| r.get("foreground").and_then(|f| f.get("cwd")).or_else(|| r.get("cwd"))).and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| mods::home().to_string_lossy().into_owned())
        });
    }

    /// Reads each terminal's live folder, and its repo and branch for mods.
    fn track_folders(&mut self, cx: &mut Context<Self>) {
        let home = mods::home().to_string_lossy().into_owned();
        let mut todo: HashMap<(Option<String>, String), Vec<String>> = HashMap::new();
        let mut moved = false;
        for (addr, rec) in &self.live {
            // Core's live folder of what runs there (any machine), else the shell's (local).
            let cwd = rec
                .get("foreground")
                .and_then(|f| f.get("cwd"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                // (a pid on another machine or inside WSL means nothing here)
                .or_else(|| rec.get("pid").and_then(Value::as_u64).filter(|_| !addr.contains('/') && crate::wsl::active().is_none()).and_then(crate::process_cwd::read).map(|p| p.to_string_lossy().into_owned()))
                .or_else(|| rec.get("cwd").and_then(Value::as_str).map(str::to_owned));
            let Some(cwd) = cwd else { continue };
            let busy = busy(rec);
            let last = self.folders_checked.get_mut(addr);
            if recheck(last.as_deref(), &cwd, busy, self.window_active) {
                moved |= self.cwds.get(addr) != Some(&cwd);
                self.cwds.insert(addr.clone(), cwd.clone());
                let repo = last.as_ref().is_none_or(|l| l.cwd != cwd || l.repo); // until git says otherwise
                self.folders_checked.insert(addr.clone(), FolderCheck { at: Instant::now(), cwd: cwd.clone(), busy, repo, retry: false });
                // Another machine's terminal (`vps/t7`): git runs there.
                todo.entry((addr.split_once('/').map(|(m, _)| m.to_owned()), cwd)).or_insert_with(Vec::new).push(addr.clone());
            } else if let Some(last) = last {
                last.busy = busy;
            }
        }
        self.folders_checked.retain(|a, _| self.live.contains_key(a));
        // Refresh unnamed spaces when a terminal moves.
        if moved {
            self.save();
        }
        // Once per machine and folder, however many terminals are there.
        for ((on, cwd), addrs) in todo {
            let home = home.clone();
            cx.spawn(async move |this, cx| {
                let asked = cwd.clone();
                let (info, repo, retry) = cx.background_executor().spawn(async move { folder_info(&asked, &home, on.as_deref()) }).await;
                let _ = this.update(cx, |this, cx| {
                    let mut changed = false;
                    // Not one that moved on meanwhile: its own answer is coming.
                    for addr in addrs.into_iter().filter(|a| this.cwds.get(a) == Some(&cwd)) {
                        if let Some(check) = this.folders_checked.get_mut(&addr) {
                            check.repo = repo;
                            check.retry = retry;
                        }
                        if this.model.folder_info.get(&addr) != Some(&info) {
                            this.model.folder_info.insert(addr, info.clone());
                            changed = true;
                        }
                    }
                    if changed {
                        this.publish(cx);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn terminal_ended(&mut self, block: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = block.strip_suffix(SWAP) {
            self.swapped.remove(pane);
            self.focused_pane = None;
            return self.sync(window, cx);
        }
        if let Some(address) = self.model.address_of(block) {
            self.notify_launch_failure(&address, window, cx);
        }
        if let Some(o) = self.overlays.iter().find(|o| o.layout.as_ref().is_some_and(|l| l.find(block).is_some())) {
            let id = o.id.clone();
            return self.close_overlay(&id, window, cx);
        }
        // How its stream ended, for `reconcile` (`hc run --rm` leaves no record).
        if let Some(t) = self.terms.get(block)
            && let Some(why) = t.view.read(cx).ended.clone()
        {
            // The program ended on its own (or was killed): its pane goes now. A
            // stream that just broke (the core died) says neither.
            let closed = matches!(why.as_str(), "exited" | "killed" | "finished");
            if closed && self.chrome.find(block).and_then(Node::terminal) == Some(t.address.as_str()) {
                self.chrome_mut().remove_slot(block);
                return self.sync(window, cx);
            }
            if closed && self.model.address_of(block).as_deref() == Some(t.address.as_str()) {
                self.model.remove_pane(block);
                return self.sync(window, cx);
            }
        }
        // Otherwise the next listing checks closure; core owns lost terminals.
    }

    fn notify_launch_failure(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.born.borrow_mut().remove(address).is_none() {
            return;
        }
        let core = self.core.clone();
        let address = address.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let failure = cx.background_executor().spawn(async move {
                let record = core.call("terminal.get", json!({"terminal": address})).ok()?;
                launch_failure(&record, "")?;
                let output = core.call("terminal.read", json!({"terminal": address, "lines": 5})).unwrap_or(Value::Null);
                launch_failure(&record, output["text"].as_str().unwrap_or_default())
            }).await;
            if let Some(body) = failure {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.open_overlay(mods::new_overlay_id(), json!({"kind":"toast", "notification":{"title":"Terminal failed to start", "body":body, "level":"error"}}), window, cx);
                });
            }
        }).detach();
    }

    // ---- creating terminals ------------------------------------------------

    /// The folder new terminals in `space` start in: where its shown tab's focused
    /// pane is now (Ktrlr's "follow"), else the folder the space was made in.
    fn folder_for(&self, space: &str) -> String {
        let p = self.model.space(space);
        let here = p.and_then(|p| p.active_tab()).and_then(|c| c.focused_pane()).and_then(|f| self.model.address_of(&f)).and_then(|a| self.cwds.get(&a).cloned());
        here.or_else(|| p.map(|p| p.folder.clone())).unwrap_or_else(home)
    }

    /// The machine a space's terminals run on, None for this one.
    fn require_document(&self, machine: Option<&str>) -> Result<(), String> {
        match self.documents.get(machine.unwrap_or("")) {
            Some(slot) if slot.available => Ok(()),
            Some(slot) => Err(slot.error.clone().unwrap_or_else(|| "This machine's layout is unavailable. Try again when it reconnects.".into())),
            None => Err(match machine {
                Some(m) => format!("Ktrlr has no machine called {m}. See hc machine ls; machines added with --temp stay out of Ktrlr."),
                None => "This machine's layout is unavailable. Try again when it reconnects.".into(),
            }),
        }
    }

    fn machine_of(&self, space: &str) -> Option<String> {
        match self.model.space(space) {
            Some(p) => p.machine.clone(),
            // A machine's plain terminals space is made with its first tab.
            None => model::plain_terminals_machine(space).flatten().map(str::to_owned),
        }
    }

    /// Starts a terminal for `space`, on `on` (another machine) or here. An
    /// empty `cwd`: the machine's home. With no argv, that machine's core
    /// picks its own shell.
    ///
    /// In a daemon session's space the daemon starts it (`session.open`), in
    /// the session's checkout with its labels and env, whatever asked for it
    /// (tab bar, split, chooser, keys, palette): so the sessions tree and the
    /// tab bar list the same terminals.
    fn spawn(&mut self, program: Program, cwd: String, follow: bool, space: &str, ctx: &str, on: Option<&str>, size: Option<(u16, u16)>, window: &Window) -> Result<(String, String), String> {
        self.require_document(on)?;
        if self.session_item(space).is_some() {
            return self.spawn_in_session(program, space, ctx, on, size);
        }
        let Program { argv, env, .. } = program;
        let argv = argv.unwrap_or_default();
        let labels: core_client::types::Labels = [
            ("ktrlr.space", crate::mirror::local(space, on)),
            ("ktrlr.tab", crate::mirror::local(ctx, on)),
            ("ktrlr.seen", "0"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
        let spec = |argv: Vec<String>, cwd: Option<String>| {
            let mut spec = core_client::types::RunSpec::new(argv);
            spec.cwd = cwd;
            spec.labels = labels.clone();
            spec.env.extend(env.clone());
            spec.on = on.map(str::to_owned);
            spec.size = size;
            spec.display = crate::terminal::initial_display(window);
            spec
        };
        let (addr, cwd) = run_following_folder(cwd, follow, on, |cwd| match self.core.run(&spec(argv.clone(), cwd.clone())) {
            // An agent on a machine without `sh` (Windows): in its PowerShell instead.
            Err(e) if on.is_some() && argv.first().map(String::as_str) == Some("sh") && format!("{e:#}").contains("not found") => {
                self.core.run(&spec(Self::powershell_argv(&argv), cwd))
            }
            r => r,
        })
        .map_err(|e| format!("cannot start a terminal: {e:#}"))?;
        self.born.borrow_mut().insert(addr.clone(), Instant::now());
        // Follow the launch folder until the first live folder report arrives.
        if !cwd.is_empty() {
            self.cwds.insert(addr.clone(), cwd.clone());
        }
        Ok((addr, cwd))
    }

    fn spawn_in_session(&mut self, program: Program, session: &str, ctx: &str, on: Option<&str>, size: Option<(u16, u16)>) -> Result<(String, String), String> {
        let mut params = json!({ "session": session, "terminal": program.name, "tab": crate::mirror::local(ctx, on) });
        if let Some(argv) = program.argv.filter(|a| !a.is_empty()) {
            // session.open takes no env: a launcher's goes in front, as env(1) reads it.
            let env = program.env.iter().map(|(k, v)| format!("{k}={v}"));
            let argv: Vec<String> = if program.env.is_empty() { argv } else { ["env".to_owned()].into_iter().chain(env).chain(argv).collect() };
            params["argv"] = json!(argv);
            params["role"] = json!(program.role);
        }
        if let Some((cols, rows)) = size {
            params["size"] = json!({ "cols": cols, "rows": rows });
        }
        let opened = session_open(params).map_err(|e| format!("cannot start a terminal in the session: {}", e.message))?;
        let addr = opened["terminal"].as_str().map(|a| crate::mirror::qualify(crate::mirror::local(a, on), on)).ok_or("session.open answered no terminal")?;
        let cwd = opened.pointer("/session/path").and_then(Value::as_str).unwrap_or_default().to_owned();
        self.born.borrow_mut().insert(addr.clone(), Instant::now());
        if !cwd.is_empty() {
            self.cwds.insert(addr.clone(), cwd.clone());
        }
        Ok((addr, cwd))
    }

    /// The PowerShell form of a remote agent start (`agent_argv`): the program,
    /// then a shell that stays.
    fn powershell_argv(sh: &[String]) -> Vec<String> {
        let cmd = sh.get(4..).unwrap_or_default();
        vec!["powershell.exe".into(), "-NoLogo".into(), "-NoExit".into(), "-Command".into(), crate::programs::powershell_line(cmd)]
    }

    /// An agent with its first message, in a shell that stays when the agent exits
    /// (on another machine: that machine's shell).
    fn agent_argv(argv: Option<Vec<String>>, task: Option<&str>, on: Option<&str>) -> Option<Vec<String>> {
        let task = task.map(str::trim).filter(|t| !t.is_empty());
        argv.filter(|a| !a.is_empty()).map(|mut cmd| {
            cmd.extend(task.map(str::to_owned));
            if on.is_some() {
                return crate::remote_shell::launch(cmd);
            }
            let sh = shell();
            if cfg!(windows) && crate::wsl::active().is_none() {
                // PowerShell has no `-ic`: run it, then stay. `&` finds npm's `.cmd` shims too.
                return vec![sh, "-NoExit".into(), "-Command".into(), crate::programs::powershell_line(&cmd)];
            }
            // macOS and WSL terminal sessions load login profiles, including their PATH.
            unix_agent_argv(sh, cmd, cfg!(target_os = "macos") || crate::wsl::active().is_some())
        })
    }

    /// A space with its first tab and terminal, shown at once unless focus is false.
    /// `machine`: another machine (`hc machine ls`). Without `folder`, it starts in the
    /// focused pane's folder when that pane is on the same machine, else in that machine's home.
    fn new_space(&mut self, name: &str, folder: Option<String>, ctx_name: Option<&str>, argv: Option<Vec<String>>, task: Option<&str>, machine: Option<String>, focus: bool, window: &Window) -> Result<Value, String> {
        let follow = folder.is_none();
        let on = machine.as_deref();
        // The focused pane's folder only means something on its own machine.
        let here = || self.model.focused_pane().and_then(|p| self.model.address_of(&p))
            .filter(|a| a.split_once('/').map(|(m, _)| m) == on)
            .and_then(|a| self.cwds.get(&a).cloned());
        let folder = folder.or_else(here).unwrap_or_else(|| if on.is_some() { String::new() } else { home() });
        let (space, ctx, pane) = (self.model.fresh_id_on("sp", on), self.model.fresh_id_on("tb", on), self.model.fresh_id_on("p", on));
        let size = self.initial_size(&Tab::new(&ctx, "", &pane, "").root, &pane, window);
        let (program, _) = self.new_terminal_program(argv, None, task, None, on)?;
        let (addr, folder) = self.spawn(program, folder, follow, &space, &ctx, on, size, window)?;
        let ctx_name = ctx_name.map(str::trim).unwrap_or_default();
        let tab = Tab::new(&ctx, ctx_name, &pane, &addr);
        if focus { self.model.add_space(&space, name.trim(), &folder, tab) } else { self.model.add_space_unshown(&space, name.trim(), &folder, tab) }
        if let Some(p) = self.model.space_mut(&space) {
            p.machine = machine;
        }
        Ok(json!({ "space": space, "tab": ctx, "terminal": addr }))
    }

    /// A tab in a space (default: the shown one), shown at once unless focus is false.
    #[allow(clippy::too_many_arguments)]
    fn new_tab(&mut self, space: Option<String>, name: &str, folder: Option<String>, argv: Option<Vec<String>>, launcher: Option<&str>, task: Option<&str>, focus: bool, window: &Window) -> Result<Value, String> {
        let space = self.tab_target(space)?;
        let on = self.machine_of(&space);
        let (program, folder) = self.new_terminal_program(argv, launcher, task, folder, on.as_deref())?;
        let follow = folder.is_none();
        let folder = folder.unwrap_or_else(|| self.folder_for(&space));
        let (ctx, pane) = (self.model.fresh_id_on("tb", on.as_deref()), self.model.fresh_id_on("p", on.as_deref()));
        let size = self.initial_size(&Tab::new(&ctx, "", &pane, "").root, &pane, window);
        let (addr, folder) = self.spawn(program, folder, follow, &space, &ctx, on.as_deref(), size, window)?;
        let tab = Tab::new(&ctx, name.trim(), &pane, &addr);
        // A session with no terminals has no space (closing its last tab dropped it): its first new terminal makes it again.
        match self.session_item(&space).filter(|_| self.model.space(&space).is_none()) {
            Some(session_name) => self.model.add_space(&space, &session_name, &folder, tab),
            None => {
                self.model.place_tab(&space, tab, &folder, focus);
            }
        }
        Ok(json!({ "space": space, "tab": ctx, "terminal": addr }))
    }

    /// A daemon session's name, None when `id` is no session.
    /// Why the daemon session `id` does not support `command`, when its kind
    /// refuses it (the view's `refuses`, from `sessions::KIND_ONLY`).
    fn kind_refusal(id: &str, command: &str) -> Option<String> {
        crate::daemon::with_sessions(|d| {
            let item = d.items.get(id)?;
            item["refuses"].as_array()?.iter().any(|c| c == command).then(|| {
                let kind = if item["kind"] == "chat" { "a chat" } else { "a code session" };
                format!("{} is {kind}: {command} does not apply to it", item["name"].as_str().unwrap_or(id))
            })
        })
    }

    fn session_item(&self, id: &str) -> Option<String> {
        crate::daemon::with_sessions(|d| d.items.get(id).map(|s| s["name"].as_str().unwrap_or(id).to_owned()))
    }

    /// Where a new tab goes: the named space, else the shown one, else this
    /// machine's plain terminals space (made with the tab). A page other than
    /// Code with no space of its own to show keeps its tabs in its page space,
    /// so a form opened there does not turn up in another page.
    fn tab_target(&self, space: Option<String>) -> Result<String, String> {
        let space = space.or_else(|| self.shown_space()).unwrap_or_else(|| model::terminals_space(self.scoped_machine().filter(|m| m != "local").as_deref()));
        if self.model.space(&space).is_none() && model::plain_terminals_machine(&space).is_none() && !model::is_page_space(&space) && self.session_item(&space).is_none() {
            return Err(format!("no session {space:?}"));
        }
        Ok(space)
    }

    /// The space a new tab belongs in on the shown page.
    fn shown_space(&self) -> Option<String> {
        let kinds = crate::pages::kinds();
        let tabs = crate::pages::load(&kinds);
        let active = self.model.active_space().map(|p| p.id.clone());
        let Some(tab) = tabs.active_tab().filter(|t| t.kind == self.layout_name) else { return active };
        if active.as_ref().is_some_and(|id| self.page_shows(tab, id)) || tab.kind == "code" {
            return active;
        }
        Some(model::page_space(&tab.id))
    }

    /// A tab whose only pane is a mod (a file, a board), shown at once unless focus is false.
    fn new_mod_tab(&mut self, space: Option<String>, name: &str, m: String, props: Value, focus: bool) -> Result<Value, String> {
        let space = self.tab_target(space)?;
        if self.view_mod(&m).is_none() {
            return Err(format!("no mod {m:?} in mods/"));
        }
        let machine = self.machine_of(&space);
        self.require_document(machine.as_deref())?;
        let (ctx, pane) = (self.model.fresh_id_on("tb", machine.as_deref()), self.model.fresh_id_on("p", machine.as_deref()));
        let folder = self.folder_for(&space);
        self.model.place_tab(&space, Tab::with_pane(&ctx, name.trim(), Node::block(pane.clone(), Content::Mod { name: m, props })), &folder, focus);
        Ok(json!({ "space": space, "tab": ctx, "pane": pane }))
    }

    fn split(&mut self, pane: Option<String>, axis: Axis, argv: Option<Vec<String>>, launcher: Option<&str>, folder: Option<String>, window: &Window) -> Result<Value, String> {
        let target = pane.or_else(|| self.model.focused_pane()).ok_or("no pane to split")?;
        let on = self.split_machine(&target)?;
        let (program, folder) = self.new_terminal_program(argv, launcher, None, folder, on.as_deref())?;
        self.split_program(target, axis, program, folder, window)
    }

    /// The machine a split of `target` starts its terminal on: the pane's own (else its space's).
    fn split_machine(&self, target: &str) -> Result<Option<String>, String> {
        let space = self.model.space_of(target).map(|p| p.id.clone()).ok_or_else(|| format!("no pane {target:?}"))?;
        let target_addr = self.model.address_of(target);
        Ok(target_addr.as_ref().and_then(|a| a.split_once('/').map(|(m, _)| m.to_owned())).or_else(|| self.machine_of(&space)))
    }

    fn split_program(&mut self, target: String, axis: Axis, program: Program, folder: Option<String>, window: &Window) -> Result<Value, String> {
        let (Some(p), Some(c)) = (self.model.space_of(&target), self.model.tab_of(&target)) else { return Err(format!("no pane {target:?}")) };
        let (space, ctx, fallback) = (p.id.clone(), c.id.clone(), p.folder.clone());
        let target_addr = self.model.address_of(&target);
        let on = self.split_machine(&target)?;
        let follow = folder.is_none();
        let cwd = folder.unwrap_or_else(|| target_addr.as_ref().and_then(|a| self.cwds.get(a).cloned()).unwrap_or(fallback));
        let new = self.model.fresh_id_on("p", on.as_deref());
        let mut root = self.model.tab(&ctx).expect("target tab").root.clone();
        root.split(&target, axis, Node::block(new.clone(), Content::Terminal { terminal: String::new() }), "initial-size".into());
        let size = self.model.active_tab().filter(|tab| tab.id == ctx)
            .and_then(|_| self.initial_size(&root, &new, window));
        let (addr, _) = self.spawn(program, cwd, follow, &space, &ctx, on.as_deref(), size, window)?;
        self.model.split(&target, axis, &new, &addr);
        Ok(json!({ "pane": new, "terminal": addr }))
    }

    /// What a new terminal runs, its env and its folder: a launcher from
    /// settings.json (its command in the person's shell, as `launcher.open`
    /// starts it, but in a pane), else an agent in a shell that stays (with
    /// the login PATH), else the machine's shell.
    fn new_terminal_program(&self, argv: Option<Vec<String>>, launcher: Option<&str>, task: Option<&str>, folder: Option<String>, on: Option<&str>) -> Result<(Program, Option<String>), String> {
        let Some(id) = launcher else {
            let Some(program) = argv.as_ref().and_then(|a| a.first()).map(|p| program_name(p)) else {
                return Ok((Program::shell(), folder));
            };
            return Ok((Program { argv: Self::agent_argv(argv.clone(), task, on).or(argv), env: BTreeMap::new(), name: program, role: "agent" }, folder));
        };
        if argv.is_some() {
            return Err("give argv or launcher, not both".into());
        }
        let l = self.person.launchers.get(id).ok_or_else(|| format!("no launcher {id:?}: add it to settings.json launchers"))?;
        let own = l.cwd.as_deref().filter(|c| !c.trim().is_empty());
        // There, its own folder is changed to by its shell, where `~` is that machine's home.
        let (cd, folder) = match (on.is_some(), own) {
            (true, own) => (Some(own.unwrap_or_default().to_owned()), folder),
            (false, Some(own)) => (None, Some(crate::launchers::cwd(Some(own), None, None, &home(), false))),
            (false, None) => (None, folder),
        };
        let login = cfg!(target_os = "macos") || crate::wsl::active().is_some();
        let argv = Some(crate::launchers::argv(&l.command, &shell(), login, cd.as_deref()));
        Ok((Program { argv, env: l.env.clone(), name: program_name(id), role: "shell" }, folder))
    }

    /// A mod as a pane beside the target (a viewer next to the shell).
    fn split_mod(&mut self, pane: Option<String>, axis: Axis, name: String, props: Value) -> Result<Value, String> {
        let target = pane.or_else(|| self.model.focused_pane()).ok_or("no pane to split")?;
        if self.model.tab_of(&target).is_none() {
            return Err(format!("no pane {target:?}"));
        }
        if self.view_mod(&name).is_none() {
            return Err(format!("no mod {name:?} in mods/"));
        }
        let machine = self.model.space_of(&target).and_then(|s| s.machine.clone());
        self.require_document(machine.as_deref())?;
        let new = self.model.fresh_id_on("p", machine.as_deref());
        self.model.split_with(&target, axis, Node::block(new.clone(), Content::Mod { name, props }));
        Ok(json!({ "pane": new }))
    }

    fn split_view(&mut self, pane: Option<String>, axis: Axis, view: &str, props: Value) -> Result<Value, String> {
        let target = pane.or_else(|| self.model.focused_pane()).ok_or("no pane to split")?;
        let space = self.model.space_of(&target).map(|s| s.id.clone()).ok_or_else(|| format!("no pane {target:?}"))?;
        let content = self.view_content(&space, view, props)?;
        let machine = self.machine_of(&space);
        self.require_document(machine.as_deref())?;
        let new = self.model.fresh_id_on("p", machine.as_deref());
        self.model.split_with(&target, axis, Node::block(new.clone(), content));
        self.model.focus_pane(&new);
        Ok(json!({ "pane": new }))
    }

    /// Shows a session's own `view` pane: the tab that has one already, else a new tab in the session.
    fn open_session_view(&mut self, session: String, view: &str) -> Result<Value, String> {
        let open = self.model.space(&session).and_then(|space| {
            space.tabs.iter().find_map(|t| {
                let pane = t.root.panes().into_iter().find(|n| matches!(n.content(), Some(Content::View { view: v, .. }) if v == view))?;
                Some((t.id.clone(), pane.id.clone()))
            })
        });
        match open {
            Some((tab, pane)) => {
                self.model.active = Some(session.clone());
                self.model.select_tab(&tab);
                self.model.focus_pane(&pane);
                Ok(json!({ "space": session, "tab": tab, "pane": pane }))
            }
            None => self.new_view_tab(Some(session), "", view, Value::Null, true),
        }
    }

    /// Opens a `ktrlr://file/<machine>/<path>` link in the Drive reader, in a new tab of the active session.
    /// A tab that shows the file already is shown instead.
    fn open_link(&mut self, url: &str) -> Result<Value, String> {
        let link = crate::file_link::FileLink::parse(url)?;
        let props = json!({ "machine": link.machine, "file": link.path });
        let open = self.model.spaces.iter().find_map(|space| {
            space.tabs.iter().find_map(|t| {
                let pane = t.root.panes().into_iter().find(|n| matches!(n.content(), Some(Content::View { view, props: p }) if view == crate::drive_view::VIEW && p["file"] == props["file"] && p["machine"] == props["machine"]))?;
                Some((space.id.clone(), t.id.clone(), pane.id.clone()))
            })
        });
        match open {
            Some((space, tab, pane)) => {
                self.model.active = Some(space.clone());
                self.model.select_tab(&tab);
                self.model.focus_pane(&pane);
                Ok(json!({ "space": space, "tab": tab, "pane": pane }))
            }
            None => self.new_view_tab(None, link.name(), crate::drive_view::VIEW, props, true),
        }
    }

    /// A link a browser or another app opened: the window comes forward with it, and a bad link says why in a toast.
    fn open_link_from_system(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        match self.open_link(url) {
            Ok(_) => {
                self.sync_pane_views(window, cx);
                window.activate_window();
            }
            Err(e) => {
                let notification = json!({ "title": "Cannot open the link", "body": e, "level": "error" });
                self.open_overlay(mods::new_overlay_id(), json!({ "kind": "toast", "notification": notification }), window, cx);
            }
        }
        cx.notify();
    }

    fn new_view_tab(&mut self, space: Option<String>, name: &str, view: &str, props: Value, focus: bool) -> Result<Value, String> {
        let space = self.tab_target(space)?;
        let content = self.view_content(&space, view, props)?;
        let machine = self.machine_of(&space);
        self.require_document(machine.as_deref())?;
        let (tab, pane) = (self.model.fresh_id_on("tb", machine.as_deref()), self.model.fresh_id_on("p", machine.as_deref()));
        let folder = self.folder_for(&space);
        self.model.place_tab(&space, Tab::with_pane(&tab, name.trim(), Node::block(pane.clone(), content)), &folder, focus);
        Ok(json!({ "space": space, "tab": tab, "pane": pane }))
    }

    /// Ask only whether a missing terminal is closed. Core owns restarting it.
    fn check_closed(&mut self, missing: Vec<(String, String)>, window: &mut Window, cx: &mut Context<Self>) {
        self.checking_closed = true;
        let core = self.core.clone();
        let generation = self.core_generation;
        cx.spawn_in(window, async move |this, cx| {
            let checked = cx.background_executor().spawn(async move {
                missing.into_iter().map(|(pane, addr)| {
                    let result = core.call("terminal.get", json!({"terminal":addr}));
                    (pane, addr, result)
                }).collect::<Vec<_>>()
            }).await;
            let _ = this.update_in(cx, |this, window, cx| this.checked_closed(generation, checked, window, cx));
        }).detach();
    }

    fn checked_closed(&mut self, generation: u64, checked: Vec<(String, String, anyhow::Result<Value>)>, window: &mut Window, cx: &mut Context<Self>) {
        self.checking_closed = false;
        if generation != self.core_generation { return; }
        let mut changed = false;
        for (pane, addr, result) in checked {
            if self.chrome.find(&pane).and_then(Node::terminal) == Some(addr.as_str()) {
                // A failed lookup is not evidence the program exited.
                if result.as_ref().is_ok_and(|v| v["state"] == "finished") {
                    self.chrome_mut().remove_slot(&pane);
                    changed = true;
                }
            } else if self.model.address_of(&pane).as_deref() == Some(&addr) {
                if pane_terminal_closed(&result) {
                    self.notify_launch_failure(&addr, window, cx);
                    self.model.remove_pane(&pane);
                    changed = true;
                }
            }
        }
        if changed { self.sync(window, cx); }
    }

    fn just_born(&self, addr: &str) -> bool {
        let mut born = self.born.borrow_mut();
        // Keep launch facts until hidden panes have passed through `check_closed`.
        born.retain(|_, t| t.elapsed() < Duration::from_secs(30));
        born.get(addr).is_some_and(|t| t.elapsed() < Duration::from_secs(5))
    }

    /// Gives a running terminal without a pane (a sub-agent, say) one in the
    /// shown space and focuses it; already in a pane: focuses that.
    fn keep_terminal(&mut self, addr: &str, place: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        if let Some(p) = self.model.pane_of(addr) {
            self.model.focus_pane(&p);
            return Ok(json!({ "pane": p }));
        }
        if !self.live.contains_key(addr) { return Err(format!("no running terminal {addr:?}")); }
        if self.changing_terminals.contains(addr) { return Err("This terminal already has a pane change in progress.".into()); }
        let space = self.model.active_space().map(|p| p.id.clone()).ok_or("no session to keep it in")?;
        let machine = self.machine_of(&space);
        if addr.split_once('/').map(|(m, _)| m) != machine.as_deref() {
            return Err("A terminal's pane must stay on its own machine.".into());
        }
        self.require_document(machine.as_deref())?;
        let target = matches!(place, "right" | "down").then(|| self.model.focused_pane()).flatten();
        let ctx = target.as_deref().and_then(|p| self.model.tab_of(p)).map(|t| t.id.clone())
            .unwrap_or_else(|| self.model.fresh_id_on("tb", machine.as_deref()));
        let pane = self.model.fresh_id_on("p", machine.as_deref());
        let name = self.live.get(addr).and_then(|r| r["name"].as_str()).filter(|s| !s.is_empty()).map(str::to_owned)
            .or_else(|| self.model.agents.get(addr).and_then(|a| a.app.as_deref()).map(crate::programs::name)).unwrap_or_else(|| addr.to_owned());
        let (address, place) = (addr.to_owned(), place.to_owned());
        let reply = json!({"pending":true,"terminal":addr,"pane":pane,"tab":ctx});
        self.start_terminal_change(address, TerminalChange::Keep {
            space, tab: ctx, pane, name, target, axis: if place == "right" { Axis::Row } else { Axis::Column },
        }, window, cx);
        Ok(reply)
    }

    /// Parking changes labels/keep in the background; only a successful reply removes the pane.
    fn park_terminal(&mut self, addr: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        self.require_document(addr.split_once('/').map(|(m, _)| m))?;
        if self.changing_terminals.contains(addr) { return Err("This terminal already has a pane change in progress.".into()); }
        self.start_terminal_change(addr.to_owned(), TerminalChange::Park, window, cx);
        Ok(json!({"pending":true,"terminal":addr}))
    }

    fn start_terminal_change(&mut self, address: String, change: TerminalChange, window: &mut Window, cx: &mut Context<Self>) {
        let machine = address.split_once('/').map(|(m, _)| m);
        let opted_out = self.live.get(&address).is_some_and(core_client::labels::opts_out_of_keep);
        let (keep, labels) = match &change {
            TerminalChange::Keep { space, tab, .. } => (!opted_out, json!({
                "ktrlr.space":crate::mirror::local(space, machine), "ktrlr.tab":crate::mirror::local(tab, machine),
            })),
            TerminalChange::Park => (false, json!({"ktrlr.space":"","ktrlr.tab":""})),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.changing_terminals.insert(address.clone());
        self.pending_terminals.insert(address.clone(), PendingTerminalChange { change, reply: rx });
        let core = self.core.clone();
        let addr = address.clone();
        // The drain must not need the foreground continuation to start this work.
        let job = cx.background_executor().spawn(async move {
            let result = (|| {
                core.call("terminal.label", json!({"terminal":addr,"labels":labels}))?;
                core.call("terminal.keep", json!({"terminal":addr,"keep":keep}))?;
                anyhow::Ok(())
            })().map_err(|e| format!("{e:#}"));
            let _ = tx.send(result);
        });
        cx.spawn_in(window, async move |this, cx| {
            job.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.draining { return; }
                let Some(pending) = this.pending_terminals.remove(&address) else { return };
                let result = pending.reply.try_recv().unwrap_or_else(|e| Err(format!("terminal change reply missing: {e}")));
                this.apply_terminal_change(address, pending.change, result, window, cx);
            });
        }).detach();
    }

    fn apply_terminal_change(&mut self, address: String, change: TerminalChange, result: Result<(), String>, window: &mut Window, cx: &mut Context<Self>) {
        self.changing_terminals.remove(&address);
        if let Err(error) = result {
            tracing::error!("terminal change for {address} failed: {error}");
            if !self.draining { self.layout_notice("Could not change terminal pane", &error, window, cx); }
            return;
        }
        match change {
            TerminalChange::Keep { space, tab, pane, name, target, axis } => {
                if !self.live.contains_key(&address) { return; }
                if self.model.space(&space).is_none() {
                    if let Err(error) = self.park_terminal(&address, window, cx) {
                        tracing::error!("cannot undo pane placement into closed space: {error}");
                    }
                    return;
                }
                if self.model.pane_of(&address).is_none() {
                    let destination = target.filter(|p| self.model.tab_of(p).is_some_and(|t| t.id == tab))
                        .or_else(|| self.model.tab(&tab).and_then(|t| t.root.panes().first().map(|p| p.id.clone())));
                    if let Some(target) = destination {
                        self.model.split(&target, axis, &pane, &address);
                    } else {
                        self.model.add_tab(&space, Tab::new(&tab, &name, &pane, &address));
                    }
                }
                if let Some(pane) = self.model.pane_of(&address) { self.model.focus_pane(&pane); }
            }
            TerminalChange::Park => {
                if let Some(pane) = self.model.pane_of(&address) { self.model.remove_pane(&pane); }
            }
        }
        if !self.draining {
            self.sync(window, cx);
            self.flush_documents(false, window, cx);
        }
    }

    /// An explicit terminal.kill follows sub-agents until it reaches one placed in the window.
    fn kill_tree(&mut self, address: &str, cx: &mut Context<Self>) {
        let doomed = kill_targets(vec![address.to_owned()], &self.model, &self.live, |_| true);
        self.kill(doomed, cx);
    }

    fn close_terminals(&mut self, addresses: Vec<String>, cx: &mut Context<Self>) {
        let legacy = |address: &str| legacy_terminal_core(address, &self.core.hello, &self.documents);
        let doomed = kill_targets(addresses, &self.model, &self.live, legacy);
        self.kill(doomed, cx);
    }

    fn kill(&mut self, addresses: Vec<String>, cx: &mut Context<Self>) {
        self.closing_terminals.extend(addresses.iter().cloned().map(|a| (a, false)));
        // Off the UI thread: a kill waits for the program to go, and for slow machines.
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            for address in addresses {
                let core = core.clone();
                let addr = address.clone();
                let result = cx.background_executor().spawn(async move {
                    core.call("terminal.kill", json!({ "terminal": addr }))
                }).await;
                let _ = this.update(cx, |this, _| {
                    if result.is_ok() && this.live.contains_key(&address) {
                        // The live snapshot may still predate the kill's reply.
                        this.closing_terminals.insert(address, true);
                    } else {
                        this.closing_terminals.remove(&address);
                    }
                });
            }
        }).detach();
    }

    // ---- commands ----------------------------------------------------------

    /// Runs a keys.json action string: `name`, `name:value` (the value fills
    /// the command's first argument), `send:<text>`, or `<mod>.<command>`.
    fn run_action(&mut self, action: &str, window: &mut Window, cx: &mut Context<Self>) {
        // `send:` is only meaningful in a terminal, which handles it before it gets here.
        if !action.starts_with("send:") {
            self.run_key(action, Value::Null, window, cx);
        }
    }

    fn run_key(&mut self, name: &str, args: Value, window: &mut Window, cx: &mut Context<Self>) {
        // Close the dialog holding the keyboard, not the terminal behind it.
        let implicit_close = match crate::keys::current(name).as_str() {
            "tab.close" => Self::arg(&args, "id").is_none(),
            "pane.close" => Self::arg(&args, "pane").is_none(),
            _ => false,
        };
        if implicit_close && self.overlays.iter().any(|o| o.kind.modal_keys())
        {
            self.run("overlay.close", json!({}), window, cx);
        } else {
            self.run(name, args, window, cx);
        }
    }

    fn argv(args: &Value) -> Option<Vec<String>> {
        args.get("argv").and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    fn arg<'a>(args: &'a Value, k: &str) -> Option<&'a str> {
        args.get(k).and_then(Value::as_str)
    }

    fn owned(args: &Value, k: &str) -> Option<String> {
        Self::arg(args, k).map(str::to_owned)
    }

    /// Whether a new space or tab is shown: `focus`, true when omitted; None when it isn't a boolean.
    fn focus(args: &Value) -> Option<bool> {
        match args.get("focus") {
            None | Some(Value::Null) => Some(true),
            Some(v) => v.as_bool(),
        }
    }

    /// Sets or clears `key` in a shared object of flags.
    /// Stores `value` under `key`, or forgets the key when there is none.
    fn set_flag(store: &str, key: &str, value: Option<&str>) {
        let mut flags = mods::shared(store).filter(Value::is_object).unwrap_or_else(|| json!({}));
        if let Some(value) = value {
            flags[key] = json!(value);
        } else if let Some(o) = flags.as_object_mut() {
            o.remove(key);
        }
        mods::set_shared(store.into(), flags);
    }

    fn notify_mode(a: &Value) -> Option<crate::sessions::notify::Mode> {
        crate::sessions::notify::Mode::parse(a.get("mode").and_then(Value::as_str)?)
    }

    fn answer(&mut self, r: Result<Value, String>) {
        if let Err(e) = &r {
            tracing::warn!("{e}");
        }
        self.reply = Some(r.unwrap_or_else(|e| json!({ "error": e })));
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.answer(Err(message.into()));
    }

    /// Runs a command for the person (keys, clicks, menus, mods): a missing
    /// name is asked for.
    fn run(&mut self, name: &str, args: Value, window: &mut Window, cx: &mut Context<Self>) {
        // A click or key has nobody to read the reply: show why it failed.
        if let Some(error) = self.run_as(name, args, true, window, cx).get("error").and_then(Value::as_str) {
            self.command_error(name, error, window, cx);
        }
    }

    /// The toast for a failed action. Its title never names the op (people
    /// don't know `pane.split`); the error says what went wrong. `name` is for the log.
    fn command_error(&mut self, name: &str, error: &str, window: &mut Window, cx: &mut Context<Self>) {
        tracing::warn!("{name}: {error}");
        self.notice_error("Couldn't do that", error, window, cx);
    }

    /// Closes the toasts whose time is up. A toast nobody can see (the window
    /// isn't active) doesn't run out: see `restart_toast_clocks`.
    fn close_expired_toasts(&mut self, now: Instant, window: &mut Window, cx: &mut Context<Self>) {
        if !self.window_active {
            return;
        }
        let expired: Vec<String> = self.overlays.iter().filter(|o| o.expires.is_some_and(|e| e <= now)).map(|o| o.id.clone()).collect();
        for id in expired {
            self.close_overlay(&id, window, cx);
        }
    }

    /// The window is back in front: every toast up gets its full time again, so
    /// one that arrived while the person was away is still there to read.
    fn restart_toast_clocks(&mut self, now: Instant) {
        for o in &mut self.overlays {
            if let Some(lasts) = o.lasts {
                o.expires = Some(now + lasts);
            }
        }
    }

    /// The same error again (a key held down or pressed over and over) keeps one toast up for longer instead of stacking another.
    fn notice_error(&mut self, title: &str, body: &str, window: &mut Window, cx: &mut Context<Self>) {
        let id = error_toast_id(title, body);
        if let Some(open) = self.overlays.iter_mut().find(|o| o.id == id) {
            open.expires = Some(Instant::now() + ERROR_TOAST_TIME);
            cx.notify();
            return;
        }
        let spec = json!({"kind":"toast", "notification":{"title":title,"body":body,"level":"error","timeout":ERROR_TOAST_TIME.as_millis() as u64}});
        self.open_overlay(id, spec, window, cx);
    }

    /// Runs a command and says what it made or why not. Scripts and agents
    /// (`person: false`) never get a dialog: a missing argument is an error.
    fn run_as(&mut self, name: &str, mut args: Value, person: bool, window: &mut Window, cx: &mut Context<Self>) -> Value {
        // A mod someone edited under 0.1.0 still says project.* / context.*.
        let current = crate::keys::current(name);
        let name = current.as_str();
        // `name:value`, as in keys.json.
        if let Some((n, v)) = name.split_once(':')
            && let Some(c) = crate::commands::find(n)
        {
            if let Err(error) = crate::commands::validate_args(c, &args) {
                return json!({ "error": error });
            }
            if c.args.is_empty() {
                return json!({ "error": format!("{n}: unexpected shorthand argument; valid arguments: none") });
            }
            let mut short = crate::commands::shorthand(c, v);
            if let (Some(s), Some(extra)) = (short.as_object_mut(), args.as_object()) {
                s.extend(extra.clone());
            }
            args = short;
            return self.run_as(n, args, person, window, cx);
        }
        if let Some(error) = feature_refusal(name, &args) {
            return json!({ "error": error });
        }
        let Some(command) = crate::commands::find(name) else {
            if let Some(id) = name.strip_prefix(crate::launchers::PREFIX)
                && self.person.launchers.contains_key(id)
            {
                return self.run_as("launcher.open", json!({ "id": id }), person, window, cx);
            }
            // `<mod>.<command>` goes to that mod's nextCommand().
            if let Some((m, c)) = name.split_once('.')
                && mods::send_command(m, c)
            {
                return json!({ "ok": true });
            }
            tracing::warn!("unknown command {name:?}");
            return json!({ "error": format!("unknown command {name:?}: see `ktrlr commands`; a mod's are <mod>.<command> and need the mod loaded") });
        };
        if let Err(error) = crate::commands::validate_args(command, &args) {
            return json!({ "error": error });
        }
        // pane.go from a mod block starts at the block, not at the terminal block focused before it.
        if terminal_block(self.shown_chrome(), self.focused_pane.as_deref()).is_some()
            && needs_model_pane(name, &args)
            && !(name == "pane.go" && self.focused_block.is_some())
        {
            return json!({ "error": "a terminal layout block is focused, not a pane; focus a pane or pass an explicit pane id" });
        }
        if person && name.ends_with(".rename") && args.get("name").is_none_or(Value::is_null) {
            self.ask_name(name, args, window, cx);
            return json!({ "asked": "name" });
        }
        if let Some(arg) = crate::commands::missing(command, &args) {
            return json!({ "error": format!("{name} needs {arg}") });
        }
        if person {
            crate::telemetry::command(command.name);
        }
        if name == "space.new" {
            let machine = new_space_machine(&args, person, self.scoped_machine(), &self.model);
            if !args.is_object() { args = json!({}); }
            args["machine"] = json!(machine);
        }
        if matches!(name, "space.new" | "space.close" | "space.rename" | "space.move" | "tab.new" | "tab.close" | "tab.rename" | "tab.move" | "tab.join" | "pane.detach" | "pane.split" | "pane.close" | "pane.swap" | "pane.rename" | "pane.resize" | "terminal.keep" | "terminal.park") {
            let node = ["id", "space", "pane"].into_iter().find_map(|k| Self::arg(&args, k));
            let target = node.and_then(|id| self.model.space(id).or_else(|| self.model.space_of(id))).or_else(|| self.model.active_space());
            let machine = if name == "space.new" { Self::arg(&args, "machine") }
                else if name == "terminal.park" { Self::arg(&args, "terminal").and_then(|a| a.split_once('/').map(|(m, _)| m)) }
                else { target.and_then(|s| s.machine.as_deref()) };
            if let Err(error) = self.require_document(machine) { return json!({"error":error}); }
        }
        if name == "layout.resize"
            && let Some(space) = Self::arg(&args, "id").and_then(|id| self.model.space_of(id))
            && let Err(error) = self.require_document(space.machine.as_deref())
        { return json!({"error":error}); }
        self.reply = None;
        self.dispatch(name, &args, person, window, cx);
        self.flush_documents(false, window, cx);
        self.reply.take().unwrap_or_else(|| json!({ "ok": true }))
    }

    /// Sends `session.update` for a daemon session off the UI thread. The
    /// daemon's `session.updated` event redraws the tree and the tabs.
    fn update_session(&mut self, id: String, mut patch: Value, window: &mut Window, cx: &mut Context<Self>) {
        patch["id"] = json!(id);
        self.daemon_write("session.update", patch, window, cx);
    }

    /// Sends one daemon write off the UI thread; a failure shows as the op's error.
    fn daemon_write(&mut self, method: &'static str, params: Value, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let Err(e) = cx.background_executor().spawn(async move { crate::daemon::call(method, params) }).await else { return };
            let error = format!("{e:#}");
            let _ = this.update_in(cx, |this, window, cx| this.command_error(method, &error, window, cx));
        })
        .detach();
    }

    /// Whether a session's space stays out of the spaces list: a recycle or
    /// delete runs, or finished and the window still holds the leftover space.
    fn space_hidden(&self, id: &str) -> bool {
        self.pending.get(id).is_some_and(|p| p.verb.removes()) || self.gone_sessions.contains(id)
    }

    /// Lets the daemon's state retire what the window assumed while a call ran, and publishes the
    /// model again when the daemon's sessions changed, so a session.update shows in the next menu.
    fn settle_sessions(&mut self, cx: &mut Context<Self>) {
        let before = (self.pending.len(), self.failures.len());
        let removed = crate::daemon::with_sessions(|d| {
            crate::sessions::pending::settle(&mut self.pending, &mut self.failures, |id| d.items.get(id).and_then(|s| s["state"].as_str()).map(str::to_owned))
        });
        let changed = !removed.is_empty() || before != (self.pending.len(), self.failures.len()) || published_daemon_state() != self.sessions_published;
        self.gone_sessions.extend(removed);
        if changed {
            self.publish_model(cx);
        }
    }

    /// Sends a session lifecycle op off the UI thread. `confirmed`: the person
    /// saw the risk dialog (or nothing was at risk), so the session leaves the
    /// tree at once; a stop always shows at once. A recycle or delete the
    /// daemon refuses for work at risk opens the risk dialog; the daemon's
    /// `session.updated` and `session.deleted` events then settle `pending`.
    #[allow(clippy::too_many_arguments)]
    fn session_lifecycle(&mut self, name: &str, id: String, label: String, force: bool, confirmed: bool, window: &mut Window, cx: &mut Context<Self>) {
        use crate::sessions::pending::{Failure, Pending, Verb};
        let name = name.to_owned();
        let verb = Verb::from_command(&name);
        let since = std::time::Instant::now();
        // A retry of a call the machine did not answer repeats its key, so the machine runs it once.
        let retry_key = self.failures.get(&id).filter(|f| Some(f.verb) == verb).and_then(|f| f.op_id.clone());
        let optimistic = verb.filter(|v| *v == Verb::Stop || confirmed || force);
        if let Some(verb) = optimistic {
            self.failures.remove(&id);
            self.pending.insert(id.clone(), Pending { verb, since });
            self.publish_model(cx);
            cx.notify();
        }
        let mut params = json!({ "session": id });
        if force {
            params["force"] = json!(true);
        }
        if let Some(key) = retry_key {
            params["op_id"] = json!(key);
        }
        let calls = self.session_calls.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_executor().spawn({ let name = name.clone(); async move { calls.lifecycle(&name, params) } }).await;
            let Err(e) = result else {
                if name == "session.start" {
                    let _ = this.update(cx, |this, _| this.pending_space = Some((id.clone(), std::time::Instant::now())));
                }
                // The daemon's event normally retires the entry first; this keeps a lost event from hiding the row for good.
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.pending.get(&id).is_some_and(|p| p.since == since) {
                        this.pending.remove(&id);
                        this.publish_model(cx);
                        cx.notify();
                    }
                });
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.pending.remove(&id);
                if let Some((risk, lifecycle)) = crate::session_risk::risk_of(&e).zip(crate::session_risk::Lifecycle::from_command(&name)).filter(|_| !force) {
                    this.publish_model(cx);
                    return this.open_session_risk(lifecycle, id, label, risk, window, cx);
                }
                let hint = if e.data.hint.is_empty() { String::new() } else { format!(" ({})", e.data.hint) };
                let message = format!("{}{hint}", e.message);
                let Some(verb) = verb else { return this.command_error(&name, &message, window, cx) };
                let (state, run_id) = crate::daemon::with_sessions(|d| {
                    let item = d.items.get(&id);
                    (item.and_then(|s| s["state"].as_str()).unwrap_or_default().to_owned(), item.and_then(|s| s["run_id"].as_str()).map(str::to_owned))
                });
                this.failures.insert(id, Failure { verb, state, run_id, op_id: e.retry_op_id().map(str::to_owned) });
                this.publish_model(cx);
                this.notice_error(&format!("{} of \"{label}\" failed", verb.word()), &message, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// A person's Delete: the dialog opens with what is at risk, or loading once
    /// the daemon's check has taken `RISK_LOADING_DELAY`.
    fn ask_session_risk(&mut self, lifecycle: crate::session_risk::Lifecycle, id: String, label: String, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| crate::session_risk::SessionRisk::loading(lifecycle, label.clone(), cx));
        let token = dialog.entity_id();
        self.close_session_risk(window, cx);
        self.risk_waiting = Some(token);
        let waiting = move |this: &Self| this.risk_waiting == Some(token);
        let shown = move |this: &Self| this.session_risk.as_ref().is_some_and(|(d, _)| d.entity_id() == token);

        let loading = dialog.clone();
        let (loading_id, loading_label) = (id.clone(), label.clone());
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(RISK_LOADING_DELAY).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if waiting(this) && !shown(this) {
                    this.show_session_risk(loading, lifecycle, loading_id, loading_label, window, cx);
                }
            });
        })
        .detach();

        let calls = self.session_calls.clone();
        let session = id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_executor().spawn(async move { calls.risk(&session) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Cancelled, or replaced by another ask, while the daemon looked.
                if !waiting(this) {
                    return;
                }
                match result {
                    Ok(risk) => dialog.update(cx, |d, cx| d.set_risk(risk, cx)),
                    Err(message) => dialog.update(cx, |d, cx| d.set_failed(message, cx)),
                }
                if !shown(this) {
                    this.show_session_risk(dialog, lifecycle, id, label, window, cx);
                }
            });
        })
        .detach();
    }

    /// The daemon refused for work at risk: show what it found.
    fn open_session_risk(&mut self, lifecycle: crate::session_risk::Lifecycle, id: String, label: String, risk: crate::session_risk::Risk, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| crate::session_risk::SessionRisk::new(lifecycle, label.clone(), risk, cx));
        self.show_session_risk(dialog, lifecycle, id, label, window, cx);
    }

    /// Shows the dialog; Confirm runs the command, forced when work was at risk.
    fn show_session_risk(&mut self, dialog: Entity<crate::session_risk::SessionRisk>, lifecycle: crate::session_risk::Lifecycle, id: String, label: String, window: &mut Window, cx: &mut Context<Self>) {
        let subscription = cx.subscribe_in(&dialog, window, move |this, dialog, event: &crate::session_risk::SessionRiskEvent, window, cx| {
            let force = dialog.read(cx).needs_force();
            this.close_session_risk(window, cx);
            if let crate::session_risk::SessionRiskEvent::Confirm = event {
                this.session_lifecycle(lifecycle.command(), id.clone(), label.clone(), force, true, window, cx);
            }
        });
        self.session_risk = Some((dialog, subscription));
        cx.notify();
    }

    /// Opens Edit session (Edit chat) for a daemon session: its name and tags,
    /// saved in one `session.update`. False when `id` is no daemon session.
    fn open_session_edit(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.item_edit.is_some() {
            self.close_item_edit(window, cx);
            return true;
        }
        let Some((name, tags, chat, remote)) = crate::daemon::with_sessions(|d| {
            d.items.get(&id).map(|s| {
                // Only a failed create's remote can change (session.update), so a retry clones another.
                let remote = s["remote"].as_str().filter(|r| !r.is_empty() && s["state"] == "failed" && s["kind"] != "chat" && s["owned"] != false).map(str::to_owned);
                (s["name"].as_str().unwrap_or_default().to_owned(), crate::session_tags::tags_of(&s["tags"]), s["kind"] == "chat", remote)
            })
        }) else {
            return false;
        };
        let kind = if chat { crate::item_edit::EditKind::Chat } else { crate::item_edit::EditKind::Session };
        self.show_item_edit(id, kind, name, None, tags, remote, window, cx, |this, id, saved, window, cx| {
            if let Some(patch) = crate::item_edit::patch(saved) {
                this.update_session(id, patch, window, cx);
            }
        });
        true
    }

    /// Edit for a plain terminal: its pane's name (empty: the automatic one) and its tags on the daemon of its machine.
    fn open_terminal_edit(&mut self, pane: String, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if self.item_edit.is_some() {
            self.close_item_edit(window, cx);
            return Ok(());
        }
        let Some(tab) = self.model.tab_of(&pane) else { return Err(format!("no pane {pane:?}")) };
        let Some(address) = self.model.address_of(&pane) else { return Err(format!("pane {pane:?} holds no terminal")) };
        let node = tab.root.find(&pane);
        let name = node.and_then(|n| n.title.clone()).unwrap_or_default();
        let shown = node.map(|n| self.terminal_display(n, tab, &address, &self.program(&address), &home()));
        let tags = crate::daemon::with_terminal_tags(|t| t.of(&address).to_vec());
        self.show_item_edit(address.clone(), crate::item_edit::EditKind::Terminal, name, shown, tags, None, window, cx, move |this, address, saved, window, cx| {
            let tags = &saved.tags;
            if let Some(name) = &saved.name {
                this.run_as("pane.rename", json!({ "pane": pane, "name": name }), false, window, cx);
            }
            if !tags.is_empty() {
                this.daemon_write("tag.edit", json!({ "kind": "terminal", "id": address, "add": tags.add, "remove": tags.remove }), window, cx);
            }
        });
        Ok(())
    }

    /// Edit for a task: its title and its tags, in one `task.update`.
    fn open_task_edit(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if self.item_edit.is_some() {
            self.close_item_edit(window, cx);
            return Ok(());
        }
        let Some((title, tags)) = crate::daemon::with_tasks(|t| t.items.get(&id).map(|i| (i["title"].as_str().unwrap_or_default().to_owned(), crate::session_tags::tags_of(&i["tags"])))) else {
            return Err(format!("no task {id:?}"));
        };
        self.show_item_edit(id, crate::item_edit::EditKind::Task, title, None, tags, None, window, cx, |this, id, saved, window, cx| {
            let tags = &saved.tags;
            let mut update = json!({ "id": id });
            if let Some(title) = &saved.name {
                update["title"] = json!(title);
            }
            if !tags.is_empty() {
                update["add_tag"] = json!(tags.add);
                update["remove_tag"] = json!(tags.remove);
            }
            if update.as_object().is_some_and(|o| o.len() > 1) {
                this.daemon_write("task.update", update, window, cx);
            }
        });
        Ok(())
    }

    /// Opens the one Edit dialog, with a Remote field when `remote` is given; `save` gets the item's id and what changed.
    #[allow(clippy::too_many_arguments)]
    fn show_item_edit(
        &mut self,
        id: String,
        kind: crate::item_edit::EditKind,
        name: String,
        placeholder: Option<String>,
        tags: Vec<String>,
        remote: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
        save: impl Fn(&mut Self, String, &crate::item_edit::Saved, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let known = crate::ui::tag_input::known_tags();
        let dialog = cx.new(|cx| {
            let dialog = crate::item_edit::ItemEdit::new(id, kind, name, placeholder, tags, known, window, cx);
            match remote {
                Some(was) => dialog.with_remote(was, window, cx),
                None => dialog,
            }
        });
        let subscription = cx.subscribe_in(&dialog, window, move |this, dialog, event: &crate::item_edit::ItemEditEvent, window, cx| {
            let id = dialog.read(cx).id().to_owned();
            this.close_item_edit(window, cx);
            if let crate::item_edit::ItemEditEvent::Save(saved) = event {
                save(this, id, saved, window, cx);
            }
        });
        self.item_edit = Some((dialog, subscription));
        cx.notify();
    }

    fn close_item_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.item_edit.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn close_session_risk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.risk_waiting = None;
        if self.session_risk.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    /// Asks the person for a new name (space.rename, tab.rename, pane.rename), then runs it with it.
    /// The prompt starts with the name someone gave, empty for an automatic one.
    fn ask_name(&mut self, name: &str, mut args: Value, window: &mut Window, cx: &mut Context<Self>) {
        if !args.is_object() {
            args = json!({});
        }
        if name == "space.rename"
            && let Some(id) = Self::owned(&args, "id").or_else(|| self.model.active.clone())
            && crate::daemon::with_sessions(|d| d.items.contains_key(&id))
        {
            self.open_session_edit(id, window, cx);
            return;
        }
        let (title, hint, current) = match name {
            "space.rename" => {
                let id = Self::owned(&args, "id").or_else(|| self.model.active.clone());
                let daemon = id.as_deref().and_then(|i| crate::daemon::with_sessions(|d| d.items.get(i)?["name"].as_str().map(str::to_owned)));
                let current = daemon.or_else(|| id.as_deref().and_then(|i| self.model.space(i)).map(|p| p.name.clone()));
                args["id"] = json!(id);
                ("rename session", "empty: named after its folder", current)
            }
            "pane.rename" => {
                let id = Self::owned(&args, "pane").or_else(|| self.model.focused_pane());
                let current = id.as_deref().and_then(|i| self.model.tab_of(i)?.root.find(i)?.title.clone());
                args["pane"] = json!(id);
                ("rename pane", "empty: unnamed", current)
            }
            _ => {
                let id = Self::owned(&args, "id").or_else(|| self.model.active_tab().map(|c| c.id.clone()));
                let current = id.as_deref().and_then(|i| self.model.tab(i)).map(|c| c.name.clone());
                args["id"] = json!(id);
                ("rename tab", "empty: its number", current)
            }
        };
        // Once: a second rename press closes the open prompt instead of stacking another.
        if self.overlays.iter().any(|o| o.id == "rename") {
            self.close_overlay("rename", window, cx);
            return;
        }
        let spec = json!({ "mod": "prompt", "kind": "dialog", "width": 380,
            "props": { "title": title, "value": current.as_deref().unwrap_or(""), "hint": hint, "command": { "name": name, "args": args } } });
        self.open_overlay("rename".into(), spec, window, cx);
    }

    fn dispatch(&mut self, name: &str, a: &Value, person: bool, window: &mut Window, cx: &mut Context<Self>) {
        let active_ctx = self.model.active_tab().map(|c| c.id.clone());
        match name {
            // ---- spaces
            "space.new" => {
                let Some(focus) = Self::focus(a) else { return self.fail("space.new focus is true or false") };
                let name = Self::arg(a, "name").unwrap_or_default();
                // run_as already resolved the machine (new_space_machine).
                let machine = Self::owned(a, "machine");
                let r = self.new_space(name, Self::owned(a, "folder"), Self::arg(a, "tab"), Self::argv(a), Self::arg(a, "task"), machine, focus, window);
                self.answer(r);
            }
            "session.new" => {
                // One dialog: running it again closes it.
                if self.new_session.is_some() {
                    return self.close_new_session(window, cx);
                }
                // A filtered Code tab's machine and repository are the defaults.
                let tabs = crate::pages::load(&crate::pages::kinds());
                let filter = tabs.active_tab().filter(|t| t.kind == self.layout_name && t.kind != crate::tasks_view::PAGE).and_then(|t| t.query.clone()).unwrap_or_default();
                let (machine, repo) = crate::sessions::filter::new_session_defaults(&filter);
                let want = Self::owned(a, "repo").or(repo);
                let machine = Self::owned(a, "machine").or(machine);
                let chat = Self::arg(a, "kind") == Some("chat") || Self::arg(a, "workspace").is_some();
                let workspace = Self::owned(a, "workspace");
                let dialog = cx.new(|cx| {
                    let dialog = crate::new_session::NewSession::new(std::sync::Arc::new(crate::new_session::DaemonBackend), want, machine, window, cx);
                    if chat { dialog.opened_on_chats(workspace, window, cx) } else { dialog }
                });
                let subscription = cx.subscribe_in(&dialog, window, |this, _, event: &crate::new_session::NewSessionEvent, window, cx| {
                    this.close_new_session(window, cx);
                    if let crate::new_session::NewSessionEvent::Created(Some(id)) = event {
                        if this.model.space(id).is_some() {
                            this.run("space.select", json!({ "id": id }), window, cx);
                        } else {
                            this.pending_space = Some((id.clone(), std::time::Instant::now()));
                        }
                    }
                });
                self.new_session = Some((dialog, subscription));
                cx.notify();
            }
            "chat.new" => {
                let Some(id) = Self::owned(a, "workspace") else { return self.fail("chat.new needs workspace (an id from `ktrl workspace list`)") };
                let Some(item) = crate::daemon::with_workspaces(|w| w.items.get(&id).cloned()) else { return self.fail(format!("no workspace {id:?}")) };
                let Some(workspace) = crate::new_session::WorkspaceChoice::from_json(&item) else { return self.fail(format!("workspace {id:?} names no machine")) };
                if let Some(why) = crate::sessions::Offline::of(&item).map(|o| o.reason()).or_else(|| workspace.problems.first().cloned()) {
                    return self.fail(format!("{} cannot start a chat: {why}", workspace.name));
                }
                let taken: Vec<_> = crate::daemon::with_sessions(|d| {
                    d.items.values().filter_map(|s| Some(crate::new_session::SessionRef {
                        machine: s["machine"].as_str()?.to_owned(),
                        slug: s["slug"].as_str().filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or_else(|| crate::new_session::slugify(s["name"].as_str().unwrap_or_default())),
                    })).collect()
                });
                let input = crate::new_session::chat_input(&workspace, &crate::new_session::direct_chat_name(&workspace, &taken), "");
                let calls = self.session_calls.clone();
                cx.spawn_in(window, async move |this, cx| {
                    let result = cx.background_executor().spawn(async move { calls.lifecycle("session.create", input) }).await;
                    let _ = this.update_in(cx, |this, window, cx| match result {
                        Ok(session) => this.pending_space = session["id"].as_str().map(|id| (id.to_owned(), std::time::Instant::now())),
                        Err(e) => this.command_error("chat.new", &e.message, window, cx),
                    });
                }).detach();
            }
            "space.close" => {
                let Some(id) = Self::owned(a, "id").or_else(|| self.model.active.clone()) else { return self.fail("no session to close") };
                // A session's space is its lifecycle's to end: Recycle asks only about work at risk.
                // A chat has nothing to recycle: closing its space ends it, and Start brings it back.
                if crate::daemon::with_sessions(|d| d.items.contains_key(&id)) {
                    let end = if Self::kind_refusal(&id, "session.recycle").is_some() { "session.stop" } else { "session.recycle" };
                    return self.dispatch(end, &json!({ "id": id }), person, window, cx);
                }
                let Some(p) = self.model.space(&id) else { return self.fail(format!("no session {id:?}")) };
                if a.get("confirmed").and_then(Value::as_bool) != Some(true) {
                    if !person {
                        return self.fail("space.close ends its terminals: pass confirmed: true");
                    }
                    let panes: usize = p.tabs.iter().map(|c| c.root.panes().len()).sum();
                    let (title, detail) = crate::confirm::close_space_question(&self.model.space_name(p, &home()), p.tabs.len(), panes);
                    self.ask(&title, &detail, "Close", "space.close", json!({ "id": id, "confirmed": true }), window, cx);
                    return;
                }
                let addrs = self.model.remove_space(&id);
                self.close_terminals(addrs, cx);
            }
            "space.rename" => {
                let Some(id) = Self::owned(a, "id").or_else(|| self.model.active.clone()) else { return self.fail("no session to rename") };
                let Some(name) = Self::arg(a, "name") else { return self.fail("space.rename needs name (empty: automatic)") };
                let name = name.trim().to_owned();
                // A daemon session's name is the daemon's: the tree, the tabs
                // and every other client and machine read it from there.
                if crate::daemon::with_sessions(|d| d.items.contains_key(&id)) {
                    if name.is_empty() {
                        return self.fail("a session needs a name");
                    }
                    return self.update_session(id, json!({ "name": name }), window, cx);
                }
                let Some(p) = self.model.space_mut(&id) else { return self.fail(format!("no session {id:?}")) };
                p.name = name;
            }
            "session.color" => {
                let Some(id) = Self::owned(a, "id").or_else(|| self.model.active.clone()) else { return self.fail("no session to color") };
                let color = Self::arg(a, "color").filter(|c| !c.is_empty()).map(str::to_owned);
                let daemon = crate::daemon::with_sessions(|d| d.items.contains_key(&id));
                if !daemon && self.model.space(&id).is_none() {
                    return self.fail(format!("no session {id:?}"));
                }
                if daemon {
                    // The daemon keeps the color with the session, for every client
                    // and machine; its session.updated event redraws the tree.
                    self.update_session(id, json!({ "props": { crate::sessions::COLOR_PROP: color } }), window, cx);
                } else {
                    let mut colors = mods::shared(crate::sessions::SPACE_COLORS).filter(Value::is_object).unwrap_or_else(|| json!({}));
                    match color {
                        Some(color) => colors[&id] = json!(color),
                        None => _ = colors.as_object_mut().map(|m| m.remove(&id)),
                    }
                    mods::set_shared(crate::sessions::SPACE_COLORS.into(), colors);
                }
            }
            "sound.set" => {
                let dir = mods::app_dir();
                let previous = self.person.sounds.file.clone();
                let file = match a.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()) {
                    Some(path) => match crate::sound::adopt(std::path::Path::new(path), &dir, previous.as_deref()) {
                        Ok(file) => Some(file),
                        Err(e) => return self.fail(e),
                    },
                    None => {
                        crate::sound::discard(&dir, previous.as_deref());
                        None
                    }
                };
                self.write_person(|p| p.sounds = settings::Sounds { enabled: true, file }, window, cx);
            }
            "sound.preview" => crate::sound::play(crate::sound::Alert::Blocked),
            "session.notify" => {
                let Some(id) = Self::owned(a, "id").or_else(|| self.model.active.clone()) else { return self.fail("no session to notify for") };
                let Some(mode) = Self::notify_mode(a) else { return self.fail("session.notify needs mode (default, always or mute)") };
                let daemon = crate::daemon::with_sessions(|d| d.items.contains_key(&id));
                if daemon {
                    self.update_session(id, json!({ "props": { crate::sessions::notify::SESSION_PROP: mode.to_stored() } }), window, cx);
                } else {
                    if self.model.space(&id).is_none() {
                        return self.fail(format!("no session {id:?}"));
                    }
                    Self::set_flag(crate::sessions::notify::SESSION_FLAGS, &id, mode.to_stored());
                }
            }
            "session.open" => {
                let Some(id) = Self::owned(a, "id").or_else(|| self.shown_empty_session()).or_else(|| self.model.active.clone()) else { return self.fail("no session to open a terminal in") };
                if self.session_item(&id).is_none() {
                    return self.fail(format!("{id:?} is not a daemon session: only a session from the ktrl daemon can open a terminal"));
                }
                let terminal = Self::owned(a, "terminal").unwrap_or_else(|| "agent".into());
                if let Some(why) = Self::kind_refusal(&id, &format!("session.open:{terminal}")) {
                    return self.fail(why);
                }
                self.session_open(id, terminal, window, cx);
            }
            "session.tasks" => {
                let view = crate::tasks_view::VIEW;
                let Some(id) = Self::owned(a, "id").or_else(|| self.shown_empty_session()).or_else(|| self.model.active.clone()) else { return self.fail(format!("no session to show {view} for")) };
                if let Some(why) = Self::kind_refusal(&id, name) {
                    return self.fail(why);
                }
                let r = self.open_session_view(id, view);
                self.answer(r);
                self.sync_pane_views(window, cx);
            }
            "session.dismiss_setup" => {
                let Some(id) = Self::owned(a, "id").or_else(|| self.model.active.clone()) else { return self.fail("no session to dismiss a setup failure of") };
                let item = crate::daemon::with_sessions(|d| d.items.get(&id).cloned());
                let Some(item) = item else { return self.fail(format!("no daemon session {id:?}")) };
                let Some(run) = crate::daemon::with_runs(|runs| crate::sessions::unseen_setup_failure(&item, runs)) else {
                    return self.fail(format!("{id:?} has no setup failure to dismiss"));
                };
                self.update_session(id, json!({ "props": { crate::sessions::SETUP_SEEN_PROP: run } }), window, cx);
            }
            "session.edit" => {
                let Some(id) = Self::owned(a, "id").or_else(|| self.model.active.clone()) else { return self.fail("no session to edit") };
                if !self.open_session_edit(id.clone(), window, cx) {
                    return self.fail(format!("{id:?} is not a daemon session: only a session from the ktrl daemon has a name and tags to edit"));
                }
            }
            "terminal.edit" => {
                let pane = Self::owned(a, "pane").or_else(|| Self::owned(a, "terminal").and_then(|t| self.model.pane_of(&t))).or_else(|| self.model.focused_pane());
                let Some(pane) = pane else { return self.fail("no terminal to edit") };
                if let Err(e) = self.open_terminal_edit(pane, window, cx) {
                    return self.fail(e);
                }
            }
            "task.edit" => {
                let Some(id) = Self::owned(a, "id") else { return self.fail("task.edit needs id") };
                if let Err(e) = self.open_task_edit(id, window, cx) {
                    return self.fail(e);
                }
            }
            "session.tags" => {
                let Some(id) = Self::owned(a, "id").or_else(|| self.model.active.clone()) else { return self.fail("no session to tag") };
                let Some(current) = crate::daemon::with_sessions(|d| d.items.get(&id).map(|s| crate::session_tags::tags_of(&s["tags"]))) else {
                    return self.fail(format!("{id:?} is not a daemon session: only a session from the ktrl daemon has tags"));
                };
                let Some(wanted) = a.get("tags").filter(|t| !t.is_null()) else {
                    self.open_session_edit(id, window, cx);
                    return;
                };
                let typed = match wanted {
                    Value::String(text) => crate::session_tags::parse_tags(text),
                    Value::Array(items) => crate::session_tags::parse_tags(&items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")),
                    _ => return self.fail("session.tags needs tags: a list, or a comma-separated string"),
                };
                let change = crate::session_tags::diff(&current, &typed);
                if !change.is_empty() {
                    self.update_session(id, json!({ "add_tags": change.add, "remove_tags": change.remove }), window, cx);
                }
            }
            "session.stop" | "session.start" | "session.recycle" | "session.delete" => {
                let verb = name.trim_start_matches("session.");
                let Some(id) = Self::owned(a, "id").or_else(|| self.shown_empty_session()).or_else(|| self.model.active.clone()) else { return self.fail(format!("no session to {verb}")) };
                let Some(label) = crate::daemon::with_sessions(|d| d.items.get(&id).map(|s| s["name"].as_str().unwrap_or(&id).to_owned())) else {
                    return self.fail(format!("{id:?} is not a daemon session: only a session from the ktrl daemon can {verb}"));
                };
                if let Some(why) = Self::kind_refusal(&id, name) {
                    return self.fail(why);
                }
                let force = a.get("force").and_then(Value::as_bool).unwrap_or(false);
                // Delete always asks. Recycle asks only when the daemon refuses it for work at
                // risk: a check up front showed a loading dialog that closed itself whenever the
                // check was slow and found nothing (hc-az9er13m).
                if person && !force && crate::session_risk::Lifecycle::from_command(name) == Some(crate::session_risk::Lifecycle::Delete) {
                    return self.ask_session_risk(crate::session_risk::Lifecycle::Delete, id, label, window, cx);
                }
                self.session_lifecycle(name, id, label, force, person, window, cx);
            }
            "tasks.delete" => {
                let Some(id) = Self::owned(a, "id") else { return self.fail("tasks.delete needs id") };
                let Some(title) = crate::daemon::with_tasks(|t| t.items.get(&id).map(|i| i["title"].as_str().unwrap_or_default().to_owned())) else {
                    return self.fail(format!("no task {id:?}"));
                };
                if person && a.get("confirmed").and_then(Value::as_bool) != Some(true) {
                    let detail = format!("\u{201c}{title}\u{201d}, its comments and its blocker links go. This can't be undone.");
                    return self.ask("Delete task?", &detail, "Delete", "tasks.delete", json!({ "id": id, "confirmed": true }), window, cx);
                }
                let call = cx.background_executor().spawn(async move { crate::daemon::call("task.delete", json!({ "id": id })) });
                cx.spawn_in(window, async move |this, cx| {
                    if let Err(e) = call.await {
                        this.update_in(cx, |this, window, cx| this.error_notice("Task not deleted", &e.message, window, cx)).ok();
                    }
                })
                .detach();
            }
            "machine.remove" => {
                let Some(machine) = Self::owned(a, "machine") else { return self.fail("machine.remove needs machine") };
                if !crate::daemon::with_machines(|m| m.items.contains_key(&machine)) {
                    return self.fail(format!("no machine {machine:?}"));
                }
                if person && a.get("confirmed").and_then(Value::as_bool) != Some(true) {
                    let detail = format!("The daemon closes its link to {machine} and herdr-core forgets it. Terminals and data on {machine} stay where they are.");
                    return self.ask("Remove machine?", &detail, "Remove", "machine.remove", json!({ "machine": machine, "confirmed": true }), window, cx);
                }
                let call = cx.background_executor().spawn(async move { crate::daemon::call("machine.remove", json!({ "machine": machine })) });
                cx.spawn_in(window, async move |this, cx| {
                    if let Err(e) = call.await {
                        this.update_in(cx, |this, window, cx| this.error_notice("Machine not removed", &e.message, window, cx)).ok();
                    }
                })
                .detach();
            }
            "run.open" => {
                let Some(id) = Self::owned(a, "id") else { return self.fail("run.open needs id") };
                let r = self.open_run(&id, window, cx);
                self.answer(r);
            }
            "diff.open" => {
                let r = self.open_diff(Self::owned(a, "session"), window, cx);
                self.answer(r);
            }
            n if n.starts_with("diff.") => {
                let r = self.diff_view_for(a).and_then(|view| view.update(cx, |v, cx| v.act(n, a, window, cx)));
                self.answer(r);
            }
            "file.edit" => {
                // As for a Drive write: a key, a mod or a click gets a toast; `ktrlr do` takes the request loop's path and gets the reply.
                self.file_edit(a, true, Box::new(|result| {
                    if let Err(error) = result {
                        tracing::warn!("file.edit: {error}");
                    }
                }), window, cx);
            }
            "drive.open" => {
                let (project, path) = (Self::owned(a, "project"), Self::owned(a, "path"));
                if path.is_some() && project.is_none() {
                    return self.fail("drive.open needs project with path (see drive.projects)");
                }
                let shown = self.shown_chrome().visible_blocks().iter().any(|n| matches!(n.content(), Some(Content::View { view, .. }) if view == crate::drive_view::VIEW));
                if !shown {
                    self.run("layout.switch", json!({ "name": "drive" }), window, cx);
                }
                let page = self.ensure_drive_page(window, cx);
                let pick = a.get("pick").and_then(Value::as_bool) == Some(true);
                page.update(cx, |view, cx| {
                    view.open(project, path, window, cx);
                    if pick {
                        view.open_picker(window, cx);
                    }
                });
            }
            "drive.diagrams" => {
                let r = self.drive_diagrams(a, cx);
                self.answer(r);
            }
            "drive.diagram" => {
                let r = self.drive_diagram(a, window, cx);
                self.answer(r);
            }
            "drive.snapshot" | "drive.mkdir" | "drive.rename" | "drive.move" | "drive.delete" | "drive.send" | "drive.comment" | "drive.send_comments" => {
                // A key, a mod or a menu has no one to read the reply, so a Drive write that fails raises a toast.
                // `ktrlr do` takes the asynchronous path in the request loop and gets the error in its reply instead.
                let command = name.to_owned();
                self.drive_command(name, a, person, true, Box::new(move |result| {
                    if let Err(error) = result {
                        tracing::warn!("{command}: {error}");
                    }
                }), window, cx);
            }
            "drive.reveal" | "drive.copy_path" => {
                let r = self.drive_path_command(name, a, cx);
                self.answer(r);
            }
            "runs.open" => {
                let (id, session) = (Self::owned(a, "id"), Self::owned(a, "session"));
                let shown = self.shown_chrome().visible_blocks().iter().any(|n| matches!(n.content(), Some(Content::View { view, .. }) if view == crate::runs_view::VIEW));
                if !shown {
                    self.run("layout.switch", json!({ "name": "runs" }), window, cx);
                }
                self.runs_view.update(cx, |view, cx| view.show(id, session, cx));
            }
            "inbox.open" => {
                let Some((panel, _)) = self.inbox_panel.as_ref() else { return self.fail("the inbox is not ready yet") };
                let default_inbox = panel.read_with(cx, |p, _| p.default_inbox());
                let Some(inbox) = Self::owned(a, "inbox").or(default_inbox) else { return self.fail("no inbox to open: `ktrl inbox list` shows them") };
                let r = self.open_inbox(&inbox, window, cx);
                self.answer(r);
            }
            "inbox.panel" => {
                let want = match Self::arg(a, "show") {
                    None => None,
                    Some("inbox") => Some(true),
                    Some("sessions") => Some(false),
                    Some(other) => return self.fail(format!("inbox.panel show is inbox or sessions, not {other:?}")),
                };
                let r = self.swap_inbox_panel(want, window, cx);
                self.answer(r);
            }
            "inbox.refresh" => {
                // The daemon refreshes only this machine without a target, so the panel's sheets name every machine's.
                let targets: Vec<Value> = match (Self::arg(a, "inbox").filter(|v| !v.is_empty()), Self::arg(a, "sheet").filter(|v| !v.is_empty())) {
                    (Some(inbox), _) => vec![json!({ "inbox": inbox })],
                    (None, Some(sheet)) => vec![json!({ "sheet": sheet })],
                    (None, None) => {
                        let sheets = self.inbox_panel.as_ref().map(|(p, _)| p.read(cx).sheet_ids()).unwrap_or_default();
                        if sheets.is_empty() { vec![json!({})] } else { sheets.into_iter().map(|s| json!({ "sheet": s })).collect() }
                    }
                };
                cx.spawn_in(window, async move |this, cx| {
                    for params in targets {
                        let result = cx.background_executor().spawn(async move { crate::daemon::call("inbox.refresh", params) }).await;
                        if let Err(e) = result {
                            let _ = this.update_in(cx, |this, window, cx| this.command_error("inbox.refresh", &e.message, window, cx));
                        }
                    }
                })
                .detach();
                self.answer(Ok(json!({ "refreshing": true })));
            }
            "workspace.open" => {
                let Some(id) = Self::owned(a, "id") else { return self.fail("workspace.open needs id") };
                let r = self.open_workspace(Some(&id), json!({ "workspace": id }), window, cx);
                self.answer(r);
            }
            "workspace.new" => {
                let props = json!({ "machine": Self::arg(a, "machine").filter(|m| !m.is_empty()), "existing": a.get("existing").and_then(Value::as_bool) == Some(true) });
                let r = self.open_workspace(None, props, window, cx);
                self.answer(r);
            }
            "workspace.delete" => {
                let Some(id) = Self::owned(a, "id") else { return self.fail("workspace.delete needs id") };
                self.delete_workspace(id, a.get("confirmed").and_then(Value::as_bool) == Some(true), person, window, cx);
            }
            "run.cancel" | "run.retry" => {
                let Some(id) = Self::owned(a, "id") else { return self.fail(format!("{name} needs id")) };
                self.run_call(if name == "run.cancel" { "run.cancel" } else { "run.retry" }, id, window, cx);
            }
            "agent.notify" => {
                let Some(terminal) = Self::owned(a, "terminal") else { return self.fail("agent.notify needs terminal") };
                let Some(mode) = Self::notify_mode(a) else { return self.fail("agent.notify needs mode (default, always or mute)") };
                Self::set_flag(crate::sessions::notify::AGENT_FLAGS, &terminal, mode.to_stored());
            }
            "space.move" => {
                let (Some(id), Some(i)) = (Self::arg(a, "id"), a.get("index").and_then(Value::as_u64)) else { return self.fail("space.move needs id and index") };
                if !self.model.move_space(id, i as usize) { return self.fail(format!("no session {id:?}")); }
            }
            "space.select" => {
                let id = Self::owned(a, "id").or_else(|| {
                    let i = a.get("index").and_then(Value::as_u64)? as usize;
                    self.model.spaces.get(i.checked_sub(1)?).map(|p| p.id.clone())
                });
                match id.filter(|id| self.model.space(id).is_some()) {
                    Some(id) => self.model.active = Some(id),
                    None => return self.fail("no such session"),
                }
            }
            "space.next" | "space.prev" => {
                let ids: Vec<&String> = self.model.spaces.iter().map(|s| &s.id).filter(|id| !model::is_page_space(id)).collect();
                let n = ids.len();
                if let Some(i) = self.model.active.as_ref().and_then(|a| ids.iter().position(|id| *id == a)).filter(|_| n > 0) {
                    let j = if name == "space.next" { (i + 1) % n } else { (i + n - 1) % n };
                    self.model.active = Some(ids[j].clone());
                }
            }
            // ---- tabs
            "tab.new" => {
                let Some(focus) = Self::focus(a) else { return self.fail("tab.new focus is true or false") };
                let name = Self::arg(a, "name").unwrap_or_default();
                let props = a.get("props").cloned().unwrap_or(Value::Null);
                let space = match (Self::owned(a, "space"), a.get("machine")) {
                    (Some(space), _) => Some(space),
                    (None, Some(_)) => Some(model::terminals_space(Self::arg(a, "machine").filter(|m| !m.is_empty() && *m != "local"))),
                    (None, None) => None,
                };
                let r = match (Self::owned(a, "mod"), Self::owned(a, "view")) {
                    (Some(_), Some(_)) => Err("tab.new takes mod or view, not both".into()),
                    (Some(m), None) => self.new_mod_tab(space, name, m, props, focus),
                    (None, Some(v)) => self.new_view_tab(space, name, &v, props, focus),
                    (None, None) => self.new_tab(space, name, Self::owned(a, "folder"), Self::argv(a), Self::arg(a, "launcher"), Self::arg(a, "task"), focus, window),
                };
                self.answer(r);
                self.sync_pane_views(window, cx);
            }
            "link.open" => {
                let Some(url) = Self::owned(a, "url") else { return self.fail("link.open needs url") };
                let r = self.open_link(&url);
                self.answer(r);
                self.sync_pane_views(window, cx);
            }
            "tab.close" => {
                let Some(id) = Self::owned(a, "id").or(active_ctx) else { return self.fail("no tab to close") };
                let Some(p) = self.model.space_of(&id) else { return self.fail(format!("no tab {id:?}")) };
                // The last tab of a plain space takes it along: ask like closing the space.
                // A session outlives its last tab: it stays in the tree with no terminals.
                let is_session = crate::daemon::with_sessions(|d| d.items.contains_key(&p.id));
                if p.tabs.len() == 1 && !is_session {
                    let mut args = json!({ "id": p.id });
                    args["confirmed"] = a.get("confirmed").cloned().unwrap_or(Value::Null);
                    return self.dispatch("space.close", &args, person, window, cx);
                }
                let (addrs, _) = self.model.remove_tab(&id);
                self.close_terminals(addrs, cx);
            }
            "tab.rename" => {
                let Some(id) = Self::owned(a, "id").or(active_ctx) else { return self.fail("no tab to rename") };
                let Some(name) = Self::arg(a, "name") else { return self.fail("tab.rename needs name (empty: its number)") };
                let Some(c) = self.model.tab_mut(&id) else { return self.fail(format!("no tab {id:?}")) };
                c.name = name.trim().to_owned();
            }
            "tab.join" => {
                let (Some(id), Some(target)) = (Self::arg(a, "id"), Self::arg(a, "target")) else { return self.fail("tab.join needs id and target") };
                let edge = match Self::arg(a, "edge").unwrap_or("right") {
                    "left" => crate::layout::Edge::Left,
                    "right" => crate::layout::Edge::Right,
                    "top" => crate::layout::Edge::Top,
                    "bottom" => crate::layout::Edge::Bottom,
                    other => return self.fail(format!("tab.join edge {other:?}: left, right, top or bottom")),
                };
                if let Err(e) = self.model.join_tab(id, target, edge) { return self.fail(e); }
            }
            "tab.drag" => {
                let Some(id) = Self::arg(a, "id") else { return self.fail("tab.drag needs id") };
                if let Err(e) = self.tab_press(&id.to_owned(), cx) { return self.fail(e); }
            }
            "pane.detach" => {
                let Some(pane) = Self::owned(a, "pane").or_else(|| self.model.focused_pane()) else { return self.fail("no pane to detach") };
                match self.model.detach_pane(&pane) {
                    Ok(tab) => self.answer(Ok(json!({ "tab": tab }))),
                    Err(e) => return self.fail(e),
                }
            }
            "tab.move" => {
                let Some(id) = Self::owned(a, "id").or(active_ctx) else { return self.fail("no tab") };
                let moved = match (a.get("index").and_then(Value::as_u64), a.get("by").and_then(Value::as_i64)) {
                    (Some(i), None) => self.model.move_tab(&id, i as usize),
                    (None, Some(by)) => self.model.shift_tab(&id, by),
                    _ => return self.fail("tab.move needs index or by"),
                };
                if !moved { return self.fail(format!("no tab {id:?}")); }
            }
            "pane.rename" => {
                let Some(pane) = Self::owned(a, "pane").or_else(|| self.model.focused_pane()) else { return self.fail("no pane to rename") };
                let Some(name) = Self::arg(a, "name") else { return self.fail("pane.rename needs name (empty: unnamed)") };
                let tab = self.model.tab_of(&pane).map(|c| c.id.clone());
                let Some(node) = tab.and_then(|t| self.model.tab_mut(&t)).and_then(|c| c.root.find_mut(&pane)).filter(|n| n.is_pane()) else {
                    return self.fail(format!("no pane {pane:?}"));
                };
                let name = name.trim();
                node.title = (!name.is_empty()).then(|| name.to_owned());
            }
            "tab.settle" | "tab.unsettle" => {
                let Some(id) = Self::owned(a, "id").or(active_ctx) else { return self.fail("no tab") };
                let found = if name == "tab.settle" { self.model.settle(&id, model::now_ms()) } else { self.model.tab(&id).is_some() && { self.model.unsettle(&id); true } };
                if !found {
                    return self.fail(format!("no tab {id:?}"));
                }
            }
            "tab.select" => {
                // By position among the tabs the lists show (settled ones are put away).
                let id = Self::owned(a, "id").or_else(|| {
                    let i = a.get("index").and_then(Value::as_u64)? as usize;
                    self.model.active_space()?.tabs.iter().filter(|c| c.settled.is_none()).nth(i.checked_sub(1)?).map(|c| c.id.clone())
                });
                if !id.is_some_and(|id| self.model.select_tab(&id)) {
                    return self.fail("no such tab");
                }
            }
            "tab.next" | "tab.prev" => {
                if let Some(p) = self.model.active_space()
                    && let Some(i) = active_ctx.as_ref().and_then(|c| p.tabs.iter().position(|x| x.id == *c))
                {
                    let n = p.tabs.len();
                    let step = |k: usize| if name == "tab.next" { (i + k) % n } else { (i + n * k - k) % n };
                    if let Some(id) = (1..n).map(|k| &p.tabs[step(k)]).find(|c| c.settled.is_none()).map(|c| c.id.clone()) {
                        self.model.select_tab(&id);
                    }
                }
            }
            // ---- panes
            "pane.split" => {
                let axis = match Self::arg(a, "direction") {
                    Some("right") => Axis::Row,
                    Some("down") => Axis::Column,
                    other => return self.fail(format!("pane.split direction is \"right\" or \"down\", not {other:?}")),
                };
                let props = a.get("props").cloned().unwrap_or(Value::Null);
                let r = match (Self::owned(a, "mod"), Self::owned(a, "view")) {
                    (Some(_), Some(_)) => Err("pane.split takes mod or view, not both".into()),
                    (Some(name), None) => self.split_mod(Self::owned(a, "pane"), axis, name, props),
                    (None, Some(view)) => self.split_view(Self::owned(a, "pane"), axis, &view, props),
                    (None, None) => self.split(Self::owned(a, "pane"), axis, Self::argv(a), Self::arg(a, "launcher"), None, window),
                };
                self.answer(r);
                self.sync_pane_views(window, cx);
            }
            "pane.close" => {
                let Some(pane) = Self::owned(a, "pane").or_else(|| self.model.focused_pane()) else { return self.fail("no pane to close") };
                let Some(c) = self.model.tab_of(&pane) else { return self.fail(format!("no pane {pane:?}")) };
                if c.root.find(&pane).is_some_and(|n| !n.closable()) {
                    return;
                }
                if c.root.panes().len() == 1 {
                    let id = c.id.clone();
                    return self.dispatch("tab.close", &json!({ "id": id }), person, window, cx);
                }
                let addr = self.model.address_of(&pane);
                self.model.remove_pane(&pane);
                self.close_terminals(addr.into_iter().collect(), cx);
            }
            "pane.zoom" => {
                if let Some(pane) = Self::owned(a, "pane").or_else(|| self.model.focused_pane()) {
                    self.model.toggle_zoom(&pane);
                }
            }
            "pane.focus" => {
                if Self::arg(a, "pane").is_none()
                    && let Some(terminal) = Self::arg(a, "terminal")
                    && let Some(block) = self.shown_chrome().visible_blocks().into_iter().find(|n| n.terminal() == Some(terminal))
                {
                    let id = block.id.clone();
                    self.focused_block = None;
                    self.focused_pane = Some(id.clone());
                    self.synced_model_pane = self.model.focused_pane();
                    if !self.overlays.iter().any(|o| o.kind.modal_keys()) && let Some(f) = self.pane_focus(&id, cx) {
                        f.focus(window, cx);
                    }
                    self.publish(cx);
                    cx.notify();
                    return;
                }
                let pane = Self::owned(a, "pane").or_else(|| Self::arg(a, "terminal").and_then(|t| self.model.pane_of(t)));
                let Some(p) = pane.filter(|p| self.model.tab_of(p).is_some()) else {
                    // An agent of a daemon session the window has no pane for: show its session as the sessions tree does.
                    let session = Self::arg(a, "terminal").and_then(|t| crate::daemon::with_sessions(|d| {
                        d.items.iter().find(|(_, s)| s["terminals"].as_array().is_some_and(|ts| ts.iter().any(|x| x["address"] == t))).map(|(id, _)| id.clone())
                    }));
                    let Some(id) = session else { return self.fail("no such pane") };
                    return self.session_tree_open(Some(crate::sessions::tree::Action::Open(crate::sessions::tree::NodeId::Session(id))), window, cx);
                };
                self.focused_block = None;
                self.model.focus_pane(&p);
                self.focused_pane = None;
                self.agent = self.model.address_of(&p);
                self.swapped.remove(&p);
            }
            "sessions.focus" => {
                if let Err(error) = self.focus_session_tree(window, cx) {
                    return self.fail(error);
                }
                return;
            }
            "pane.go" => {
                let dir = Self::arg(a, "direction").unwrap_or_default();
                if !matches!(dir, "left" | "right" | "up" | "down") {
                    return self.fail(format!("{name} direction is left, right, up or down, not {dir:?}"));
                }
                return self.go(dir, window, cx);
            }
            "pane.resize" => {
                let dir = Self::owned(a, "direction").unwrap_or_default();
                let amount = a.get("px").and_then(Value::as_f64).unwrap_or(40.0) as f32;
                let Some(pane) = Self::owned(a, "pane").or_else(|| self.model.focused_pane()) else {
                    return self.fail("no pane to resize");
                };
                if let Err(e) = self.resize_pane(&pane, &dir, amount) {
                    return self.fail(e);
                }
                self.save();
            }
            "pane.swap" => {
                let by = match swap_by(a) {
                    Ok(by) => by,
                    Err(e) => return self.fail(e),
                };
                let explicit = Self::arg(a, "pane").is_some();
                let pane = Self::owned(a, "pane").or_else(|| self.model.focused_pane());
                let r = match (by, pane) {
                    (SwapBy::Direction(dir), Some(pane)) => self.swap_pane(&pane, explicit, dir),
                    (SwapBy::Direction(_), None) => Ok(()),
                    (SwapBy::Target(target), Some(pane)) => self.model.swap_panes(&pane, target),
                    (SwapBy::Target(_), None) => Err("no pane to swap".into()),
                };
                if let Err(e) = r {
                    return self.fail(e);
                }
            }
            // ---- terminals
            "terminal.open" => {
                let argv = Self::argv(a);
                let r = match Self::arg(a, "place").unwrap_or("tab") {
                    "right" => self.split(None, Axis::Row, argv, None, Self::owned(a, "folder"), window),
                    "down" => self.split(None, Axis::Column, argv, None, Self::owned(a, "folder"), window),
                    _ => {
                        let name = Self::owned(a, "name")
                            .or_else(|| argv.as_ref().and_then(|v| v.first()).map(|p| p.rsplit('/').next().unwrap_or(p).to_owned()))
                            .unwrap_or_else(|| "shell".into());
                        self.new_tab(None, &name, Self::owned(a, "folder"), argv, None, None, true, window)
                    }
                };
                self.answer(r);
            }
            "terminal.keep" => {
                let r = self.keep_terminal(Self::arg(a, "terminal").unwrap_or_default(), Self::arg(a, "place").unwrap_or("tab"), window, cx);
                self.answer(r);
            }
            "terminal.park" => {
                let r = self.park_terminal(Self::arg(a, "terminal").unwrap_or_default(), window, cx);
                self.answer(r);
            }
            "terminal.right_click" => {
                let to = match Self::arg(a, "to") {
                    Some("program") => "program",
                    Some("menu") => "",
                    other => return self.fail(format!("terminal.right_click to is \"program\" or \"menu\", not {other:?}")),
                };
                let t = Self::owned(a, "terminal").or_else(|| self.focused_terminal(window, cx).map(|t| t.address.clone()));
                let Some(t) = t.filter(|t| self.live.contains_key(t)) else { return self.fail("no such running terminal") };
                // Off the UI thread: a terminal on a slow machine answers late.
                let core = self.core.clone();
                let params = json!({ "terminal": t, "labels": { "ktrlr.right-click": to } });
                cx.background_executor()
                    .spawn(async move {
                        if let Err(e) = core.call("terminal.label", params) {
                            tracing::warn!("right-click label: {e:#}");
                        }
                    })
                    .detach();
            }
            "pin.add" | "pin.remove" | "pin.move" => {
                let name = name.to_owned();
                let (kind, id) = match (Self::arg(a, "terminal"), Self::arg(a, "session")) {
                    (Some(t), None) => (crate::daemon::PinKind::Terminal, t.to_owned()),
                    (None, Some(s)) => (crate::daemon::PinKind::Session, s.to_owned()),
                    _ => return self.fail(format!("{name} takes a terminal or a session, not both")),
                };
                // Removing and moving always go through: the pin may outlive its target.
                if name == "pin.add" {
                    let known = match kind {
                        crate::daemon::PinKind::Terminal => self.live.contains_key(&id),
                        crate::daemon::PinKind::Session => crate::daemon::with_sessions(|d| d.items.contains_key(&id)),
                    };
                    if !known {
                        return self.fail(format!("no {} {id:?}", kind.word()));
                    }
                }
                let (machine, target) = crate::daemon::pin_key(&id);
                let mut params = json!({ "machine": machine, "kind": kind.word(), "target": target });
                if let Some(before) = Self::arg(a, "before") {
                    params["before"] = json!(before);
                }
                // The daemon's `pins` event redraws the lists.
                let calls = self.session_calls.clone();
                cx.spawn_in(window, async move |this, cx| {
                    let op = name.clone();
                    let Err(e) = cx.background_executor().spawn(async move { calls.lifecycle(&op, params) }).await else { return };
                    let error = format!("{e:#}");
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.pending_pin_order = None;
                        this.command_error(&name, &error, window, cx);
                    });
                })
                .detach();
            }
            "terminal.kill" => {
                let t = Self::arg(a, "terminal").unwrap_or_default();
                if !self.live.contains_key(t) {
                    return self.fail(format!("no running terminal {t:?}"));
                }
                self.kill_tree(t, cx);
            }
            "launcher.open" => {
                let id = Self::arg(a, "id").unwrap_or_default().to_owned();
                let r = self.open_launcher(&id, window, cx);
                self.answer(r);
            }
            "terminal.peek" => {
                let t = Self::arg(a, "terminal").unwrap_or_default();
                if !self.live.contains_key(t) {
                    return self.fail(format!("no running terminal {t:?}"));
                }
                self.peek_terminal(t, window, cx);
            }
            "terminal.show" => {
                let pane = Self::owned(a, "pane").or_else(|| self.model.focused_pane());
                let target = Self::arg(a, "terminal").filter(|t| self.live.contains_key(*t)).map(str::to_owned);
                if let Some(p) = pane {
                    match target {
                        // One with a pane of its own is shown there.
                        Some(t) if let Some(own) = self.model.pane_of(&t) => {
                            self.swapped.remove(&p);
                            self.model.focus_pane(&own);
                        }
                        Some(t) => {
                            self.swapped.insert(p.clone(), t);
                            self.model.focus_pane(&p);
                        }
                        None => {
                            self.swapped.remove(&p);
                        }
                    }
                    self.focused_pane = None;
                }
            }
            "terminal.send_key" => {
                let Some(keys) = Self::arg(a, "keys") else { return self.fail("terminal.send_key keys must be a string") };
                let view = match Self::arg(a, "terminal") {
                    Some(address) => self.shown_terminal_view(address, window, cx),
                    None => self.focused_terminal(window, cx).map(|t| t.view.clone()).ok_or_else(|| "no focused terminal to send a key to".into()),
                };
                if let Err(error) = view.and_then(|view| view.update(cx, |view, cx| view.send_key(keys, cx))) {
                    self.fail(error);
                }
                return;
            }
            "terminal.search" => {
                let Some(t) = self.focused_terminal(window, cx) else { return self.fail("no focused terminal to search") };
                t.view.update(cx, |view, cx| view.open_search(window, cx));
                return;
            }
            "terminal.copy" | "terminal.paste" | "terminal.paste_image" => {
                if let Some(t) = self.focused_terminal(window, cx) {
                    t.view.update(cx, |v, cx| match name {
                        "terminal.paste" => v.paste(cx),
                        "terminal.paste_image" => v.paste_image(cx),
                        // A command, not a key: copy and leave the selection.
                        _ => { let _ = v.copy(cx); }
                    });
                }
                return;
            }
            "terminal.select_all" => {
                let view = match Self::owned(a, "terminal") {
                    Some(address) => self.shown_terminal_view(&address, window, cx),
                    None => self.focused_terminal(window, cx).map(|t| t.view.clone()).ok_or_else(|| "no focused terminal to select".into()),
                };
                match view {
                    Ok(view) => view.update(cx, |view, cx| view.select_all(cx)),
                    Err(error) => self.fail(error),
                }
                return;
            }
            "terminal.select" | "terminal.adjust_selection" | "terminal.clear_selection" => {
                let view = match Self::owned(a, "terminal") {
                    Some(address) => self.shown_terminal_view(&address, window, cx),
                    None => self.focused_terminal(window, cx).map(|t| t.view.clone()).ok_or_else(|| "no focused terminal to select".into()),
                };
                let result = view.and_then(|view| view.update(cx, |view, cx| view.selection_command(name, a, cx)));
                if let Err(error) = result {
                    return self.fail(error);
                }
            }
            "terminal.scroll" => {
                if let Err(error) = self.scroll_terminal(a, window, cx) {
                    self.fail(error);
                }
            }
            // ---- agents
            "agent.focus" => {
                let t = Self::arg(a, "terminal").unwrap_or_default().to_owned();
                if !self.live.contains_key(&t) {
                    return self.fail(format!("no running terminal {t:?}"));
                }
                self.focus_agent(&t);
            }
            "sessions.sort" => {
                use crate::sessions::tree::Order;
                let Some(by) = Self::arg(a, "by") else {
                    let spec = json!({ "mod": "agents", "kind": "popup", "width": 220, "height": 170, "props": { "sortMenu": "sessions" } });
                    self.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
                    return;
                };
                let Some(order) = Order::from_key(by) else {
                    return self.fail(format!("sessions.sort by {by:?}: priority, repo, machine or tag"));
                };
                self.session_tree.order = order;
                crate::mods::set_shared("sessions.sort".into(), json!(order.key()));
                cx.notify();
                return;
            }
            "nav.back" | "nav.forward" => {
                self.navigate(name == "nav.back", window, cx);
                return;
            }
            "agent.next" | "agent.prev" => {
                let order = self.agent_order();
                if order.is_empty() {
                    return;
                }
                let current = self.shown_agent().map(|a| self.root_agent(&a));
                let n = order.len();
                let next = match current.and_then(|c| order.iter().position(|a| *a == c)) {
                    Some(i) if name == "agent.next" => (i + 1) % n,
                    Some(i) => (i + n - 1) % n,
                    None if name == "agent.next" => 0,
                    None => n - 1,
                };
                let addr = order[next].clone();
                self.focus_agent(&addr);
            }
            "agent.select" => {
                let Some(index) = a.get("index").and_then(Value::as_u64).and_then(|i| i.checked_sub(1)) else {
                    return self.fail("agent.select needs an index (1 = first)");
                };
                let Some(addr) = usize::try_from(index).ok().and_then(|i| self.agent_order().into_iter().nth(i)) else {
                    return self.fail("no such agent");
                };
                self.focus_agent(&addr);
            }
            // ---- layout
            "layout.switch" => {
                self.switch_layout(Self::arg(a, "name"), window, cx);
                return;
            }
            "layout.clone" => {
                self.save();
                let name = Self::owned(a, "name").unwrap_or_else(|| self.layout_name.clone());
                let home = mods::app_dir();
                let to = match clone_destination(&home, &name, Self::owned(a, "as"), &self.person.layouts) {
                    Ok(to) => to,
                    Err(e) => return self.fail(format!("cannot clone layout: {e}")),
                };
                let had_choices = self.person.layouts[&name].as_object().is_some_and(|saved| !saved.is_empty());
                let warning = match clone_layout(&home, &name, &to) {
                    Ok(warning) => warning,
                    Err(e) => return self.fail(format!("cannot clone layout: {e}")),
                };
                self.watched.settings = None;
                self.reload_config(window, cx);
                if warning.is_some() && let Some(layouts) = self.person.layouts.as_object_mut() {
                    layouts.remove(&to);
                }
                self.switch_layout(Some(&to), window, cx);
                if let Some(warning) = warning && warning.has_choices.unwrap_or(had_choices) {
                    tracing::warn!("cannot copy layout options from {name} to {to}: {}", warning.error);
                    self.layout_notice("Layout options weren’t copied", "The duplicate starts with default options because settings.json could not be used.", window, cx);
                }
                return;
            }
            "mod.clone" => {
                let name = Self::arg(a, "name").unwrap_or_default();
                let to = Self::owned(a, "as").unwrap_or_else(|| format!("{name}-copy"));
                if let Err(e) = mods::clone_mod(name, &to) {
                    return self.fail(format!("cannot clone mod: {e}"));
                }
                self.sync_folders(window, cx);
            }
            "layout.set" if shipped_layouts().contains(&self.layout_name.as_str()) => {
                let n = match serde_json::from_value::<Node>(a.get("layout").cloned().unwrap_or_default()) {
                    Ok(n) => n,
                    Err(e) => return self.fail(format!("layout: {e}")),
                };
                if layout_sync::without_clicks(&self.chrome, &n) != self.chrome {
                    return self.fail("Only supported click/look fields can change on Ktrlr's own layouts: clone one for other changes");
                }
                let mut state = layout_sync::State::between(&self.file_chrome, &n);
                if n.look.theme == self.chrome.look.theme {
                    state.theme = self.picked_theme.clone();
                }
                self.reset_divider_interaction();
                *self.chrome_mut() = self.file_chrome.clone();
                state.apply(self.chrome_mut());
                self.picked_theme = state.theme;
                self.apply_look(window, cx);
            }
            // A deliberate edit: the file becomes this tree, clicks start over.
            "layout.set" => match serde_json::from_value::<Node>(a.get("layout").cloned().unwrap_or_default()) {
                Ok(mut n) => {
                    fill_ids(&mut n, &mut self.model);
                    let text = layout_sync::text_of(&n);
                    if !write_atomic(&layout_path(&self.layout_name), &text) {
                        return self.fail(format!("cannot write layouts/{}.json", self.layout_name));
                    }
                    if text != self.written_layout {
                        self.failed_link_enrollments.clear();
                    }
                    self.written_layout = text;
                    self.layout_file_ok = true;
                    self.reset_divider_interaction();
                    self.report_skipped_layout_options(&n);
                        self.file_chrome = n.clone();
                    *self.chrome_mut() = n;
                    self.picked_theme = None;
                    self.write_state(&layout_sync::State::default());
                    self.apply_look(window, cx);
                }
                Err(e) => return self.fail(format!("layout: {e}")),
            },
            "layout.toggle" | "layout.show" | "layout.hide" => {
                let id = Self::arg(a, "id").unwrap_or_default();
                if let Some(mod_name) = self.option_projection.as_ref().and_then(|p| p.missing_mod(id)) {
                    return self.fail(format!("{id:?} needs the mod {mod_name}"));
                }
                if self.option_binds(id, "hidden") {
                    return self.fail(format!("{id:?} visibility is set by a layout option in Settings → Look"));
                }
                if self.feature_hides(id) && name != "layout.hide" {
                    return self.fail(format!("{id:?} belongs to a feature that is turned off (Settings > Features)"));
                }
                let Some(n) = self.chrome_mut().find_mut(id) else { return self.fail(format!("no node {id:?} in the shown layout")) };
                n.hidden = match name {
                    "layout.toggle" => !n.hidden,
                    "layout.show" => false,
                    _ => true,
                };
            }
            "layout.flip" => {
                let id = Self::arg(a, "id").unwrap_or_default();
                let chrome = self.chrome_mut();
                let Some(end) = layout_sync::end_of(chrome, id) else {
                    return self.fail(format!("{id:?} isn't at either end of a row or column in the shown layout"));
                };
                let to = if end == layout_sync::End::Start { layout_sync::End::End } else { layout_sync::End::Start };
                layout_sync::move_to_end(self.chrome_mut(), id, to);
            }
            "layout.collapse" => {
                let id = Self::arg(a, "id").unwrap_or_default();
                let to = a.get("collapsed").and_then(Value::as_bool);
                let Some(n) = self.chrome_mut().find_mut(id) else { return self.fail(format!("no node {id:?} in the shown layout")) };
                n.collapsed = to.unwrap_or(!n.collapsed);
            }
            "layout.auto" => {
                let id = Self::arg(a, "id").unwrap_or_default();
                let to = a.get("auto").and_then(Value::as_bool);
                // Leaving auto keeps the height the section has now, so nothing jumps.
                let shown = self.bounds.borrow().get(id).map(|b| f32::from(b.size.height) / settings::zoom());
                let Some(n) = self.chrome_mut().find_mut(id) else { return self.fail(format!("no node {id:?} in the shown layout")) };
                n.auto = to.unwrap_or(!n.auto);
                if !n.auto && !n.collapsed && let Some(px) = shown {
                    n.size = Some(Span::Px { px: px.round() });
                }
            }
            "layout.move" => {
                let id = Self::arg(a, "id").unwrap_or_default();
                let to = a.get("to").and_then(Value::as_u64).unwrap_or(0) as usize;
                if !layout_sync::move_to(self.chrome_mut(), id, to) {
                    return self.fail(format!("no node {id:?} with a parent in the shown layout"));
                }
            }
            "layout.resize" => {
                let id = Self::arg(a, "id").unwrap_or_default();
                if self.option_binds(id, "size") {
                    return self.fail(format!("{id:?} size is set by a layout option in Settings → Look"));
                }
                let Some(n) = self.find_node_mut(id) else { return self.fail(format!("no node {id:?}")) };
                if let Some(px) = a.get("px").and_then(Value::as_f64) {
                    n.size = Some(Span::Px { px: px as f32 });
                } else if let Some(w) = a.get("weight").and_then(Value::as_f64) {
                    n.size = Some(Span::Weight { weight: w as f32 });
                }
            }
            "layout.reset" => {
                let name = Self::owned(a, "name").unwrap_or_else(|| self.layout_name.clone());
                let Some((_, text)) = LAYOUTS.iter().find(|(n, _)| *n == name) else {
                    return self.fail(format!("{name:?} isn't a layout Ktrlr ships"));
                };
                // Theirs is kept under a name nothing else has (never over an older one).
                if layout_path(&name).exists() {
                    if let Err(e) = std::fs::rename(layout_path(&name), aside(&layout_path(&name), "old")) {
                        return self.fail(format!("cannot set layouts/{name}.json aside: {e}"));
                    }
                }
                if !write_atomic(&layout_path(&name), text) {
                    return self.fail(format!("cannot write layouts/{name}.json"));
                }
                remove_states(&name);
                if name == self.layout_name {
                    self.load_layout(&name);
                    self.apply_look(window, cx);
                }
            }
            "layout.select" => {
                let (s, ch) = (Self::arg(a, "stack").unwrap_or_default(), Self::arg(a, "child").unwrap_or_default());
                if !self.chrome_mut().select(s, ch) {
                    return self.fail(format!("no stack {s:?} with a child {ch:?}"));
                }
            }
            "mod.open" => {
                let name = Self::arg(a, "name").unwrap_or_default();
                let Some(f) = self.view_mod(name) else { return self.fail(format!("no mod folder {name:?}")) };
                let mut spec = mod_overlay(&f.dir);
                spec["mod"] = json!(name);
                // One popup per mod: running mod.open again toggles it, like app.settings.
                let id = format!("mod-{name}");
                if self.overlays.iter().any(|o| o.id == id) {
                    self.close_overlay(&id, window, cx);
                } else {
                    // A mod with a slot on screen (the Approvals pill) opens from it,
                    // however it was asked: its pill, a toast or the palette.
                    let slot = self.own_slot_bounds(name);
                    self.open_overlay_from(id, spec, slot, window, cx);
                }
            }
            "overlay.close" => {
                match Self::owned(a, "id") {
                    Some(id) => {
                        if !self.close_dialog(&id, cx, window) {
                            let id = self.overlay_named(&id).unwrap_or(id);
                            self.close_overlay(&id, window, cx);
                        }
                    }
                    None => self.close_top(window, cx),
                }
                return;
            }
            // ---- the app
            "app.welcome" => {
                self.open_welcome(window, cx);
                return;
            }
            "app.whats_new" => {
                self.open_whats_new(true, window, cx);
                return;
            }
            "app.palette" => {
                // Once: a second press closes the palette instead of stacking another.
                if self.overlays.iter().any(|o| o.id == "palette") {
                    self.close_overlay("palette", window, cx);
                } else {
                    let scope = Self::arg(a, "scope").unwrap_or("all");
                    let spec = json!({ "mod": "frame-palette", "kind": "popup", "at": "top", "offset": 60, "width": 660, "height": 0.85, "props": { "scope": scope } });
                    self.open_overlay("palette".into(), spec, window, cx);
                }
                return;
            }
            "feature.set" => {
                let id = Self::arg(a, "id").unwrap_or_default();
                let Some(on) = a.get("enabled").and_then(Value::as_bool) else { return self.fail("feature.set: enabled must be true or false") };
                if let Err(e) = crate::features::set(id, on) {
                    return self.fail(format!("feature.set: {e}"));
                }
                self.watched.features = None;
                self.reload_config(window, cx);
                return;
            }
            "page.filter" => {
                let kinds = crate::pages::kinds();
                let mut tabs = crate::pages::load(&kinds);
                let Some(id) = Self::owned(a, "id").or_else(|| tabs.active.clone()) else {
                    return self.fail("no page to filter".to_owned());
                };
                let Some(filter) = Self::arg(a, "filter") else {
                    // A person asked from the tab's menu: the field takes the keyboard.
                    if person && tabs.active.as_deref() == Some(id.as_str()) {
                        self.open_code_search(window, cx);
                        return;
                    }
                    return self.fail("page.filter needs filter (empty: everything)");
                };
                if let Err(e) = tabs.set_query(&id, filter) {
                    return self.fail(e);
                }
                crate::pages::save(&tabs);
                let tasks = tabs.get(&id).is_some_and(|t| t.kind == crate::tasks_view::PAGE);
                if let Some(view) = self.tasks_views.get(&id).filter(|_| tasks) {
                    let query = filter.to_owned();
                    view.update(cx, |view, cx| view.show(None, Some(query), false, window, cx));
                } else if !tasks && tabs.active.as_deref() == Some(id.as_str()) {
                    self.sync_code_filter(&tabs, window, cx);
                }
                cx.notify();
                return;
            }
            "page.scope" => {
                let tabs = crate::pages::load(&crate::pages::kinds());
                let Some(id) = Self::owned(a, "id").or_else(|| tabs.active.clone()) else {
                    return self.fail("no page to scope".to_owned());
                };
                let query = tabs.get(&id).and_then(|t| t.query.clone()).unwrap_or_default();
                let filter = crate::sessions::filter::with_machine(&query, Self::arg(a, "machine").filter(|m| !m.is_empty()));
                let reply = self.run_as("page.filter", json!({ "id": id, "filter": filter }), person, window, cx);
                if let Some(e) = reply.get("error").and_then(Value::as_str) {
                    return self.fail(e.to_owned());
                }
                return;
            }
            "page.duplicate" => {
                let kinds = crate::pages::kinds();
                let mut tabs = crate::pages::load(&kinds);
                let Some(id) = Self::owned(a, "id").or_else(|| tabs.active.clone()) else {
                    return self.fail("no page to duplicate".to_owned());
                };
                self.remember_space(&mut tabs);
                // The copy starts from the source tab's clicks, as they stand now.
                self.save();
                let from = tabs.get(&id).map(tab_state_key);
                match tabs.duplicate(&id, &kinds) {
                    Ok(new) => {
                        if let (Some(from), Some(to)) = (from, tabs.get(&new).map(tab_state_key)) {
                            let _ = std::fs::copy(state_path(&from), state_path(&to));
                        }
                        self.answer(Ok(json!({ "id": new })));
                    }
                    Err(e) => return self.fail(e),
                }
                crate::pages::save(&tabs);
                let kind = tabs.active_tab().map(|t| t.kind.clone());
                self.switch_layout(kind.as_deref(), window, cx);
                return;
            }
            "page.rename" => {
                let kinds = crate::pages::kinds();
                let mut tabs = crate::pages::load(&kinds);
                let Some(id) = Self::owned(a, "id").or_else(|| tabs.active.clone()) else {
                    return self.fail("no page to rename".to_owned());
                };
                let Some(name) = Self::arg(a, "name") else { return self.fail("page.rename needs name (empty: the page's own name)") };
                if let Err(e) = tabs.rename(&id, name) {
                    return self.fail(e);
                }
                crate::pages::save(&tabs);
                return;
            }
            "page.move" => {
                let kinds = crate::pages::kinds();
                let mut tabs = crate::pages::load(&kinds);
                let Some(id) = Self::owned(a, "id").or_else(|| tabs.active.clone()) else {
                    return self.fail("no page to move".to_owned());
                };
                let index = a.get("index").and_then(Value::as_u64).map(|i| (i as usize).saturating_sub(1));
                let by = a.get("by").and_then(Value::as_i64);
                if let Err(e) = tabs.move_tab(&id, index, by) {
                    return self.fail(e);
                }
                crate::pages::save(&tabs);
                return;
            }
            "page.open" | "page.select" | "page.close" | "view.open" => {
                let kinds = crate::pages::kinds();
                let mut tabs = crate::pages::load(&kinds);
                self.remember_space(&mut tabs);
                let mut opened = None;
                let shown = match name {
                    "view.open" => {
                        let (Some(kind), Some(id)) = (Self::arg(a, "kind"), Self::arg(a, "id")) else {
                            return self.fail("view.open needs kind and id (see views())");
                        };
                        let Some(view) = self.person.views.get(kind, id).cloned() else {
                            return self.fail(format!("no {kind} view {id:?} (see views())"));
                        };
                        match tabs.open_view(kind, &view, &kinds) {
                            Ok(page) => opened = Some((page, view.sections)),
                            Err(e) => return self.fail(e),
                        }
                        Some(kind.to_owned())
                    }
                    "page.open" => {
                        let asked = Self::arg(a, "kind").unwrap_or_default();
                        let kind = crate::pages::successor(asked).unwrap_or(asked);
                        // A retired kind has no tab of its own: its successor's is shown even with `new`, so asking for it never adds a second Code tab.
                        let new_tab = a.get("new").and_then(Value::as_bool) == Some(true) && kind == asked;
                        let opened = if new_tab { tabs.open(kind, &kinds) } else { tabs.show_kind(kind, &kinds) };
                        match opened {
                            Some(_) => tabs.active_tab().map(|t| t.kind.clone()),
                            None => return self.fail(format!("no page kind {kind:?} (see pageKinds())")),
                        }
                    }
                    "page.select" => {
                        let id = Self::arg(a, "id").unwrap_or_default();
                        let Some(kind) = tabs.get(id).map(|t| t.kind.clone()) else {
                            return self.fail(format!("no page {id:?}"));
                        };
                        tabs.active = Some(id.to_owned());
                        Some(kind)
                    }
                    _ => {
                        let id = Self::arg(a, "id").unwrap_or_default();
                        let key = tabs.get(id).map(tab_state_key);
                        match tabs.close(id, &kinds) {
                            Ok(next) => {
                                self.model.remove_space(&model::page_space(id));
                                if let Some(key) = key.filter(|k| k.contains('@')) {
                                    let _ = std::fs::remove_file(state_path(&key));
                                }
                                next.and_then(|id| tabs.get(&id).map(|t| t.kind.clone()))
                            }
                            Err(e) => return self.fail(e),
                        }
                    }
                };
                crate::pages::save(&tabs);
                match shown {
                    Some(kind) => self.switch_layout(Some(&kind), window, cx),
                    None => self.show_page_tab(&self.layout_name.clone(), window, cx),
                }
                if let Some((page, sections)) = opened {
                    if let Some(sections) = sections {
                        self.show_sections(&sections, window, cx);
                    }
                    self.answer(Ok(json!({ "id": page })));
                }
                return;
            }
            "view.list" => {
                let views = serde_json::to_value(&self.person.views).unwrap_or_default();
                let reply = match Self::arg(a, "kind") {
                    Some(kind) => self.person.views.of(kind).map(|v| json!(v)),
                    None => Ok(json!({ "code": views["code"].as_array().cloned().unwrap_or_default(), "tasks": views["tasks"].as_array().cloned().unwrap_or_default() })),
                };
                self.answer(reply);
                return;
            }
            "view.menu" => {
                let tabs = crate::pages::load(&crate::pages::kinds());
                let Some(page) = Self::owned(a, "id").or_else(|| tabs.active.clone()) else { return self.fail("no page") };
                if tabs.get(&page).is_none_or(|t| !crate::views::KINDS.contains(&t.kind.as_str())) {
                    return self.fail(format!("page {page:?} has no views: views are for Code and Tasks tabs"));
                }
                self.open_menu("view", json!({ "id": page }), None, window, cx);
                return;
            }
            "view.apply" => {
                let kinds = crate::pages::kinds();
                let mut tabs = crate::pages::load(&kinds);
                let Some(page) = Self::owned(a, "id").or_else(|| tabs.active.clone()) else { return self.fail("no page") };
                let Some(kind) = tabs.get(&page).map(|t| t.kind.clone()) else { return self.fail(format!("no page {page:?}")) };
                let view = match a.get("view") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(id)) => match self.person.views.get(&kind, id) {
                        Some(v) => Some(v.clone()),
                        None => return self.fail(format!("no {kind} view {id:?} (see views())")),
                    },
                    Some(other) => return self.fail(format!("view is a view id or null, not {other}")),
                };
                if let Err(e) = tabs.apply_view(&page, view.as_ref()) {
                    return self.fail(e);
                }
                let shown = tabs.active.as_deref() == Some(page.as_str());
                self.put_views(self.person.views.clone(), tabs, window, cx);
                if shown && let Some(sections) = view.and_then(|v| v.sections) {
                    self.show_sections(&sections, window, cx);
                }
                return;
            }
            "view.save" => {
                let kinds = crate::pages::kinds();
                let mut tabs = crate::pages::load(&kinds);
                let Some(page) = Self::owned(a, "id").or_else(|| tabs.active.clone()) else { return self.fail("no page to save a view from") };
                let Some(tab) = tabs.get(&page).cloned() else { return self.fail(format!("no page {page:?}")) };
                let new = a.get("new").and_then(Value::as_bool).unwrap_or(false) || tab.view.is_none();
                let name = Self::arg(a, "name");
                // Save as from a menu: ask for the name first.
                if person && new && name.is_none() {
                    let spec = json!({ "mod": "prompt", "kind": "dialog", "width": 380,
                        "props": { "title": "save view as", "value": "", "hint": "the name in the + menu and the tab", "command": { "name": "view.save", "args": { "id": page, "new": true } } } });
                    self.open_overlay("rename".into(), spec, window, cx);
                    return;
                }
                let mut views = self.person.views.clone();
                // A Code tab's shown sections are in the layout shown now, so only the shown tab has them.
                let sections = (tab.kind == "code" && tabs.active.as_deref() == Some(page.as_str()))
                    .then(|| self.sidebar_sections().into_iter().filter(|(_, shown)| *shown).map(|(id, _)| id).collect());
                let saved = views.save(&tab.kind, tab.view.as_deref().filter(|_| !new), name, tab.query.as_deref().unwrap_or_default(), tab.mode.as_deref(), sections);
                let (id, before) = match saved {
                    Ok(saved) => saved,
                    Err(e) if new && name.is_none() => return self.fail(format!("{e}: pass name for a new view")),
                    Err(e) => return self.fail(e),
                };
                if let Err(e) = crate::settings::write_views(&views) {
                    return self.fail(format!("couldn't write settings.json: {e}"));
                }
                let after = views.get(&tab.kind, &id).cloned().expect("just saved");
                if let Some(before) = before {
                    tabs.follow_view(&tab.kind, &before, &after);
                }
                let _ = tabs.set_view(&page, Some(&id));
                self.put_views(views, tabs, window, cx);
                self.answer(Ok(json!({ "id": id })));
                return;
            }
            "view.delete" => {
                let (Some(kind), Some(id)) = (Self::arg(a, "kind"), Self::arg(a, "id")) else { return self.fail("view.delete needs kind and id") };
                let mut views = self.person.views.clone();
                if let Err(e) = views.delete(kind, id) {
                    return self.fail(e);
                }
                if let Err(e) = crate::settings::write_views(&views) {
                    return self.fail(format!("couldn't write settings.json: {e}"));
                }
                let mut tabs = crate::pages::load(&crate::pages::kinds());
                tabs.forget_view(kind, id);
                self.put_views(views, tabs, window, cx);
                return;
            }
            "tasks.open" => {
                let mode = Self::owned(a, "view");
                if mode.as_deref().is_some_and(|m| !matches!(m, "list" | "board")) {
                    return self.fail(format!("view is list or board, not {:?}", mode.unwrap_or_default()));
                }
                let shown = self.shown_chrome().visible_blocks().iter().any(|n| matches!(n.content(), Some(Content::View { view, .. }) if view == crate::tasks_view::VIEW));
                if !shown {
                    self.run("layout.switch", json!({ "name": "tasks" }), window, cx);
                }
                let query = Self::owned(a, "query");
                let id = Self::owned(a, "id");
                self.shown_tasks_view().update(cx, |view, cx| {
                    view.show(mode.as_deref(), query, true, window, cx);
                    if let Some(id) = id {
                        view.select(id, cx);
                    }
                });
                return;
            }
            "tasks.detail" => {
                let open = match a.get("open") {
                    None | Some(Value::Null) => None,
                    Some(Value::Bool(open)) => Some(*open),
                    Some(other) => return self.fail(format!("open is true or false, not {other}")),
                };
                let view = self.focused_tasks_view();
                view.update(cx, |view, cx| view.toggle_detail(open, cx));
                return;
            }
            "tasks.filter" => {
                let open = a.get("open").and_then(Value::as_bool).unwrap_or(true);
                let field = Self::owned(a, "field");
                if let Err(e) = self.shown_tasks_view().update(cx, |view, cx| view.open_filter(open, field.as_deref(), window, cx)) {
                    return self.fail(e);
                }
                return;
            }
            "feature.used" => {
                let id = Self::arg(a, "id").unwrap_or_default().to_owned();
                self.feature_used(&id, window, cx);
                return;
            }
            "app.settings" => {
                // Once: a second press doesn't stack another; asking for a section opens it there.
                let section = Self::owned(a, "section");
                let open = self.overlays.iter().any(|o| o.id == "settings");
                if open && section.is_some() {
                    self.close_overlay("settings", window, cx);
                }
                if !open || section.is_some() {
                    let spec = json!({ "mod": "frame-settings", "kind": "dialog", "width": 880, "props": { "section": section } });
                    self.open_overlay("settings".into(), spec, window, cx);
                }
                return;
            }
            "app.check_updates" => crate::update::check_now(),
            "app.update_core" => {
                if crate::update::core().ready.is_none() && crate::update::core().error.is_none() {
                    return self.fail("herdr-core is up to date");
                }
                crate::update::update_core();
            }
            "app.help" => {
                if self.overlays.iter().any(|o| o.id == "help") {
                    self.close_overlay("help", window, cx);
                } else {
                    let spec = json!({ "mod": "help", "kind": "dialog", "width": 640, "height": 520 });
                    self.open_overlay("help".into(), spec, window, cx);
                }
                return;
            }
            "app.reset" => self.reset(window, cx),
            "app.theme" => {
                let name = Self::arg(a, "name").unwrap_or_default().to_owned();
                if !settings::theme_exists(&name) {
                    return self.fail(format!("no theme {name:?}"));
                }
                // A layout is a look: the theme goes on the shown layout's root,
                // as its light or its dark half (the other half stays).
                let current = crate::layout::ThemeChoice::Pair {
                    light: settings::get().theme_light.clone(),
                    dark: settings::get().theme_dark.clone(),
                };
                if page_layouts().contains(&self.layout_name) {
                    // Pages share one look, so the pick goes to settings.json for all of them.
                    let choice = with_theme(self.person.theme.clone().or(Some(current)), name);
                    self.chrome_mut().look.theme = None;
                    self.picked_theme = None;
                    self.save();
                    self.write_person(|p| p.theme = Some(choice), window, cx);
                } else {
                    self.chrome_mut().look.theme = Some(with_theme(Some(current), name));
                    self.picked_theme = self.chrome.look.theme.clone();
                    self.save();
                    self.apply_look(window, cx);
                }
            }
            "app.zoom_in" | "app.zoom_out" | "app.zoom_reset" => {
                let zoom = settings::next_zoom(match name {
                    "app.zoom_in" => 1,
                    "app.zoom_out" => -1,
                    _ => 0,
                });
                self.write_person(|p| p.zoom = zoom, window, cx);
            }
            "app.copy" => {
                let Some(text) = Self::owned(a, "text") else { return self.fail("app.copy needs text") };
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                return;
            }
            "app.quit" => cx.quit(),
            "app.update" | "app.restart" => {
                let updating = name == "app.update";
                if updating {
                    match crate::update::apply() {
                        Ok(true) => {}
                        Ok(false) => return self.fail("no update is ready yet"),
                        Err(error) => {
                            let reason = format!("Couldn't replace Ktrlr's files: {error}.");
                            return self.fail(if cfg!(windows) { format!("Close Ktrlr's terminals (or restart Windows) and try again. {reason}") } else { reason });
                        }
                    }
                    self.drain_documents(window, cx);
                }
                if !crate::update::relaunch() && !updating {
                    return self.fail("cannot restart Ktrlr; close and reopen it to switch");
                }
                cx.quit();
            }
            "window.close" | "window.minimize" | "window.maximize" => return self.window_command(name, window, cx),
            // Hiding apps is macOS's (bound natively there).
            "app.hide" | "app.hide_others" | "app.show_all" => return,
            other => {
                tracing::warn!("command {other:?} is listed but not handled");
                return;
            }
        }
        self.sync(window, cx);
    }

    fn find_node_mut(&mut self, id: &str) -> Option<&mut Node> {
        if self.chrome.find(id).is_some() {
            return self.chrome_mut().find_mut(id);
        }
        self.model.spaces.iter_mut().flat_map(|p| p.tabs.iter_mut()).find_map(|c| c.root.find_mut(id))
    }

    /// The nearest visible pane, also considering focusable mods for `pane.go`.
    fn neighbor(&self, from: &str, dir: &str, use_history: bool) -> Option<String> {
        let bounds = self.bounds.borrow();
        let cur = *bounds.get(from)?;
        let mut candidates: Vec<String> = self.model.active_tab().into_iter()
            .flat_map(|c| c.shown().visible_blocks().into_iter().filter(|n| n.is_pane()).map(|n| n.id.clone()))
            .collect();
        if use_history {
            candidates.extend(self.shown_chrome().visible_blocks().into_iter().filter(|n| self.focusable(&n.id)).map(|n| n.id.clone()));
        }
        let candidates = candidates.into_iter().filter(|id| id != from).filter_map(|id| Some((id.clone(), *bounds.get(&id)?)));
        nearest(cur, dir, candidates, if use_history { &self.pane_history } else { &[] })
    }

    /// `pane.go`: the nearest pane or focusable mod.
    fn go(&mut self, dir: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.focused_block.clone().or_else(|| self.model.focused_pane()) else { return };
        let to = self.model.active_tab().filter(|tab| tab.zoomed.as_deref() == Some(from.as_str()))
            .and_then(|tab| self.unzoomed_neighbor(tab, &from, dir))
            .or_else(|| self.neighbor(&from, dir, true));
        let Some(to) = to else { return };
        if self.focusable(&to) {
            return self.focus_block(&to, window, cx);
        }
        self.focused_block = None;
        self.model.focus_pane(&to);
        self.focused_pane = None;
        self.sync(window, cx);
    }

    /// Until the mod takes the keyboard, the window holds the keys.
    fn focus_block(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.tab_of(id).is_some() {
            self.model.focus_pane(id);
            self.focused_pane = None;
        }
        self.focused_block = Some(id.to_owned());
        self.sync(window, cx);
        if !self.overlays.iter().any(|o| o.kind.modal_keys()) {
            self.focus.focus(window, cx);
            self.hand_keyboard();
        }
    }

    /// Its copy gets `focus` from `nextCommand()`.
    fn hand_keyboard(&self) {
        if let Some(copy) = self.focused_block.as_ref().and_then(|b| self.copies.get(b)) {
            mods::send_command_to(copy.id, "focus");
        }
    }

    /// A mod block on screen: in the layout, or a mod pane of the shown tab.
    fn mod_block_shown(&self, id: &str) -> bool {
        self.copies.contains_key(id)
            && (self.shown_chrome().visible_blocks().iter().any(|n| n.id == id && matches!(n.content(), Some(Content::Mod { .. })))
                || self.model.active_tab().is_some_and(|t| t.shown().visible_blocks().iter().any(|n| n.id == id)))
    }

    /// Its mod.json says `"focusable": true` (`go` asks only of visible blocks).
    fn focusable(&self, id: &str) -> bool {
        self.copies.get(id).and_then(|c| self.view_mod(&c.inst.name)).is_some_and(|f| f.hint.focusable)
    }

    /// Moves the divider nearest a pane along `dir`'s axis, as a mouse drag would.
    /// The border moves in `dir` whichever side of it the pane is on (like tmux).
    fn resize_pane(&mut self, pane: &str, dir: &str, amount: f32) -> Result<(), String> {
        let (axis, sign) = match dir {
            "left" => (Axis::Row, -1.0),
            "right" => (Axis::Row, 1.0),
            "up" => (Axis::Column, -1.0),
            "down" => (Axis::Column, 1.0),
            _ => return Err(format!("direction must be left, right, up or down, not {dir:?}")),
        };
        let found = {
            let tab = self.model.tab_of(pane).ok_or_else(|| format!("no pane {pane:?}"))?;
            // Measurements of a tab not drawn now are stale (or missing).
            if !self.shows_tab() || self.model.active_tab().map(|t| &t.id) != Some(&tab.id) {
                return Err("that pane isn't on screen".into());
            }
            if !tab.shown().visible_blocks().iter().any(|node| node.id == pane && node.is_pane()) {
                return Err("that pane isn't on screen".into());
            }
            if tab.zoomed.is_some() {
                return Ok(());
            }
            let root = &tab.root;
            let path = root.path_to(pane).ok_or_else(|| format!("no pane {pane:?}"))?;
            let mut found = None;
            for i in (0..path.len().saturating_sub(1)).rev() {
                let Some(node) = root.find(&path[i]) else { continue };
                if node.axis() != Some(axis) || !node.resizable() {
                    continue;
                }
                let shown: Vec<&Node> = node.children().iter().filter(|c| !c.hidden).collect();
                if shown.len() < 2 {
                    continue;
                }
                let Some(idx) = shown.iter().position(|c| c.id == path[i + 1]) else { continue };
                let index = if sign > 0.0 {
                    if idx + 1 < shown.len() { idx } else { idx - 1 }
                } else if idx > 0 {
                    idx - 1
                } else {
                    idx
                };
                found = Some((node.id.clone(), index, shown[index].id.clone()));
                break;
            }
            found
        };
        // Nothing split that way: a no-op, like a keyboard resize in a terminal multiplexer.
        let Some((container, index, a_id)) = found else { return Ok(()) };
        let b = self.bounds.borrow().get(&a_id).copied().ok_or("that pane isn't on screen")?;
        let delta = px(sign * amount * settings::zoom());
        let pos = match axis {
            Axis::Row => point(b.right() + delta, b.top()),
            Axis::Column => point(b.left(), b.bottom() + delta),
        };
        self.drag = Some(Drag { container, index, axis });
        self.drag_to(pos);
        self.drag = None;
        Ok(())
    }

    fn swap_pane(&mut self, from: &str, explicit: bool, dir: &str) -> Result<(), String> {
        let neighbor = self.neighbor(from, dir, false);
        swap_with_neighbor(&mut self.model, from, explicit, neighbor)
    }

    // ---- overlays ----------------------------------------------------------

    /// Asks a yes/no question on the shared dialog and runs `command` when the person confirms.
    #[allow(clippy::too_many_arguments)]
    fn ask(&mut self, title: &str, detail: &str, primary: &str, command: &str, args: Value, window: &mut Window, cx: &mut Context<Self>) {
        let danger = DESTRUCTIVE_COMMANDS.contains(&command);
        let dialog = cx.new(|cx| crate::confirm::Confirm::new(title.to_owned(), detail.to_owned(), primary.to_owned(), danger, cx));
        let command = command.to_owned();
        let subscription = cx.subscribe_in(&dialog, window, move |this, _, event: &crate::confirm::ConfirmEvent, window, cx| {
            this.close_question(window, cx);
            if let crate::confirm::ConfirmEvent::Confirm = event {
                this.run(&command, args.clone(), window, cx);
            }
        });
        self.question = Some((dialog, subscription));
        cx.notify();
    }

    fn close_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.question.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn open_menu(&mut self, tab: &str, target: Value, at: Option<Point<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = at {
            self.pointer = p;
        }
        let requested = self.chrome.terminal_menu.as_deref().unwrap_or("menu");
        let name = if self.view_mod(requested).is_some() {
            requested
        } else {
            tracing::warn!(mod_name = requested, "terminal menu mod not found; using menu");
            "menu"
        };
        let defaults = self.view_mod(name).map(|f| mod_overlay(&f.dir)).unwrap_or_else(|| json!({}));
        let spec = terminal_menu_spec(name, &defaults, tab, target);
        self.open_overlay(mods::new_overlay_id(), spec, window, cx);
    }

    /// The layout's notification mod (`"toast"` on the root), else the shipped `toast`.
    fn toast_mod(&self) -> &str {
        let requested = self.chrome.toast.as_deref().unwrap_or("toast");
        if self.view_mod(requested).is_some() {
            requested
        } else {
            tracing::warn!(mod_name = requested, "toast mod not found; using toast");
            "toast"
        }
    }

    fn error_notice(&mut self, title: &str, body: &str, window: &mut Window, cx: &mut Context<Self>) {
        let spec = json!({"kind":"toast", "notification":{"title":title, "body":body, "level":"error"}});
        self.open_overlay(mods::new_overlay_id(), spec, window, cx);
    }

    fn open_overlay(&mut self, id: String, spec: Value, window: &mut Window, cx: &mut Context<Self>) {
        self.open_overlay_from(id, spec, None, window, cx);
    }

    /// Where a mod's own slot (its pill in the page bar) shows now, if it does.
    fn own_slot_bounds(&self, name: &str) -> Option<Bounds<Pixels>> {
        let bounds = self.bounds.borrow();
        self.shown_chrome()
            .visible_blocks()
            .into_iter()
            .find(|n| matches!(n.content(), Some(Content::Mod { name: m, props }) if m == name && props.get("slot").is_some()))
            .and_then(|n| bounds.get(&n.id).copied())
    }

    /// Whether `bounds` (what was just clicked) lies in a toast.
    fn in_toast(&self, bounds: Bounds<Pixels>) -> bool {
        let shown = self.bounds.borrow();
        self.overlays.iter().filter(|o| o.kind == OverlayKind::Toast).filter_map(|o| shown.get(&o.slot)).any(|t| t.contains(&bounds.center()))
    }

    /// `opener`: what a popup hangs from, ahead of the element just clicked.
    fn open_overlay_from(&mut self, id: String, spec: Value, opener: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(error) = spec.get("mod").and_then(Value::as_str).and_then(|m| crate::features::refusal(crate::features::mod_owner(m))) {
            tracing::warn!("overlay {id} not opened: {error}");
            return;
        }
        let kind = match spec.get("kind").and_then(Value::as_str) {
            Some("popup") => OverlayKind::Popup,
            Some("toast") => OverlayKind::Toast,
            Some("window") => OverlayKind::Window,
            _ => OverlayKind::Dialog,
        };
        let key = spec.get("key").and_then(Value::as_str).filter(|k| !k.is_empty() && kind == OverlayKind::Window).map(str::to_owned);
        // One window per name: opening it again replaces it, in its place.
        let mut place = key.as_deref().and_then(movable::place_of);
        if let Some(k) = &key
            && let Some(old) = self.overlays.iter().find(|o| o.key.as_ref() == Some(k)).map(|o| (o.id.clone(), o.place))
        {
            place = old.1.or(place);
            self.remove_overlay(&old.0, window, cx);
        }
        let layout = spec.get("layout").filter(|_| kind != OverlayKind::Toast).and_then(|l| match serde_json::from_value::<Node>(l.clone()) {
            Ok(n) => Some(overlay_layout(n, &id)),
            Err(e) => {
                tracing::warn!("overlay layout: {e}");
                None
            }
        });
        let (name, mut props) = if kind == OverlayKind::Toast {
            (self.toast_mod().to_owned(), spec.get("notification").cloned().unwrap_or(Value::Null))
        } else {
            (spec.get("mod").and_then(Value::as_str).unwrap_or_default().to_owned(), spec.get("props").cloned().unwrap_or(json!({})))
        };
        if !props.is_object() {
            props = json!({});
        }
        props["overlay"] = json!(id);
        let num = |k: &str, d: f32| spec.get(k).and_then(Value::as_f64).map_or(d, |v| v as f32);
        let bundled_toast = kind == OverlayKind::Toast && name == "toast";
        let fit_toast = bundled_toast && spec.get("height").and_then(Value::as_f64).is_none();
        if bundled_toast {
            props["fitHeight"] = json!(fit_toast);
        }
        let size = match kind {
            OverlayKind::Toast => size(340.0, if fit_toast { 0.85 } else { num("height", 72.0) }),
            // No size: as big as its content (0 = unset).
            OverlayKind::Window => size(num("width", 0.0), num("height", 0.0)),
            // No height: as tall as the content, up to most of the window.
            _ => size(num("width", 420.0), num("height", 0.85)),
        };
        let at = match spec.get("at") {
            Some(v) if v.get("x").is_some() => point(px(num_in(v, "x")), px(num_in(v, "y"))),
            _ => self.pointer,
        };
        let mut top = (spec.get("at").and_then(Value::as_str) == Some("top")).then(|| num("offset", 0.0));
        // A button's menu hangs from the button; a right-click menu (no click) and `at` keep their place.
        let clicked = (kind == OverlayKind::Popup && spec.get("at").is_none()).then(|| ktrlr_shell::clicked::take(self.pointer)).flatten();
        let anchor = if kind == OverlayKind::Popup && spec.get("at").is_none() { opener } else { None };
        if kind == OverlayKind::Popup
            && let Some((button, at)) = self.closed_from.take()
            && at.elapsed() < POPUP_TOGGLE
            && button.contains(&self.pointer)
        {
            return;
        }
        let anchor = match (anchor, clicked) {
            (Some(opener), _) => Some(opener),
            // A toast sits wherever the toasts stack: hanging from it put the
            // Approvals list in a corner, over the sidebar. It opens centered instead.
            (None, Some(toast)) if self.in_toast(toast) => {
                top = Some(POPUP_FROM_TOAST_TOP);
                None
            }
            (None, clicked) => clicked,
        };
        let fit = fit_toast || (layout.is_none() && (kind == OverlayKind::Popup || (matches!(kind, OverlayKind::Dialog | OverlayKind::Window) && spec.get("height").is_none())));
        if kind == OverlayKind::Window && place.is_none() && spec.get("at").is_some_and(|v| v.get("x").is_some()) {
            place = Some(at);
        }
        let timeout = props.get("timeout").and_then(Value::as_f64).unwrap_or(match props.get("level").and_then(Value::as_str) {
            Some("error" | "warning") => 8000.0,
            _ => 5000.0,
        });
        let sticky = props.get("sticky").and_then(Value::as_bool) == Some(true);
        let slot = format!("overlay:{id}");
        // The frame takes the keyboard first, so a mod that focuses itself while loading wins.
        let focus = cx.focus_handle();
        if kind.modal_keys() {
            focus.focus(window, cx);
        }
        if layout.is_none() {
            let copy = self.load(Instance { name, props }, window, cx);
            // Popups (menus) are as tall as what's in them; `height` is the most.
            if fit
                && let Some(root) = &copy.root
            {
                root.update(cx, |r, cx| r.set_fit_content(true, cx));
            }
            self.copies.insert(slot.clone(), copy);
        }
        let first_term = layout.as_ref().and_then(|l| l.visible_blocks().into_iter().find(|n| matches!(n.content(), Some(Content::Terminal { .. }))).map(|n| n.id.clone()));
        let has_layout = layout.is_some();
        self.overlays.push(Overlay {
            id,
            kind,
            slot,
            at,
            size,
            // A sticky toast (a failed create) stays until it is dismissed.
            expires: (kind == OverlayKind::Toast && !sticky).then(|| Instant::now() + Duration::from_millis(timeout as u64)),
            lasts: (kind == OverlayKind::Toast && !sticky).then(|| Duration::from_millis(timeout as u64)),
            focus,
            layout,
            top,
            fit,
            modal: spec.get("modal").and_then(Value::as_bool).unwrap_or(false),
            bare: spec.get("frame").and_then(Value::as_str) == Some("none"),
            place,
            key: key.clone(),
            frame: spec.get("mod").and_then(Value::as_str).is_some_and(|m| m.starts_with("frame-")),
            anchor,
        });
        if let Some(k) = &key {
            if spec.get("keep").and_then(Value::as_bool) == Some(true) {
                movable::keep(&self.layout_name, k, &spec);
            } else {
                movable::forget(&self.layout_name, k);
            }
        }
        if kind == OverlayKind::Toast {
            self.toast_scroll.set_offset(Point::default());
        }
        if has_layout {
            self.sync(window, cx);
            self.sync_pane_views(window, cx);
            if kind.modal_keys()
                && let Some(t) = first_term.and_then(|b| self.terms.get(&b))
            {
                t.focus.focus(window, cx);
            }
        } else {
            self.publish_shown_copies();
        }
        cx.notify();
    }

    /// A launcher's popup: its terminal alone over the window, one per
    /// launcher. Its key starts it, then hides and shows it (or ends it with
    /// `persist: false`); showing one puts any other launcher's popup away.
    /// The terminal has no space or tab labels, so no space adopts it; its
    /// overlay closes when the program ends (`terminal_closed`), and closing
    /// the overlay another way ends the program (`remove_overlay`).
    fn open_launcher(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        use crate::launchers::Press;
        let Some(launcher) = self.person.launchers.get(id).cloned() else {
            return Err(format!("no launcher {id:?}: add it to settings.json launchers"));
        };
        // A hidden program that ended has nothing to show again.
        let live = &self.live;
        self.launcher_popups.retain(|_, p| !p.hidden || live.contains_key(&p.address));
        let (focused, work_on) = self.launcher_work(window, cx);
        let on = launcher.machine_for(work_on.as_deref()).map_err(|why| format!("cannot start {} on {}: {why}", launcher.label(id), work_on.as_deref().unwrap_or("this computer")))?;
        // Its popup from work on another machine ends: the key starts it where the work is now.
        if let Some(old) = self.launcher_popups.get(id).filter(|p| p.machine != on).map(|p| p.address.clone()) {
            self.close_overlay(&format!("{LAUNCHER_OVERLAY}{old}"), window, cx);
            self.launcher_popups.remove(id);
        }
        match crate::launchers::press(self.launcher_popups.get(id), launcher.persists()) {
            Press::Hide => {
                self.hide_launcher(id, window, cx);
                return Ok(json!({ "shown": false }));
            }
            Press::Close => {
                let address = self.launcher_popups.get(id).map(|p| p.address.clone()).unwrap_or_default();
                self.close_overlay(&format!("{LAUNCHER_OVERLAY}{address}"), window, cx);
                return Ok(json!({ "shown": false, "ended": address }));
            }
            Press::Show => {
                let opener = self.launcher_opener(window, cx);
                self.put_away_launchers(id, window, cx);
                let Some(popup) = self.launcher_popups.get_mut(id) else { return Err(format!("launcher {id:?} is gone")) };
                popup.hidden = false;
                popup.opener = opener;
                let address = popup.address.clone();
                let overlay = self.show_launcher_overlay(&address, window, cx);
                return Ok(json!({ "terminal": address, "overlay": overlay, "shown": true }));
            }
            Press::Start => {}
        }
        let opener = self.launcher_opener(window, cx);
        let space = focused.as_deref().and_then(|a| self.model.pane_of(a)).and_then(|p| self.model.space_of(&p)).or_else(|| self.model.active_space());
        // A launcher that moved to this computer starts in its own folder or home, not in the other machine's.
        let here_instead = on.is_none() && work_on.is_some();
        let folder = space.map(|s| s.folder.clone()).filter(|_| !here_instead);
        let live = focused.as_deref().and_then(|a| self.cwds.get(a).cloned()).filter(|_| !here_instead);
        self.require_document(on.as_deref())?;
        let remote = on.is_some();
        let own = launcher.cwd.as_deref();
        let cwd = crate::launchers::cwd(own, live.as_deref(), folder.as_deref(), &home(), remote);
        // The core's error names the shell, not the folder it could not enter. Inside WSL the path is the distro's.
        if let Some(own) = own.filter(|_| !remote && crate::wsl::active().is_none() && !std::path::Path::new(&cwd).is_dir()) {
            return Err(format!("cannot start {}: its cwd {own} is not a folder", launcher.label(id)));
        }
        // There, a launcher's own folder is changed to by its shell, where `~` is that machine's home.
        let (cwd, cd) = if remote && own.is_some() { (String::new(), Some(cwd)) } else { (cwd, remote.then(String::new)) };
        let login = cfg!(target_os = "macos") || crate::wsl::active().is_some();
        let mut spec = core_client::types::RunSpec::new(crate::launchers::argv(&launcher.command, &shell(), login, cd.as_deref()));
        spec.cwd = Some(cwd.clone()).filter(|c| !c.is_empty());
        spec.on = on.clone();
        spec.env.extend(launcher.env.clone());
        spec.labels.insert("ktrlr.launcher".into(), id.to_owned());
        spec.keep = false;
        spec.display = crate::terminal::initial_display(window);
        let machine = on.unwrap_or_else(|| "local".to_owned());
        let Some(program) = launcher.program().map(str::to_owned).filter(|p| !self.launcher_found.contains(&(machine.clone(), p.clone()))) else {
            return self.start_launcher(id, spec, opener, window, cx);
        };
        // A missing program would open a popup that ends at once: look for it on that machine first.
        let (id, label) = (id.to_owned(), launcher.label(id).to_owned());
        let ask = json!({ "command": program, "machine": machine });
        let reply = ask.clone();
        let call = cx.background_executor().spawn(async move { crate::daemon::call("machine.which", ask) });
        cx.spawn_in(window, async move |this, cx| {
            let answer = call.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // An answer that cannot say (an older daemon, no link) does not stop the launcher: its terminal shows what happens.
                if let Ok(found) = &answer {
                    if found["found"].is_null() {
                        let place = if machine == "local" { "this computer".to_owned() } else { machine.clone() };
                        return this.error_notice(&format!("{program} is not installed on {place}"), &format!("{label} runs `{program}` there. Install it on {place}, or list the machines it runs on in its settings.json launcher (\"machines\")."), window, cx);
                    }
                    this.launcher_found.insert((machine.clone(), program.clone()));
                }
                if let Err(e) = this.start_launcher(&id, spec, opener, window, cx) {
                    this.error_notice(&format!("{label} did not start"), &e, window, cx);
                }
            });
        })
        .detach();
        Ok(json!({ "checking": reply["command"], "machine": reply["machine"] }))
    }

    /// The terminal a launcher works from (the focused one that is not a
    /// launcher's) and the machine of the work: that terminal's, else the one
    /// the Code tab is scoped to, else the shown space's. None is this computer.
    fn launcher_work(&self, window: &Window, cx: &App) -> (Option<String>, Option<String>) {
        let focused = self.focused_terminal(window, cx).map(|t| t.address.clone()).filter(|a| !self.launcher_popups.values().any(|p| &p.address == a));
        let machine = match focused.as_deref() {
            Some(a) => a.split_once('/').map(|(m, _)| m.to_owned()),
            None => match self.scoped_machine() {
                Some(scoped) => Some(scoped).filter(|m| m != "local"),
                None => self.model.active_space().and_then(|s| s.machine.clone()),
            },
        };
        (focused, machine)
    }

    /// Starts a launcher's program in its popup and shows it.
    fn start_launcher(&mut self, id: &str, spec: core_client::types::RunSpec, opener: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Result<Value, String> {
        let label = self.person.launchers.get(id).map_or(id, |l| l.label(id)).to_owned();
        let cwd = spec.cwd.clone().unwrap_or_default();
        let address = self.core.run(&spec).map_err(|e| format!("cannot start {label}: {e:#}"))?;
        self.put_away_launchers(id, window, cx);
        self.launcher_popups.insert(id.to_owned(), crate::launchers::Popup { address: address.clone(), hidden: false, opener, machine: spec.on.clone() });
        let overlay = self.show_launcher_overlay(&address, window, cx);
        Ok(json!({ "terminal": address, "cwd": cwd, "overlay": overlay, "shown": true }))
    }

    fn show_launcher_overlay(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) -> String {
        let overlay = format!("{LAUNCHER_OVERLAY}{address}");
        self.open_overlay(overlay.clone(), json!({
            "kind": "dialog",
            "width": 0.9,
            "height": 0.9,
            "layout": { "type": "block", "id": format!("{overlay}-term"), "content": { "terminal": address } }
        }), window, cx);
        overlay
    }

    /// Takes a launcher's popup off the screen and keeps its program.
    fn hide_launcher(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = self.launcher_popups.get_mut(id) else { return };
        popup.hidden = true;
        let overlay = format!("{LAUNCHER_OVERLAY}{}", popup.address);
        self.remove_overlay(&overlay, window, cx);
    }

    /// Every other launcher's shown popup goes, as its own key would take it.
    fn put_away_launchers(&mut self, except: &str, window: &mut Window, cx: &mut Context<Self>) {
        let shown: Vec<(String, String)> = self.launcher_popups.iter().filter(|(id, p)| id.as_str() != except && !p.hidden).map(|(id, p)| (id.clone(), p.address.clone())).collect();
        for (id, address) in shown {
            if self.person.launchers.get(&id).is_none_or(|l| l.persists()) {
                self.hide_launcher(&id, window, cx);
            } else {
                self.close_overlay(&format!("{LAUNCHER_OVERLAY}{address}"), window, cx);
            }
        }
    }

    /// The terminal block with the keyboard, to give it back when a popup goes.
    /// From inside a launcher's popup, the block that opened that popup.
    fn launcher_opener(&self, window: &Window, cx: &App) -> Option<String> {
        let (block, term) = self.terms.iter().find(|(_, t)| t.view.read(cx).owns_keyboard_focus(window, cx))
            .or_else(|| self.focused_pane.as_deref().and_then(|p| self.terms.get_key_value(p)))?;
        match self.launcher_popups.values().find(|p| p.address == term.address) {
            Some(popup) => popup.opener.clone(),
            None => Some(block.clone()),
        }
    }

    /// The keyboard back to the terminal that opened a launcher's popup, if it is
    /// still there; `restore_focus` already gave it to the active pane otherwise.
    fn focus_launcher_opener(&mut self, opener: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlays.iter().any(|o| o.kind.modal_keys()) {
            return;
        }
        let Some(block) = crate::launchers::focus_back(opener, |b| self.terms.contains_key(b)) else { return };
        if self.model.tab_of(block).is_some() && self.focused_pane.as_deref() != Some(block) {
            self.model.focus_pane(block);
            self.focused_pane = Some(block.to_owned());
            self.synced_model_pane = self.model.focused_pane();
            self.publish(cx);
        }
        if let Some(t) = self.terms.get(block) {
            t.view.read(cx).focus_target(cx).focus(window, cx);
        }
    }

    fn peek_terminal(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay("terminal-peek", window, cx);
        self.open_overlay("terminal-peek".into(), json!({
            "kind": "dialog",
            "width": 0.8,
            "height": 0.8,
            "layout": {
                "type": "column",
                "children": [
                    { "type": "block", "size": { "px": 34 }, "content": { "mod": "peek", "props": { "terminal": address } } },
                    { "type": "block", "content": { "terminal": address } }
                ]
            }
        }), window, cx);
    }

    /// Which copies are on screen, for `<mod>.<command>` (`mods::send_command`).
    fn publish_shown_copies(&self) {
        let (_, shown) = self.visible();
        mods::set_shown_copies(shown.iter().filter_map(|(s, i)| self.copies.get(s).filter(|c| c.inst == *i)).map(|c| c.id).collect());
    }

    /// Closes an overlay; a kept window stays closed on the next start too.
    fn close_new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.new_session.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn close_overlay(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if id == "core-update-error" {
            self.core_update_error_dismissed = crate::update::core().error;
            cx.notify();
            return;
        }
        if let Some(k) = self.overlays.iter().find(|o| o.id == id).and_then(|o| o.key.clone()) {
            movable::forget(&self.layout_name, &k);
        }
        self.remove_overlay(id, window, cx);
    }

    fn remove_overlay(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.overlays.iter().position(|o| o.id == id) {
            let o = self.overlays.remove(i);
            // A launcher lives only in its popup, unless its key hid it.
            let mut opener = None;
            if let Some(address) = o.id.strip_prefix(LAUNCHER_OVERLAY) {
                let launcher = self.launcher_popups.iter().find(|(_, p)| p.address == address).map(|(id, p)| (id.clone(), p.hidden, p.opener.clone()));
                let hidden = launcher.as_ref().is_some_and(|(_, hidden, _)| *hidden);
                if !hidden {
                    if let Some((id, _, _)) = &launcher {
                        self.launcher_popups.remove(id);
                    }
                    if self.live.contains_key(address) {
                        self.kill(vec![address.to_owned()], cx);
                    }
                }
                opener = Some(launcher.and_then(|(_, _, opener)| opener));
            }
            if self.win_drag.as_ref().is_some_and(|d| d.id == o.id) {
                self.win_drag = None;
            }
            self.bounds.borrow_mut().remove(&o.slot);
            self.remove_copy(&o.slot, window, cx);
            if o.layout.is_some() {
                self.sync(window, cx);
                self.sync_pane_views(window, cx);
            } else {
                self.publish_shown_copies();
            }
            // The keyboard never ends up nowhere: back to a dialog still open,
            // else the pane, else the window (where the app's keys work). A
            // window in the background had none to give back (one that had it:
            // `restore_focus` runs on its own when its focus goes).
            if o.kind.modal_keys() {
                self.restore_focus(window, cx);
            }
            if let Some(opener) = opener {
                self.focus_launcher_opener(opener.as_deref(), window, cx);
            }
            cx.notify();
        }
    }

    /// The escape hatch: set the files aside and go back to the default screen.
    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let layout = format!("layouts/{}.json", self.layout_name);
        for name in [layout.as_str(), "keys.json"] {
            if file(name).exists() {
                let _ = std::fs::rename(file(name), aside(&file(name), "reset"));
            }
        }
        remove_states(&self.layout_name);
        tracing::warn!("escape hatch: {layout} and keys.json set aside as *.reset-<time>");
        self.watched.keys = None;
        install_layouts();
        self.drop_layout_copies(window, cx);
        self.load_layout("main");
        self.apply_look(window, cx);
        self.focused_pane = None;
        self.agent_focused = None;
        let ids: Vec<String> = self.overlays.iter().map(|o| o.id.clone()).collect();
        for id in ids {
            self.close_overlay(&id, window, cx);
        }
        self.show_layout_notes(window, cx);
        self.reload_config(window, cx);
    }

    fn handle(&mut self, req: Request, window: &mut Window, cx: &mut Context<Self>) {
        match req {
            Request::Run { name, args } => self.run(&name, args, window, cx),
            Request::OpenOverlay { id, spec } => self.open_overlay(id, spec, window, cx),
            Request::RaiseNotification { params } => self.daemon_write("notification.raise", params, window, cx),
            Request::CloseOverlay { id } => self.close_overlay(&id, window, cx),
            Request::SetWindowTitle(title) => window.set_window_title(&crate::build_info::window_title(title.as_deref())),
            Request::SetBadge(text) => crate::badge::set(text.as_deref()),
            Request::SectionEmpty { copy, empty } => self.set_section_empty(copy, empty, window, cx),
            Request::SectionHeight { copy, height } => self.set_section_height(copy, height, cx),
            Request::Refresh => self.refresh_mods(cx),
            Request::Control { cmd, reply } => {
                let _ = reply.send(self.control(cmd, window, cx));
            }
        }
    }

    fn control(&mut self, cmd: Value, window: &mut Window, cx: &mut Context<Self>) -> Value {
        if let Some(name) = cmd.get("do").and_then(Value::as_str) {
            let mut args = cmd.get("args").cloned().unwrap_or(Value::Null);
            // An id copied from ktrl output names this machine's records `local/<id>`; the app keys them bare.
            crate::daemon::own_ids(&mut args);
            let person = match crate::control::person_call(&cmd) {
                Ok(person) => person,
                Err(error) => return json!({ "error": error }),
            };
            return self.run_as(name, args, person, window, cx);
        }
        // Answers the open risk dialog for a recording, where no key can be sent; off unless the app starts with the variable.
        if let Some(answer) = cmd.get("dialog").and_then(Value::as_str).filter(|_| std::env::var_os("KTRLR_CONTROL_AS_PERSON").is_some()) {
            let Some(dialog) = self.session_risk.as_ref().map(|(d, _)| d.clone()) else {
                // Every other dialog only cancels: confirming one is its own command's work.
                if answer == "cancel" && let Some(name) = self.open_dialogs(cx).last().and_then(|d| d.split(':').next()) {
                    self.close_dialog(name, cx, window);
                    return json!({ "ok": true });
                }
                return json!({ "error": if answer == "cancel" { "no dialog is open" } else { "no risk dialog is open" } });
            };
            let event = if answer == "confirm" { crate::session_risk::SessionRiskEvent::Confirm } else { crate::session_risk::SessionRiskEvent::Cancel };
            dialog.update(cx, |_, cx| cx.emit(event));
            return json!({ "ok": true });
        }
        if cmd.get("commands").is_some() {
            return crate::commands::listing();
        }
        // Ktrlr was launched again: this window comes to the front instead.
        if cmd.get("raise").is_some() {
            if let Some(link) = cmd["link"].as_str() {
                crate::file_link::deliver(vec![link.to_owned()]);
            }
            cx.activate(true);
            window.activate_window();
            return json!({ "ok": true });
        }
        if cmd.get("ls").is_some() {
            return self.world();
        }
        if cmd.get("status").is_some() {
            let round = |v: f32| (v as f64 * 100.0).round() / 100.0;
            let errors: Vec<String> = ["settings", "keys", "layout", "programs"]
                .iter()
                .filter_map(|w| std::fs::read_to_string(file(&format!("{w}.error"))).ok())
                .chain(self.copies.values().filter_map(|c| Some(format!("mod {}: {}", c.inst.name, c.error.as_ref()?))))
                .chain(self.folders.iter().filter_map(|(id, f)| Some(format!("mod {id}: {}", f.manifest_error.as_ref()?))))
                .chain(self.link_errors.iter().map(|(id, err)| format!("mod {id}: link.js: {err}")))
                .chain(self.documents.iter().filter_map(|(m, s)| s.error.as_ref().map(|e| format!("layout {}: {e}", if m.is_empty() { "local" } else { m }))))
                .collect();
            return json!({
                "zoom": round(settings::zoom()),
                "font_size": round(settings::font_size()),
                "ui_font_size": round(settings::ui_font_size()),
                "space": self.model.active,
                "tab": self.model.active_tab().map(|c| c.id.clone()),
                "focused_pane": self.focused_pane,
                "layout": self.layout_name,
                "agent": self.shown_agent(),
                "floats": self.float_status(),
                "overlays": self.overlays.iter().map(|o| self.overlay_name(o)).collect::<Vec<_>>(),
                "dialogs": self.open_dialogs(cx),
                "errors": errors,
                "daemon": crate::daemon::report(),
            });
        }
        json!({ "error": "expected { do }, { ls }, { commands } or { status }" })
    }

    /// The window's own dialogs that are open, by name: they are not mod overlays, so `overlays` does not list them.
    /// The name `ktrlr status` lists an overlay by: its mod, or `layout`.
    fn overlay_name(&self, o: &Overlay) -> Option<String> {
        match &o.layout {
            Some(_) => Some("layout".to_owned()),
            None => self.copies.get(&o.slot).map(|c| c.inst.name.clone()),
        }
    }

    /// An overlay's id, by its id or by the name status shows (the newest with that name).
    fn overlay_named(&self, name: &str) -> Option<String> {
        self.overlays.iter().find(|o| o.id == name).or_else(|| self.overlays.iter().rev().find(|o| self.overlay_name(o).as_deref() == Some(name))).map(|o| o.id.clone())
    }

    /// Closes the Rust dialog `ktrlr status` lists as `name`; false when none by that name is open.
    fn close_dialog(&mut self, name: &str, cx: &mut Context<Self>, window: &mut Window) -> bool {
        let open = self.open_dialogs(cx).iter().any(|d| d.split(':').next() == Some(name));
        if open {
            match name {
                "new_session" => self.close_new_session(window, cx),
                "session_risk" => self.close_session_risk(window, cx),
                "session_edit" => self.close_item_edit(window, cx),
                "question" => self.close_question(window, cx),
                _ => return false,
            }
        }
        open
    }

    /// `overlay.close` with no id: the top dialog or popup overlay, else the open Rust dialog, else the newest
    /// window overlay (Welcome, What's new), which never holds the keyboard and so is never "on top" of it.
    fn close_top(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.overlays.iter().rev().find(|o| o.kind.modal_keys()).map(|o| o.id.clone()) {
            return self.close_overlay(&id, window, cx);
        }
        if let Some(name) = self.open_dialogs(cx).last().and_then(|d| d.split(':').next()) {
            self.close_dialog(name, cx, window);
            return;
        }
        if let Some(id) = self.overlays.iter().rev().find(|o| o.kind == OverlayKind::Window).map(|o| o.id.clone()) {
            self.close_overlay(&id, window, cx);
        }
    }

    /// The Rust dialogs that are open, by the names `ktrlr status` and `overlay.close` use; the last is on top.
    fn open_dialogs(&self, cx: &App) -> Vec<&'static str> {
        let mut open = Vec::new();
        if self.new_session.is_some() {
            open.push("new_session");
        }
        if let Some((risk, _)) = &self.session_risk {
            open.push(if risk.read(cx).is_loading() { "session_risk:loading" } else { "session_risk" });
        }
        if self.item_edit.is_some() {
            open.push("session_edit");
        }
        if self.question.is_some() {
            open.push("question");
        }
        open
    }

    /// Spaces, their tabs and terminals, for `ktrlr ls`. Sub-agents are listed
    /// under the terminal that started them.
    fn world(&self) -> Value {
        let m = &self.model;
        let children = |addr: &str| -> Vec<String> {
            let mut out: Vec<String> = self
                .live
                .iter()
                .filter(|(_, r)| r.get("parent").and_then(Value::as_str) == Some(addr))
                .map(|(a, _)| a.clone())
                .collect();
            out.sort();
            out
        };
        let terminal = |pane: &str, addr: &str| {
            let rec = self.live.get(addr);
            json!({
                "terminal": addr, "pane": pane, "status": m.status(addr),
                "app": m.agents.get(addr).and_then(|a| a.app.clone()),
                "name": rec.and_then(|r| r.get("name")).cloned(),
                "sub_agents": children(addr),
            })
        };
        let spaces: Vec<Value> = m
            .spaces
            .iter()
            .map(|p| {
                let active = p.active_tab().map(|c| c.id.clone());
                let tabs: Vec<Value> = p
                    .tabs
                    .iter()
                    .map(|c| {
                        let terms: Vec<Value> = c.root.terminals().iter().filter_map(|n| Some(terminal(&n.id, n.terminal()?))).collect();
                        json!({ "id": c.id, "name": Model::tab_name(p, c), "active": Some(&c.id) == active.as_ref(), "settled": c.settled.is_some(), "terminals": terms })
                    })
                    .collect();
                json!({ "id": p.id, "name": m.space_name(p, &home()), "folder": p.folder, "machine": p.machine, "active": m.active.as_deref() == Some(&p.id), "tabs": tabs })
            })
            .collect();
        json!({ "spaces": spaces, "recent": m.recent })
    }

    // ---- mods on disk ----------------------------------------------------

    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush_documents(false, window, cx);
        let ready = Self::update_label();
        if ready != self.update_ready {
            self.update_ready = ready;
            cx.notify();
        }
        // The settings screen shows versions and progress: redraw mods when they move.
        let status = crate::update::status().to_string();
        if status != self.update_status {
            reconcile_core_update_error(&mut self.core_update_error_dismissed, &crate::update::core());
            self.update_status = status;
            self.refresh_mods(cx);
        }
        if let Some(r) = &self.runtime {
            crate::bench::note_mods(&r.read_metrics());
        }
        // With file events the disk is only checked now and then, in case one
        // was missed.
        self.polls += 1;
        if self.polls.is_multiple_of(25) {
            self.observe();
        }
        if self.file_events.is_none() || self.polls.is_multiple_of(25) {
            self.reload_config(window, cx);
            self.check_layout_file(window, cx);
            self.sync_folders(window, cx);
        }
        let active = window.is_window_active();
        if active != self.window_active {
            self.window_active = active;
            if active {
                self.restart_toast_clocks(Instant::now());
                self.sync(window, cx);
            } else {
                self.looked.clear();
            }
            // Tell mods now: render publishes window() too, but a mod it refreshes
            // waits for another frame, which an idle window that just lost focus
            // may not draw for a long time.
            if mods::publish_window(self.window_json(window)) {
                self.refresh_snapshot_mods(cx);
            }
        }
        self.close_expired_toasts(Instant::now(), window, cx);
        let dark = is_dark(window.appearance());
        if dark != self.system_dark {
            self.system_dark = dark;
            self.apply_look(window, cx);
        }
    }

    /// Files people or agents edited: apply what they change.
    fn files_changed(&mut self, changed: Vec<std::path::PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        for path in changed_asset_paths(&mods::app_dir(), &changed) {
            invalidate_asset(&path, window, cx);
        }
        let top = |p: &std::path::PathBuf| p.components().next().and_then(|c| c.as_os_str().to_str().map(str::to_owned)).unwrap_or_default();
        if changed.iter().any(|p| matches!(top(p).as_str(), "settings.json" | "keys.json" | "programs.json" | "themes")) {
            self.reload_config(window, cx);
        }
        // The theme showing may be the file that changed.
        if changed.iter().any(|p| top(p) == "themes") {
            self.apply_look(window, cx);
        }
        if changed.iter().any(|p| top(p) == "layouts") {
            self.check_layout_file(window, cx);
        }
        // The View menu lists the layouts (not their saved clicks in layouts/.state).
        #[cfg(target_os = "macos")]
        if changed.iter().any(|p| p.parent() == Some(std::path::Path::new("layouts"))) {
            crate::macos::refresh_menus(cx);
        }
        let changed_mods: BTreeSet<String> = changed.iter().filter_map(|p| crate::files::mod_of(p)).collect();
        let edited: BTreeSet<String> = changed_mods.into_iter().filter(|name| {
            let Some(folder) = self.folders.get(name) else { return true };
            let stamp = crate::files::mod_stamp(&folder.dir);
            // An incomplete scan cannot prove that the source is unchanged.
            stamp.is_none() || self.mod_stamps.borrow_mut().insert(name.clone(), stamp.clone()).as_ref() != Some(&stamp)
        }).collect();
        if edited.is_empty() {
            return;
        }
        self.failed_loads.retain(|name| !edited.contains(name));
        // Copies that load now (a new folder, a fixed failed load) already run the
        // saved code: reloading them too would start them twice.
        let loaded: BTreeSet<u64> = self.copies.values().filter(|c| c.root.is_some()).map(|c| c.id).collect();
        let count = self.copies.len();
        self.copies.retain(|_, c| c.root.is_some() || !edited.contains(&c.inst.name));
        let retry = self.copies.len() != count;
        self.sync_folders(window, cx);
        if retry {
            self.sync(window, cx);
        }
        let Some(runtime) = self.runtime.clone() else { return };
        // A reload keeps the code it replaces: QuickJS frees evaluated modules
        // only with the whole context. Before the window's VM runs out, start a
        // new one, which also loads the saved code.
        if runtime.memory_share() >= RESTART_MODS_AT
            && self.copies.values().any(|c| edited.contains(&c.inst.name) && loaded.contains(&c.id))
        {
            if self.load_recovery.is_none_or(|last| last.elapsed() >= Duration::from_secs(60)) && self.copies.values().all(|c| c.error.is_none()) {
                self.restart_mods(window, cx);
                return;
            }
            if self.recover_mods(&edited, window, cx) {
                return;
            }
        }
        let mut exhausted = BTreeSet::new();
        for copy in self.copies.values_mut().filter(|c| edited.contains(&c.inst.name) && loaded.contains(&c.id)) {
            let Some(root) = &copy.root else { continue };
            let near_limit = runtime.memory_share() >= RESTART_MODS_AT;
            let error = runtime.reload_now(root, window, cx).err();
            if error.as_ref().is_some_and(|e| near_limit || out_of_memory(e) || runtime.memory_share() >= RESTART_MODS_AT) {
                exhausted.insert(copy.inst.name.clone());
            }
            let error = error.map(|e| format!("{e:#}"));
            if let Some(e) = &error {
                tracing::warn!("mod reload failed: {e}");
            }
            copy.error = error;
        }
        if !exhausted.is_empty() {
            self.recover_mods(&exhausted, window, cx);
        }
    }

    fn recover_mods(&mut self, names: &BTreeSet<String>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.load_recovery.is_some_and(|last| last.elapsed() < Duration::from_secs(60))
            || names.iter().all(|name| self.failed_loads.contains(name))
        {
            return false;
        }
        if !self.restart_mods(window, cx) {
            return false;
        }
        self.load_recovery = Some(Instant::now());
        true
    }

    /// The window's mods on a new VM, as when the window opens: every copy
    /// closes on the old one and the shown ones load again, open popups,
    /// dialogs and windows too (toasts close). Hidden copies start fresh when
    /// shown. Terminals, the core and the layout stay.
    fn restart_mods(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let fresh = match ShellRuntime::replace_default(cx) {
            Ok(fresh) => fresh,
            Err(e) => {
                tracing::error!("could not start a new script runtime: {e:#}");
                return false;
            }
        };
        tracing::warn!("mod memory was nearly used up; restarting this window's mods");
        if let Some(events) = &self.file_events {
            fresh.set_source_revision_provider(events.revision_provider());
        }
        // A toast would show (or send) its notification again: it closes.
        let toasts: Vec<String> = self.overlays.iter().filter(|o| o.kind == OverlayKind::Toast).map(|o| o.id.clone()).collect();
        for id in toasts {
            self.remove_overlay(&id, window, cx);
        }
        // An overlay's own mod loads when it opens, not in `sync`: it loads
        // again here, in its frame.
        let reopen: Vec<(String, Instance, bool)> = self
            .overlays
            .iter()
            .filter(|o| o.layout.is_none())
            .filter_map(|o| self.copies.get(&o.slot).map(|c| (o.slot.clone(), c.inst.clone(), o.fit)))
            .collect();
        let slots: Vec<String> = self.copies.keys().cloned().collect();
        for slot in slots {
            self.remove_copy(&slot, window, cx);
        }
        self.runtime = Some(fresh);
        // A failure in the fresh VM gets reported, not retried forever.
        self.restarting_mods = true;
        // The frame takes the keyboard first, as when it opened.
        if let Some(focus) = self.overlays.iter().rev().find(|o| o.kind.modal_keys()).map(|o| o.focus.clone()) {
            focus.focus(window, cx);
        }
        for (slot, inst, fit) in reopen {
            let copy = self.load(inst, window, cx);
            if fit
                && let Some(root) = &copy.root
            {
                root.update(cx, |r, cx| r.set_fit_content(true, cx));
            }
            self.copies.insert(slot, copy);
        }
        self.sync(window, cx);
        self.restarting_mods = false;
        if self.copies.values().any(|c| c.error.is_some()) {
            self.load_recovery = Some(Instant::now());
            self.failed_loads.extend(self.copies.values().filter(|c| c.error.is_some()).map(|c| c.inst.name.clone()));
        }
        true
    }

    fn sync_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.runtime.is_none() {
            return;
        }
        let found = mods::scan(&self.folders);
        let edited: BTreeSet<String> = found.iter().filter_map(|(id, f)| {
            self.folders.get(id).filter(|old| old.stamp != f.stamp || old.has_view != f.has_view).map(|_| id.clone())
        }).collect();
        let added = found.keys().any(|k| !self.folders.contains_key(k));
        let removed = self.folders.keys().any(|k| !found.contains_key(k));
        self.mod_stamps.borrow_mut().retain(|name, _| found.contains_key(name));
        self.link_errors.retain(|name, _| found.contains_key(name) && !edited.contains(name));
        let view_changed = edited.iter().any(|name| {
            let (old, new) = (&self.folders[name], &found[name]);
            old.has_view != new.has_view || old.hint.slot != new.hint.slot || old.hint.slot_size != new.hint.slot_size
        });
        self.folders = found;
        if added || removed || view_changed {
            self.option_projection_dirty = true;
        }
        if self.sync_feature_owners() {
            self.features_changed();
        }

        // Copies that failed get another try when their folder changes; loaded ones hot-reload.
        let retry: Vec<String> = self.copies.iter().filter(|(_, c)| c.root.is_none() && (edited.contains(&c.inst.name) || added)).map(|(s, _)| s.clone()).collect();
        for slot in &retry {
            self.copies.remove(slot);
        }
        // A mod seen for the first time goes where it asked (unless the layout already shows it).
        let seen_before = self.seen.len();
        let shipped = shipped_layouts().contains(&self.layout_name.as_str());
        let mut layout_changed = false;
        for (id, f) in &self.folders {
            let place = f.hint.place.as_deref().unwrap_or("right");
            if !f.has_view || (shipped && place != "none") || !self.seen.insert(id.clone()) {
                continue;
            }
            let shown = self.chrome.walk().iter().any(|n| matches!(n.content(), Some(Content::Mod { name, .. }) if name == id));
            if !shown && place != "none" {
                let mut block = Node::block(self.model.fresh_id("b"), Content::Mod { name: id.clone(), props: Value::Null });
                block.size = Some(Span::Px { px: f.hint.size.unwrap_or(320.0) });
                let wrapper = self.model.fresh_id("r");
                dock(&mut self.chrome, block, place, wrapper);
                layout_changed = true;
            }
        }
        if layout_changed {
            self.option_projection_dirty = true;
        }
        if self.seen.len() != seen_before {
            write_atomic(&file("seen.json"), &serde_json::to_string(&self.seen).unwrap_or_default());
        }
        if !retry.is_empty() || added || removed || view_changed || layout_changed || self.unseen_link_handlers().next().is_some() {
            self.sync(window, cx);
        } else {
            self.refresh_link_handlers();
            if !edited.is_empty() {
                cx.notify();
            }
        }
    }

    // ---- rendering ---------------------------------------------------------

    fn focused_path(&self, window: &Window, cx: &App) -> HashSet<String> {
        let mut out = HashSet::new();
        // A mod block in the layout holding the keyboard: its `focus` looks, not the pane's.
        if let Some(path) = self.focused_block.as_ref().and_then(|b| self.shown_chrome().path_to(b)) {
            out.extend(path);
            return out;
        }
        if let Some(p) = &self.focused_pane {
            // Pane selection survives an input, float or dialog taking the keyboard.
            if self.pane_term(p).is_some_and(|t| !t.view.read(cx).owns_keyboard_focus(window, cx)) {
                return out;
            }
            if let Some(c) = self.model.active_tab()
                && let Some(path) = c.root.path_to(p)
            {
                out.extend(path);
            }
            out.insert(p.clone());
        }
        out
    }

    fn pane_style(&self) -> Option<&PaneFrame> {
        self.shown_chrome().visible_blocks().into_iter().find_map(|n| match n.content() {
            Some(Content::Context { pane, .. }) => pane.as_ref(),
            _ => None,
        })
    }

    /// The shown tab block's pane frame, if its panes are framed now: when
    /// the tab is split, or always with `lone`.
    fn pane_frame(&self) -> Option<pane_size::TabFrame<'_>> {
        pane_size::TabFrame::for_tab(self.pane_style()?, self.model.active_tab()?)
    }

    fn sync_terminal_padding(&self, cx: &mut Context<Self>) {
        let agent = self.agent_block().and_then(|block| self.agent_view(&block, &self.shown_agent()?));
        // An agent block can show the same terminal with different framing.
        if let Some(agent) = agent {
            TerminalView::set_padding_extension(&agent.view, false, cx);
        }
        let mut backgrounds = HashMap::new();
        if let Some(tab) = self.model.active_tab().filter(|_| self.shows_tab()) {
            let frame = self.pane_frame();
            let square_frame = frame.is_some_and(|frame| frame.style.radius.unwrap_or(0.) == 0.);
            let paints_header = frame.and_then(|frame| frame.style.header.as_ref()).is_some_and(|header| header.program_background);
            for pane in tab.shown().visible_blocks().into_iter().filter(|pane| pane.terminal().is_some()) {
                if let Some(terminal) = self.pane_term(&pane.id) {
                    let extend = square_frame && pane.radius.unwrap_or(0.) == 0.
                        && !agent.is_some_and(|agent| agent.view == terminal.view);
                    let color = TerminalView::set_padding_extension(&terminal.view, extend, cx);
                    if paints_header && let Some(color) = color {
                        backgrounds.insert(pane.id.clone(), Self::veiled_program_background(color, self.veil(frame.and_then(|f| f.style.veil), &pane.id)));
                    }
                }
            }
        }
        if mods::publish_program_backgrounds(backgrounds) {
            self.refresh_snapshot_mods(cx);
        }
    }

    fn veiled_program_background(color: crate::vt::Rgb, veil: Option<f32>) -> crate::vt::Rgb {
        let Some(veil) = veil else { return color };
        let theme = crate::vt::theme().bg;
        let tint = |base, theme| (f32::from(base) * (1. - veil) + f32::from(theme) * veil).round() as u8;
        crate::vt::Rgb(tint(color.0, theme.0), tint(color.1, theme.1), tint(color.2, theme.2))
    }

    /// A pane in its frame: the look, and the header mod above or below it
    /// (on hover: drawn over the terminal, so it never resizes).
    fn frame_pane(&self, n: &Node, frame: pane_size::TabFrame<'_>, on: bool, inner: AnyElement, scope: corners::Scope<'_>, cx: &mut Context<Self>) -> AnyElement {
        let own_cover = scope.pane_cover();
        let cover = own_cover.as_ref().or_else(|| scope.active());
        let line = frame.border(on);
        let f = frame.style;
        let group = SharedString::from(format!("pane-{}", n.id));
        let mut el = div().size_full().relative().flex().flex_col().overflow_hidden().group(group.clone());
        if let Some(r) = f.radius {
            el = el.rounded(settings::z(r));
        }
        if let Some(bg) = &f.background {
            el = paint(el, bg);
        }
        if let Some(l) = line {
            el = el.border(settings::z(l.width)).border_color(c(&l.color));
        }
        // A resting border in the frame's own opaque color is spacing, not a line. While a
        // program colors the header, that strip takes the program's color too, so nothing
        // shows between the tab, the header and the terminal. Drawn over the border only,
        // and only then: otherwise the frame draws exactly as before.
        let rim = match (&f.background, &f.border, &f.header, line) {
            (Some(Paint::Color(bg)), Some(border), Some(h), Some(l)) if *bg == border.color && l == border && border.width > 0.
                && h.program_background && c(bg).a >= 1. && f.radius.unwrap_or(0.) == 0. && n.radius.unwrap_or(0.) == 0. =>
                self.pane_term(&n.id).map(|term| (term.view.clone(), border.width)),
            _ => None,
        };
        if let Some(cover) = cover {
            // The rim's corners are cut with the rest; a line in the frame color has no arc to draw.
            el = cover.with_frame(el, f, if rim.is_some() { None } else { line });
        }
        let veil = self.veil(f.veil, &n.id);
        let finish = |el: Div| {
            let el = match rim {
                // After the frame, so the terminal has fitted this frame's grid when its color is read.
                Some((terminal, width)) => div().size_full().relative().child(el).child(canvas(
                    move |_, _, cx| terminal.read(cx).program_background(),
                    move |b, color, window, _| {
                        use crate::terminal::hsla;
                        let Some(color) = color else { return };
                        let scale = window.scale_factor();
                        // GPUI's own border rounding, so the strip is exactly the border.
                        let w = gpui::px((corners::stroke_pixels(settings::z(width), scale) / scale).min(f32::from(b.size.width) / 2.));
                        let edges = [
                            gpui::Bounds::new(b.origin, gpui::size(b.size.width, w)),
                            gpui::Bounds::new(gpui::point(b.origin.x, b.origin.y + b.size.height - w), gpui::size(b.size.width, w)),
                            gpui::Bounds::new(gpui::point(b.origin.x, b.origin.y + w), gpui::size(w, b.size.height - w - w)),
                            gpui::Bounds::new(gpui::point(b.origin.x + b.size.width - w, b.origin.y + w), gpui::size(w, b.size.height - w - w)),
                        ];
                        for edge in edges {
                            window.paint_quad(gpui::fill(edge, hsla(color)));
                            if let Some(v) = veil {
                                window.paint_quad(gpui::fill(edge, hsla(crate::vt::theme().bg).opacity(v)));
                            }
                        }
                    },
                ).absolute().inset_0()),
                None => el,
            };
            match own_cover {
                Some(cover) => cover.wrap(el),
                None => el.into_any_element(),
            }
        };
        el = shadow(el, f.shadow.as_deref());
        let mut body = div().flex_1().min_h_0().flex().relative().child(inner);
        // No listeners, so no hitbox: clicks still reach the terminal below.
        // Use the terminal's opaque theme color even for transparent layouts.
        let veil_layer = |v| div().absolute().inset_0().bg(crate::terminal::hsla(crate::vt::theme().bg).opacity(v));
        if let Some(v) = veil {
            body = body.child(veil_layer(v));
        }
        let Some(h) = &f.header else { return finish(el.child(body)) };
        let mut head = div().flex_none().h(settings::z(pane_size::header_height(h))).w_full().flex();
        if matches!(n.content(), Some(Content::View { .. })) {
            head = head.on_mouse_down(MouseButton::Right, self.pane_context_menu(&n.id, cx));
        }
        if h.program_background && f.radius.unwrap_or(0.) == 0. && n.radius.unwrap_or(0.) == 0.
            && let Some(term) = self.pane_term(&n.id)
        {
            let terminal = term.view.clone();
            let app = cx.entity().downgrade();
            let pane = n.id.clone();
            let body_view = terminal.clone();
            body = body.on_children_prepainted(move |_, window, cx| {
                let color = body_view.read(cx).program_background().map(|color| Self::veiled_program_background(color, veil));
                if mods::publish_pane_program_background(&pane, color) {
                    let _ = app.update(cx, |this, cx| this.refresh_mods_matching(mods::snapshot_changed, Some(window), cx));
                }
            });
            head = head.relative().child(canvas(
                move |_, _, cx| terminal.read(cx).program_background(),
                move |bounds, color, window, _| {
                    if let Some(color) = color {
                        use crate::terminal::hsla;
                        window.paint_quad(gpui::fill(bounds, hsla(color)));
                        if let Some(v) = veil {
                            window.paint_quad(gpui::fill(bounds, hsla(crate::vt::theme().bg).opacity(v)));
                        }
                    }
                },
            ).absolute().inset_0());
            if !h.bottom() && !h.hover() {
                // Only the prepaint order changes: the body sizes its terminal
                // before the header needs the background for that frame.
                let image = matches!(f.background, Some(Paint::Image { .. }));
                el = el.with_dynamic_prepaint_order(move |_, _| {
                    if image { smallvec::smallvec![0, 2, 1] } else { smallvec::smallvec![1, 0] }
                });
            }
        }
        let head = head.child(self.render_slot(&format!("{}#frame", n.id), cx));
        if h.hover() {
            let head = head.absolute().left_0().right_0().opacity(0.).group_hover(group, |s| s.opacity(1.));
            let head = if h.bottom() { head.bottom_0() } else { head.top_0() };
            return finish(el.child(body).child(head));
        }
        finish(if h.bottom() { el.child(body).child(head) } else { el.child(head).child(body) })
    }

    /// How much a frame's `veil` fades this pane: the shown tab's panes but
    /// its selected one, none while it is zoomed.
    fn veil(&self, veil: Option<f32>, pane: &str) -> Option<f32> {
        let v = veil?;
        let tab = self.model.active_tab()?;
        (tab.zoomed.is_none() && tab.focused_pane().as_deref() != Some(pane)).then_some(v.clamp(0., 1.))
    }

    /// `frame`: how panes are wrapped here (inside a framed tab), else None.
    fn render_node(&self, n: &Node, focused: &HashSet<String>, frame: Option<pane_size::TabFrame<'_>>, scope: corners::Scope<'_>, rendered_dividers: &mut HashSet<(String, usize)>, cx: &mut Context<Self>) -> AnyElement {
        let own_cover = corners::Cover::new(n, scope);
        let scope = own_cover.as_ref().map_or_else(|| scope.below(n), corners::Scope::Active);
        let mut el = div().relative().overflow_hidden().size_full().flex();
        let bounds_map = self.bounds.clone();
        let id = n.id.clone();
        el = el.child(canvas(move |b, _, _| { bounds_map.borrow_mut().insert(id, b); }, |_, _, _, _| {}).absolute().size_full());
        el = apply_look(el, n, focused.contains(&n.id));
        if let Some(cover) = scope.active()
            && corners::conflicting_look(n)
        {
            el = cover.with_conflict(el);
        }
        if n.window_drag {
            el = self.window_drag(el, cx);
        }
        let el = match &n.kind {
            Kind::Block { content } => {
                let inner = self.render_block(n, content, focused, scope, rendered_dividers, cx);
                if n.is_pane() {
                    match frame {
                        Some(f) => el.child(self.frame_pane(n, f, focused.contains(&n.id), inner, scope, cx)),
                        None => el.child(match scope.pane_cover() {
                            Some(cover) => cover.wrap(inner),
                            None => inner,
                        }),
                    }
                } else {
                    el.child(inner)
                }
            }
            Kind::Row { children } | Kind::Column { children } => {
                let axis = n.axis().unwrap();
                el = if axis == Axis::Row { el.flex_row() } else { el.flex_col() };
                let shown: Vec<&Node> = children.iter().filter(|c| !c.hidden).collect();
                let gap = pane_size::gap(n, frame.map(|f| f.style));
                // Weights are shares of what the fixed-size siblings leave, so they always fill it.
                let total: f32 = shown
                    .iter()
                    .map(|c| pane_size::weight(c))
                    .sum::<f32>()
                    .max(f32::EPSILON);
                let section_heights = (n.id == session_tree::SECTIONS && shown.iter().all(|c| c.title.is_some())).then(|| {
                    let separators = pane_size::separator_width(n, gap) * settings::zoom() * shown.len().saturating_sub(1) as f32;
                    self.section_heights(n, &shown, separators)
                }).flatten();
                let flex_total: f32 = section_heights.iter().flatten().map(|h| if let section_size::Height::Flex(w) = h { *w } else { 0.0 }).sum::<f32>().max(f32::EPSILON);
                for (i, child) in shown.iter().enumerate() {
                    if i > 0 {
                        el = el.child(self.separator(n, axis, gap, i - 1, rendered_dividers, cx));
                    }
                    // No clipping here: a child's shadow may fall outside it (the child clips itself).
                    let mut slot = div().relative().flex().min_w_0().min_h_0();
                    slot = match &section_heights {
                        Some(heights) => sized_section(slot, child, heights[i], flex_total),
                        None => sized(slot, child, axis, total),
                    };
                    el = el.child(slot.child(self.render_node(child, focused, frame, scope, rendered_dividers, cx)));
                }
                // A mod renders only while it is in the tree. One that reported its block
                // empty must keep rendering, or it could never say it has something again.
                for child in children.iter().filter(|c| c.hidden && self.empty_blocks.contains(&c.id)) {
                    el = el.child(div().absolute().size_0().overflow_hidden().child(self.render_slot(&child.id, cx)));
                }
                el
            }
            Kind::Stack { header, .. } => {
                el = el.flex_col();
                let head = header.as_ref().map(|h| {
                    let height = pane_size::header_height(h);
                    let head: AnyElement = match &h.content {
                        HeaderContent::Mod { .. } => self.render_slot(&format!("{}#header", n.id), cx),
                        HeaderContent::Builtin(_) => self.builtin_tabs(n, cx),
                    };
                    (h.bottom(), div().flex_none().h(settings::z(height)).w_full().flex().child(head))
                });
                let body = match n.active_child() {
                    Some(child) => self.render_node(child, focused, frame, scope, rendered_dividers, cx),
                    None => div().into_any_element(),
                };
                let body = div().flex_1().min_h_0().flex().child(body);
                match head {
                    Some((true, head)) => el.child(body).child(head),
                    Some((false, head)) => el.child(head).child(body),
                    None => el.child(body),
                }
            }
        };
        let row = frame.and_then(|f| f.style.header.as_ref()).filter(|h| !h.bottom() && !h.hover()).map(pane_size::header_height);
        let el = el.children(self.render_floats(n, cx)).children(self.pane_grip(&n.id, row, cx));
        match own_cover {
            Some(cover) => cover.wrap(el),
            None => el.into_any_element(),
        }
    }

    /// The Runs page, whose Cancel and Retry run here with the other run commands.
    fn new_runs_view(window: &mut Window, cx: &mut Context<Self>) -> Entity<crate::runs_view::RunsView> {
        let view = cx.new(crate::runs_view::RunsView::new);
        cx.subscribe_in(&view, window, |this, _, event: &crate::runs_view::RunsEvent, window, cx| {
            let crate::runs_view::RunsEvent::Act(name, id) = event;
            this.run(name, json!({ "id": id }), window, cx);
        })
        .detach();
        view
    }

    /// A tasks view whose actions that need the person (a delete) run here, where the confirm lives.
    fn new_tasks_view(place: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Entity<crate::tasks_view::TasksView> {
        let view = cx.new(|cx| crate::tasks_view::TasksView::new(place, window, cx));
        cx.subscribe_in(&view, window, |this, view, event: &crate::tasks_view::TasksEvent, window, cx| match event {
            crate::tasks_view::TasksEvent::Run(name, args) => {
                this.run_as(name, args.clone(), true, window, cx);
            }
            crate::tasks_view::TasksEvent::Scope { query, mode } => this.keep_tasks_scope(view, query, mode),
        })
        .detach();
        view
    }

    /// The shown page's sidebar sections (the titled blocks in `sidebar-lists`) and whether each shows.
    fn sidebar_sections(&self) -> Vec<(String, bool)> {
        let Some(lists) = self.shown_chrome().find(session_tree::SECTIONS) else { return Vec::new() };
        lists.children().iter().filter(|c| c.title.is_some()).map(|c| (c.id.clone(), !c.hidden)).collect()
    }

    /// Shows the sidebar sections a Code view names and hides the rest, as clicks on the shown tab.
    /// A section the view names that this layout lacks is skipped.
    fn show_sections(&mut self, wanted: &[String], window: &mut Window, cx: &mut Context<Self>) {
        for (id, shown) in self.sidebar_sections() {
            let want = wanted.contains(&id);
            if want != shown {
                self.run_as(if want { "layout.show" } else { "layout.hide" }, json!({ "id": id }), false, window, cx);
            }
        }
    }

    /// Takes saved views at once, before the settings watcher sees the file, and shows the tabs
    /// they changed.
    fn put_views(&mut self, views: crate::views::Views, tabs: crate::pages::Tabs, window: &mut Window, cx: &mut Context<Self>) {
        crate::views::publish(&views);
        self.person.views = views;
        crate::pages::save(&tabs);
        for t in tabs.open.iter().filter(|t| t.kind == crate::tasks_view::PAGE) {
            if let Some(view) = self.tasks_views.get(&t.id) {
                let (mode, query) = (t.mode.clone().unwrap_or_else(|| "list".into()), t.query.clone().unwrap_or_default());
                view.update(cx, |view, cx| view.show(Some(&mode), Some(query), false, window, cx));
            }
        }
        self.sync_code_filter(&tabs, window, cx);
        cx.notify();
    }

    /// A page tab's Tasks view keeps its search and list/board in its tab, so they survive a
    /// restart. A tasks pane in a session has no tab and keeps nothing.
    fn keep_tasks_scope(&self, view: &Entity<crate::tasks_view::TasksView>, query: &str, mode: &str) {
        let Some(id) = self.tasks_views.iter().find(|(_, v)| *v == view).map(|(id, _)| id.clone()) else { return };
        let mut tabs = crate::pages::load(&crate::pages::kinds());
        // A Code tab's tasks view (a Tasks pane in its layout) must not overwrite its sidebar filter.
        if tabs.get(&id).is_none_or(|t| t.kind != crate::tasks_view::PAGE) {
            return;
        }
        if tabs.set_query(&id, query).and_then(|()| tabs.set_mode(&id, mode)).is_ok() {
            crate::pages::save(&tabs);
        }
    }

    /// A right-click on a view pane, or on its header: the pane menu terminals get.
    fn pane_context_menu(&self, pane: &str, cx: &mut Context<Self>) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        let pane = pane.to_owned();
        // A view that a layout block shows has no pane to split, zoom or close.
        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
            if this.model.tab_of(&pane).is_none() {
                return;
            }
            cx.stop_propagation();
            this.open_menu("pane", json!({ "pane": pane }), Some(event.position), window, cx);
        })
    }

    /// A view pane in a tab becomes the focused pane, from a click on it or from its web view taking the keyboard.
    fn take_pane_focus(&mut self, pane: &str, cx: &mut Context<Self>) {
        if self.focused_pane.as_deref() == Some(pane) || self.model.tab_of(pane).is_none() {
            return;
        }
        self.model.focus_pane(pane);
        self.focused_pane = Some(pane.to_owned());
        self.synced_model_pane = self.model.focused_pane();
        self.publish(cx);
        self.save();
        cx.notify();
    }

    fn render_block(&self, n: &Node, content: &Content, focused: &HashSet<String>, scope: corners::Scope<'_>, rendered_dividers: &mut HashSet<(String, usize)>, cx: &mut Context<Self>) -> AnyElement {
        match content {
            Content::Terminal { .. } => match self.pane_term(&n.id) {
                Some(t) => {
                    let id = n.id.clone();
                    div()
                        .size_full()
                        .on_any_mouse_down(cx.listener(move |this, _, _, cx| {
                            // Overlay terminals keep their own focus; chrome blocks share the pane focus API.
                            if this.focused_pane.as_deref() != Some(id.as_str())
                                && (this.model.tab_of(&id).is_some() || terminal_block(this.shown_chrome(), Some(&id)).is_some())
                            {
                                this.model.focus_pane(&id);
                                this.focused_pane = Some(id.clone());
                                this.synced_model_pane = this.model.focused_pane();
                                this.publish(cx);
                                this.save();
                                cx.notify();
                            }
                        }))
                        .child(shown_terminal(&t.view, cx))
                        .into_any_element()
                }
                None => div().into_any_element(),
            },
            Content::Mod { .. } => self.render_slot(&n.id, cx),
            // Expanded into its mods before the window draws; a slot inside a tab never is.
            Content::Slot { .. } => div().into_any_element(),
            Content::View { view, .. } => {
                let id = n.id.clone();
                // A view pane in a tab takes the pane focus on a click, as a terminal does.
                div()
                    .size_full()
                    .on_any_mouse_down(cx.listener(move |this, _, _, cx| this.take_pane_focus(&id, cx)))
                    .on_mouse_down(MouseButton::Right, self.pane_context_menu(&n.id, cx))
                    .child(self.render_view(&n.id, view, cx))
                    .into_any_element()
            }
            Content::Agent { .. } => match self.shown_agent() {
                Some(addr) => match self.agent_view(&n.id, &addr) {
                    Some(t) => div().size_full().child(shown_terminal(&t.view, cx)).into_any_element(),
                    None => div().into_any_element(),
                },
                None => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(c("dim"))
                    .child("no agents yet. start claude, codex or pi in a terminal")
                    .into_any_element(),
            },
            Content::Context { pane, .. } => {
                let radius = settings::z(pane.as_ref().and_then(|frame| frame.radius).unwrap_or_default());
                let empty = self.shown_empty_session();
                let body = match (self.model.active_tab().filter(|_| empty.is_none()), &empty) {
                    (Some(tab), _) => {
                        let style = self.pane_style();
                        let frame = style.and_then(|style| pane_size::TabFrame::for_tab(style, tab));
                        let tab_scope = match (pane.as_ref(), style) {
                            (Some(pane), Some(style)) if std::ptr::eq(pane, style) => scope.for_tab(n, &tab.root, style),
                            _ => scope,
                        };
                        self.render_node(tab.shown(), focused, frame, tab_scope, rendered_dividers, cx)
                    }
                    (None, Some(id)) => self.render_empty_session(id, radius, cx),
                    (None, None) if self.documents.get("").is_some_and(|s| s.layout() == "loading") => div().size_full().into_any_element(),
                    (None, None) => {
                        let hint = crate::keys::listing().into_iter().find(|(section, _, action)| section == "global" && action == "space.new")
                            .map_or_else(
                                || "A session keeps a folder, its terminals, and its agents together.".into(),
                                |(_, key, _)| format!("Press {} to open a terminal.", crate::keys::shortcut_label(&key)),
                            );
                        self.render_no_space(hint, radius, cx)
                    }
                };
                if let Some(cover) = scope.active()
                    && let Some(style) = self.pane_style()
                {
                    // Check the tab area's content box even when no frame is drawn.
                    cover.with_frame(div().size_full().flex().child(body), style, None).into_any_element()
                } else {
                    body
                }
            },
        }
    }

    fn render_slot(&self, slot: &str, cx: &mut Context<Self>) -> AnyElement {
        let in_overlay = slot.starts_with("overlay:") || self.overlays.iter().any(|o| o.layout.as_ref().is_some_and(|l| l.find(slot).is_some()));
        // A mod that is a pane in a tab: a click makes it the focused pane, and the
        // keyboard is its own (an editor, a board), like a terminal's.
        let in_pane = self.model.tab_of(slot).is_some();
        match self.copies.get(slot) {
            Some(Copy { root: Some(root), inst, .. }) => div()
                .size_full()
                .key_context(key_context("Mod", "mod", &inst.name))
                .when(in_pane, |d| {
                    let id = slot.to_owned();
                    d.on_any_mouse_down(cx.listener(move |this, _, _, cx| {
                        if this.focused_pane.as_deref() != Some(id.as_str()) {
                            this.model.focus_pane(&id);
                            this.focused_pane = Some(id.clone());
                            this.publish(cx);
                            this.save();
                            cx.notify();
                        }
                    }))
                })
                // Bare layout clicks leave the keyboard with the pane, but an input
                // or other focusable control owns the keyboard once it takes focus.
                .when(!in_overlay && !in_pane, |d| {
                    d.capture_any_mouse_down(cx.listener(|_, _, window, cx| {
                        cx.defer_in(window, |this, window, cx| this.refocus_pane(window, cx));
                    }))
                })
                // Popups size to their content, up to the window: a column, so a mod
                // root with `min_h(0)` can shrink and scroll. Layout mods fill their block.
                // Not cached here: ShellRoot caches the mod's view itself and draws its
                // spinners over it, waking only itself (GPUI rebuilds all under a cached
                // view that changed, so a spinner step would rebuild the mod).
                .map(|d| if in_overlay { d.h_auto().min_h_0().flex().flex_col().child(root.clone()) } else { d.child(root.clone()) })
                .into_any_element(),
            Some(Copy { error, inst, .. }) => div()
                .id(SharedString::from(format!("err-{slot}")))
                .size_full()
                .p_2()
                .text_xs()
                .text_color(c("blocked"))
                .overflow_y_scroll()
                .child(format!("{} did not load:\n\n{}\n\nFix the files; Ktrlr retries on save.", inst.name, error.as_deref().unwrap_or("?")))
                .into_any_element(),
            None => div().into_any_element(),
        }
    }

    /// Plain fallback for `"header": { "content": "tabs" }`.
    fn builtin_tabs(&self, n: &Node, cx: &mut Context<Self>) -> AnyElement {
        let active = n.active_child().map(|c| c.id.clone());
        let stack = n.id.clone();
        let mut row = div().size_full().flex().flex_row().bg(c("surface")).text_xs();
        for (i, ch) in n.children().iter().enumerate() {
            let (s, id) = (stack.clone(), ch.id.clone());
            let on = active.as_deref() == Some(ch.id.as_str());
            row = row.child(
                div()
                    .id(SharedString::from(format!("tab-{}", ch.id)))
                    .px_3()
                    .flex()
                    .items_center()
                    .text_color(if on { c("foreground") } else { c("muted") })
                    .when(on, |d| d.bg(c("raised")))
                    .on_click(cx.listener(move |this, _, w, cx| this.run("layout.select", json!({ "stack": s, "child": id }), w, cx)))
                    .child(ch.title.clone().unwrap_or_else(|| (i + 1).to_string())),
            );
        }
        row.into_any_element()
    }

    fn separator(&self, n: &Node, axis: Axis, gap: f32, index: usize, rendered_dividers: &mut HashSet<(String, usize)>, cx: &mut Context<Self>) -> AnyElement {
        let row = axis == Axis::Row;
        let zoom = settings::zoom();
        let resizable = self.resizable_divider(n, index).is_some();
        let hover_key = resizable.then(|| (n.id.clone(), index));
        let hovered = self.divider_window_hovered && self.drag.is_none()
            && hover_key.as_ref().is_some_and(|key| self.divider_hover.contains(key));
        let dragging = resizable && self.drag.as_ref().is_some_and(|d| d.container == n.id && d.index == index && d.axis == axis);
        // An edge drawn without a line (pane gaps) still lights up while it can be dragged.
        let line = match &n.divider {
            Some(d) => Some((d.width * zoom, c(d.color_for(hovered, dragging)))),
            None if hovered || dragging => Some((zoom, c(settings::DRAG))),
            None => None,
        };
        let width = pane_size::separator_width(n, gap) * zoom;
        let mut sep = div().flex_none().relative().flex().items_center().justify_center();
        sep = if row { sep.w(px(width)).h_full() } else { sep.h(px(width)).w_full() };
        if let Some((w, color)) = line {
            let top = traffic_light_divider_inset(n, axis, index, cfg!(target_os = "macos"), zoom) * zoom;
            if top > 0.0
                && let Some(Paint::Color(background)) = n.children().iter().filter(|child| !child.hidden).nth(index).and_then(|child| child.background.as_ref())
            {
                sep = sep.bg(c(background));
            }
            sep = sep.child(separator_line(row, w, color, top));
        }
        if resizable {
            let container = n.id.clone();
            let hit = HANDLE.max(width);
            let handle = div()
                .absolute()
                .when(row, |d| d.top_0().bottom_0().left(px((width - hit) / 2.0)).w(px(hit)).cursor_col_resize())
                .when(!row, |d| d.left_0().right_0().top(px((width - hit) / 2.0)).h(px(hit)).cursor_row_resize())
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if let Some(space) = this.model.space_of(&container)
                        && this.require_document(space.machine.as_deref()).is_err() { return; }
                    if event.click_count >= 2 && this.reset_divider(&container, index) {
                        this.section_drag = None;
                        cx.stop_propagation();
                        this.drag = Some(Drag { container: container.clone(), index, axis });
                        this.finish_divider_drag(window, cx);
                        return;
                    }
                    this.drag = Some(Drag { container: container.clone(), index, axis });
                    // The grab area reaches into the section header below, where the capture
                    // phase already started a section drag: the divider takes the press (hc-k2zm3wvp).
                    this.section_drag = None;
                    cx.stop_propagation();
                    cx.notify();
                }));
            if let Some(key) = hover_key {
                let epoch = self.divider_hover_epoch;
                let id = SharedString::from(format!("divider-{epoch}-{}-{index}", n.id));
                rendered_dividers.insert(key.clone());
                sep = sep.child(handle.id(id).on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    if this.divider_hover_epoch != epoch {
                        return;
                    }
                    let changed = if *over {
                        this.divider_hover.insert(key.clone())
                    } else {
                        this.divider_hover.remove(&key)
                    };
                    if changed {
                        cx.notify();
                    }
                })));
            } else {
                sep = sep.child(handle);
            }
        }
        sep.into_any_element()
    }

    /// Follows a divider drag from the window's capture phase, under a full-window occluding layer
    /// while it runs. A native view (a Drive page) takes every mouse move under it, so a drag that
    /// crosses one only keeps following the pointer when this layer is in front. The occluded root
    /// no longer sees the moves either, so the drag cannot live in its bubble-phase listener.
    fn divider_drag_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let cursor_axis = self.drag.as_ref().map(|d| d.axis);
        let this = cx.entity().downgrade();
        div().id("divider-drag-layer").absolute().inset_0()
            .when_some(cursor_axis, |d, axis| d.occlude().when(axis == Axis::Row, |d| d.cursor_col_resize()).when(axis == Axis::Column, |d| d.cursor_row_resize()))
            .child(canvas(|_, _, _| {}, move |_, _, window, _| {
                let t = this.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = t.update(cx, |this, cx| this.divider_move(ev, window, cx));
                    }
                });
                let t = this.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                        let _ = t.update(cx, |this, cx| this.finish_divider_drag(window, cx));
                    }
                });
            }).absolute().size_full())
            .into_any_element()
    }

    fn divider_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_none() {
            return;
        }
        if ev.pressed_button != Some(MouseButton::Left) {
            self.finish_divider_drag(window, cx);
            return;
        }
        self.drag_to(ev.position);
        cx.notify();
    }

    fn finish_divider_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            self.save();
            // Mods see the new sizes (the sidebar picks its rail by width).
            self.publish(cx);
            self.flush_documents(false, window, cx);
            cx.notify();
        }
    }

    fn resizable_divider<'a>(&self, node: &'a Node, index: usize) -> Option<(&'a Node, &'a Node, DividerResize)> {
        if !node.resizable() { return None; }
        let mut visible = node.children().iter().filter(|child| !child.hidden);
        let a = visible.nth(index)?;
        let b = visible.next()?;
        // A folded section has no height to drag. Otherwise the divider sizes the section above
        // it and the sections below move: the last open one gives or takes the difference.
        if node.id == session_tree::SECTIONS && (a.collapsed || b.collapsed) {
            return None;
        }
        let resize = match (a.size, b.size) {
            _ if node.id == session_tree::SECTIONS => DividerResize::Before,
            (Some(Span::Px { .. }), _) => DividerResize::Before,
            (_, Some(Span::Px { .. })) => DividerResize::After,
            _ => DividerResize::Both,
        };
        let bound = match resize {
            DividerResize::Before => self.option_binds(&a.id, "size"),
            DividerResize::After => self.option_binds(&b.id, "size"),
            DividerResize::Both => self.option_binds(&a.id, "size") || self.option_binds(&b.id, "size"),
        };
        (!bound).then_some((a, b, resize))
    }

    fn drag_to(&mut self, pos: Point<Pixels>) {
        let Some(d) = &self.drag else { return };
        let (container, index, axis) = (d.container.clone(), d.index, d.axis);
        let node = self.shown_chrome().find(&container)
            .or_else(|| self.model.tabs().find_map(|tab| tab.root.find(&container)));
        let Some(node) = node else { return };
        let Some((a, b, resize)) = self.resizable_divider(node, index) else { return };
        let bounds = self.bounds.borrow();
        let (Some(ba), Some(bb)) = (bounds.get(&a.id).copied(), bounds.get(&b.id).copied()) else { return };
        drop(bounds);
        let (start, p) = match axis {
            Axis::Row => (f32::from(ba.left()), f32::from(pos.x)),
            Axis::Column => (f32::from(ba.top()), f32::from(pos.y)),
        };
        let (la, lb) = match axis {
            Axis::Row => (f32::from(ba.size.width), f32::from(bb.size.width)),
            Axis::Column => (f32::from(ba.size.height), f32::from(bb.size.height)),
        };
        // Measured on screen; sizes are stored as designed (unzoomed).
        let zoom = settings::zoom();
        let (la, lb, start, p) = (la / zoom, lb / zoom, start / zoom, p / zoom);
        let total = la + lb;
        // Squeezed and zero-size siblings cannot both keep the drag minimum.
        if total <= 48.0 { return; }
        let mut new_a = (p - start).clamp(24.0, total - 24.0);
        if let Some(min) = a.min {
            new_a = new_a.max(min);
        }
        if let Some(max) = a.max {
            new_a = new_a.min(max);
        }
        let new_a = new_a.min(total - 24.0);
        let (sa, sb) = (a.size, b.size);
        let (a_size, b_size) = match resize {
            DividerResize::Before => (Some(Span::Px { px: new_a.round() }), None),
            DividerResize::After => (None, Some(Span::Px { px: (total - new_a).round() })),
            DividerResize::Both => {
                let wa = match sa { Some(Span::Weight { weight }) => weight, _ => 1.0 };
                let wb = match sb { Some(Span::Weight { weight }) => weight, _ => 1.0 };
                let sum = wa + wb;
                (Some(Span::Weight { weight: sum * new_a / total }),
                    Some(Span::Weight { weight: sum * (total - new_a) / total }))
            }
        };
        let (a_id, b_id) = (a.id.clone(), b.id.clone());
        // Dragging a section's edge is choosing its height: it stops following its rows.
        let manual = container == session_tree::SECTIONS;
        let resize = |parent: &mut Node| {
            if let Some(children) = parent.children_mut() {
                for (id, size) in [(&a_id, a_size), (&b_id, b_size)] {
                    if let Some(size) = size && let Some(child) = children.iter_mut().find(|child| &child.id == id) {
                        child.size = Some(size);
                        if manual {
                            child.auto = false;
                        }
                    }
                }
            }
        };
        if let Some(parent) = self.chrome.find_mut(&container) {
            // The divider already excluded controlled sizes. Keep both trees
            // current without reapplying options between mouse events.
            resize(parent);
            if let Some(parent) = self.option_projection.as_mut().and_then(|p| p.tree.find_mut(&container)) {
                resize(parent);
            }
            if let Some(parent) = self.feature_tree.as_mut().and_then(|t| t.find_mut(&container)) {
                resize(parent);
            }
        } else if let Some(parent) = self.find_node_mut(&container) {
            resize(parent);
        }
    }

    /// A double-click on a layout divider: the two sections beside it go back
    /// to the sizes the layout file gives them. Only layout chrome has a file to
    /// go back to; false for anything else.
    fn reset_divider(&mut self, container: &str, index: usize) -> bool {
        let Some(node) = self.chrome.find(container) else { return false };
        let Some((a, b, _)) = self.resizable_divider(node, index) else { return false };
        let ids = [a.id.clone(), b.id.clone()];
        let sizes: Vec<(String, Option<Span>, bool)> = ids.iter().map(|id| {
            let file = self.file_chrome.find(id);
            (id.clone(), file.and_then(|n| n.size), file.is_some_and(|n| n.auto))
        }).collect();
        let reset = |parent: &mut Node| {
            if let Some(children) = parent.children_mut() {
                for (id, size, auto) in &sizes {
                    if let Some(child) = children.iter_mut().find(|child| &child.id == id) {
                        child.size = *size;
                        child.auto = *auto;
                    }
                }
            }
        };
        for tree in [Some(&mut self.chrome), self.option_projection.as_mut().map(|p| &mut p.tree), self.feature_tree.as_mut()].into_iter().flatten() {
            if let Some(parent) = tree.find_mut(container) {
                reset(parent);
            }
        }
        true
    }

    fn render_overlays(&self, viewport: Size<Pixels>, rendered_dividers: &mut HashSet<(String, usize)>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut windows = Vec::new();
        let mut overlays = Vec::new();
        let mut toasts = Vec::new();
        let inset = settings::z(16.0);
        let gap = settings::z(8.0);
        for o in &self.overlays {
            let id = o.id.clone();
            // Up to 1: a share of the window (terminals in overlays want room, not px).
            let span = |v: f32, full: Pixels| if v <= 1.0 { full * v } else { settings::z(v) };
            let (w, mut h) = (span(o.size.width, viewport.width), span(o.size.height, viewport.height));
            if o.kind == OverlayKind::Popup {
                h = popup_max_height(h, viewport, o.anchor, o.top.map(settings::z));
            }
            let sized = |v: f32| v > 0.0 || o.kind != OverlayKind::Window;
            let content = match &o.layout {
                Some(l) => self.render_node(l, &HashSet::new(), None, corners::Scope::Disabled, rendered_dividers, cx),
                None => self.render_slot(&o.slot, cx),
            };
            let fit_toast = o.kind == OverlayKind::Toast && o.fit;
            let body = div()
                .id(SharedString::from(format!("ov-{}", o.id)))
                .track_focus(&o.focus)
                // Esc stays with terminals (agents use it to interrupt) and windows.
                .when(o.kind.modal_keys() && !o.holds_terminal(), |d| d.key_context("Overlay"))
                .when(sized(o.size.width), |d| d.w(w))
                .when(sized(o.size.height), |d| if o.fit { d.max_h(h) } else { d.h(h) })
                .when(!o.bare, |d| d.bg(c("popover")).border_1().border_color(c("panel_border")).rounded(settings::z(8.0)).shadow_lg())
                .overflow_hidden()
                .when(o.kind == OverlayKind::Toast && !fit_toast, |d| d.flex_none())
                .when(fit_toast, |d| {
                    d.min_h(settings::z(72.0).min(h))
                        .max_w((viewport.width - inset * 2.0).max(px(1.0)))
                        .overflow_y_scroll()
                })
                .when(!fit_toast, |d| d.flex())
                .occlude()
                // The dialog may sit between a card and the stack's scroll area.
                .when(o.kind == OverlayKind::Toast, |d| d.on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                    let delta = event.delta.pixel_delta(window.line_height());
                    let dy = if delta.y.is_zero() { delta.x } else { delta.y };
                    let scroll = &this.toast_scroll;
                    let offset = scroll.offset();
                    let y = (offset.y + dy).clamp(-scroll.max_offset().y, px(0.0));
                    if y != offset.y {
                        scroll.set_offset(point(offset.x, y));
                        cx.notify();
                    }
                    cx.stop_propagation();
                })))
                .when(o.kind != OverlayKind::Window, |d| d.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()))
                // A popup a toast's click opens asks where the toast was (`in_toast`).
                .when(o.kind == OverlayKind::Toast, |d| {
                    let (shown, slot) = (self.bounds.clone(), o.slot.clone());
                    d.child(canvas(move |b, _, _| { shown.borrow_mut().insert(slot, b); }, |_, _, _, _| {}).absolute().size_full())
                })
                .child(content);
            match o.kind {
                OverlayKind::Window => windows.push(self.render_window(o, body, viewport, cx)),
                OverlayKind::Dialog => overlays.push(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(c("scrim"))
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(!o.modal, |d| d.on_mouse_down(MouseButton::Left, cx.listener(move |this, _, w, cx| this.close_overlay(&id, w, cx))))
                        .child(body)
                        .into_any_element(),
                ),
                OverlayKind::Popup => {
                    let at = match o.top {
                        // Centered, hanging from `offset` px below the top (a drop-down from a bar).
                        Some(off) => point((viewport.width - w) / 2.0, settings::z(off)),
                        None => o.at,
                    };
                    let button = o.anchor;
                    overlays.push(
                        div()
                            .absolute()
                            .inset_0()
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                                this.closed_from = button.filter(|b| b.contains(&e.position)).map(|b| (b, Instant::now()));
                                this.close_overlay(&id, w, cx);
                            }))
                            .on_mouse_down(MouseButton::Right, cx.listener({
                                let id = o.id.clone();
                                move |this, _, w, cx| this.close_overlay(&id, w, cx)
                            }))
                            .child(position_popup(at, o.anchor, body))
                            .into_any_element(),
                    );
                }
                OverlayKind::Toast => {
                    let (slot, card) = OverlaySlot::new(body, Some(TOAST_STACK_ID));
                    toasts.push(slot);
                    overlays.push(card);
                }
            }
        }
        let core = crate::update::core();
        let update_error = core.error.filter(|error| core.managed.is_none() && self.core_update_error_dismissed.as_ref() != Some(error)).map(|error| {
            div().flex_none()
                .max_w(settings::z(540.0)).p(settings::z(12.0)).rounded_lg().bg(c("popover"))
                .border_1().border_color(c("border")).text_size(settings::z(13.0)).text_color(c("foreground"))
                .occlude().flex().items_center().gap(settings::z(8.0))
                .child(div().id("core-update-error").flex_1().min_w_0().cursor_pointer()
                    .on_click(cx.listener(|this, _, w, cx| this.run("app.settings", json!({ "section": "updates" }), w, cx)))
                    .child(format!("herdr-core update failed: {error} · Open Updates")))
                .child(div().id("core-update-error-dismiss").size(settings::z(24.0)).flex_none()
                    .flex().items_center().justify_center().rounded_full().cursor_pointer()
                    .text_color(c("dim")).hover(|s| s.bg(c("raised")).text_color(c("foreground"))).child("×")
                    .on_click(cx.listener(|this, _, w, cx| this.close_overlay("core-update-error", w, cx))))
        });
        let (update_error_slot, update_error) = update_error.map(|body| OverlaySlot::new(body, None)).unzip();
        let (update_pill_slot, update_pill) = self.render_update_pill(cx).map(|body| OverlaySlot::new(body, None)).unzip();
        // The padding gives the cards' shadows room while keeping their positions.
        let shadow = px(16.0);
        windows.push(
            div().absolute().right(inset).bottom(inset)
                .max_h((viewport.height - inset * 2.0).max(px(0.0)))
                .flex().flex_col().items_end().gap(gap)
                .children(update_error_slot)
                .when(!toasts.is_empty(), |layer| layer.child(
                    div().id(TOAST_STACK_ID).p(shadow).m(-shadow)
                        .min_h_0().overflow_y_scroll().track_scroll(&self.toast_scroll)
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .flex().flex_col().items_end().gap(gap)
                        .children(toasts.into_iter().rev()),
                ))
                .children(update_pill_slot)
                .into_any_element(),
        );
        windows.extend(overlays);
        windows.extend(update_error);
        windows.extend(update_pill);
        windows
    }
}

const TOAST_STACK_ID: &str = "toast-stack";

/// Confirms whose answer deletes or removes something: their dialog wears `danger` (`window::ask`).
const DESTRUCTIVE_COMMANDS: &[&str] = &["drive.delete", "workspace.delete", "tasks.delete", "machine.remove"];

// Measure cards in the scrollable stack, then draw and hit-test each card in
// opening order with the other overlays.
struct OverlaySlot(Rc<RefCell<Option<StackedOverlay>>>);

struct StackedOverlay {
    element: AnyElement,
    offset: Point<Pixels>,
    clip: Option<ContentMask<Pixels>>,
}

impl OverlaySlot {
    fn new(element: impl IntoElement, namespace: Option<&'static str>) -> (Self, AnyElement) {
        let slot = Self(Rc::new(RefCell::new(Some(StackedOverlay {
            element: element.into_any_element(),
            offset: Point::default(),
            clip: None,
        }))));
        let card = slot.0.clone();
        let draw = canvas(
            move |_, window, cx| {
                let mut card = card.borrow_mut().take().unwrap();
                Self::in_stack(window, namespace, card.clip, |window| {
                    card.element.prepaint_at(card.offset, window, cx);
                });
                card
            },
            move |_, mut card, window, cx| {
                Self::in_stack(window, namespace, card.clip, |window| card.element.paint(window, cx));
            },
        ).absolute().into_any_element();
        (slot, draw)
    }

    fn in_stack(
        window: &mut Window,
        namespace: Option<&'static str>,
        clip: Option<ContentMask<Pixels>>,
        draw: impl FnOnce(&mut Window),
    ) {
        window.with_content_mask(clip, |window| match namespace {
            Some(id) => window.with_element_namespace(id, draw),
            None => draw(window),
        });
    }
}

impl Element for OverlaySlot {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> { None }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> { None }

    fn request_layout(
        &mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.0.borrow_mut().as_mut().unwrap().element.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), window: &mut Window, _: &mut App,
    ) {
        let mut slot = self.0.borrow_mut();
        let card = slot.as_mut().unwrap();
        card.offset = window.element_offset();
        card.clip = Some(window.content_mask());
    }

    fn paint(
        &mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut (), _: &mut Window, _: &mut App,
    ) {}
}

const UPDATE_PILL_HEIGHT: f32 = 34.0;

impl AppWindow {
    /// "Ktrlr 0.2.0 is ready · Restart": the frame's, so no layout or mod can hide it.
    /// What's waiting, in words: the pill shows it until clicked or dismissed.
    fn update_label() -> Option<String> {
        let core = crate::update::core();
        let core = core.ready.filter(|_| !core.updating && core.managed.is_none());
        match (crate::update::ready(), core) {
            (Some(a), Some(c)) => Some(format!("Ktrlr {a} and herdr-core {c} are ready")),
            (Some(a), None) => Some(format!("Ktrlr {a} is ready")),
            (None, Some(c)) => Some(format!("herdr-core {c} is ready")),
            (None, None) => None,
        }
    }

    fn render_update_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let app_version = crate::update::ready();
        let app_ready = app_version.is_some();
        let success = self.update_ready.is_none() && self.update_success;
        let label = self.update_ready.clone().or_else(|| success.then(|| format!("Updated to {}", env!("CARGO_PKG_VERSION"))))?;
        let dismissal = app_version.map(|v| format!("app:{v}")).unwrap_or_else(|| label.clone());
        if self.update_dismissed.as_ref() == Some(&dismissal) { return None; }
        let pill = div()
            .flex_none()
            .h(settings::z(UPDATE_PILL_HEIGHT))
            .pl(settings::z(14.0))
            .pr(settings::z(6.0))
            .flex()
            .items_center()
            .gap(settings::z(10.0))
            .bg(c("popover"))
            .border_1()
            .border_color(c("border"))
            .rounded_full()
            .shadow_lg()
            .occlude()
            .text_size(settings::z(13.0))
            .child(div().text_color(c("foreground")).child(label.clone()))
            .when(app_ready, |pill| pill.child(
                div()
                    .id("update-restart")
                    .h(settings::z(24.0))
                    .px(settings::z(10.0))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .cursor_pointer()
                    .bg(c("accent"))
                    .text_color(c("accent_foreground"))
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|s| s.opacity(0.9))
                    .child("Restart")
                    .on_click(cx.listener(|this, _, w, cx| this.run("app.update", json!({}), w, cx))),
            ))
            .child(div().id("update-notes").px(settings::z(6.0)).cursor_pointer().text_color(c("accent"))
                .child(if app_ready || success { "What changed" } else { "Open Updates" })
                .on_click(cx.listener(move |this, _, w, cx| {
                    if success { this.update_success = false; }
                    this.run("app.settings", json!({ "section": "updates" }), w, cx);
                })))
            .child(
                div()
                    .id("update-dismiss")
                    .size(settings::z(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .text_color(c("dim"))
                    .hover(|s| s.bg(c("raised")).text_color(c("foreground")))
                    .child("×")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_dismissed = Some(dismissal.clone());
                        cx.notify();
                    })),
            );
        Some(pill.into_any_element())
    }
}

/// A view drawn again only when it changed: a terminal's output then
/// redraws that terminal, not every mod and pane in the window.
pub(crate) fn cached<V: Render>(view: &Entity<V>) -> AnyElement {
    view.clone().cached(StyleRefinement::default().size_full()).into_any_element()
}

pub(crate) fn shown_terminal(view: &Entity<TerminalView>, cx: &App) -> AnyElement {
    view.read(cx).mark_shown();
    cached(view)
}

fn remember_pane(history: &mut Vec<String>, id: &str) {
    if history.last().is_some_and(|last| last == id) {
        return;
    }
    history.retain(|pane| pane != id);
    history.push(id.to_owned());
}

/// Prefer the most recently focused pane along the nearest edge. Unvisited
/// panes fall back to overlap and layout order, ignoring subpixel split noise.
fn nearest(cur: Bounds<Pixels>, dir: &str, candidates: impl IntoIterator<Item = (String, Bounds<Pixels>)>, history: &[String]) -> Option<String> {
    let overlap = |a0: Pixels, a1: Pixels, b0: Pixels, b1: Pixels| f32::from(a1.min(b1) - a0.max(b0)).max(0.0);
    let cmp = |a: f32, b: f32| if (a - b).abs() < 1.0 { std::cmp::Ordering::Equal } else { a.total_cmp(&b) };
    candidates
        .into_iter()
        .filter_map(|(id, r)| {
            let (gap, ov) = match dir {
                "left" => (f32::from(cur.left() - r.right()), overlap(cur.top(), cur.bottom(), r.top(), r.bottom())),
                "right" => (f32::from(r.left() - cur.right()), overlap(cur.top(), cur.bottom(), r.top(), r.bottom())),
                "up" => (f32::from(cur.top() - r.bottom()), overlap(cur.left(), cur.right(), r.left(), r.right())),
                _ => (f32::from(r.top() - cur.bottom()), overlap(cur.left(), cur.right(), r.left(), r.right())),
            };
            let recent = history.iter().position(|pane| pane == &id);
            (gap > -2.0 && ov > 0.0).then_some((gap, recent, ov, id))
        })
        .reduce(|best, next| if cmp(next.0, best.0).then(best.1.cmp(&next.1)).then(cmp(best.2, next.2)).is_lt() { next } else { best })
        .map(|(_, _, _, id)| id)
}

/// A popup at `at`, or hanging from its button: below it, left edges
/// aligned, and above it when there is no room below.
fn position_popup(at: Point<Pixels>, button: Option<Bounds<Pixels>>, body: Stateful<Div>) -> Anchored {
    let placed = match button {
        Some(button) => anchored().anchor(Anchor::TopLeft).attach(button, Anchor::BottomLeft).offset(point(px(0.0), px(POPUP_GAP))),
        None => anchored().position(point(at.x.max(px(POPUP_MARGIN)), at.y.max(px(POPUP_MARGIN)))),
    };
    placed.snap_to_window_with_margin(px(POPUP_MARGIN)).child(body)
}

const POPUP_GAP: f32 = 4.0;
const POPUP_MARGIN: f32 = 8.0;
/// How long after a press closed a popup its click still counts as that press, not a new open.
const POPUP_TOGGLE: Duration = Duration::from_millis(800);
/// How far below the window's top a popup opened from a toast hangs, centered.
const POPUP_FROM_TOAST_TOP: f32 = 60.0;

/// How tall a popup may be: what it asked for, inside the window's margins.
/// Hanging from a button or the top, only the room it has there, so a list
/// scrolls instead of running past the window.
fn popup_max_height(asked: Pixels, viewport: Size<Pixels>, button: Option<Bounds<Pixels>>, top: Option<Pixels>) -> Pixels {
    let (gap, margin) = (px(POPUP_GAP), px(POPUP_MARGIN));
    let room = match (button, top) {
        (Some(b), _) => (viewport.height - b.bottom() - gap - margin).max(b.top() - gap - margin),
        (None, Some(top)) => viewport.height - top - margin,
        (None, None) => viewport.height - margin * 2.0,
    };
    asked.min(room.max(px(1.0)))
}

/// An overlay's blocks get ids of their own (`<overlay>/<id>`), and its mods learn the overlay.
fn overlay_layout(mut n: Node, overlay: &str) -> Node {
    fn walk(n: &mut Node, overlay: &str, seq: &mut usize) {
        *seq += 1;
        n.id = if n.id.is_empty() { format!("ov{overlay}/{seq}") } else { format!("ov{overlay}/{}", n.id) };
        if let Kind::Block { content: Content::Mod { props, .. } } = &mut n.kind {
            if !props.is_object() {
                *props = json!({});
            }
            props["overlay"] = json!(overlay);
        }
        for c in n.children_mut().into_iter().flatten() {
            walk(c, overlay, seq);
        }
    }
    walk(&mut n, overlay, &mut 0);
    n
}

/// What a terminal's folder last said about its repo, and what ran there then.
struct FolderCheck {
    at: Instant,
    cwd: String,
    busy: bool,
    /// A repo, or git couldn't say (a machine unreachable): worth a look again.
    repo: bool,
    /// The daemon couldn't be reached (it is still starting): ask again soon.
    retry: bool,
}

/// Changes made outside Ktrlr (a commit in another app): looked for this often,
/// in repos, while the window is in front.
const FOLDER_FALLBACK: Duration = Duration::from_secs(60);

/// How soon to ask again when the daemon could not be reached.
const FOLDER_RETRY: Duration = Duration::from_secs(2);

/// An agent working, or a program other than the shell in front (an agent
/// between turns isn't, even started from a shell).
fn busy(rec: &Value) -> bool {
    let program = |k: &str| rec["program"][k].as_bool() == Some(true);
    rec["status"] == "working" || !(program("shell") || program("agent"))
}

/// Whether to ask a terminal's folder for its repo and branch again: only when
/// the answer could have changed. It moved, a command or an agent's turn just
/// ended there (a checkout, a commit), or a repo's fallback is due.
fn recheck(last: Option<&FolderCheck>, cwd: &str, busy: bool, active: bool) -> bool {
    let Some(last) = last else { return true };
    last.cwd != cwd || (last.busy && !busy) || (last.retry && last.at.elapsed() > FOLDER_RETRY) || (active && last.repo && last.at.elapsed() > FOLDER_FALLBACK)
}

/// Set once the app starts quitting, the OS ending the session included: the
/// saved layout stays as it was.
pub static QUITTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The repo a folder is in (a worktree counts as its main checkout's), else the
/// folder itself, and the branch; whether it is a repo (or git couldn't say);
/// and whether the daemon couldn't be reached, which is worth asking again soon.
fn folder_info(cwd: &str, home: &str, on: Option<&str>) -> (model::FolderInfo, bool, bool) {
    let none = model::FolderInfo { top: cwd.into(), branch: None, repo: None, origin: None };
    if on.is_none() && cwd == home {
        return (none, false, false);
    }
    if cfg!(windows) {
        let (info, repo) = crate::folder_git::folder_info(cwd, on);
        return (info, repo, false);
    }
    let asked = crate::daemon::call("repo.info", json!({ "path": cwd, "machine": on.unwrap_or("local") }));
    // Soon again only while this app's own daemon is not up yet: a machine that refuses waits for the fallback.
    let Ok(reply) = asked else { return (none, true, crate::daemon::status().state != "connected") };
    let text = |key: &str| reply[key].as_str().map(str::to_owned);
    match reply["status"].as_str() {
        Some("repo") => match text("top") {
            Some(top) => (model::FolderInfo { top, branch: text("branch"), repo: text("common_dir"), origin: text("origin") }, true, false),
            None => (none, true, false),
        },
        Some("folder") => (none, false, false),
        _ => (none, true, false),
    }
}

fn terminal_block<'a>(chrome: &'a Node, focused: Option<&str>) -> Option<&'a Node> {
    let id = focused?;
    chrome.visible_blocks().into_iter().find(|n| n.id == id && n.terminal().is_some())
}

/// The terminal block `id` in a window's layout (an overlay with blocks).
fn overlay_terminal_block<'a>(overlays: &'a [Overlay], id: Option<&str>) -> Option<&'a Node> {
    let id = id?;
    overlays.iter().filter_map(|o| o.layout.as_ref()).find_map(|l| l.visible_blocks().into_iter().find(|n| n.id == id && n.terminal().is_some()))
}

#[derive(Debug, PartialEq)]
enum SwapBy<'a> {
    Direction(&'a str),
    Target(&'a str),
}

fn swap_with_neighbor(model: &mut Model, from: &str, explicit: bool, neighbor: Option<String>) -> Result<(), String> {
    if explicit && model.tab_of(from).and_then(|c| c.root.find(from)).is_none_or(|n| !n.is_pane()) {
        return Err(format!("no pane {from:?}"));
    }
    let shown = model.active_tab().is_some_and(|c| c.shown().visible_blocks().iter().any(|n| n.id == from));
    if explicit && !shown {
        return Err(format!("pane.swap direction needs a pane in the shown tab, not {from:?}"));
    }
    if let Some(to) = neighbor
        && let Some(ctx) = model.tab_of(from).map(|c| c.id.clone())
        && let Some(c) = model.tab_mut(&ctx)
    {
        c.root.swap(from, &to);
    }
    Ok(())
}

fn swap_by(args: &Value) -> Result<SwapBy<'_>, String> {
    if args.get("direction").is_some_and(|d| !d.is_string() && !d.is_null()) {
        return Err("pane.swap direction must be a string (or null to omit it)".into());
    }
    match (AppWindow::arg(args, "direction"), AppWindow::arg(args, "target")) {
        (Some(_), Some(_)) => Err("pane.swap takes direction or target, not both".into()),
        (None, None) => Err("pane.swap needs direction or target".into()),
        (None, Some(target)) => Ok(SwapBy::Target(target)),
        (Some(dir @ ("left" | "right" | "up" | "down")), None) => Ok(SwapBy::Direction(dir)),
        (Some(dir), None) => Err(format!("pane.swap direction is left, right, up or down, not {dir:?}")),
    }
}

fn needs_model_pane(name: &str, args: &Value) -> bool {
    match name {
        "pane.split" | "pane.close" | "pane.zoom" | "pane.swap" | "pane.rename" | "pane.resize" | "terminal.show" => AppWindow::arg(args, "pane").is_none(),
        "pane.go" => true,
        "terminal.open" | "terminal.keep" => matches!(AppWindow::arg(args, "place"), Some("right" | "down")),
        _ => false,
    }
}

fn reconnect_wait(distro: Option<&str>, failures: u32) -> (Duration, Option<String>) {
    match distro {
        Some(distro) => (
            Duration::from_secs(u64::from(failures.saturating_add(1).min(5))),
            (failures >= 3).then(|| format!("Waiting for WSL ({distro})…")),
        ),
        None => (Duration::from_secs(1), None),
    }
}

/// A failed implicit folder gets one retry in the machine's home, without local probes.
/// What a new terminal runs, with the name and role a session gives it.
/// Where `diff.locate` found a file for `file.edit`.
struct Located {
    session: String,
    /// As asked: relative to `folder`.
    path: String,
    folder: String,
    file: String,
    /// The machine's ssh target, for a GUI editor's remote mode.
    ssh: Option<String>,
}

fn locate_for_editor(calls: &dyn crate::sessions::calls::SessionCalls, session: &str, path: &str, editor: crate::editor::Editor) -> Result<Located, String> {
    let found = calls.lifecycle("diff.locate", json!({ "session": session, "path": path })).map_err(|e| e.message)?;
    let text = |k: &str| found[k].as_str().unwrap_or_default().to_owned();
    let machine = text("machine");
    let ssh = if editor.is_terminal() || machine.is_empty() || machine == crate::daemon::LOCAL_MACHINE {
        None
    } else {
        let machines = calls.lifecycle("machine.list", json!({})).map_err(|e| e.message)?;
        let target = machines["machines"].as_array().into_iter().flatten().find(|m| m["name"] == machine.as_str()).and_then(|m| m["target"].as_str());
        Some(target.map(str::to_owned).ok_or_else(|| format!("{machine} has no ssh target for a GUI editor to reach; the terminal editor (settings.json \"editor\": \"terminal\") opens it there"))?)
    };
    Ok(Located { session: session.to_owned(), path: path.to_owned(), folder: text("folder"), file: text("file"), ssh })
}

struct Program {
    argv: Option<Vec<String>>,
    env: BTreeMap<String, String>,
    name: String,
    role: &'static str,
}

impl Program {
    fn shell() -> Program {
        Program { argv: None, env: BTreeMap::new(), name: "shell".into(), role: "shell" }
    }
}

/// A terminal's name from what it runs: the program's file name (`claude`).
fn program_name(program: &str) -> String {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    // session.open's rule for names: letters, digits, - and _, up to 40.
    let name: String = base.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).take(40).collect();
    if name.is_empty() { "shell".into() } else { name }
}

#[cfg(not(test))]
fn session_open(params: Value) -> Result<Value, ktrlr_proto::RpcError> {
    crate::daemon::call("session.open", params)
}

#[cfg(test)]
thread_local! {
    /// What tests asked the daemon's session.open for; the fake answers each.
    static SESSION_OPENS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn session_open(params: Value) -> Result<Value, ktrlr_proto::RpcError> {
    let n = SESSION_OPENS.with_borrow_mut(|o| { o.push(params.clone()); o.len() });
    Ok(json!({ "session": { "id": params["session"], "path": "/r/app" }, "terminal": format!("st{n}") }))
}

fn run_following_folder(mut folder: String, follow: bool, on: Option<&str>, mut run: impl FnMut(Option<String>) -> anyhow::Result<String>) -> anyhow::Result<(String, String)> {
    let result = run(Some(folder.clone()).filter(|f| !f.is_empty()));
    let address = match result {
        // A missing folder and a missing program both report spawn_failed. The holder's
        // timeout may still create a terminal, so never retry that ambiguous outcome.
        Err(e) if follow && !folder.is_empty() && core_client::error_kind(&e) == Some("spawn_failed") && !format!("{e:#}").contains("the holder did not answer") => {
            folder = if on.is_some() { String::new() } else { home() };
            run(Some(folder.clone()).filter(|f| !f.is_empty()))?
        }
        result => result?,
    };
    Ok((address, folder))
}

/// Where `space.new` starts: the machine it names ("" or local: this computer), else
/// the one the sidebar picker scopes the Code tab to, else for a person the shown
/// space's. None is this computer.
fn new_space_machine(args: &Value, person: bool, scoped: Option<String>, model: &Model) -> Option<String> {
    match args.get("machine").and_then(Value::as_str) {
        Some(m) => Some(m.to_owned()),
        None => scoped.or_else(|| if person { model.active_space().and_then(|s| s.machine.clone()) } else { None }),
    }
    .filter(|m| !m.is_empty() && m != "local")
}

fn home() -> String {
    mods::home().to_string_lossy().into_owned()
}

/// Where a mod view pane opened: its space, and in a coding session that session's
/// id (as `ktrl session list` shows it, machine first when remote) and checkout
/// path on the pane's `machine`. The path is missing while the session is created.
fn mod_view_context(props: &mut Value, space: &str) {
    if props.get("space").is_none() {
        props["space"] = json!(space);
    }
    let session = crate::daemon::with_sessions(|d| d.items.get(space).map(|s| s["path"].as_str().unwrap_or_default().to_owned()));
    if let Some(path) = session {
        if props.get("session").is_none() {
            props["session"] = json!(space);
        }
        if props.get("cwd").is_none() && !path.is_empty() {
            props["cwd"] = json!(path);
        }
    }
}

fn mod_overlay(dir: &std::path::Path) -> Value {
    let meta: Value = std::fs::read_to_string(dir.join("mod.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    meta.get("overlay").cloned().filter(Value::is_object).unwrap_or_else(|| json!({}))
}

fn terminal_menu_spec(name: &str, defaults: &Value, tab: &str, target: Value) -> Value {
    json!({ "mod": name, "kind": "popup",
        "width": defaults.get("width").and_then(Value::as_f64).unwrap_or(220.0),
        "height": defaults.get("height").and_then(Value::as_f64).unwrap_or(260.0),
        "props": { "tab": tab, "target": target } })
}

fn num_in(v: &Value, k: &str) -> f32 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32
}

/// A floating mod's slot and copy (it's told its float id). `visible` and
/// `owned_mods` must build the same, or a kept copy is dropped.
fn float_mod(id: &str, name: &str, props: &Value) -> (String, Instance) {
    let mut props = if props.is_object() { props.clone() } else { json!({}) };
    props["float"] = json!(id);
    (floats::slot(id), Instance { name: name.to_owned(), props })
}

/// A pane header's slot and copy, told which pane it sits on (a mod pane has no terminal).
fn pane_header_mod(n: &Node, name: &str, props: &Value) -> (String, Instance) {
    let mut props = if props.is_object() { props.clone() } else { json!({}) };
    props["pane"] = json!(n.id);
    props["terminal"] = json!(n.terminal());
    (format!("{}#frame", n.id), Instance { name: name.to_owned(), props })
}

/// Every node shown on screen (hidden ones and inactive stack children skipped).
fn visible_nodes(n: &Node) -> Vec<&Node> {
    if n.hidden {
        return vec![];
    }
    let mut out = vec![n];
    match &n.kind {
        Kind::Stack { .. } => {
            if let Some(c) = n.active_child() {
                out.extend(visible_nodes(c));
            }
        }
        _ => {
            for c in n.children() {
                out.extend(visible_nodes(c));
            }
        }
    }
    out
}

fn fill_ids(n: &mut Node, m: &mut Model) {
    n.fill_ids(&mut || m.fresh_id("n"));
}

/// Puts a block along one side of the chrome.
fn dock(root: &mut Node, block: Node, place: &str, wrapper_id: String) {
    let axis = if matches!(place, "top" | "bottom") { Axis::Column } else { Axis::Row };
    let first = matches!(place, "left" | "top");
    if root.axis() == Some(axis) {
        let c = root.children_mut().unwrap();
        if first { c.insert(0, block) } else { c.push(block) }
        return;
    }
    let mut old = std::mem::replace(root, Node::new("", Kind::Row { children: vec![] }));
    let toast = old.toast.take();
    let terminal_menu = old.terminal_menu.take();
    let link_handlers = std::mem::take(&mut old.link_handlers);
    let options = old.options.take();
    let children = if first { vec![block, old] } else { vec![old, block] };
    let mut wrapper = Node::container(wrapper_id, axis, children);
    wrapper.options = options;
    wrapper.toast = toast;
    wrapper.terminal_menu = terminal_menu;
    wrapper.link_handlers = link_handlers;
    wrapper.divider = Some(Divider { width: 1.0, color: "border".into(), hover: None, active: None });
    *root = wrapper;
}

/// A collapsed node keeps its header row: the band and its bottom hairline.
const COLLAPSED: f32 = section_size::SECTION_HEADER + 1.0;

fn sized(slot: Div, n: &Node, axis: Axis, total_weight: f32) -> Div {
    let mut slot = slot;
    let row = axis == Axis::Row;
    if n.collapsed {
        slot = slot.flex_none();
        return if row { slot.w(settings::z(COLLAPSED)).h_full() } else { slot.h(settings::z(COLLAPSED)).w_full() };
    }
    match n.size {
        Some(Span::Px { px: v }) => {
            slot = slot.flex_none();
            slot = if row { slot.w(settings::z(v)).h_full() } else { slot.h(settings::z(v)).w_full() };
        }
        _ => {
            let w = pane_size::weight(n);
            let s = slot.style();
            s.flex_grow = Some(w / total_weight);
            s.flex_shrink = Some(1.0);
            s.flex_basis = Some(relative(0.).into());
            slot = if row { slot.h_full() } else { slot.w_full() };
        }
    }
    if let Some(min) = n.min {
        slot = if row { slot.min_w(settings::z(min)) } else { slot.min_h(settings::z(min)) };
    }
    if let Some(max) = n.max {
        slot = if row { slot.max_w(settings::z(max)) } else { slot.max_h(settings::z(max)) };
    }
    slot
}

fn sized_section(mut slot: Div, n: &Node, height: section_size::Height, flex_total: f32) -> Div {
    match height {
        section_size::Height::Fixed(v) => slot.flex_none().h(px(v)).w_full(),
        section_size::Height::Flex(w) => {
            let s = slot.style();
            s.flex_grow = Some(w / flex_total);
            s.flex_shrink = Some(1.0);
            s.flex_basis = Some(relative(0.).into());
            slot = slot.w_full();
            if let Some(min) = n.min {
                slot = slot.min_h(settings::z(min));
            }
            slot
        }
    }
}

/// What a terminal runs now (core's `foreground`), else what it started with.
fn legacy_terminal_core(address: &str, hello: &Value, documents: &BTreeMap<String, crate::mirror_sync::Slot>) -> bool {
    match address.split_once('/') {
        Some((machine, _)) => documents.get(machine).is_some_and(|slot| slot.legacy_child_lifetime),
        None => core_client::compat::legacy_child_lifetime(&hello["version"]),
    }
}

fn kill_targets(mut doomed: Vec<String>, model: &Model, live: &HashMap<String, Value>, walk: impl Fn(&str) -> bool) -> Vec<String> {
    let mut i = 0;
    while i < doomed.len() {
        let parent = doomed[i].clone();
        i += 1;
        if !walk(&parent) { continue; }
        for (addr, rec) in live {
            if rec["parent"].as_str() == Some(parent.as_str())
                && walk(addr)
                && !doomed.contains(addr)
                && model.pane_of(addr).is_none()
                && !rec.pointer("/labels/ktrlr.space").and_then(Value::as_str).is_some_and(|space| !space.is_empty())
            {
                doomed.push(addr.clone());
            }
        }
    }
    doomed
}

fn running_argv(rec: &serde_json::Map<String, Value>) -> Option<&Value> {
    rec.get("foreground").and_then(|f| f.get("argv")).filter(|a| a.as_array().is_some_and(|a| !a.is_empty())).or_else(|| rec.get("argv"))
}

type Adoption = (String, String, Option<String>);

/// What a Drive command answers once its work is done (a snapshot's PNG, a write's reply), or why it was not.
type DriveReply = crate::drive_view::Reply;

#[derive(Debug, PartialEq)]
enum Pending {
    Show,
    Wait,
    GiveUp,
}

/// The workspaces `chat.new` can start a chat in: not on an offline machine and not broken, so the palette lists only real options.
fn startable_workspaces() -> Value {
    let rows = crate::daemon::with_workspaces(|w| {
        w.items
            .values()
            .filter(|row| crate::sessions::Offline::of(row).is_none())
            .filter_map(crate::new_session::WorkspaceChoice::from_json)
            .filter(|w| w.problems.is_empty())
            .map(|w| json!({ "id": w.id, "machine": w.machine, "name": w.name }))
            .collect()
    });
    Value::Array(rows)
}

fn pending_space(model: &Model, id: &str, waited: std::time::Duration) -> Pending {
    if model.space(id).is_some() {
        Pending::Show
    // A create answers before its clone runs, and a large clone takes minutes.
    } else if waited > std::time::Duration::from_secs(600) {
        Pending::GiveUp
    } else {
        Pending::Wait
    }
}

fn adopt_layouts(model: &mut Model, mut verified: Vec<Adoption>, mut folder: impl FnMut(&str) -> String) {
    // Each split uses the last pane. Apply a machine's batch in address order,
    // so the same terminals produce the same document on every screen.
    verified.sort_unstable();
    for (addr, space, tab) in verified {
        adopt_layout(model, &addr, &space, tab.as_deref(), || folder(&addr));
    }
}

// Automatic adoption must produce the same document on every screen.
fn adoption_id(model: &Model, prefix: &str, address: &str) -> String {
    let machine = address.split_once('/').map(|(m, _)| m);
    let terminal = crate::mirror::local(address, machine);
    let base = crate::mirror::qualify(&format!("adopt:{prefix}:{terminal}"), machine);
    let occupied = |id: &str| {
        model.space(id).is_some() || model.tab(id).is_some()
            || model.tabs().any(|tab| tab.root.find(id).is_some())
    };
    let mut id = base.clone();
    let mut suffix = 1;
    while occupied(&id) {
        id = format!("{base}:{suffix}");
        suffix += 1;
    }
    id
}

fn adopt_layout(model: &mut Model, addr: &str, space: &str, ctx: Option<&str>, folder: impl FnOnce() -> String) {
    if model.pane_of(addr).is_some() { return; }

    let pane = adoption_id(model, "p", addr);
    let ctx_id = ctx.map(str::to_owned).unwrap_or_else(|| adoption_id(model, "tb", addr));
    if model.space(space).is_none() {
        let active = model.active.clone();
        model.add_space(space, "", &folder(), Tab::new(&ctx_id, "", &pane, addr));
        model.space_mut(space).unwrap().machine = addr.split_once('/').map(|(m, _)| m.to_owned());
        model.active = active.or_else(|| Some(space.to_owned()));
    } else if let Some(target) = model.tab(&ctx_id).and_then(|tab| tab.root.panes().last().map(|pane| pane.id.clone())) {
        let container = adoption_id(model, "s", addr);
        model.tab_mut(&ctx_id).unwrap().root.split(&target, Axis::Row, model::pane(&pane, addr), container);
    } else {
        model.add_tab_unselected(space, Tab::new(&ctx_id, "", &pane, addr));
    }
}

/// Whether the core's record still puts a terminal in this space and tab and
/// it still runs. A listing taken just before it ended still shows it running,
/// and labels outlive the program: putting it back would show a dead pane.
/// Whether a labeled orphan is still one to adopt. Turns on core's keep first,
/// unless the terminal opts out (`ktrlr.keep=0`).
fn ready_to_adopt(call: impl Fn(&str, Value) -> anyhow::Result<Value>, addr: &str, space: &str, tab: Option<&str>) -> anyhow::Result<bool> {
    let record = call("terminal.get", json!({"terminal":addr}))?;
    if !adoptable(&record, space, tab, addr.split_once('/').map(|(m, _)| m)) { return Ok(false); }
    if record["keep"].as_bool() != Some(true) && !core_client::labels::opts_out_of_keep(&record) {
        call("terminal.keep", json!({"terminal":addr,"keep":true}))?;
    }
    Ok(true)
}

/// Whether the `terminal.get` answer for a tab pane's terminal means it ended for good.
fn pane_terminal_closed(result: &anyhow::Result<Value>) -> bool {
    match result {
        Ok(v) => matches!(v["reason"].as_str(), Some("exited" | "killed")),
        Err(e) => core_client::error_kind(e) == Some("not_found"),
    }
}

fn adoptable(record: &Value, space: &str, tab: Option<&str>, machine: Option<&str>) -> bool {
    let label = record.pointer("/labels/ktrlr.space").and_then(Value::as_str);
    let labeled_tab = record.pointer("/labels/ktrlr.tab").and_then(Value::as_str).filter(|s| !s.is_empty());
    record["state"] == "live"
        && label == Some(crate::mirror::local(space, machine))
        && labeled_tab == tab.map(|t| crate::mirror::local(t, machine))
}

fn program_of(report: &Value, argv: Option<&Value>) -> Value {
    let app = report.get("app").and_then(Value::as_str);
    let argv: Vec<String> = argv.and_then(Value::as_array).into_iter().flatten().filter_map(|a| a.as_str().map(str::to_owned)).collect();
    crate::programs::of(app, &argv)
}

fn apply_look(el: Div, n: &Node, focused: bool) -> Div {
    let mut el = el;
    let focus = n.focus.as_ref().filter(|_| focused);
    if let Some(bg) = focus.and_then(|f| f.background.as_ref()) {
        el = el.bg(c(bg));
    } else if let Some(bg) = &n.background {
        el = paint(el, bg);
    }
    if let Some(line) = pane_size::node_border(n, focused) {
        el = el.border(settings::z(line.width)).border_color(c(&line.color));
    }
    if let Some(r) = n.radius {
        el = el.rounded(settings::z(r));
    }
    if n.padding.is_some() {
        let (y, x) = pane_size::padding(n);
        el = el.py(settings::z(y)).px(settings::z(x));
    }
    shadow(el, n.shadow.as_deref())
}

/// A color or gradient paints the element; an image is a layer behind
/// whatever comes after it (call before adding content).
fn paint(el: Div, bg: &Paint) -> Div {
    match bg {
        Paint::Color(name) => el.bg(c(name)),
        Paint::Gradient { gradient: [a, b], angle } => el.bg(linear_gradient(*angle, linear_color_stop(c(a), 0.), linear_color_stop(c(b), 1.))),
        Paint::Image { image, fit } => {
            let fit = match fit {
                Fit::Cover => ObjectFit::Cover,
                Fit::Contain => ObjectFit::Contain,
            };
            el.child(img(mods::app_dir().join(image)).absolute().top_0().left_0().size_full().object_fit(fit))
        }
    }
}

fn shadow(el: Div, s: Option<&str>) -> Div {
    match s {
        Some("sm") => el.shadow_sm(),
        Some("md") => el.shadow_md(),
        Some("lg") => el.shadow_lg(),
        _ => el,
    }
}

impl Render for AppWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::bench::count(&crate::bench::WINDOW);
        let _timed = crate::bench::timed(&crate::bench::WINDOW_US);
        crate::bench::frame_start();
        crate::terminal::next_frame();
        window.set_rem_size(px(settings::ui_font_size()));
        self.note_location(cx);
        // A terminal the person clicked into becomes the focused pane.
        let clicked = self
            .terms
            .iter()
            .find(|(_, t)| t.focus.is_focused(window))
            .map(|(id, _)| id.clone());
        if clicked.is_some() && self.focused_block.take().is_some() {
            self.publish(cx);
        }
        // A window's terminal with the keyboard is what focused() reports; the pane under it stays.
        let in_window = overlay_terminal_block(&self.overlays, clicked.as_deref()).map(|n| n.id.clone());
        if in_window != self.window_terminal {
            self.window_terminal = in_window;
            self.publish(cx);
        }
        if let Some(id) = clicked
            && self.focused_pane.as_deref() != Some(id.as_str())
            && (self.model.tab_of(&id).is_some() || terminal_block(self.shown_chrome(), Some(&id)).is_some())
        {
            self.model.focus_pane(&id);
            self.focused_pane = Some(id);
            self.synced_model_pane = self.model.focused_pane();
            self.publish(cx);
        }
        self.publish_focused_selection(window, cx);
        self.sync_pane_views(window, cx);
        self.session_tree_keys = self.session_tree_focus.is_focused(window);
        self.chats_keys = self.chats_focus.is_focused(window);
        self.pinned_keys = self.pinned_focus.is_focused(window);
        self.tick_floats(window);
        self.apply_titlebar(window);
        self.apply_blur(window);
        let blur = self.chrome.window_blur;
        for (view, _) in self.drive_views.values().chain(&self.drive_page) {
            view.update(cx, |view, cx| view.set_window_blur(blur, cx));
        }
        if mods::publish_window(self.window_json(window)) {
            self.refresh_snapshot_mods(cx);
        }
        // On these platforms GPUI keeps the last in-window position after pointer exit.
        // On macOS is_window_hovered reports keyboard focus.
        self.divider_window_hovered = !cfg!(any(target_os = "linux", target_os = "windows", target_os = "freebsd"))
            || window.is_window_hovered();
        // Mods can reorder agents without a window command.
        if self.shows_agent() {
            self.sync_terminal_padding(cx);
        }
        let focused = self.focused_path(window, cx);
        let mut rendered_dividers = HashSet::new();
        let background = c("background");
        let scope = corners::Scope::root(self.chrome.window_blur, background);
        let tree = self.render_node(self.shown_chrome(), &focused, None, scope, &mut rendered_dividers, cx);
        let tree = self.window_frame(tree, window, cx);
        let overlays = self.render_overlays(window.viewport_size(), &mut rendered_dividers, cx);
        // GPUI drops a removed handle without sending its hover-leave callback.
        self.divider_hover.retain(|key| rendered_dividers.contains(key));
        let tracker = self.float_tracker(cx);
        let win_tracker = self.window_tracker(cx);
        let divider_drag = self.divider_drag_layer(cx);
        let pane_drag = self.pane_drag_layer(cx);
        let section_drag = self.section_drag_layer(cx);
        div()
            .id("ktrlr")
            .track_focus(&self.focus)
            // `layout:<name>` key sections apply while that layout shows.
            .key_context(key_context("Ktrlr", "layout", &self.layout_name))
            .size_full()
            .relative()
            .bg(background)
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .on_action(cx.listener(|this, a: &ShellAction, w, cx| {
                #[cfg(any(target_os = "macos", test))]
                if matches!(a.id(), "terminal.copy" | "terminal.paste")
                    && crate::macos::dispatch_edit(a, this.terms.values().any(|t| t.view.read(cx).owns_keyboard_focus(w, cx)), w, cx) {
                    return;
                }
                // Nothing selected: the copy chord goes to the program (#216).
                if a.id() == "terminal.copy" {
                    if !this.copy_key(w, cx) {
                        cx.propagate();
                    }
                    return;
                }
                this.run_action(a.id(), w, cx);
            }))
            .on_action(cx.listener(|this, a: &crate::keys::CommandBinding, w, cx| {
                match a.command() {
                    Ok((name, args)) => {
                        #[cfg(target_os = "macos")]
                        if let Some(action) = crate::macos::action(&name) {
                            w.dispatch_action(action, cx);
                            return;
                        }
                        this.run_key(&name, args, w, cx);
                    }
                    Err(error) => this.command_error("Key binding", &error, w, cx),
                }
            }))
            // Ctrl (Cmd) alone shows links in the pane under the pointer, focused or not.
            .on_modifiers_changed(cx.listener(|this, _: &ModifiersChangedEvent, _, cx| {
                for t in this.terms.values() {
                    if t.view.read(cx).hovered() {
                        t.view.update(cx, |_, cx| cx.notify());
                    }
                }
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    if this.pane_drag.is_some() {
                        this.cancel_pane_drag(window, cx);
                        cx.stop_propagation();
                    } else if cx.stop_active_drag(window) {
                        cx.stop_propagation();
                    }
                }
            }))
            .capture_any_mouse_down(cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                this.pointer = ev.position;
                // The mouse's back and forward buttons, wherever the pointer is (a terminal included).
                if let MouseButton::Navigate(direction) = ev.button {
                    this.run(if direction == NavigationDirection::Back { "nav.back" } else { "nav.forward" }, json!({}), window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, _| this.drag_window(ev, window)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag_from = None))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, window, cx| {
                this.finish_divider_drag(window, cx);
            }))
            .child(tree)
            .children(overlays)
            .children(self.new_session.as_ref().map(|(dialog, _)| dialog.clone()))
            .children(self.session_risk.as_ref().map(|(dialog, _)| dialog.clone()))
            .children(self.item_edit.as_ref().map(|(dialog, _)| dialog.clone()))
            .children(self.question.as_ref().map(|(dialog, _)| dialog.clone()))
            .children(self.drive_dialog(cx))
            .children(tracker)
            .children(win_tracker)
            .child(divider_drag)
            .child(pane_drag)
            .child(section_drag)
            .child(crate::bench::frame_end())
    }
}

fn invalidate_asset(path: &std::path::Path, window: &mut Window, cx: &mut gpui::App) {
    let key = ktrlr_shell::AppAssets::cache_key(&path.to_string_lossy());
    invalidate_image(&gpui::Resource::Embedded(key.clone()), window, cx);
    window.invalidate_svg(&key);
}

fn invalidate_image(resource: &gpui::Resource, window: &mut Window, cx: &mut gpui::App) {
    if let Some(Ok(old)) = cx.cached_asset::<gpui::ImgResourceLoader>(resource) {
        cx.drop_image(old, Some(window));
    }
    cx.remove_asset::<gpui::ImgResourceLoader>(resource);
}

/// The changed paths, plus the files inside changed mod folders (a folder
/// renamed into place arrives as one event). Runs on the UI thread: skips what
/// the watcher ignores (hidden, `node_modules`) and stops at a mod-sized limit.
fn changed_asset_paths(home: &std::path::Path, changed: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    const MAX_FILES: usize = 2000;
    let mut paths: std::collections::BTreeSet<_> = changed.iter().cloned().collect();
    let mut seen = std::collections::HashSet::new();
    let mut pending: Vec<_> = changed.iter().filter(|p| p.starts_with("mods")).cloned().collect();
    while let Some(path) = pending.pop() {
        // Do not follow symlinks out of the mod folder (or into a cycle).
        if !seen.insert(path.clone()) || !home.join(&path).symlink_metadata().is_ok_and(|m| m.is_dir()) { continue; }
        let Ok(entries) = std::fs::read_dir(home.join(&path)) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name == "node_modules" { continue; }
            let child = path.join(&*name);
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                pending.push(child);
            } else if paths.len() < MAX_FILES {
                paths.insert(child);
            } else {
                return paths.into_iter().collect();
            }
        }
    }
    paths.into_iter().collect()
}

fn reconcile_core_update_error(dismissed: &mut Option<String>, core: &crate::update::CoreInfo) {
    if core.error.as_ref().is_some_and(|error| dismissed.as_ref() != Some(error)) || (!core.updating && core.error.is_none()) {
        *dismissed = None;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_window_opens_on_a_page() {
        let pages = ["code".to_owned(), "tasks".to_owned()];
        assert_eq!(super::pick_start(Some("tasks"), &pages), "tasks", "the page used last");
        assert_eq!(super::pick_start(Some("main"), &pages), "code", "the default before pages");
        assert_eq!(super::pick_start(None, &pages), "code", "first start");
        assert_eq!(super::pick_start(Some("win98"), &pages), "win98", "a layout switched to on purpose");
        assert_eq!(super::pick_start(Some("main"), &[]), "main", "no pages");
    }

    #[test]
    fn wsl_reconnect_wait_shows_status_after_three_failures_and_caps_backoff() {
        use std::time::Duration;
        assert_eq!(super::reconnect_wait(Some("Ubuntu"), 0), (Duration::from_secs(1), None));
        assert_eq!(super::reconnect_wait(Some("Ubuntu"), 2), (Duration::from_secs(3), None));
        assert_eq!(super::reconnect_wait(Some("Ubuntu"), 3), (Duration::from_secs(4), Some("Waiting for WSL (Ubuntu)…".into())));
        assert_eq!(super::reconnect_wait(Some("Ubuntu"), u32::MAX).0, Duration::from_secs(5));
        assert_eq!(super::reconnect_wait(None, 100), (Duration::from_secs(1), None));
    }

    use gpui::{div, point, px, size, Context, IntoElement, Render, TestAppContext, Window};
    use gpui::prelude::*;

    #[test]
    fn close_only_walks_hidden_children_on_older_cores() {
        use super::{Model, Tab, kill_targets, legacy_terminal_core};
        use serde_json::json;

        let mut model = Model::default();
        model.add_space("s", "", "", Tab::new("tab", "", "pane", "old/t4"));
        let live = [
            ("t2", json!({"parent": "t1", "die_with_parent": false})),
            ("old/t2", json!({"parent": "old/t1", "die_with_parent": false})),
            ("old/t3", json!({"parent": "old/t2"})),
            ("old/t4", json!({"parent": "old/t1"})),
            ("old/t5", json!({"parent": "old/t4"})),
            ("old/t6", json!({"parent": "old/t1", "labels": {"ktrlr.space": "other"}})),
            ("new/t2", json!({"parent": "new/t1", "die_with_parent": false})),
            ("new/t3", json!({"parent": "old/t1", "die_with_parent": false})),
        ].into_iter().map(|(address, record)| (address.to_owned(), record)).collect();
        let documents = [("old", "0.1.11"), ("new", "0.1.13")].into_iter().map(|(name, version)| {
            let mut slot = crate::mirror_sync::Slot::default();
            slot.legacy_child_lifetime = core_client::compat::legacy_child_lifetime(&json!(version));
            (name.to_owned(), slot)
        }).collect();
        let close = |version| {
            let hello = json!({"version": version});
            let roots = ["t1", "old/t1", "new/t1"].map(str::to_owned).to_vec();
            let mut targets = kill_targets(roots, &model, &live, |address| legacy_terminal_core(address, &hello, &documents));
            targets.sort();
            targets
        };
        assert_eq!(close("hc 0.1.12"), ["new/t1", "old/t1", "old/t2", "old/t3", "t1", "t2"]);
        assert_eq!(close("hc 0.1.13"), ["new/t1", "old/t1", "old/t2", "old/t3", "t1"]);
    }

    #[test]
    fn core_error_dismissal_survives_failed_retries_but_resets_after_recovery() {
        let mut dismissed = Some("connection closed".to_owned());
        let mut core = crate::update::CoreInfo { updating: true, ..Default::default() };
        super::reconcile_core_update_error(&mut dismissed, &core);
        assert!(dismissed.is_some());
        core.updating = false;
        core.error = Some("connection closed".into());
        super::reconcile_core_update_error(&mut dismissed, &core);
        assert_eq!(dismissed, core.error);
        core.error = None;
        super::reconcile_core_update_error(&mut dismissed, &core);
        assert!(dismissed.is_none());
        core.error = Some("connection closed".into());
        super::reconcile_core_update_error(&mut dismissed, &core);
        assert_ne!(dismissed, core.error);
        dismissed = core.error.clone();
        core.error = Some("checksum mismatch".into());
        super::reconcile_core_update_error(&mut dismissed, &core);
        assert!(dismissed.is_none());
    }

    #[test]
    fn going_back_into_a_split_column_takes_its_top_pane_whatever_the_fractions() {
        let r = |x: f32, y: f32, w: f32, h: f32| gpui::Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        // An odd height splits into halves a fraction apart, the bottom one larger.
        let column = || vec![("top".to_owned(), r(0.0, 0.0, 400.0, 300.4)), ("bottom".to_owned(), r(0.0, 300.4, 400.0, 300.6))];
        assert_eq!(super::nearest(r(401.0, 0.0, 399.0, 601.0), "left", column(), &[]).as_deref(), Some("top"));
        // More overlap by a pixel or more still decides.
        assert_eq!(super::nearest(r(401.0, 250.0, 399.0, 351.0), "left", column(), &[]).as_deref(), Some("bottom"));
        // A visited pane wins even when an unvisited pane has more overlap.
        assert_eq!(super::nearest(r(401.0, 250.0, 399.0, 351.0), "left", column(), &["top".to_owned()]).as_deref(), Some("top"));
    }

    #[test]
    fn directional_round_trips_return_to_the_recent_pane_in_either_split() {
        let r = |x: f32, y: f32, w: f32, h: f32| gpui::Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        for (a, b, other, out, back) in [
            (r(0.0, 0.0, 400.0, 300.4), r(0.0, 300.4, 400.0, 300.6), r(401.0, 0.0, 399.0, 601.0), "right", "left"),
            (r(0.0, 0.0, 300.4, 400.0), r(300.4, 0.0, 300.6, 400.0), r(0.0, 401.0, 601.0, 399.0), "down", "up"),
        ] {
            let split = || vec![("a".to_owned(), a), ("b".to_owned(), b)];
            assert_eq!(super::nearest(other, back, split(), &[]).as_deref(), Some("a"));
            let mut history = Vec::new();
            for (id, bounds) in [("a", a), ("b", b), ("a", a)] {
                super::remember_pane(&mut history, id);
                assert_eq!(super::nearest(bounds, out, vec![("other".to_owned(), other)], &history).as_deref(), Some("other"));
                super::remember_pane(&mut history, "other");
                assert_eq!(super::nearest(other, back, split(), &history).as_deref(), Some(id));
                super::remember_pane(&mut history, id);
            }
            assert_eq!(history.len(), 3);
            // Recency cannot select a pane outside the requested direction.
            assert_eq!(super::nearest(other, out, split(), &history), None);
        }
    }

    #[test]
    fn terminal_folders_retry_only_definite_spawn_failures_in_home() {
        let failed = |message| anyhow::Error::new(core_client::RpcError(serde_json::json!({"message": message, "data": {"kind": "spawn_failed"}})));
        let mut folders = Vec::new();
        let result = super::run_following_folder("deleted".into(), true, None, |folder| {
            folders.push(folder.clone());
            if folder.as_deref() == Some("deleted") { Err(failed("invalid directory")) } else { Ok("t2".into()) }
        }).unwrap();
        assert_eq!(folders, vec![Some("deleted".into()), Some(super::home())]);
        assert_eq!(result, ("t2".into(), super::home()));
        let result = super::run_following_folder("/remote/deleted".into(), true, Some("remote"), |folder| {
            if folder.is_some() { Err(failed("invalid directory")) } else { Ok("remote/t2".into()) }
        }).unwrap();
        assert_eq!(result, ("remote/t2".into(), String::new()));
        for (follow, folder, message) in [(false, "explicit", "invalid directory"), (true, "", "invalid directory"), (true, "inherited", "the holder did not answer")] {
            let mut calls = 0;
            assert!(super::run_following_folder(folder.into(), follow, None, |_| { calls += 1; Err(failed(message)) }).is_err());
            assert_eq!(calls, 1);
        }
        let mut calls = 0;
        assert!(super::run_following_folder("inherited".into(), true, None, |_| { calls += 1; Err(anyhow::anyhow!("lost the core")) }).is_err());
        assert_eq!(calls, 1);
        let mut calls = 0;
        let result = super::run_following_folder("existing".into(), true, None, |_| { calls += 1; Ok("t1".into()) }).unwrap();
        assert_eq!(calls, 1);
        assert_eq!(result, ("t1".into(), "existing".into()));
        let mut calls = 0;
        let error = super::run_following_folder("deleted".into(), true, None, |_| { calls += 1; Err(failed(if calls == 1 { "first" } else { "second" })) }).unwrap_err();
        assert_eq!(calls, 2);
        assert!(error.to_string().contains("second"));
    }

    #[test]
    fn new_spaces_follow_the_picker_then_the_persons_active_machine_but_keep_explicit_targets() {
        use serde_json::json;
        let machine = |args: serde_json::Value, person: bool, scoped: Option<&str>, model: &crate::model::Model| super::new_space_machine(&args, person, scoped.map(str::to_owned), model);
        let mut model = crate::model::Model::default();
        assert_eq!(machine(json!({}), true, None, &model), None);
        model.add_space("remote", "", "", crate::model::Tab::new("tab", "", "pane", "second/t1"));
        model.space_mut("remote").unwrap().machine = Some("second".into());
        for args in [json!({}), json!({"machine": null})] {
            assert_eq!(machine(args.clone(), true, None, &model).as_deref(), Some("second"));
            assert_eq!(machine(args.clone(), false, None, &model), None);
            // t-cxwuzi2s: the picker's machine wins over the shown space's, for people and agents.
            for person in [true, false] {
                assert_eq!(machine(args.clone(), person, Some("box"), &model).as_deref(), Some("box"));
                assert_eq!(machine(args.clone(), person, Some("local"), &model), None);
            }
        }
        for person in [true, false] {
            assert_eq!(machine(json!({"machine": "other"}), person, Some("box"), &model).as_deref(), Some("other"));
            assert_eq!(machine(json!({"machine": ""}), person, Some("box"), &model), None);
        }
        model.add_space("local", "", "", crate::model::Tab::new("local-tab", "", "local-pane", "t1"));
        assert_eq!(machine(json!({}), true, None, &model), None);
        model.active = Some("remote".into());
        assert_eq!(machine(json!({}), true, None, &model).as_deref(), Some("second"));
    }

    #[gpui::test]
    fn image_invalidation_drops_cached_atlas_tiles_without_loading_missing_assets(cx: &mut TestAppContext) {
        use gpui::{ImgResourceLoader, Resource};
        let temp = if cfg!(target_os = "linux") { crate::test_tmp() } else { std::env::temp_dir() };
        let home = temp.join(format!("ktrlr-image-atlas-test-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let file = home.join("image.gif");
        let mut encoder = image::codecs::gif::GifEncoder::new(std::fs::File::create(&file).unwrap());
        for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
            encoder.encode_frame(image::Frame::new(image::RgbaImage::from_pixel(2, 2, image::Rgba(color)))).unwrap();
        }
        drop(encoder);
        let resource = Resource::Path(file.into());
        cx.update(|cx| { cx.fetch_asset::<ImgResourceLoader>(&resource); });
        cx.background_executor.run_until_parked();
        let old = cx.update(|cx| cx.cached_asset::<ImgResourceLoader>(&resource)).unwrap().unwrap();
        let context = cx.add_empty_window();
        let displayed = old.clone();
        assert_eq!(old.frame_count(), 1);
        context.draw(point(px(0.0), px(0.0)), size(px(20.0), px(20.0)), move |_, _| {
            gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
                for frame in 0..displayed.frame_count() {
                    window.paint_image(bounds, bounds, gpui::Corners::default(), displayed.clone(), frame, false).unwrap();
                }
            }).size_full()
        });
        context.update(|window, cx| {
            assert!(window.has_image_atlas_entry(&old));
            super::invalidate_image(&resource, window, cx);
            assert!(!window.has_image_atlas_entry(&old));
            assert!(!cx.has_asset::<ImgResourceLoader>(&resource));
            let missing = Resource::Embedded("mods/missing.png".into());
            super::invalidate_image(&missing, window, cx);
            assert!(!cx.has_asset::<ImgResourceLoader>(&missing));
        });
        std::fs::remove_dir_all(home).unwrap();
    }

    #[gpui::test]
    fn still_image_cache_is_bounded_and_avoids_repeat_downloads(cx: &mut TestAppContext) {
        use gpui::{ImgResourceLoader, Resource, http_client::{AsyncBody, FakeHttpClient, Response}};
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let bytes = bytes.into_inner();
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        cx.update(|cx| cx.set_http_client(FakeHttpClient::create(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            let bytes = bytes.clone();
            async move { Ok(Response::builder().status(200).body(AsyncBody::from(bytes)).unwrap()) }
        })));
        let context = cx.add_empty_window();
        context.deactivate_window();
        let sources: Vec<_> = (0..130).map(|id| Resource::Uri(format!("http://images.test/{id}.png").into())).collect();
        for source in &sources {
            context.update(|_, cx| { cx.fetch_asset::<ImgResourceLoader>(source); });
            context.run_until_parked();
        }
        context.update(|window, cx| { window.draw(cx).clear(cx); });
        assert_eq!(context.update(|_, cx| sources.iter().filter(|source| cx.has_asset::<ImgResourceLoader>(source)).count()), 128);
        let retained = sources.last().unwrap();
        assert!(context.update(|_, cx| cx.fetch_asset::<ImgResourceLoader>(retained)).unwrap().is_ok());
        assert_eq!(requests.load(Ordering::SeqCst), 130);
        assert!(!context.update(|_, cx| cx.has_asset::<ImgResourceLoader>(&sources[0])));
        context.update(|window, cx| {
            cx.set_quit_mode(gpui::QuitMode::Explicit);
            window.remove_window();
        });
    }

    #[gpui::test]
    fn closing_last_window_releases_many_animation_sources_in_one_call(cx: &mut TestAppContext) {
        use gpui::{ImgResourceLoader, Resource, img};
        use std::sync::Arc;
        struct Images(Vec<Resource>);
        impl Render for Images {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().children(self.0.iter().enumerate().map(|(id, source)| {
                    img(gpui::ImageSource::Resource(source.clone())).id(id).size_4()
                }))
            }
        }
        let mut gif = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
            for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
                encoder.encode_frame(image::Frame::new(image::RgbaImage::from_pixel(2, 2, image::Rgba(color)))).unwrap();
            }
        }
        let temp = if cfg!(target_os = "linux") { crate::test_tmp() } else { std::env::temp_dir() };
        let dir = temp.join(format!("ktrlr-many-images-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sources: Vec<_> = (0..24).map(|id| {
            let path = dir.join(format!("{id}.gif"));
            std::fs::write(&path, &gif).unwrap();
            Resource::Path(path.into())
        }).collect();
        let (_, context) = cx.add_window_view(|_, _| Images(sources.clone()));
        context.deactivate_window();
        context.run_until_parked();
        let mut images = context.update(|window, _| window.displayed_images());
        assert_eq!(images.iter().filter(|image| image.frame_count() == 2).count(), 24);
        images.extend(context.update(|_, cx| sources.iter().map(|source| cx.cached_asset::<ImgResourceLoader>(source).unwrap().unwrap()).collect::<Vec<_>>()));
        let weak: Vec<_> = images.iter().map(Arc::downgrade).collect();
        drop(images);
        context.update(|window, cx| {
            cx.set_quit_mode(gpui::QuitMode::Explicit);
            window.remove_window();
        });
        assert!(weak.iter().all(|image| image.upgrade().is_none()), "one close must release every animation and its source regardless of hash order");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gpui::test]
    fn image_tiles_wait_for_both_scenes_before_retiring(cx: &mut TestAppContext) {
        use std::sync::Arc;
        let context = cx.add_empty_window();
        let image = Arc::new(gpui::RenderImage::new((0..3).map(|red| {
            image::Frame::new(image::RgbaImage::from_pixel(2, 2, image::Rgba([red, 0, 0, 255])))
        }).collect::<smallvec::SmallVec<[_; 1]>>()));
        for frame in 0..3 {
            let painted = image.clone();
            context.draw(point(px(0.), px(0.)), size(px(20.), px(20.)), move |_, _| {
                gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
                    window.paint_image(bounds, bounds, gpui::Corners::default(), painted.clone(), frame, false).unwrap();
                }).size_full()
            });
            for previous in 0..=frame {
                assert_eq!(context.update(|window, _| window.has_image_frame_atlas_entry(&image, previous)), previous + 1 >= frame);
            }
        }
    }

    #[gpui::test]
    fn clipped_images_do_not_upload(cx: &mut TestAppContext) {
        use std::sync::Arc;
        let context = cx.add_empty_window();
        let image = Arc::new(gpui::RenderImage::new(smallvec::smallvec![
            image::Frame::new(image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255])))
        ]));
        for mask in [
            gpui::Bounds::new(point(px(50.), px(50.)), size(px(10.), px(10.))),
            gpui::Bounds::new(point(px(0.), px(0.)), size(px(0.), px(0.))),
        ] {
            for _ in 0..2 {
                let painted = image.clone();
                context.draw(point(px(0.), px(0.)), size(px(20.), px(20.)), move |_, _| {
                    gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
                        window.with_content_mask(Some(gpui::ContentMask { bounds: mask }), |window| {
                            window.paint_image(bounds, bounds, gpui::Corners::default(), painted.clone(), 0, false).unwrap();
                        });
                    }).size_full()
                });
                assert!(!context.update(|window, _| window.has_image_frame_atlas_entry(&image, 0)));
            }
        }
        let painted = image.clone();
        context.draw(point(px(0.), px(0.)), size(px(20.), px(20.)), move |_, _| {
            gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
                window.paint_image(bounds, bounds, gpui::Corners::default(), painted.clone(), 0, false).unwrap();
            }).size_full()
        });
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&image, 0)));
    }

    #[gpui::test]
    fn background_images_stay_warm_and_release_animations(cx: &mut TestAppContext) {
        use gpui::{AssetSource as _, ImgResourceLoader, Resource, img};
        use std::sync::Arc;
        struct ImageProbe { source: Option<Resource>, animate: bool }
        impl Render for ImageProbe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let mut element = div().size_full();
                if let Some(source) = &self.source {
                    element = element.child(img(gpui::ImageSource::Resource(source.clone())).size_4());
                    if self.animate {
                        element = element.child(img(gpui::ImageSource::Resource(source.clone())).id("animated").size_4());
                    }
                }
                element
            }
        }
        let temp = if cfg!(target_os = "linux") { crate::test_tmp() } else { std::env::temp_dir() };
        let home = temp.join(format!("ktrlr-image-release-test-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let gif = home.join("animated.gif");
        let png = home.join("still.png");
        let mut encoder = image::codecs::gif::GifEncoder::new(std::fs::File::create(&gif).unwrap());
        for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
            encoder.encode_frame(image::Frame::new(image::RgbaImage::from_pixel(2, 2, image::Rgba(color)))).unwrap();
        }
        drop(encoder);
        image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255])).save(&png).unwrap();
        let assets = ktrlr_shell::AppAssets::new(home.clone());
        assert_eq!(
            assets.image_resource(&Resource::Path(gif.clone().into())),
            Resource::Path(gif.clone().into())
        );
        let (view, cx) = cx.add_window_view(|_, _| ImageProbe { source: None, animate: false });
        cx.deactivate_window();
        for file in [&gif, &png, &gif] {
            let resource = Resource::Path(file.clone().into());
            view.update(cx, |view, cx| { view.source = Some(resource.clone()); cx.notify(); });
            cx.run_until_parked();
            let image = cx.update(|_, cx| cx.cached_asset::<ImgResourceLoader>(&resource)).unwrap().unwrap();
            assert_eq!(image.frame_count(), 1);
            assert_eq!(&image.as_bytes(0).unwrap()[..4], &[0, 0, 255, 255]);
            assert!(cx.update(|window, _| window.has_image_frame_atlas_entry(&image, 0)));
            if file == &gif {
                view.update(cx, |view, cx| { view.animate = true; cx.notify(); });
                cx.run_until_parked();
                let animation = cx.update(|window, _| window.displayed_images().into_iter().find(|image| image.frame_count() == 2)).unwrap();
                assert_eq!(animation.as_bytes(0).unwrap().as_ptr(), image.as_bytes(0).unwrap().as_ptr());
                let weak_animation = Arc::downgrade(&animation);
                drop(animation);
                view.update(cx, |view, cx| { view.animate = false; cx.notify(); });
                cx.run_until_parked();
                assert!(weak_animation.upgrade().is_none(), "a still background must not keep animation pixels");
                assert!(cx.update(|window, _| window.has_image_frame_atlas_entry(&image, 0)));
            }
            let weak = Arc::downgrade(&image);
            drop(image);
            view.update(cx, |view, cx| { view.source = None; cx.notify(); });
            cx.run_until_parked();
            assert!(weak.upgrade().is_some(), "still pixels stay warm for layout switches");
            view.update(cx, |view, cx| { view.source = Some(resource.clone()); cx.notify(); });
            cx.update(|window, cx| { window.draw(cx).clear(cx); });
            let warm = cx.update(|_, cx| cx.cached_asset::<ImgResourceLoader>(&resource)).unwrap().unwrap();
            assert!(Arc::ptr_eq(&warm, &weak.upgrade().unwrap()));
            assert!(cx.update(|window, _| window.has_image_frame_atlas_entry(&warm, 0)));
            drop(warm);
        }
        // Leave both the source and animation unowned in the same close operation.
        view.update(cx, |view, cx| { view.animate = true; cx.notify(); });
        cx.run_until_parked();
        let images = cx.update(|window, _| window.displayed_images());
        let weak: Vec<_> = images.iter().map(Arc::downgrade).collect();
        assert!(images.iter().any(|image| image.frame_count() == 2));
        drop(images);
        cx.update(|window, cx| {
            cx.set_quit_mode(gpui::QuitMode::Explicit);
            window.remove_window();
        });
        assert!(weak.iter().all(|image| image.upgrade().is_none()), "closing the last window must prune in dependency order without another draw");
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn directory_changes_include_nested_assets() {
        let temp = if cfg!(target_os = "linux") { crate::test_tmp() } else { std::env::temp_dir() };
        let home = temp.join(format!("ktrlr-image-directory-test-{}", std::process::id()));
        std::fs::create_dir_all(home.join("mods/probe/nested")).unwrap();
        std::fs::write(home.join("mods/probe/nested/icon.svg"), "svg").unwrap();
        for ignored in ["node_modules/pkg", ".git"] {
            std::fs::create_dir_all(home.join("mods/probe").join(ignored)).unwrap();
            std::fs::write(home.join("mods/probe").join(ignored).join("logo.svg"), "svg").unwrap();
        }
        let changed = vec![std::path::PathBuf::from("mods/probe")];
        // A repeated root and a covered child are walked once.
        let events = [changed[0].clone(), changed[0].clone(), "mods/probe/nested".into()];
        let paths = super::changed_asset_paths(&home, &events);
        assert!(paths.contains(&std::path::PathBuf::from("mods/probe/nested/icon.svg")));
        assert!(paths.contains(&changed[0]));
        assert!(!paths.iter().any(|p| p.to_string_lossy().contains("node_modules") || p.to_string_lossy().contains(".git")));
        assert_eq!(paths.iter().filter(|p| p.ends_with("icon.svg")).count(), 1);
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(super::changed_asset_paths(&home, &changed), changed);
    }

    #[test]
    fn asset_cache_keys_match_file_events_without_requiring_the_file() {
        use ktrlr_shell::AppAssets;
        let expected = AppAssets::cache_key("mods/probe/icon.svg");
        for alias in ["./mods/probe/icon.svg", "/mods/probe/icon.svg", "mods//probe/./icon.svg"] {
            assert_eq!(AppAssets::cache_key(alias), expected);
        }
        // Traversal remains invalid, rather than becoming a valid cache hit.
        assert_eq!(AppAssets::cache_key("mods/probe/../icon.svg").as_ref(), "mods/probe/../icon.svg");
        #[cfg(windows)]
        assert_eq!(AppAssets::cache_key(r"mods\probe\icon.svg"), expected);
    }

    #[test]
    fn svg_invalidation_removes_every_size_but_preserves_other_assets() {
        use gpui::{AtlasKey, DevicePixels, HeadlessAtlas, PlatformAtlas, RenderSvgParams, Size};
        let atlas = HeadlessAtlas::default();
        let key = |path: &str, size| AtlasKey::Svg(RenderSvgParams {
            path: path.to_owned().into(), size: Size::new(DevicePixels(size), DevicePixels(size)),
        });
        let keys = [key("icons/icon.svg", 16), key("icons/icon.svg", 32), key("icons/nested/icon.svg", 16), key("icons-other/icon.svg", 16), AtlasKey::Image(gpui::RenderImageParams { image_id: gpui::ImageId(1), frame_index: 0 })];
        let mut build = || Ok(Some((Size::new(DevicePixels(1), DevicePixels(1)), std::borrow::Cow::Borrowed(&[255u8][..]))));
        let tiles: Vec<_> = keys.iter().map(|key| atlas.get_or_insert_with(key.clone(), &mut build).unwrap().unwrap()).collect();
        atlas.remove_svg("icons");
        atlas.remove_svg("icons");
        for (index, key) in keys.iter().enumerate() {
            assert_eq!(atlas.contains(key), index >= 3);
            let tile = atlas.get_or_insert_with(key.clone(), &mut build).unwrap().unwrap();
            assert_eq!(tile == tiles[index], index >= 3);
        }
    }

    #[test]
    fn agent_commands_keep_arguments_out_of_shell_source() {
        let cmd = vec!["agent".to_owned(), "a 'quoted' task; $(not-a-command)\nnext line".to_owned(), "".to_owned()];
        for login in [false, true] {
            for sh in ["/bin/bash", "/bin/zsh", "/bin/sh", "/bin/dash", "/bin/fish"] {
                let run = super::unix_agent_argv(sh.into(), cmd.clone(), login);
                assert_eq!(run[0], sh);
                assert_eq!(run[1], if login { "-lic" } else { "-ic" });
                assert_eq!(run[3], sh);
                assert_eq!(run[4..], cmd);
                let expected = match (sh.ends_with("/fish"), login) {
                    (true, true) => "command $argv[2..]; exec $argv[1] -li",
                    (true, false) => "command $argv[2..]; exec $argv[1] -i",
                    (false, true) => "\"$@\"; exec \"$0\" -li",
                    (false, false) => "\"$@\"; exec \"$0\" -i",
                };
                assert_eq!(run[2], expected);
                // Whatever the wrapper, a pane shows the agent it runs, not the shell.
                let agent = super::unix_agent_argv(sh.into(), vec!["cursor-agent".into()], login);
                assert_eq!(crate::programs::of(None, &agent)["key"], "cursor", "{agent:?}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn other_shells_run_the_command_on_the_app_path_then_return_to_the_shell() {
        use std::os::unix::fs::PermissionsExt;
        let temp = if cfg!(target_os = "linux") { std::path::PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
        let dir = temp.join(format!("ktrlr-other-shell-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Stands in for nushell: it would fail on sh syntax, so it only records how it was started.
        let nu = dir.join("nu");
        std::fs::write(&nu, "#!/bin/sh\nprintf 'shell:%s\\n' \"$@\"\n").unwrap();
        std::fs::set_permissions(&nu, std::fs::Permissions::from_mode(0o755)).unwrap();
        let task = "a 'quoted' task; $(not-a-command)\nnext line";
        // `env` is found only on this PATH, not on the PATH the terminal starts with.
        let cmd = vec!["env".to_owned(), "printf".to_owned(), "[%s]\n".to_owned(), task.to_owned(), "".to_owned()];
        for login in [false, true] {
            let run = super::unix_agent_argv(nu.to_string_lossy().into(), cmd.clone(), login);
            let out = std::process::Command::new(&run[0]).args(&run[1..]).env("PATH", "/nonexistent").output().unwrap();
            assert_eq!(String::from_utf8(out.stdout).unwrap(), format!("[{task}]\n[]\nshell:-i\n"));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn early_launch_failures_show_exit_code_and_last_output_lines() {
        let mut record = serde_json::json!({"reason":"exited", "exit_code":127, "created_ms":1000, "finished_ms":3000});
        assert_eq!(super::launch_failure(&record, "old\none\ntwo\nthree\nfour\nfive\n\n").as_deref(), Some("Exit code 127\none\ntwo\nthree\nfour\nfive"));
        assert_eq!(super::launch_failure(&record, "").as_deref(), Some("Exit code 127"));
        record["exit_code"] = 0.into();
        assert!(super::launch_failure(&record, "").is_none());
        record["exit_code"] = 1.into();
        record["finished_ms"] = 3001.into();
        assert!(super::launch_failure(&record, "").is_none());
        record["finished_ms"] = 999.into();
        assert!(super::launch_failure(&record, "").is_none());
        record["finished_ms"] = 2000.into();
        record["reason"] = "killed".into();
        assert!(super::launch_failure(&record, "").is_none());
        assert!(super::launch_failure(&serde_json::Value::Null, "").is_none());
    }

    #[gpui::test]
    fn traffic_light_dividers_start_below_the_toolbar(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};
        let mut layout: crate::layout::Node = serde_json::from_str(include_str!("../defaults/layouts/main.json")).unwrap();
        let context = cx.add_empty_window();
        for (macos, titlebar, width, zoom, expected) in [
            (true, crate::layout::Titlebar::Layout, 44.0, 1.0, 46.0),
            (true, crate::layout::Titlebar::Layout, 90.0, 0.75, 46.0),
            (true, crate::layout::Titlebar::Layout, 60.0, 1.5, 0.0),
            (true, crate::layout::Titlebar::Layout, 60.0, 1.0, 46.0),
            (true, crate::layout::Titlebar::Layout, 76.0, 1.0, 46.0),
            (true, crate::layout::Titlebar::Layout, 268.0, 1.0, 0.0),
            (false, crate::layout::Titlebar::Layout, 44.0, 1.0, 0.0),
            (true, crate::layout::Titlebar::System, 44.0, 1.0, 0.0),
        ] {
            layout.titlebar = Some(titlebar);
            layout.children_mut().unwrap()[0].size = Some(crate::layout::Size::Px { px: width });
            let top = super::traffic_light_divider_inset(&layout, crate::layout::Axis::Row, 0, macos, zoom);
            assert_eq!(top, expected);
            let bounds = Rc::new(Cell::new(gpui::Bounds::default()));
            let observed = bounds.clone();
            context.draw(point(px(0.0), px(0.0)), size(px(1.0), px(100.0)), move |_, _| {
                div().size_full().relative().flex().items_center().justify_center().child(
                    super::separator_line(true, 1.0, gpui::rgb(0xffffff).into(), top).child(
                        gpui::canvas(move |bounds, _, _| observed.set(bounds), |_, _, _, _| {}).size_full()
                    )
                )
            });
            assert_eq!(bounds.get().origin.y, px(expected));
            assert_eq!(bounds.get().size.height, px(100.0 - expected));
        }
        layout.traffic_lights = None;
        assert_eq!(super::traffic_light_divider_inset(&layout, crate::layout::Axis::Row, 0, true, 1.0), 0.0);
    }

    #[gpui::test]
    fn fitted_popups_use_their_rendered_size_at_the_window_edge(cx: &mut TestAppContext) {
        struct Popup {
            height: f32,
            edge: bool,
        }
        impl Render for Popup {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let viewport = window.viewport_size();
                let at = if self.edge {
                    point(viewport.width - px(40.0), viewport.height - px(40.0))
                } else {
                    point(px(100.0), px(200.0))
                };
                div().size_full().child(super::position_popup(
                    at,
                    None,
                    div()
                        .id("popup")
                        .debug_selector(|| "popup".into())
                        .w(px(220.0))
                        .max_h(viewport.height * 0.85)
                        .child(div().h(px(self.height))),
                ))
            }
        }
        let (view, cx) = cx.add_window_view(|_, _| Popup { height: 72.0, edge: false });
        for (height, edge) in [(72.0, false), (72.0, true), (300.0, true)] {
            view.update(cx, |view, cx| {
                view.height = height;
                view.edge = edge;
                cx.notify();
            });
            cx.run_until_parked();
            let bounds = cx.debug_bounds("popup").unwrap();
            assert_eq!(bounds.size, size(px(220.0), px(height)));
            if edge {
                let viewport = cx.update(|window, _| window.viewport_size());
                assert_eq!(bounds.bottom_right(), point(viewport.width - px(8.0), viewport.height - px(8.0)));
            } else {
                assert_eq!(bounds.origin, point(px(100.0), px(200.0)));
            }
        }
    }

    #[test]
    fn terminal_menu_is_a_root_layout_choice_that_roundtrips() {
        let mut root = super::default_layout("main");
        assert_eq!(root.terminal_menu, None);
        assert!(serde_json::to_value(&root).unwrap().get("terminal_menu").is_none());
        root.terminal_menu = Some("personal-menu".into());
        let restored: super::Node = serde_json::from_value(serde_json::to_value(&root).unwrap()).unwrap();
        assert_eq!(restored.terminal_menu.as_deref(), Some("personal-menu"));
    }

    /// Runs `window::tests::<name>` alone in a test process of its own, on a
    /// fresh app home: a window takes process-wide things (the app home, the
    /// mods' request channel) that tests beside it would otherwise share.
    fn in_own_process(name: &str) {
        in_own_process_with(name, &[]);
    }

    fn in_own_process_with(name: &str, env: &[(&str, &str)]) {
        let home = crate::test_tmp().join(format!("ktrlr-window-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("window::tests::{name}"), "--nocapture", "--test-threads=1"])
            .env("KTRLR_APP_HOME", &home)
            .env("KTRLR_TEST_WINDOW", name)
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_relaunch_does_not_stop_layout_saves() {
        in_own_process_with("failed_relaunch", &[("PATH", "/no-relaunch-helper")]);
    }

    #[cfg(unix)]
    #[gpui::test]
    fn failed_relaunch(cx: &mut gpui::TestAppContext) {
        if !running_alone("failed_relaunch") { return; }
        let (view, cx) = open_heavy(cx, 0);
        cx.update(|window, cx| view.update(cx, |this, cx| {
            let reply = this.run_as("app.restart", serde_json::json!({}), false, window, cx);
            assert!(reply["error"].as_str().unwrap().contains("cannot restart"));
            assert!(!this.draining);
            assert!(!super::QUITTING.load(std::sync::atomic::Ordering::SeqCst));
        }));
    }

    /// In the process `in_own_process` started for `name`: whether to go on.
    fn running_alone(name: &str) -> bool {
        std::env::var("KTRLR_TEST_WINDOW").as_deref() == Ok(name)
    }

    /// The window on a core that's never there (`Core::offline`), showing
    /// `layout` with `mod_name` (its `main.js`) in the home, past the first-run
    /// welcome (it lists machines through the core). No other mods: the
    /// shipped ones run programs on threads of their own, which the test
    /// executor refuses.
    fn open_window<'a>(cx: &'a mut gpui::TestAppContext, mod_name: &str, main_js: &str, layout: serde_json::Value) -> (gpui::Entity<super::AppWindow>, &'a mut gpui::VisualTestContext) {
        open_window_on(cx, core_client::Core::offline(), mod_name, main_js, layout)
    }

    /// `open_window` on another core, such as `Core::scripted`.
    fn open_window_on<'a>(cx: &'a mut gpui::TestAppContext, core: std::sync::Arc<core_client::Core>, mod_name: &str, main_js: &str, layout: serde_json::Value) -> (gpui::Entity<super::AppWindow>, &'a mut gpui::VisualTestContext) {
        use serde_json::json;
        let home = crate::mods::app_dir();
        crate::mods::write_workspace().unwrap();
        let folder = home.join("mods").join(mod_name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mod.json"), r#"{ "place": "none" }"#).unwrap();
        std::fs::write(folder.join("main.js"), main_js).unwrap();
        std::fs::create_dir_all(home.join("layouts")).unwrap();
        std::fs::write(home.join("layouts/test.json"), layout.to_string()).unwrap();
        cx.update(crate::mods::init);
        let requests = crate::mods::install_policy();
        crate::mods::set_shared("layout".into(), json!("test"));
        crate::mods::set_shared("frame.welcomed".into(), json!("test"));
        let (view, cx) = cx.add_window_view(|window, cx| super::AppWindow::with_file_events(core, requests, Some(crate::files::FileEvents::for_test(home.clone())), window, cx));
        assert_eq!(view.update(cx, |this, _| this.layout_name.clone()), "test");
        (view, cx)
    }

    #[test]
    fn a_page_tab_renames_from_a_double_click_or_its_menu() {
        in_own_process("page_tab_rename");
    }

    /// hc-d14u9syx: every way to rename a page tab ends with the typed name.
    /// The menu's Rename opened the field from the page bar's render, where
    /// the input cannot take the keyboard: it showed and never got the keys.
    #[gpui::test]
    fn page_tab_rename(cx: &mut gpui::TestAppContext) {
        use gpui::{MouseButton, MouseDownEvent, MouseUpEvent};
        use serde_json::json;
        if !running_alone("page_tab_rename") { return; }
        // As the shipped Code layout: the bar is the title bar and moves the window.
        let layout = json!({ "id":"root", "type":"column", "titlebar":"none", "traffic_lights":[16, 13], "children":[
            {"id":"topbar","type":"row","size":{"px":40},"window_drag":true,"children":[
                {"id":"page-tabs","type":"block","window_drag":true,"content":{"mod":"page-bar"}}
            ]},
            {"id":"main","type":"block","content":{"tab":"active"}}
        ] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout.clone());
        fn draw(cx: &mut gpui::VisualTestContext) {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    window.simulate_next_frame(cx);
                    window.draw(cx).clear(cx);
                });
            }
            cx.run_until_parked();
        }
        cx.update(|window, cx| {
            window.activate_window();
            view.update(cx, |this, cx| {
                this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
                this.live.insert("t1".into(), json!({ "address": "t1" }));
                this.sync(window, cx);
            });
        });
        let tabs = || crate::pages::load(&crate::pages::kinds());
        let id = tabs().active.clone().expect("a page tab");
        let name = |id: &str| tabs().get(id).and_then(|t| t.name.clone());
        draw(cx);
        // Mod elements carry no debug selector: the first tab sits after the
        // traffic lights (16 + 84 px), the sidebar, back and forward buttons
        // (3 x 28 px) and the tab strip's 8 px.
        let first_tab = gpui::point(gpui::px(230.0), gpui::px(20.0));
        let double_click = |cx: &mut gpui::VisualTestContext| {
            for click_count in [1, 2] {
                cx.simulate_event(MouseDownEvent { button: MouseButton::Left, position: first_tab, modifiers: Default::default(), click_count, first_mouse: false });
                cx.simulate_event(MouseUpEvent { button: MouseButton::Left, position: first_tab, modifiers: Default::default(), click_count });
                draw(cx);
            }
        };
        let type_name = |cx: &mut gpui::VisualTestContext, text: &str| {
            cx.simulate_input(text);
            cx.simulate_keystrokes("enter");
            draw(cx);
        };

        double_click(cx);
        assert_eq!(view.update(cx, |this, _| this.drag_from), None, "a press on a tab is the tab's, not the title bar's");
        assert_eq!(view.update(cx, |this, _| this.title_double_clicks), 0, "a double-click on a tab does not zoom");
        type_name(cx, "logs");

        // t-tsexfglq: the page-tabs block and its topbar row both drag the window; one
        // double-click on the bar's empty space zooms once, or the window bounces back.
        let bar = view.update(cx, |this, _| this.bounds.borrow()["page-tabs"]);
        let empty = gpui::point(bar.origin.x + bar.size.width * 0.6, gpui::px(20.0));
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent { button: MouseButton::Left, position: empty, modifiers: Default::default(), click_count, first_mouse: false });
            cx.simulate_event(MouseUpEvent { button: MouseButton::Left, position: empty, modifiers: Default::default(), click_count });
            draw(cx);
        }
        assert_eq!(view.update(cx, |this, _| this.title_double_clicks), 1, "one double-click on the bar zooms once");
        assert_eq!(name(&id).as_deref(), Some("logs"), "a double-click opens the field and Enter saves");

        cx.simulate_event(MouseDownEvent { button: MouseButton::Right, position: first_tab, modifiers: Default::default(), click_count: 1, first_mouse: false });
        cx.simulate_event(MouseUpEvent { button: MouseButton::Right, position: first_tab, modifiers: Default::default(), click_count: 1 });
        draw(cx);
        assert!(view.update(cx, |this, _| !this.overlays.is_empty()), "the tab's menu opened");
        // Rename is the menu's first row.
        cx.simulate_keystrokes("enter");
        draw(cx);
        type_name(cx, "api");
        assert_eq!(name(&id).as_deref(), Some("api"), "the menu's Rename opens the same field");

        // The first click shows the page, which loads its own layout and page bar.
        let mut other = layout;
        other["page"] = json!({ "title": "Other" });
        std::fs::write(crate::mods::app_dir().join("layouts/other.json"), other.to_string()).unwrap();
        view.update_in(cx, |this, window, cx| this.run("page.open", json!({ "kind": "other" }), window, cx));
        draw(cx);
        assert_ne!(tabs().active.as_deref(), Some(id.as_str()));
        double_click(cx);
        type_name(cx, "web");
        assert_eq!(name(&id).as_deref(), Some("web"), "a tab not shown renames too");
    }

    #[test]
    fn each_page_shows_and_keeps_its_own_space() {
        in_own_process("page_spaces");
    }

    /// hc-h79awjoi: a second page shows neither Code's session nor a form opened from Code, a form
    /// opened on Chats stays on Chats, and each page gets its session back.
    #[gpui::test]
    fn page_spaces(cx: &mut gpui::TestAppContext) {
        use crate::sessions::tree::NodeId;
        use serde_json::json;
        if !running_alone("page_spaces") { return; }
        let page = |title: &str, side: serde_json::Value| json!({ "id":"root", "type":"row", "page": { "title": title }, "children":[
            {"id":"side","type":"block","size":{"px":200},"content": side},
            {"id":"main","type":"block","content":{"tab":"active"}}
        ] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", page("Test", json!({"view":"sessions"})));
        let layouts = crate::mods::app_dir().join("layouts");
        std::fs::write(layouts.join("code.json"), page("Code", json!({"view":"sessions"})).to_string()).unwrap();
        std::fs::write(layouts.join("notes.json"), page("Notes", json!({"view":"chats"})).to_string()).unwrap();
        crate::daemon::set_sessions_for_test(vec![
            json!({"id": "s-1", "name": "app", "kind": "code", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []}),
            json!({"id": "c-1", "name": "dns", "kind": "chat", "workspace": "local/workspace/homelab", "state": "active", "path": "/ws", "terminals": []}),
        ]);
        crate::daemon::set_workspaces_for_test(vec![json!({"id": "local/workspace/homelab", "machine": "local", "name": "homelab", "key": "homelab"})]);
        view.update_in(cx, |this, window, cx| {
            this.documents.entry(String::new()).or_default().available = true;
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.live.insert("t1".into(), json!({ "address": "t1" }));
            this.switch_layout(Some("code"), window, cx);
        });
        let page_tab = |kind: &str| crate::pages::load(&crate::pages::kinds()).open.iter().find(|t| t.kind == kind).map(|t| t.id.clone()).unwrap_or_else(|| panic!("a {kind} page tab"));

        view.update_in(cx, |this, window, cx| { this.switch_layout(Some("notes"), window, cx); });
        view.update(cx, |this, _| {
            assert_ne!(this.model.active.as_deref(), Some("s-1"), "Notes does not show Code's session");
            assert_eq!(this.model.focused_pane(), None, "the keyboard is not in Code's terminal");
        });
        view.update_in(cx, |this, window, cx| this.switch_layout(Some("code"), window, cx));
        view.update(cx, |this, _| {
            assert_eq!(this.model.active.as_deref(), Some("s-1"), "Code gets its session back");
            assert_eq!(this.model.focused_pane().as_deref(), Some("pa"));
        });

        view.update_in(cx, |this, window, cx| this.switch_layout(Some("notes"), window, cx));
        let notes = crate::model::page_space(&page_tab("notes"));
        let made = view.update_in(cx, |this, window, cx| this.run_as("workspace.new", json!({ "machine": "local" }), false, window, cx));
        assert_eq!(made["space"].as_str(), Some(notes.as_str()), "{made}");
        view.update(cx, |this, _| assert_eq!(this.model.active.as_deref(), Some(notes.as_str())));
        view.update_in(cx, |this, window, cx| this.switch_layout(Some("code"), window, cx));
        view.update(cx, |this, _| {
            assert_eq!(this.model.active.as_deref(), Some("s-1"), "the form is not shown in Code");
            assert!(this.model.space(&notes).is_some(), "the form waits on its page");
        });
        view.update_in(cx, |this, window, cx| this.switch_layout(Some("notes"), window, cx));
        view.update(cx, |this, _| assert_eq!(this.model.active.as_deref(), Some(notes.as_str()), "Notes shows its form again"));

        view.update(cx, |this, cx| {
            assert!(this.plain_terminal_tags().is_empty(), "a page space is not a terminal");
            let ids: Vec<_> = this.session_tree.rows(&this.sessions(cx)).into_iter().map(|r| r.id).chain(this.chats_tree_rows(cx).1.into_iter().map(|r| r.id)).collect();
            assert!(ids.iter().all(|id| !matches!(id, NodeId::Session(s) if crate::model::is_page_space(s))), "{ids:?}");
        });

        let notes_id = page_tab("notes");
        view.update_in(cx, |this, window, cx| this.run("page.close", json!({ "id": notes_id }), window, cx));
        view.update(cx, |this, _| assert!(this.model.space(&notes).is_none(), "closing the page ends its space"));

        // The Chats page is gone: asking for it shows the Code tab that is open.
        view.update_in(cx, |this, window, cx| this.run("page.open", json!({ "kind": "chats" }), window, cx));
        let tabs = crate::pages::load(&crate::pages::kinds());
        assert_eq!(tabs.active_tab().map(|t| t.kind.as_str()), Some("code"));
        assert_eq!(tabs.open.iter().filter(|t| t.kind == "code").count(), 1, "no second Code tab");
        let code_tab = page_tab("code");

        // hc-s58dmpcr: page.open of a kind with a tab open shows that tab; only `new` adds one.
        view.update_in(cx, |this, window, cx| this.switch_layout(Some("notes"), window, cx));
        view.update_in(cx, |this, window, cx| this.run("page.open", json!({ "kind": "code" }), window, cx));
        let tabs = crate::pages::load(&crate::pages::kinds());
        assert_eq!(tabs.active_tab().map(|t| t.kind.as_str()), Some("code"));
        assert_eq!(tabs.open.iter().filter(|t| t.kind == "code").count(), 1, "page.open shows the Code tab that is open");
        view.update_in(cx, |this, window, cx| this.run("page.open", json!({ "kind": "code", "new": true }), window, cx));
        let tabs = crate::pages::load(&crate::pages::kinds());
        assert_eq!(tabs.open.iter().filter(|t| t.kind == "code").count(), 2, "new: true opens a second Code tab");
        assert_ne!(tabs.active.as_deref(), Some(code_tab.as_str()), "and shows it");
        view.update_in(cx, |this, window, cx| this.run("page.open", json!({ "kind": "chats", "new": true }), window, cx));
        assert_eq!(crate::pages::load(&crate::pages::kinds()).open.iter().filter(|t| t.kind == "code").count(), 2, "a retired kind never adds a tab");
    }

    #[test]
    fn page_fits_by_kind() {
        use super::page_fits;
        let page = crate::model::page_space("tasks");
        assert!(page_fits("code", "code", "s-1"));
        assert!(page_fits("code", "code", "terminals"));
        assert!(!page_fits("code", "code", &page), "another page's space");
        assert!(!page_fits("tasks", "tasks", "s-1"));
        assert!(page_fits("tasks", "tasks", &page));
    }

    #[test]
    fn a_long_sessions_tree_builds_only_the_rows_near_its_viewport() {
        in_own_process_with("sidebar_rows_window", &[("KTRLR_APP_NO_SOUND", "1")]);
    }

    /// t-ktxrnz9k: with 100 sessions the tree builds the rows in view and a
    /// viewport either side, not all 300+, and the spacers keep every row where
    /// it would be. `row_window::row_height` must match the rows drawn.
    #[gpui::test]
    fn sidebar_rows_window(cx: &mut gpui::TestAppContext) {
        use gpui::{point, px};
        use serde_json::json;
        if !running_alone("sidebar_rows_window") {
            return;
        }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","size":{"px":300},"content":{"view":"sessions"}},{"id":"rest","type":"block","content":{"view":"pinned"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test((0..100).map(|i| json!({"id": format!("s-{i}"), "name": format!("session {i}"), "state": "active", "path": format!("/r/app{i}"),
            "repo": format!("org/repo{}", i % 5), "machine": "local", "terminals": [{"name": "agent", "role": "agent", "address": format!("t{i}a")}, {"name": "shell", "role": "shell", "address": format!("t{i}b")}]})).collect());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        draw(cx);
        draw(cx);
        let rows = view.update(cx, |this, cx| this.session_tree.rows(&this.tree_sessions(cx)));
        let bounds = |cx: &mut gpui::VisualTestContext, row: &crate::sessions::tree::Row| cx.debug_bounds(Box::leak(format!("sessions-row-{}", row.id.key()).into_boxed_str()));
        let built = |cx: &mut gpui::VisualTestContext| rows.iter().enumerate().filter(|(_, r)| bounds(cx, r).is_some()).map(|(i, _)| i).collect::<Vec<_>>();
        let at_top = built(cx);
        assert!(rows.len() > 300, "groups, sessions and their terminals: {}", rows.len());
        assert!(!at_top.is_empty() && at_top.len() < rows.len() / 3, "{} of {} rows built", at_top.len(), rows.len());
        assert_eq!(at_top, (0..at_top.len()).collect::<Vec<_>>(), "the first rows, in one run");

        let zoom = crate::settings::zoom();
        for pair in at_top.windows(2) {
            let (a, b) = (bounds(cx, &rows[pair[0]]).unwrap(), bounds(cx, &rows[pair[1]]).unwrap());
            let step = f32::from(b.bottom() - a.bottom());
            let want = super::row_window::row_height(&rows[pair[1]]) * zoom;
            assert!((step - want).abs() < 0.5, "row {} ({:?}) is {step} px, row_height says {want}", pair[1], rows[pair[1]].id);
        }

        view.update(cx, |this, _| this.sessions_scroll.set_offset(point(px(0.), px(-1_000_000.))));
        draw(cx);
        draw(cx);
        draw(cx);
        let at_bottom = built(cx);
        assert!(at_bottom.contains(&(rows.len() - 1)), "scrolled to the end, the last row is built");
        assert!(!at_bottom.contains(&0) && at_bottom.len() < rows.len() / 3, "and the first is not: {at_bottom:?}");
    }

    #[test]
    fn tree_rows_rename_in_place_and_close_like_their_tabs() {
        in_own_process("tree_rename_close");
    }

    /// Hayden: rows and tabs act alike. A double-click renames a terminal
    /// in place (its tab, so tab and row share the name), Esc keeps the old
    /// name, and the row's X closes it.
    #[gpui::test]
    fn tree_rename_close(cx: &mut gpui::TestAppContext) {
        use gpui::{MouseButton, MouseDownEvent, MouseUpEvent};
        use serde_json::json;
        if !running_alone("tree_rename_close") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.model.space_mut("s-1").unwrap().tabs.push(crate::model::Tab::new("b", "", "pb", "t2"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
        });
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app",
            "terminals": [{"name": "one", "role": "shell", "address": "t1"}, {"name": "two", "role": "shell", "address": "t2"}]})]);
        fn draw(cx: &mut gpui::VisualTestContext) {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        fn double_click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
            draw(cx);
            let position = cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector:?}")).center();
            for click_count in [1, 2] {
                cx.simulate_event(MouseDownEvent { button: MouseButton::Left, position, modifiers: Default::default(), click_count, first_mouse: false });
                cx.simulate_event(MouseUpEvent { button: MouseButton::Left, position, modifiers: Default::default(), click_count });
            }
            cx.run_until_parked();
        }
        let tab_name = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, id: &str| view.update(cx, |this, _| this.model.tab(id).map(|t| t.name.clone()));

        double_click(cx, "sessions-row-t\0pa");
        assert!(view.update(cx, |this, _| this.tree_rename.is_some()), "a double-click opens the field");
        cx.simulate_input("logs");
        cx.simulate_keystrokes("enter");
        assert_eq!(tab_name(&view, cx, "a").as_deref(), Some("logs"), "a terminal alone in its tab renames the tab");
        assert!(view.update(cx, |this, _| this.tree_rename.is_none()));

        double_click(cx, "sessions-row-t\0pb");
        cx.simulate_input("nope");
        cx.simulate_keystrokes("escape");
        assert_eq!(tab_name(&view, cx, "b").as_deref(), Some(""), "Esc keeps the old name");
        assert!(view.update(cx, |this, _| this.tree_rename.is_none()));

        double_click(cx, "sessions-row-t\0pb");
        cx.simulate_input("api");
        draw(cx);
        let elsewhere = cx.debug_bounds("sessions-row-t\0pa").expect("row pa").center();
        cx.simulate_click(elsewhere, Default::default());
        draw(cx);
        cx.run_until_parked();
        assert_eq!(tab_name(&view, cx, "b").as_deref(), Some("api"), "a click elsewhere saves, as in Hive");
        assert!(view.update(cx, |this, _| this.tree_rename.is_none()));

        draw(cx);
        assert!(cx.debug_bounds("sessions-add-s\0s-1").is_some() && cx.debug_bounds("sessions-more-s\0s-1").is_some(), "a session row has + and ⋮");
        assert!(cx.debug_bounds("sessions-close-s\0s-1").is_none(), "a session's Recycle lives in its ⋮ menu, not an X");
        assert!(cx.debug_bounds("sessions-more-t\0pb").is_some(), "every row with a menu has ⋮");
        let more = cx.debug_bounds("sessions-more-s\0s-1").unwrap();
        cx.simulate_click(more.center(), Default::default());
        cx.run_until_parked();
        let menu = view.update(cx, |this, _| this.overlays.last().map(|o| (o.anchor, o.slot.clone())));
        assert_eq!(menu.as_ref().map(|m| m.0), Some(Some(more)), "⋮ hangs its menu from the button: {menu:?}");
        view.update_in(cx, |this, window, cx| this.run_as("overlay.close", json!({}), false, window, cx));
        draw(cx);
        let close = cx.debug_bounds("sessions-close-t\0pb").expect("the row has an X").center();
        cx.simulate_click(close, Default::default());
        cx.run_until_parked();
        assert_eq!(tab_name(&view, cx, "b"), None, "the X closes the terminal and its tab");
        assert_eq!(tab_name(&view, cx, "a").as_deref(), Some("logs"));
    }

    #[test]
    fn dragging_a_tree_terminal_moves_its_tab() {
        in_own_process("tree_drag");
    }

    /// Hayden: the sidebar and the tabs are one list. Dragging a terminal
    /// row above another moves its tab there, so the tab bar follows.
    #[gpui::test]
    fn tree_drag(cx: &mut gpui::TestAppContext) {
        use gpui::MouseButton;
        use serde_json::json;
        if !running_alone("tree_drag") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.model.space_mut("s-1").unwrap().tabs.push(crate::model::Tab::new("b", "", "pb", "t2"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
        });
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app",
            "terminals": [{"name": "one", "role": "shell", "address": "t1"}, {"name": "two", "role": "shell", "address": "t2"}]})]);
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let from = cx.debug_bounds("sessions-row-t\0pb").expect("row pb").center();
        let to = cx.debug_bounds("sessions-row-t\0pa").expect("row pa").center();
        cx.simulate_mouse_down(from, MouseButton::Left, Default::default());
        cx.simulate_mouse_move(gpui::point(from.x, from.y - gpui::px(4.0)), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let (row, held) = (cx.debug_bounds("sessions-row-t\0pb").unwrap(), cx.debug_bounds("sessions-drag").expect("a drag preview"));
        assert_eq!(held.size, row.size, "the row in hand is the whole row (ui::lifted_row), not a chip");
        cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
        cx.run_until_parked();
        let order = view.update(cx, |this, _| this.model.space("s-1").unwrap().tabs.iter().map(|t| t.id.clone()).collect::<Vec<_>>());
        assert_eq!(order, ["b", "a"], "the dragged terminal's tab moved above the other");
    }

    #[test]
    fn a_session_label_never_clips_its_start() {
        in_own_process("label_start");
    }

    /// Hayden saw "hive-1" drawn as "ive-1". A label starts where its row's
    /// text starts, before, during and after a rename, and a long one ends in
    /// an ellipsis inside the row.
    #[gpui::test]
    fn label_start(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("label_start") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","size":{"px":220},"content":{"view":"sessions"}}, {"id":"rest","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "hive-1", "/r/hive", crate::model::Tab::new("a", "", "pa", "t1"));
            this.model.add_space("s-2", "a-session-name-far-too-long-for-any-sidebar-at-all", "/r/hive", crate::model::Tab::new("b", "", "pb", "t2"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
        });
        crate::daemon::set_sessions_for_test(vec![
            json!({"id": "s-1", "name": "hive-1", "state": "active", "path": "/r/hive", "repo": "colonyops/hive", "terminals": []}),
            json!({"id": "s-2", "name": "a-session-name-far-too-long-for-any-sidebar-at-all", "state": "active", "path": "/r/hive", "repo": "colonyops/hive", "terminals": []}),
        ]);
        cx.run_until_parked();
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
        let start = |cx: &mut gpui::VisualTestContext, key: &str| {
            let name = |kind: &str| -> &'static str { Box::leak(format!("sessions-{kind}-{key}").into_boxed_str()) };
            let (label, row) = (cx.debug_bounds(name("label")).expect("label"), cx.debug_bounds(name("row")).expect("row"));
            (label.left() - row.left(), row.right() - label.right())
        };
        draw(cx);
        let (before, _) = start(cx, "s\0s-1");
        assert!(before > gpui::px(0.0), "the label starts inside its row: {before:?}");
        let (long, room) = start(cx, "s\0s-2");
        assert_eq!(long, before, "a long name starts where a short one does");
        assert!(room >= gpui::px(0.0), "a long name ends inside its row, in an ellipsis");
        let row = view.update(cx, |this, cx| this.session_tree.rows(&this.sessions(cx)).into_iter().find(|r| r.label == "hive-1").expect("row"));
        view.update_in(cx, |this, window, cx| this.start_tree_rename(&row, super::session_tree::Place::Tree, window, cx));
        draw(cx);
        draw(cx);
        let input = view.update(cx, |this, _| this.tree_rename.as_ref().map(|r| r.input.clone()).expect("renaming"));
        assert_eq!(input.read_with(cx, |i, _| i.scroll_offset().x), gpui::px(0.0), "the field shows its first letter");
        let (text, field) = (cx.debug_bounds("inline-edit-text").unwrap(), cx.debug_bounds("inline-edit-field").unwrap());
        // gpui-kit's input scrolls once text + 10 px passes its width: that hid the "h".
        assert!(field.size.width >= text.size.width + gpui::px(12.0), "the field has room past its text: {text:?} {field:?}");
        assert_eq!(start(cx, "s\0s-1").0, before, "the field sits where the label was");
        view.update_in(cx, |this, window, cx| this.finish_tree_rename(false, window, cx));
        draw(cx);
        assert_eq!(start(cx, "s\0s-1").0, before, "after the rename the label starts where it did");
    }

    #[test]
    fn tabs_join_into_splits_and_panes_detach_into_tabs() {
        in_own_process("tab_join");
    }

    /// Composable panes, slice 2: a tab pulled off the tab bar and dropped on
    /// a pane's edge joins that tab; a pane dropped on the tab bar becomes a
    /// tab of its own.
    #[gpui::test]
    fn tab_join(cx: &mut gpui::TestAppContext) {
        use gpui::MouseButton;
        use serde_json::json;
        if !running_alone("tab_join") { return; }
        let layout = json!({ "id":"root", "type":"column", "children":[
            {"id":"bar","type":"block","size":{"px":32},"content":{"mod":"session-tabs"}},
            {"id":"main","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "session-tabs", "export default class X {}", layout);
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("sp", "", "/", crate::model::Tab::new("a", "", "pa", "t1"));
            this.model.add_tab("sp", crate::model::Tab::new("b", "", "pb", "t2"));
            this.model.select_tab("a");
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
        });
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
        draw(cx);
        let pane = view.update(cx, |this, _| this.bounds.borrow().get("pa").copied()).expect("pane a drawn");
        let edge = gpui::point(pane.right() - gpui::px(5.0), pane.center().y);
        // The bar hands tab b over; the window carries it to a's right edge.
        view.update_in(cx, |this, window, cx| { this.run_as("tab.drag", json!({ "id": "b" }), false, window, cx); });
        cx.simulate_mouse_move(edge, MouseButton::Left, Default::default());
        draw(cx);
        cx.simulate_mouse_up(edge, MouseButton::Left, Default::default());
        cx.run_until_parked();
        view.update(cx, |this, _| {
            assert!(this.model.tab("b").is_none(), "the dragged tab joined");
            let panes: Vec<String> = this.model.tab("a").unwrap().root.panes().iter().map(|n| n.id.clone()).collect();
            assert_eq!(panes, ["pa", "pb"], "beside a, on its right");
        });
        // And back out: pb's grip onto the tab bar.
        draw(cx);
        let bar = view.update(cx, |this, _| this.bounds.borrow().get("bar").copied()).expect("bar drawn");
        let pb = view.update(cx, |this, _| this.bounds.borrow().get("pb").copied()).unwrap();
        view.update(cx, |this, cx| this.pane_press("pb", pb.center(), cx));
        cx.simulate_mouse_move(gpui::point(pb.center().x, pb.center().y - gpui::px(10.0)), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(bar.center(), MouseButton::Left, Default::default());
        draw(cx);
        cx.simulate_mouse_up(bar.center(), MouseButton::Left, Default::default());
        cx.run_until_parked();
        view.update(cx, |this, _| {
            let tabs: Vec<Vec<String>> = this.model.space("sp").unwrap().tabs.iter().map(|t| t.root.panes().iter().map(|n| n.id.clone()).collect()).collect();
            assert_eq!(tabs, [vec!["pa".to_owned()], vec!["pb".to_owned()]], "pb is a tab again, after a");
        });
        // The commands do the same without a pointer.
        view.update_in(cx, |this, window, cx| {
            let tab = this.model.space("sp").unwrap().tabs[1].id.clone();
            assert!(this.run_as("tab.join", json!({ "id": tab, "target": "pa", "edge": "bottom" }), false, window, cx).get("error").is_none());
            assert_eq!(this.model.space("sp").unwrap().tabs.len(), 1);
            let out = this.run_as("pane.detach", json!({ "pane": "pa" }), false, window, cx);
            assert!(out["tab"].is_string(), "{out}");
            assert!(this.run_as("tab.join", json!({ "id": "a", "target": "pa", "edge": "middle" }), false, window, cx)["error"].is_string());
        });
    }

    #[test]
    fn a_tab_dragged_off_the_shipped_tab_bar_joins_a_split() {
        in_own_process("tab_drag_from_bar");
    }

    /// hc-biyb7zql: the shipped session-tabs bar hands a tab pulled down off
    /// it to the window, which drops it beside a pane: a tab in the
    /// background, the tab on screen (its neighbor shows for the drag, and it
    /// comes back when nothing takes it), and a view tab alike.
    #[gpui::test]
    fn tab_drag_from_bar(cx: &mut gpui::TestAppContext) {
        use gpui::MouseButton;
        use serde_json::json;
        if !running_alone("tab_drag_from_bar") { return; }
        let layout = json!({ "id":"root", "type":"column", "children":[
            {"id":"bar","type":"block","size":{"px":40},"content":{"mod":"session-tabs"}},
            {"id":"main","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("sp", "", "/", crate::model::Tab::new("a", "", "pa", "t1"));
            this.model.add_tab("sp", crate::model::Tab::new("b", "", "pb", "t2"));
            this.model.select_tab("a");
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update(|window, cx| { window.simulate_next_frame(cx); window.draw(cx).clear(cx); });
            }
            cx.run_until_parked();
        };
        draw(cx);
        let bar = view.update(cx, |this, _| this.bounds.borrow().get("bar").copied()).expect("bar drawn");
        let pane = view.update(cx, |this, _| this.bounds.borrow().get("pa").copied()).expect("pane a drawn");
        // Mod elements carry no debug selector: find a tab by pulling from
        // points along the bar until the window holds it, then let go with Escape.
        let find = |cx: &mut gpui::VisualTestContext, tab: &str| {
            for x in (14..600).step_by(12) {
                let at = gpui::point(bar.origin.x + gpui::px(x as f32), bar.center().y);
                cx.simulate_mouse_down(at, MouseButton::Left, Default::default());
                cx.simulate_mouse_move(gpui::point(at.x, at.y + gpui::px(40.0)), MouseButton::Left, Default::default());
                draw(cx);
                let held = view.update(cx, |this, _| this.pane_drag_for_test());
                cx.simulate_keystrokes("escape");
                cx.simulate_mouse_up(at, MouseButton::Left, Default::default());
                draw(cx);
                if held.is_some_and(|h| h.starts_with(&format!("tab={tab} "))) {
                    return at;
                }
            }
            panic!("no tab {tab} on the bar");
        };
        let shown = |cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.model.active_tab().map(|t| t.id.clone()));
        let pull = |cx: &mut gpui::VisualTestContext, from: gpui::Point<gpui::Pixels>, to: gpui::Point<gpui::Pixels>| {
            cx.simulate_mouse_down(from, MouseButton::Left, Default::default());
            for dy in [10.0, 40.0, 80.0] {
                cx.simulate_mouse_move(gpui::point(from.x, from.y + gpui::px(dy)), MouseButton::Left, Default::default());
                draw(cx);
            }
            cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
            draw(cx);
        };
        let right_edge = |p: gpui::Bounds<gpui::Pixels>| gpui::point(p.right() - gpui::px(5.0), p.center().y);
        let panes = |cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.model.space("sp").unwrap().tabs.iter().map(|t| t.root.panes().iter().map(|n| n.id.clone()).collect::<Vec<_>>()).collect::<Vec<_>>());

        // A tab in the background, onto the shown tab's pane.
        let b = find(cx, "b");
        pull(cx, b, right_edge(pane));
        cx.simulate_mouse_up(right_edge(pane), MouseButton::Left, Default::default());
        draw(cx);
        assert_eq!(panes(cx), [vec!["pa".to_owned(), "pb".to_owned()]], "b joined a, on its right");

        // The tab on screen: pb back out to a tab of its own, shown.
        view.update_in(cx, |this, window, cx| {
            assert!(this.run_as("pane.detach", json!({ "pane": "pb" }), false, window, cx)["tab"].is_string());
            let b = this.model.space("sp").unwrap().tabs[1].id.clone();
            this.model.select_tab(&b);
            this.sync(window, cx);
        });
        draw(cx);
        let b_id = shown(cx).unwrap();
        // Dropped nowhere, it is shown again.
        let at = find(cx, &b_id);
        pull(cx, at, gpui::point(bar.center().x, bar.bottom() + gpui::px(4.0)));
        assert_eq!(shown(cx).as_deref(), Some("a"), "while b is in hand, a is shown to drop beside");
        cx.simulate_mouse_up(bar.center(), MouseButton::Left, Default::default());
        draw(cx);
        assert_eq!(shown(cx), Some(b_id.clone()), "a drag that lands nowhere shows b again");
        assert_eq!(panes(cx).len(), 2);
        // Dropped on a's left edge, it joins a there.
        pull(cx, at, gpui::point(bar.center().x, bar.bottom() + gpui::px(4.0)));
        let pa = view.update(cx, |this, _| this.bounds.borrow().get("pa").copied()).expect("a's pane drawn while b is in hand");
        cx.simulate_mouse_move(gpui::point(pa.left() + gpui::px(5.0), pa.center().y), MouseButton::Left, Default::default());
        draw(cx);
        cx.simulate_mouse_up(gpui::point(pa.left() + gpui::px(5.0), pa.center().y), MouseButton::Left, Default::default());
        draw(cx);
        assert_eq!(panes(cx), [vec!["pb".to_owned(), "pa".to_owned()]], "the shown tab joined a, on its left");

        // A view tab, from the background, beside the terminal.
        // As the + menu opens one in a session (a view pane in a tab of its own); Runs needs no daemon here.
        view.update_in(cx, |this, window, cx| {
            use crate::layout::{Content, Kind, Node};
            let pane = Node::new("pv", Kind::Block { content: Content::View { view: crate::run_view::VIEW.into(), props: json!({}) } });
            this.model.add_tab("sp", crate::model::Tab::with_pane("v", "", pane));
            this.model.select_tab("a");
            this.sync(window, cx);
        });
        draw(cx);
        let runs_tab = "v".to_owned();
        let at = find(cx, &runs_tab);
        let pa = view.update(cx, |this, _| this.bounds.borrow().get("pa").copied()).expect("pane a drawn");
        pull(cx, at, gpui::point(pa.center().x, pa.bottom() - gpui::px(5.0)));
        cx.simulate_mouse_up(gpui::point(pa.center().x, pa.bottom() - gpui::px(5.0)), MouseButton::Left, Default::default());
        draw(cx);
        let tabs = panes(cx);
        assert_eq!((tabs.len(), tabs[0].len()), (1, 3), "the Runs tab joined a's split: {tabs:?}");

        // Its row in the sessions tree focuses it, as a terminal's row does: a view pane has no terminal address.
        view.update_in(cx, |this, window, cx| {
            use crate::sessions::tree::{Action, NodeId};
            this.run_as("pane.focus", json!({ "pane": "pa" }), false, window, cx);
            this.session_tree_open(Some(Action::Open(NodeId::Terminal { session: "sp".into(), pane: "pv".into() })), window, cx);
            assert_eq!(this.model.focused_pane().as_deref(), Some("pv"));
        });
    }

    #[test]
    fn every_terminal_made_in_a_session_comes_from_the_daemon() {
        in_own_process("session_terminals");
    }

    /// The sessions tree lists the terminals the daemon labeled for a session;
    /// the tab bar lists the space's tabs. They agree only when every way of
    /// making a terminal there goes through `session.open`.
    #[gpui::test]
    fn session_terminals(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("session_terminals") { return; }
        let layout = json!({ "id":"root", "type":"block", "content":{"tab":"active"} });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let entries = [
                ("tab.new", json!({ "space": "s-1" })),
                ("tab.new", json!({ "space": "s-1", "argv": ["/usr/local/bin/claude"] })),
                ("pane.split", json!({ "direction": "right", "pane": "pa" })),
                ("pane.split", json!({ "direction": "down", "pane": "pa", "argv": ["codex"] })),
            ];
            for (name, args) in entries {
                let r = this.run_as(name, args.clone(), false, window, cx);
                assert!(r.get("error").is_none(), "{name} {args}: {r}");
            }
            let asked = super::SESSION_OPENS.with_borrow(Clone::clone);
            let shown: Vec<String> = this.model.space("s-1").unwrap().tabs.iter().flat_map(|t| crate::model::addresses(&t.root)).collect();
            let answered: Vec<String> = (1..=asked.len()).map(|n| format!("st{n}")).collect();
            assert_eq!(shown.iter().filter(|a| *a != "t1").cloned().collect::<Vec<_>>().len(), answered.len());
            assert!(answered.iter().all(|a| shown.contains(a)), "the tab bar shows what the daemon started: {shown:?}");
            let names: Vec<(&str, &str)> = asked.iter().map(|p| (p["terminal"].as_str().unwrap(), p["role"].as_str().unwrap_or("-"))).collect();
            assert_eq!(names, [("shell", "-"), ("claude", "agent"), ("shell", "-"), ("codex", "agent")]);
            assert!(asked.iter().all(|p| p["session"] == "s-1"));
            // A split's terminal goes into the tab it splits, not a tab of its own.
            assert_eq!(asked[2]["tab"], "a");
            assert_eq!(this.cwds.get("st1").map(String::as_str), Some("/r/app"), "it starts in the checkout");
        });
    }

    #[test]
    fn overlay_close_reaches_rust_dialogs_and_windows() {
        in_own_process("overlay_close_everything");
    }

    /// t-at6r2h7a: over the control socket, overlay.close closed only overlays that hold the keyboard, and only by
    /// their internal id: a Rust dialog, Welcome and What's new stayed until a restart.
    #[gpui::test]
    fn overlay_close_everything(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("overlay_close_everything") { return; }
        let layout = json!({ "id":"root", "type":"block", "content":{"tab":"active"} });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let names = |this: &super::AppWindow| this.overlays.iter().filter_map(|o| this.overlay_name(o)).collect::<Vec<_>>();
        view.update_in(cx, |this, window, cx| {
            this.ask("Close?", "", "Close", "app.help", json!({}), window, cx);
            assert_eq!(this.open_dialogs(cx), ["question"]);
            this.run("overlay.close", json!({}), window, cx);
            assert!(this.open_dialogs(cx).is_empty(), "no id closes the open dialog");

            this.ask("Close?", "", "Close", "app.help", json!({}), window, cx);
            this.run("overlay.close", json!({ "id": "question" }), window, cx);
            assert!(this.open_dialogs(cx).is_empty(), "by the name status lists it under");

            this.run("app.welcome", json!({}), window, cx);
            assert_eq!(names(this), ["frame-welcome"]);
            this.run("overlay.close", json!({ "id": "frame-welcome" }), window, cx);
            assert!(names(this).is_empty(), "by the name status lists");
            this.run("app.welcome", json!({}), window, cx);
            this.run("overlay.close", json!({}), window, cx);
            assert!(names(this).is_empty(), "no id closes the newest window when nothing holds the keyboard");
        });
    }

    #[test]
    fn file_edit_opens_the_editor_where_the_session_is() {
        in_own_process("file_edit");
    }

    /// The terminal editor splits the session's diff pane with a terminal that the daemon starts in the checkout; a GUI
    /// editor gets a URL in its remote mode for a file on another machine.
    #[gpui::test]
    fn file_edit(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("file_edit") { return; }
        let layout = json!({ "id":"root", "type":"block", "content":{"tab":"active"} });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        let fake = FakeCalls::new();
        fake.answer("diff.locate", json!({ "machine": "local", "session": "s-1", "folder": "/r/app", "file": "/r/app/src/a.rs" }));
        view.update_in(cx, |this, window, cx| {
            this.session_calls = fake.clone();
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            this.run("file.edit", json!({ "session": "local/s-1", "path": "src/a.rs", "line": 12 }), window, cx);
        });
        cx.run_until_parked();
        view.update(cx, |this, _| {
            assert_eq!(fake.calls.lock().unwrap()[0], ("diff.locate".to_owned(), json!({ "session": "local/s-1", "path": "src/a.rs" })));
            let opened = super::SESSION_OPENS.with_borrow(|o| o.last().cloned()).expect("a terminal in the session");
            assert_eq!((opened["terminal"].as_str(), opened["role"].as_str(), opened["tab"].as_str()), (Some("editor"), Some("shell"), Some("a")), "{opened}");
            let argv: Vec<&str> = opened["argv"].as_array().unwrap().iter().filter_map(serde_json::Value::as_str).collect();
            let line = argv.last().unwrap();
            assert!(line.contains("'auto' '12' './src/a.rs'") && line.contains("EDITOR"), "the editor gets the line and the file: {line}");
            assert_eq!(this.model.space("s-1").unwrap().tabs[0].root.panes().len(), 2, "beside the pane, in the session's tab");
        });

        fake.answer("diff.locate", json!({ "machine": "box", "session": "box/s-2", "folder": "/w/app", "file": "/w/app/src/a b.rs" }));
        fake.answer("machine.list", json!({ "machines": [{ "name": "box", "target": "me@box" }] }));
        view.update_in(cx, |this, window, cx| {
            this.person.editor = crate::editor::Editor::Code;
            this.run("file.edit", json!({ "session": "box/s-2", "path": "src/a b.rs", "line": 3 }), window, cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.opened_url().as_deref(), Some("vscode://vscode-remote/ssh-remote+me@box/w/app/src/a%20b.rs:3"));
    }

    #[test]
    fn the_sessions_filter_lives_in_the_scope_bar() {
        in_own_process("sessions_search");
    }

    /// t-rjx45255: the filter sits in the scope bar for good; / and Cmd+F give it the keyboard, Esc clears it and then leaves it.
    #[gpui::test]
    fn sessions_search(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("sessions_search") { return; }
        let layout = json!({ "id":"root", "type":"column", "children":[{"id":"scope","type":"block","size":{"px":41},"content":{"view":"scope"}},{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout.clone());
        std::fs::create_dir_all(crate::window::layout_path("code").parent().unwrap()).unwrap();
        std::fs::write(crate::window::layout_path("code"), layout.to_string()).unwrap();
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "api", "state": "active", "path": "/r/app", "repo": "a/app", "machine": "local", "terminals": []})]);
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            window.focus(&this.session_tree_focus, cx);
        });
        cx.simulate_keystrokes("/");
        view.update_in(cx, |this, window, cx| assert!(this.code_filter.read(cx).typing(window, cx), "/ gives the field the keyboard"));
        cx.simulate_input("repo:a/app");
        view.update(cx, |this, cx| assert_eq!(this.code_filter.read(cx).text(cx), "repo:a/app"));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.update_in(cx, |this, window, cx| {
            assert_eq!(this.code_filter.read(cx).text(cx), "", "the first Esc clears the filter");
            assert!(this.code_filter.read(cx).typing(window, cx), "and keeps the keyboard");
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.update_in(cx, |this, window, _| {
            assert!(this.session_tree_focus.is_focused(window), "Esc on an empty field gives the keyboard back to the tree");
        });
        cx.simulate_keystrokes("cmd-f");
        view.update_in(cx, |this, window, cx| assert!(this.code_filter.read(cx).typing(window, cx), "Cmd+F gives it the keyboard too"));
    }

    #[test]
    fn each_page_tab_keeps_its_place_in_the_sidebar() {
        in_own_process("page_tab_places");
    }

    /// t-ce8idf4j: Code A, a Chats tab and Code B each keep the session they show, their tree's folds and cursor
    /// and their scroll; switching back finds each as it was left.
    #[gpui::test]
    fn page_tab_places(cx: &mut gpui::TestAppContext) {
        use crate::sessions::tree::NodeId;
        use serde_json::json;
        if !running_alone("page_tab_places") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout.clone());
        std::fs::create_dir_all(crate::window::layout_path("code").parent().unwrap()).unwrap();
        std::fs::write(crate::window::layout_path("code"), layout.to_string()).unwrap();
        crate::daemon::set_sessions_for_test(vec![
            json!({"id": "s-1", "name": "api", "state": "active", "path": "/r/app", "repo": "a/app", "machine": "local", "terminals": []}),
            json!({"id": "s-2", "name": "web", "state": "active", "path": "/r/web", "repo": "a/web", "machine": "local", "terminals": []}),
        ]);
        let repo = |name: &str| NodeId::Repo { machine: None, repo: Some(name.to_owned()) };
        let folded = |this: &super::AppWindow, cx: &gpui::App, name: &str| {
            let rows = this.session_tree.rows(&this.sessions(cx));
            rows.iter().find(|r| r.id == repo(name)).and_then(|r| r.expanded) == Some(false)
        };
        let fold = |this: &mut super::AppWindow, cx: &gpui::App, name: &str| {
            let rows = this.session_tree.rows(&this.sessions(cx));
            let row = rows.iter().find(|r| r.id == repo(name)).expect("a repo row").clone();
            this.session_tree.toggle(&row);
        };
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.model.add_space("s-2", "", "/r/web", crate::model::Tab::new("b", "", "pb", "t2"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let a = crate::pages::load(&crate::pages::kinds()).active.expect("a Code tab");
            this.run_as("page.select", json!({ "id": a }), false, window, cx);
            this.run_as("space.select", json!({ "id": "s-1" }), false, window, cx);
            fold(this, cx, "a/web");
            this.session_tree.cursor = Some(NodeId::Session("s-1".into()));
            this.session_tree_by_keyboard = true;
            window.focus(&this.session_tree_focus, cx);

            let chats = this.run_as("page.duplicate", json!({}), false, window, cx)["id"].as_str().expect("a Chats tab").to_owned();
            this.run_as("page.filter", json!({ "id": chats, "filter": "kind:chat" }), false, window, cx);
            assert!(!folded(this, cx, "a/web") && this.session_tree.cursor.is_none(), "a new tab starts with its own tree");
            let b = this.run_as("page.duplicate", json!({}), false, window, cx)["id"].as_str().expect("Code B").to_owned();
            this.run_as("page.filter", json!({ "id": b, "filter": "" }), false, window, cx);
            this.run_as("space.select", json!({ "id": "s-2" }), false, window, cx);
            fold(this, cx, "a/app");
            this.session_tree.cursor = Some(NodeId::Session("s-2".into()));

            for _ in 0..2 {
                this.run_as("page.select", json!({ "id": a }), false, window, cx);
                assert_eq!(this.model.active.as_deref(), Some("s-1"), "Code A shows its session again");
                assert!(folded(this, cx, "a/web") && !folded(this, cx, "a/app"), "and its folds");
                assert_eq!(this.session_tree.cursor, Some(NodeId::Session("s-1".into())), "and its cursor");
                assert!(this.session_tree_focus.is_focused(window), "and the keyboard, in its tree");
                this.run_as("page.select", json!({ "id": chats }), false, window, cx);
                assert!(this.session_tree.cursor.is_none());
                this.run_as("page.select", json!({ "id": b }), false, window, cx);
                assert_eq!(this.model.active.as_deref(), Some("s-2"), "Code B keeps its own session");
                assert!(folded(this, cx, "a/app") && !folded(this, cx, "a/web"));
                assert_eq!(this.session_tree.cursor, Some(NodeId::Session("s-2".into())));
                window.focus(&this.session_tree_focus, cx);
                this.session_tree_by_keyboard = false;
            }
        });
    }

    #[test]
    fn each_code_tab_filters_its_own_sidebar() {
        in_own_process("code_tabs");
    }

    /// hc-sx0smlce: two Code tabs, one per machine. Each tab's filter decides
    /// what its sessions tree and its Terminals section list.
    #[gpui::test]
    fn code_tabs(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("code_tabs") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout.clone());
        std::fs::create_dir_all(crate::window::layout_path("code").parent().unwrap()).unwrap();
        std::fs::write(crate::window::layout_path("code"), layout.to_string()).unwrap();
        crate::daemon::set_sessions_for_test(vec![
            json!({"id": "s-1", "name": "api", "state": "active", "path": "/r/app", "repo": "a/app", "machine": "local", "terminals": []}),
            json!({"id": "s-2", "name": "web", "state": "active", "path": "/r/web", "repo": "a/web", "machine": "box", "terminals": []}),
        ]);
        let names = |this: &super::AppWindow, cx: &gpui::App| this.tree_sessions(cx).iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.model.add_space("terminals", "", "/", crate::model::Tab::new("b", "", "pb", "t2"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let first = crate::pages::load(&crate::pages::kinds()).active.expect("a Code tab");
            assert!(this.run_as("page.filter", json!({ "filter": "machine:local" }), false, window, cx).get("error").is_none());
            let copy = this.run_as("page.duplicate", json!({}), false, window, cx)["id"].as_str().expect("a copy").to_owned();
            assert!(this.run_as("page.filter", json!({ "id": copy, "filter": "machine:box kind:session" }), false, window, cx).get("error").is_none());
            let tabs = crate::pages::load(&crate::pages::kinds());
            assert_eq!(tabs.open.len(), 2, "two Code tabs");
            assert_eq!(tabs.active.as_deref(), Some(copy.as_str()));
            assert_eq!(names(this, cx), ["web"], "the box tab lists the box session");
            assert_eq!(this.code_filter.read(cx).text(cx), "machine:box kind:session", "the field shows the shown tab's filter");
            this.run_as("page.select", json!({ "id": first }), false, window, cx);
            assert_eq!(names(this, cx), ["api"], "the local tab lists the local session");
            assert_eq!(this.code_filter.read(cx).text(cx), "machine:local");

            // hc-igoad824: the sidebar's machine picker swaps only the machine: term, and new things start there.
            assert_eq!(this.scoped_machine().as_deref(), Some("local"));
            this.run_as("page.scope", json!({ "id": copy, "machine": "box" }), false, window, cx);
            this.run_as("page.select", json!({ "id": copy }), false, window, cx);
            assert_eq!(this.code_filter.read(cx).text(cx), "machine:box kind:session", "the other terms stay");
            assert_eq!(this.scoped_machine().as_deref(), Some("box"), "new sessions, terminals and launchers start on the box");
            this.run_as("page.scope", json!({}), false, window, cx);
            assert_eq!(this.code_filter.read(cx).text(cx), "kind:session", "All machines drops the term");
            assert_eq!(names(this, cx), ["api", "web"], "every machine's sessions");
            assert_eq!(this.scoped_machine(), None, "All machines: new things start on this computer");
            assert_eq!(crate::pages::load(&crate::pages::kinds()).get(&first).and_then(|t| t.query.clone()).as_deref(), Some("machine:local"), "each tab keeps its own scope");
            this.run_as("page.select", json!({ "id": first }), false, window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let listed = |cx: &mut gpui::VisualTestContext| view.update(cx, |_, _| {
            crate::mods::spaces_for_test().as_array().unwrap().iter().find(|s| s["id"] == "terminals").map(|s| s["listed"].clone())
        });
        assert_eq!(listed(cx), Some(json!(true)), "local terminals list under machine:local");
        view.update_in(cx, |this, window, cx| { this.run_as("page.filter", json!({ "filter": "kind:session" }), false, window, cx); });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(listed(cx), Some(json!(false)), "kind:session hides plain terminals");
    }

    #[test]
    fn new_terminals_start_on_the_machine_the_picker_names() {
        in_own_process("picker_terminals");
    }

    /// t-cxwuzi2s: with the picker on another machine, the Terminals + (`tab.new
    /// {machine}`), `tab.new` with nothing shown and `space.new` all start their
    /// terminal on that machine through the core, in that machine's spaces.
    #[gpui::test]
    fn picker_terminals(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        use std::sync::{Arc, Mutex};
        if !running_alone("picker_terminals") { return; }
        let runs: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
        let seen = runs.clone();
        let core = core_client::Core::scripted(move |method, params| {
            if method != "terminal.run" { return Err(json!({"message": format!("{method}: not in this test")})) }
            let mut runs = seen.lock().unwrap();
            runs.push(params.clone());
            let n = runs.len();
            Ok(json!({ "address": params["on"].as_str().map_or(format!("t{n}"), |m| format!("{m}/t{n}")) }))
        });
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window_on(cx, core, "unused", "export default class X {}", layout.clone());
        std::fs::create_dir_all(crate::window::layout_path("code").parent().unwrap()).unwrap();
        std::fs::write(crate::window::layout_path("code"), layout.to_string()).unwrap();
        let ran_on = |runs: &Arc<Mutex<Vec<serde_json::Value>>>| runs.lock().unwrap().last().map(|r| r["on"].clone());
        view.update_in(cx, |this, window, cx| {
            for machine in ["", "box"] {
                this.documents.entry(machine.into()).or_default().available = true;
            }
            this.run_as("page.scope", json!({ "machine": "box" }), false, window, cx);
            assert_eq!(this.scoped_machine().as_deref(), Some("box"));

            let made = this.run_as("tab.new", json!({}), false, window, cx);
            assert_eq!(made["space"], "box/terminals", "nothing shown: the picked machine's plain terminals: {made}");
            assert_eq!(ran_on(&runs), Some(json!("box")));
            assert_eq!(this.model.space("box/terminals").and_then(|s| s.machine.as_deref()), Some("box"), "the space names its machine");

            let made = this.run_as("tab.new", json!({ "machine": "box" }), false, window, cx);
            assert_eq!((made["space"].clone(), made["terminal"].clone()), (json!("box/terminals"), json!("box/t2")), "the Terminals +: {made}");
            assert_eq!(ran_on(&runs), Some(json!("box")));

            let made = this.run_as("space.new", json!({}), false, window, cx);
            assert_eq!(ran_on(&runs), Some(json!("box")), "a new space too: {made}");

            this.run_as("page.scope", json!({}), false, window, cx);
            let made = this.run_as("tab.new", json!({ "machine": "" }), false, window, cx);
            assert_eq!(made["space"], "terminals", "All machines: this computer: {made}");
            assert_eq!(ran_on(&runs), Some(serde_json::Value::Null));
        });
    }

    #[test]
    fn each_code_tab_keeps_its_own_sidebar_clicks_and_selection() {
        in_own_process("code_tab_state");
    }

    /// hc-sx0smlce: a Code tab keeps its own widths, sections and selected
    /// session; a copy starts from its source's, and closing one drops its clicks.
    #[gpui::test]
    fn code_tab_state(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("code_tab_state") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout.clone());
        std::fs::create_dir_all(crate::window::layout_path("code").parent().unwrap()).unwrap();
        std::fs::write(crate::window::layout_path("code"), layout.to_string()).unwrap();
        let px = |n: f32| Some(super::Span::Px { px: n });
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.model.add_space("s-2", "", "/r/web", crate::model::Tab::new("b", "", "pb", "t2"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let first = crate::pages::load(&crate::pages::kinds()).active.expect("a Code tab");
            this.run_as("page.select", json!({ "id": first }), false, window, cx);
            this.chrome_mut().find_mut("tree").unwrap().size = px(300.0);
            this.model.active = Some("s-1".into());
            this.save();
            let copy = this.run_as("page.duplicate", json!({}), false, window, cx)["id"].as_str().expect("a copy").to_owned();
            assert_eq!(this.shown_chrome().find("tree").unwrap().size, px(300.0), "the copy starts from its source's clicks");
            this.chrome_mut().find_mut("tree").unwrap().size = px(180.0);
            this.model.active = Some("s-2".into());
            this.save();
            this.run_as("page.select", json!({ "id": first }), false, window, cx);
            assert_eq!(this.shown_chrome().find("tree").unwrap().size, px(300.0), "the first tab kept its width");
            assert_eq!(this.model.active.as_deref(), Some("s-1"), "and its session");
            this.run_as("page.select", json!({ "id": copy }), false, window, cx);
            assert_eq!(this.shown_chrome().find("tree").unwrap().size, px(180.0));
            assert_eq!(this.model.active.as_deref(), Some("s-2"));
            let key = format!("code@{copy}");
            assert!(super::state_path(&key).exists());
            this.run_as("page.close", json!({ "id": copy }), false, window, cx);
            assert!(!super::state_path(&key).exists(), "a closed tab's clicks go with it");
        });
    }

    #[test]
    fn a_sessions_tasks_open_inside_it_and_runs_stay_global() {
        in_own_process("session_views");
    }

    /// hc-wk1ipwbq: the session menu's Tasks opens the session's own pane, not the global page.
    /// Runs is global only (hc-m6cqxgqf): no session opens its own.
    #[gpui::test]
    fn session_views(cx: &mut gpui::TestAppContext) {
        use crate::layout::Content;
        use serde_json::json;
        if !running_alone("session_views") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "tasks": true, "runs": true }"#).unwrap();
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let layout = this.layout_name.clone();

            let tasks = this.run_as("session.tasks", json!({ "id": "s-1" }), false, window, cx);
            let tasks_pane = tasks["pane"].as_str().expect("a pane").to_owned();
            assert_eq!(tasks["space"], "s-1", "{tasks}");
            assert_eq!(this.model.tab(tasks["tab"].as_str().unwrap()).unwrap().root.find(&tasks_pane).and_then(|n| n.content()).cloned(),
                Some(Content::View { view: "tasks".into(), props: json!({ "machine": null, "scope": "repo:a/app" }) }));
            assert!(this.pane_views.contains_key(&tasks_pane), "the pane has its own scoped tasks view");

            assert_eq!(this.layout_name, layout, "no page switch");
            let runs = this.run_as("session.runs", json!({ "id": "s-1" }), false, window, cx);
            assert!(runs["error"].is_string(), "Runs is global only (hc-m6cqxgqf): {runs}");
            assert!(!crate::features::views().iter().any(|k| k.kind == "runs" && k.fits(true)), "no session offers a Runs pane");

            let again = this.run_as("session.tasks", json!({ "id": "s-1" }), false, window, cx);
            assert_eq!(again["pane"], tasks["pane"], "a second ask shows the pane it has");
            assert_eq!(this.model.focused_pane().as_deref(), Some(tasks_pane.as_str()));
        });
    }

    #[test]
    fn diff_open_shows_one_diff_tab_per_session() {
        in_own_process("diff_panes");
    }

    #[gpui::test]
    fn diff_panes(cx: &mut gpui::TestAppContext) {
        use crate::layout::Content;
        use serde_json::json;
        if !running_alone("diff_panes") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        let (opened, pane) = view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let opened = this.run_as("diff.open", json!({ "session": "s-1" }), false, window, cx);
            let pane = opened["pane"].as_str().unwrap_or_else(|| panic!("a pane: {opened}")).to_owned();
            assert_eq!(opened["space"], "s-1");
            let content = this.model.tab(opened["tab"].as_str().unwrap()).unwrap().root.find(&pane).and_then(|n| n.content()).cloned();
            assert!(matches!(&content, Some(Content::View { view, props }) if view == "diff" && props["session"] == "s-1"), "the pane names its session: {content:?}");
            assert!(this.diff_views.contains_key(&pane), "the pane has its diff view");
            let moved = this.run_as("diff.target", json!({ "base": "staged" }), false, window, cx);
            assert_eq!(moved["target"]["base"], "staged", "{moved}");
            assert!(this.run_as("diff.target", json!({ "base": "nope" }), false, window, cx)["error"].as_str().is_some_and(|e| e.contains("last_commit")));
            (opened, pane)
        });
        // The view's event reaches the window when the update above ends.
        view.update_in(cx, |this, window, cx| {
            let content = this.model.tab(opened["tab"].as_str().unwrap()).unwrap().root.find(&pane).and_then(|n| n.content()).cloned();
            assert!(matches!(&content, Some(Content::View { props, .. }) if props["target"]["base"] == "staged"), "the pane keeps the target: {content:?}");

            let again = this.run_as("diff.open", json!({}), false, window, cx);
            assert_eq!(again["pane"], opened["pane"], "the shown session's diff tab is shown again, not a second one");
            let plain = this.run_as("diff.open", json!({ "session": "terminals" }), false, window, cx);
            assert!(plain["error"].as_str().is_some_and(|e| e.contains("only in a coding session")), "plain terminals have no diff: {plain}");
        });
    }

    #[test]
    fn tasks_open_in_a_split_or_a_tab_each_with_its_own_view() {
        in_own_process("view_panes");
    }

    /// Hayden: Tasks should go into a split like any pane (composable-panes.md).
    #[gpui::test]
    fn view_panes(cx: &mut gpui::TestAppContext) {
        use crate::layout::Content;
        use serde_json::json;
        if !running_alone("view_panes") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "tasks": true }"#).unwrap();
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        let (split, pane) = view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let split = this.run_as("pane.split", json!({ "direction": "right", "pane": "pa", "view": "tasks" }), false, window, cx);
            let split = split["pane"].as_str().expect("a pane").to_owned();
            assert_eq!(this.model.tab("a").unwrap().root.find(&split).and_then(|n| n.content()).cloned(),
                Some(Content::View { view: "tasks".into(), props: json!({ "machine": null, "scope": "repo:a/app" }) }),
                "the view names its machine and takes the session's repo as its scope");
            let tab = this.run_as("tab.new", json!({ "space": "s-1", "view": "tasks" }), false, window, cx);
            let pane = tab["pane"].as_str().expect("a pane").to_owned();
            let (one, two) = (this.pane_views.get(&split).cloned().expect("split view"), this.pane_views.get(&pane).cloned().expect("tab view"));
            assert_ne!(one.entity_id(), two.entity_id(), "two tasks panes keep their own filters");
            assert!(this.run_as("tab.new", json!({ "view": "nope" }), false, window, cx)["error"].as_str().unwrap().contains("no view kind"));
            let plain = this.run_as("tab.new", json!({ "space": "terminals", "view": "tasks" }), false, window, cx);
            assert!(plain["error"].as_str().is_some_and(|e| e.contains("only in a coding session")), "Tasks belongs to sessions: {plain}");
            // A person's click that fails says so once.
            this.model.add_space("terminals", "", "/", crate::model::Tab::new("tt", "", "pt", "t9"));
            let toasts = |this: &super::AppWindow| this.overlays.iter().filter(|o| o.kind == super::OverlayKind::Toast).count();
            let before = toasts(this);
            this.run("pane.split", json!({ "direction": "right", "pane": "pt", "view": "tasks" }), window, cx);
            assert_eq!(toasts(this) - before, 1, "one action, one toast");
            this.run_as("pane.close", json!({ "pane": split }), false, window, cx);
            (split, pane)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update(cx, |this, _| {
            assert!(!this.pane_views.contains_key(&split), "closing the pane drops its view");
            assert!(this.pane_views.contains_key(&pane));
        });
    }

    #[test]
    fn a_dialog_layout_hosts_view_blocks_and_escape_closes_it() {
        in_own_process("overlay_view_blocks");
    }

    /// A view block in an overlay layout gets its own view, like a pane in a tab (shared by every view kind),
    /// and a layout dialog with no terminal closes on Esc.
    #[gpui::test]
    fn overlay_view_blocks(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("overlay_view_blocks") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "tasks": true }"#).unwrap();
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"rest","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        let spec = json!({ "kind": "dialog", "width": 0.8, "height": 0.8, "layout": { "type": "row", "children": [
            { "id": "list", "type": "block", "content": { "view": "tasks" } },
            { "id": "docs", "type": "block", "content": { "view": "drive" } },
        ] } });
        let blocks = view.update_in(cx, |this, window, cx| {
            this.open_overlay("picker".into(), spec, window, cx);
            let blocks: Vec<String> = this.overlays[0].layout.as_ref().unwrap().panes().iter().map(|n| n.id.clone()).collect();
            assert_eq!(blocks.len(), 2, "{blocks:?}");
            assert!(this.pane_views.contains_key(&blocks[0]), "a Tasks block in a dialog has its own tasks view");
            assert!(this.drive_views.contains_key(&blocks[1]), "every view kind syncs from overlay layouts, not only Tasks");
            assert!(!this.overlays[0].holds_terminal());
            blocks
        });
        draw(cx);
        assert!(cx.debug_bounds("tasks-view").is_some(), "the Tasks view is drawn in the dialog");
        cx.simulate_keystrokes("escape");
        draw(cx);
        view.update(cx, |this, _| {
            assert!(this.overlays.is_empty(), "Esc closes a layout dialog that holds no terminal");
            assert!(!this.pane_views.contains_key(&blocks[0]) && !this.drive_views.contains_key(&blocks[1]), "closing the dialog drops its views");
        });
    }

    #[test]
    fn a_popup_with_a_terminal_keeps_escape_for_the_terminal() {
        in_own_process("overlay_terminal_escape");
    }

    #[gpui::test]
    fn overlay_terminal_escape(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("overlay_terminal_escape") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"rest","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let spec = json!({ "kind": "popup", "at": { "x": 40, "y": 40 }, "width": 0.6, "height": 0.6, "layout": { "type": "block", "id": "term", "content": { "terminal": "t9" } } });
        view.update_in(cx, |this, window, cx| {
            this.open_overlay("launcher-like".into(), spec, window, cx);
            assert!(this.overlays[0].holds_terminal());
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.update_in(cx, |this, window, cx| {
            assert_eq!(this.overlays.len(), 1, "Esc goes to the terminal, not to overlay.close");
            let term = this.overlays[0].layout.as_ref().unwrap().panes()[0].id.clone();
            assert!(this.terms.get(&term).is_some_and(|t| t.focus.is_focused(window)), "the terminal holds the keyboard");
        });
    }

    #[test]
    fn drive_show_adds_a_background_tab_and_reuses_the_open_document() {
        in_own_process("drive_show_tabs");
    }

    #[gpui::test]
    fn drive_show_tabs(cx: &mut gpui::TestAppContext) {
        use crate::daemon::{DriveShow, push_drive_show};
        use serde_json::json;
        if !running_alone("drive_show_tabs") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "drive": true }"#).unwrap();
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}, {"id":"rest","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        let show = |session: &str, path: &str| DriveShow { session: session.into(), project: "local/drive/a/app".into(), path: path.into(), title: Some("X plan".into()) };
        let tab = view.update_in(cx, |this, window, cx| {
            this.window_active = true;
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let drive_tabs = |this: &super::AppWindow| this.model.space("s-1").unwrap().tabs.iter().filter(|t| t.id != "a").map(|t| (t.id.clone(), t.unseen, t.settled)).collect::<Vec<_>>();

            push_drive_show(show("s-9", "plans/x.md"));
            this.open_drive_shows(window, cx);
            assert!(this.model.space("s-9").is_none() && drive_tabs(this).is_empty(), "a session with no space here is dropped");

            push_drive_show(show("s-1", "plans/x.md"));
            this.open_drive_shows(window, cx);
            let tabs = drive_tabs(this);
            assert_eq!(tabs.len(), 1);
            let (tab, unseen, _) = tabs[0].clone();
            assert!(unseen, "it arrives unseen");
            assert_eq!(this.model.active_tab().unwrap().id, "a", "and in the background");
            assert_eq!(this.model.tab(&tab).unwrap().name, "X plan");

            this.model.tab_mut(&tab).unwrap().unseen = false;
            this.model.tab_mut(&tab).unwrap().settled = Some(1);
            push_drive_show(show("s-1", "plans/x.md"));
            this.open_drive_shows(window, cx);
            assert_eq!(drive_tabs(this), [(tab.clone(), true, None)], "the same document is marked again and comes back from settled");

            push_drive_show(show("s-1", "plans/y.md"));
            this.open_drive_shows(window, cx);
            assert_eq!(drive_tabs(this).len(), 2, "another document gets its own tab");

            this.model.select_tab(&tab);
            tab
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update_in(cx, |this, window, cx| {
            this.sync(window, cx);
            assert!(!this.model.tab(&tab).unwrap().unseen, "the tab clears once it is shown");
        });
    }

    #[test]
    fn a_ktrlr_file_link_opens_one_reader_tab_per_file() {
        in_own_process("file_link_tab");
    }

    #[gpui::test]
    fn file_link_tab(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("file_link_tab") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "drive": true }"#).unwrap();
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"rest","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        view.update_in(cx, |this, _, _| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.model.active = Some("s-1".into());
            this.documents.entry(String::new()).or_default().available = true;
            let url = "ktrlr://file/box/srv/notes/plan%20v2.md";
            let first = this.open_link(url).unwrap();
            let (tab, pane) = (first["tab"].as_str().unwrap().to_owned(), first["pane"].as_str().unwrap().to_owned());
            assert_eq!(this.model.tab(&tab).unwrap().name, "plan v2.md");
            let content = this.model.tab_of(&pane).and_then(|t| t.root.find(&pane)).and_then(|n| n.content().cloned());
            let Some(crate::layout::Content::View { view, props }) = content else { panic!("a view pane") };
            assert_eq!((view.as_str(), props["machine"].as_str(), props["file"].as_str()), (crate::drive_view::VIEW, Some("box"), Some("/srv/notes/plan v2.md")));

            this.model.select_tab("a");
            let again = this.open_link(url).unwrap();
            assert_eq!((again["tab"].as_str(), this.model.active_tab().map(|t| t.id.as_str())), (Some(tab.as_str()), Some(tab.as_str())), "the open tab comes forward");
            assert!(this.open_link("ktrlr://file/box").is_err(), "a link with no path opens nothing");
        });
    }

    #[test]
    fn a_page_taking_the_keyboard_focuses_its_pane_and_the_keyboard_moves_on_when_it_leaves() {
        in_own_process("drive_page_focus");
    }

    #[gpui::test]
    fn drive_page_focus(cx: &mut gpui::TestAppContext) {
        use crate::drive_view::{DriveEvent, web::testing::Page};
        use serde_json::json;
        if !running_alone("drive_page_focus") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "drive": true }"#).unwrap();
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"rest","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        let pane = view.update_in(cx, |this, window, cx| {
            this.window_active = true;
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            let added = this.new_view_tab(Some("s-1".into()), "Doc", crate::drive_view::VIEW, json!({ "project": "local/drive/a/app" }), false).unwrap();
            this.sync(window, cx);
            assert_eq!(this.model.active_tab().unwrap().id, "a", "the page's tab is in the background");
            added["pane"].as_str().unwrap().to_owned()
        });
        let drive = view.read_with(cx, |this, _| this.drive_views[&pane].0.clone());

        // The keyboard is nowhere in a pane yet, as when a page has it that the window knows nothing of.
        view.update_in(cx, |this, window, cx| this.focus.clone().focus(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        drive.update(cx, |_, cx| cx.emit(DriveEvent::Focused));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        view.read_with(cx, |this, _| {
            assert_eq!(this.focused_pane.as_deref(), Some(pane.as_str()), "the page's pane is the focused pane, as after a click on it");
            assert_eq!(this.model.focused_pane().as_deref(), Some(pane.as_str()));
            assert_ne!(this.model.active_tab().unwrap().id, "a", "and its tab is shown");
        });

        let page = cx.update(|window, cx| {
            let page = Page::new(cx);
            let focus = page.focus.clone();
            drive.update(cx, |drive, cx| drive.show_page_for_test(Box::new(page), window, cx));
            focus
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| page.focus(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.update(|window, _| page.is_focused(window)), "the page holds the keyboard while it shows");

        view.update_in(cx, |this, _, _| assert!(this.model.select_tab("a")));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let moved = cx.update(|window, cx| !page.is_focused(window) && window.focused(cx).is_some());
        assert!(moved, "a page that leaves the screen hands the keyboard on instead of keeping it");
    }

    #[test]
    fn a_gone_document_closes_the_tab_made_for_it_and_only_clears_a_browsing_pane() {
        in_own_process("drive_gone_panes");
    }

    #[gpui::test]
    fn drive_gone_panes(cx: &mut gpui::TestAppContext) {
        use crate::drive_view::DriveEvent;
        use serde_json::json;
        if !running_alone("drive_gone_panes") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "drive": true }"#).unwrap();
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"rest","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        let project = "local/drive/a/app";
        let (document, browsing) = view.update_in(cx, |this, window, cx| {
            this.window_active = true;
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            let document = this.new_view_tab(Some("s-1".into()), "Doc", crate::drive_view::VIEW, json!({ "project": project, "path": "plans/x.md", "document": true }), false).unwrap();
            let browsing = this.new_view_tab(Some("s-1".into()), "Browse", crate::drive_view::VIEW, json!({ "project": project, "path": "plans/y.md" }), false).unwrap();
            this.sync(window, cx);
            (document, browsing)
        });
        let pane = |added: &serde_json::Value| added["pane"].as_str().unwrap().to_owned();
        let tab = |added: &serde_json::Value| added["tab"].as_str().unwrap().to_owned();
        let (document_pane, browsing_pane) = (pane(&document), pane(&browsing));
        let drive = |cx: &mut gpui::VisualTestContext, pane: &str| view.read_with(cx, |this, _| this.drive_views[pane].0.clone());
        let props = |cx: &mut gpui::VisualTestContext, pane: &str| view.read_with(cx, |this, _| this.model.tab_of(pane).and_then(|t| t.root.find(pane)).and_then(|n| n.content().cloned()));

        drive(cx, &document_pane).update(cx, |_, cx| cx.emit(DriveEvent::Opened { project: project.into(), path: Some("plans/z.md".into()), title: Some("Z".into()) }));
        let Some(crate::layout::Content::View { props: kept, .. }) = props(cx, &document_pane) else { panic!("the pane is gone") };
        assert_eq!((kept["path"].as_str(), kept["document"].as_bool()), (Some("plans/z.md"), Some(true)), "Opened follows the path and keeps the document prop");

        drive(cx, &browsing_pane).update(cx, |_, cx| cx.emit(DriveEvent::Gone { project: project.into(), path: "plans/y.md".into() }));
        view.read_with(cx, |this, _| assert!(this.model.tab(&tab(&browsing)).is_some(), "a pane the person browses in stays"));

        drive(cx, &document_pane).update(cx, |_, cx| cx.emit(DriveEvent::Gone { project: project.into(), path: "plans/z.md".into() }));
        view.read_with(cx, |this, _| {
            assert!(this.model.tab(&tab(&document)).is_none(), "the tab made for the document closes with it");
            assert!(this.model.tab(&tab(&browsing)).is_some());
        });
    }

    #[test]
    fn drive_write_commands_go_through_the_view_ask_before_a_delete_and_name_what_is_missing() {
        in_own_process("drive_write_commands");
    }

    #[gpui::test]
    fn drive_write_commands(cx: &mut gpui::TestAppContext) {
        use crate::drive_view::DriveEvent;
        use serde_json::json;
        use std::{cell::RefCell, rc::Rc};
        if !running_alone("drive_write_commands") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "drive": true }"#).unwrap();
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"rest","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        let project = "local/drive/a/app";
        let pane = view.update_in(cx, |this, window, cx| {
            this.window_active = true;
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            let added = this.new_view_tab(Some("s-1".into()), "Doc", crate::drive_view::VIEW, json!({ "project": project, "path": "plans/x.md" }), false).unwrap();
            this.sync(window, cx);
            added["pane"].as_str().unwrap().to_owned()
        });
        let answers: Rc<RefCell<Vec<(String, Result<serde_json::Value, String>)>>> = Rc::default();
        let command = |cx: &mut gpui::VisualTestContext, name: &'static str, args: serde_json::Value, person: bool| {
            let log = answers.clone();
            view.update_in(cx, |this, window, cx| this.drive_command(name, &args, person, true, Box::new(move |r| log.borrow_mut().push((name.to_owned(), r))), window, cx));
            cx.run_until_parked();
        };
        let last = || answers.borrow().last().cloned().map(|(_, r)| r).expect("no answer");
        let run = |cx: &mut gpui::VisualTestContext, name: &str, args: serde_json::Value| view.update_in(cx, |this, window, cx| this.run_as(name, args, false, window, cx));

        let unknown = run(cx, "drive.mkdir", json!({ "typo": 1 }));
        assert!(unknown["error"].as_str().unwrap().contains("unknown argument(s): typo"), "{unknown}");
        assert_eq!(run(cx, "drive.reveal", json!({ "pane": pane, "project": "box/drive/shared", "path": "a.md" })), json!({ "error": "On box" }), "the file is not on this computer");
        assert_eq!(run(cx, "drive.copy_path", json!({ "pane": pane, "path": "a.md" }))["error"], "This machine's daemon is too old to give the path", "no project list, no path to give");
        assert_eq!(run(cx, "drive.reveal", json!({ "pane": "nope" })), json!({ "error": "no Drive pane \"nope\"" }));

        command(cx, "drive.mkdir", json!({ "pane": pane }), false);
        assert_eq!(last(), Err("drive.mkdir needs path: the folder to make, like plans/new".to_owned()), "an agent cannot be asked for a name");
        command(cx, "drive.rename", json!({ "pane": pane }), false);
        assert_eq!(last(), Err("drive.rename needs name".to_owned()));
        command(cx, "drive.rename", json!({ "pane": pane, "name": "y.md" }), false);
        assert_eq!(last(), Err("no daemon".to_owned()), "a name given: it is sent, with no dialog");
        view.read_with(cx, |this, cx| assert!(!this.drive_views[&pane].0.read(cx).dialog_open() && this.question.is_none()));
        let toasts = view.read_with(cx, |this, _| this.overlays.len());
        assert!(toasts > 0, "a refused write also raises a toast: nobody reads the reply of a key");

        command(cx, "drive.delete", json!({ "pane": pane, "path": "plans/x.md" }), false);
        assert_eq!(last(), Err("no daemon".to_owned()), "an agent deletes at once");
        view.read_with(cx, |this, _| assert!(this.question.is_none(), "and is not asked"));

        command(cx, "drive.delete", json!({ "pane": pane, "path": "plans/x.md" }), true);
        assert_eq!(last(), Ok(json!({ "asked": "confirm" })));
        view.read_with(cx, |this, cx| {
            let (dialog, _) = this.question.as_ref().expect("a person is asked first");
            assert_eq!((dialog.read(cx).title(), dialog.read(cx).detail()), ("Delete document", "Delete plans/x.md? The file is removed for every chat and session that shares this project. This cannot be undone."));
        });
        view.update_in(cx, |this, window, cx| this.close_question(window, cx));
        command(cx, "drive.delete", json!({ "pane": pane, "path": "plans/x.md", "confirmed": true }), true);
        assert_eq!(last(), Err("no daemon".to_owned()), "the confirmed call deletes");

        command(cx, "drive.rename", json!({ "pane": pane }), true);
        assert_eq!(last(), Ok(json!({ "asked": "name" })), "a person with no name gets the dialog");
        view.read_with(cx, |this, cx| assert!(this.drive_views[&pane].0.read(cx).dialog_open()));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let dialog = cx.debug_bounds("drive-dialog").expect("the window draws the Drive view's dialog");
        let window_size = cx.update(|window, _| window.viewport_size());
        assert_eq!(dialog.size, window_size, "from the window root, so its scrim dims the whole window and not the pane");
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |this, cx| assert!(!this.drive_views[&pane].0.read(cx).dialog_open(), "Esc reaches the dialog from the root"));

        command(cx, "drive.move", json!({ "pane": pane }), false);
        assert_eq!(last(), Err("drive.move needs to: the new path, including the name".to_owned()), "an agent cannot be asked for a folder");
        view.read_with(cx, |this, cx| assert!(!this.drive_views[&pane].0.read(cx).dialog_open()));
        command(cx, "drive.move", json!({ "pane": pane, "to": "notes/x.md" }), false);
        assert_eq!(last(), Err("no daemon".to_owned()), "a path given: it is sent, with no dialog");
        command(cx, "drive.move", json!({ "pane": pane }), true);
        assert_eq!(last(), Ok(json!({ "asked": "folder" })), "a person with no path gets the dialog");
        view.read_with(cx, |this, cx| assert!(this.drive_views[&pane].0.read(cx).dialog_open()));
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |this, cx| assert!(!this.drive_views[&pane].0.read(cx).dialog_open()));
        command(cx, "drive.comment", json!({ "pane": pane, "text": "Why?" }), false);
        assert_eq!(last(), Err("drive.comment needs a Markdown document open in the pane".to_owned()), "this window has no document to comment on");
        command(cx, "drive.send", json!({ "pane": pane }), false);
        assert_eq!(last(), Err("drive.send needs session: the agent to send to".to_owned()), "an agent cannot be asked for a session");
        view.read_with(cx, |this, cx| assert!(!this.drive_views[&pane].0.read(cx).dialog_open()));
        command(cx, "drive.send", json!({ "pane": pane, "session": "box/s-9" }), false);
        assert_eq!(last(), Err("The document is on local".to_owned()), "the path is no use on another machine");
        command(cx, "drive.send", json!({ "pane": pane, "session": "s-1" }), false);
        assert_eq!(last(), Err("This machine's daemon is too old to give the path".to_owned()), "a session given: it is sent at once, with no dialog, and this window has no project list");
        view.read_with(cx, |this, cx| assert!(!this.drive_views[&pane].0.read(cx).dialog_open()));
        command(cx, "drive.send", json!({ "pane": pane }), true);
        assert_eq!(last(), Ok(json!({ "asked": "session" })), "a person with no session gets the dialog");
        view.read_with(cx, |this, cx| assert!(this.drive_views[&pane].0.read(cx).dialog_open()));
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |this, cx| assert!(!this.drive_views[&pane].0.read(cx).dialog_open()));

        command(cx, "drive.rename", json!({ "pane": pane }), true);

        let drive = view.read_with(cx, |this, _| this.drive_views[&pane].0.clone());
        drive.update(cx, |_, cx| cx.emit(DriveEvent::Run { name: "drive.delete", args: json!({ "project": project, "path": "plans/x.md" }) }));
        view.read_with(cx, |this, _| assert!(this.question.is_some(), "the menu's Delete reaches the window's confirm, for that pane"));
    }

    #[test]
    fn drive_snapshot_says_why_it_has_no_picture() {
        in_own_process("drive_snapshot_errors");
    }

    #[gpui::test]
    fn drive_snapshot_errors(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("drive_snapshot_errors") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"rest","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let answers = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        view.update(cx, |this, cx| {
            for args in [json!({}), json!({ "out": "page.png" }), json!({ "out": "/abs/page.txt" }), json!({ "out": "/abs/page.png" }), json!({ "out": "/abs/page.png", "pane": "nope" })] {
                let log = answers.clone();
                this.drive_snapshot(&args, cx, Box::new(move |result| log.borrow_mut().push(result)));
            }
        });
        let errors: Vec<String> = answers.borrow().iter().map(|r| r.clone().unwrap_err()).collect();
        assert!(errors[..3].iter().all(|e| e.starts_with("drive.snapshot needs out")), "{errors:?}");
        assert_eq!(errors[3], "no HTML document on screen");
        assert_eq!(errors[4], "no Drive pane \"nope\"");
    }

    #[test]
    fn a_full_screen_diagram_is_a_modal_overlay_holding_one_diagram_block() {
        in_own_process("full_screen_diagram");
    }

    #[gpui::test]
    fn full_screen_diagram(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("full_screen_diagram") {
            return;
        }
        cx.update(ktrlr_shell::init);
        cx.update(|cx| crate::drive_view::mermaid::testing::install(cx, |_| crate::drive_view::mermaid::testing::tiny()));
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"rest","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        let props = json!({ "project": "local/drive/a/app", "path": "plans/plan.md", "index": 1, "source": "flowchart LR\n  A-->B" });
        let id = view.update_in(cx, |this, window, cx| this.open_diagram_overlay("p1", props.clone(), window, cx));
        assert_eq!(id, "diagram:p1:1");
        view.update(cx, |this, _| {
            assert_eq!(this.overlays.len(), 1);
            let overlay = &this.overlays[0];
            assert!(overlay.kind.modal_keys() && !overlay.holds_terminal());
            assert_eq!(overlay.size, gpui::size(0.94, 0.94));
            let blocks = this.view_blocks("diagram");
            assert_eq!(blocks.len(), 1);
            assert_eq!(blocks[0].1, props, "the block carries the project with its machine, the path, the index and the text");
            assert!(this.diagram_views.contains_key(&blocks[0].0), "render_view has a DiagramView to draw");
        });
        for _ in 0..3 {
            draw(cx);
        }
        assert!(cx.debug_bounds("diagram-close").is_some(), "the header's X is drawn");
        assert!(cx.debug_bounds("mermaid-card").is_some(), "the card fills the overlay");

        view.update_in(cx, |this, window, cx| this.open_diagram_overlay("p1", props.clone(), window, cx));
        view.update(cx, |this, _| {
            assert_eq!(this.overlays.len(), 1, "opening it again replaces it");
            assert_eq!(this.diagram_views.len(), 1);
        });
        view.update_in(cx, |this, window, cx| this.open_diagram_overlay("p1", json!({ "index": 2, "source": "x" }), window, cx));
        view.update(cx, |this, _| assert_eq!(this.overlays.len(), 2, "another diagram is another overlay"));
        view.update_in(cx, |this, window, cx| this.run_as("overlay.close", json!({}), false, window, cx));
        view.update(cx, |this, _| assert_eq!(this.overlays.len(), 1));

        cx.simulate_keystrokes("escape");
        draw(cx);
        view.update(cx, |this, _| {
            assert!(this.overlays.is_empty(), "Escape closes it");
            assert!(this.diagram_views.is_empty(), "closing drops the view");
        });

        let errors: Vec<String> = view.update(cx, |this, cx| {
            [json!({ "index": 9 }), json!({ "index": 0, "pane": "nope" }), json!({})]
                .iter()
                .map(|args| {
                    let view = this.markdown_drive_view(args, cx);
                    view.err().unwrap_or_else(|| "found".into())
                })
                .collect()
        });
        assert_eq!(errors, ["no Markdown document on screen", "no Drive pane \"nope\"", "no Markdown document on screen"]);
    }

    #[test]
    fn drive_diagrams_out_writes_one_svg_per_ready_diagram() {
        let out = std::env::temp_dir()
            .join(format!("ktrlr-drive-diagrams-{}", std::process::id()))
            .join("nested");
        super::write_diagram_files(
            &out,
            &[(0, "<svg>a</svg>".into()), (2, "<svg>c</svg>".into())],
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(out.join("diagram-2.svg")).unwrap(),
            "<svg>c</svg>"
        );
        assert!(!out.join("diagram-1.svg").exists());
        std::fs::remove_dir_all(out.parent().unwrap()).ok();
    }

    #[test]
    fn drive_diagrams_says_why_it_has_no_report() {
        in_own_process("drive_diagrams_errors");
    }

    #[gpui::test]
    fn drive_diagrams_errors(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("drive_diagrams_errors") {
            return;
        }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"rest","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let errors: Vec<String> = view.update(cx, |this, cx| {
            [
                json!({}),
                json!({ "out": "relative" }),
                json!({ "pane": "nope" }),
            ]
            .iter()
            .map(|args| this.drive_diagrams(args, cx).unwrap_err())
            .collect()
        });
        assert_eq!(errors[0], "no Markdown document on screen");
        assert_eq!(
            errors[1],
            "drive.diagrams needs out to be an absolute folder"
        );
        assert_eq!(errors[2], "no Drive pane \"nope\"");
    }

    #[test]
    fn the_mouse_back_button_returns_to_the_task_before() {
        in_own_process("nav_history");
    }

    /// hc-7i3y36lb: open a task, follow a link to another, and the mouse's
    /// back button selects the first again; forward goes back to the second.
    #[gpui::test]
    fn nav_history(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton, MouseDownEvent, NavigationDirection};
        use serde_json::json;
        if !running_alone("nav_history") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "tasks": true }"#).unwrap();
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"list","type":"block","content":{"view":"tasks"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_tasks_for_test(vec![
            json!({"id": "t-1", "title": "First", "status": "open", "type": "task", "tags": [], "repo": "a/b"}),
            json!({"id": "t-2", "title": "Second", "status": "open", "type": "task", "tags": [], "repo": "a/b"}),
        ]);
        let selected = |cx: &mut gpui::VisualTestContext| view.update(cx, |this, cx| this.visible_tasks_view().and_then(|v| v.read(cx).selected().map(str::to_owned)));
        let frame = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
        for id in ["t-1", "t-2"] {
            view.update_in(cx, |this, window, cx| { this.run_as("tasks.open", json!({ "id": id }), false, window, cx); });
            frame(cx);
        }
        assert_eq!(selected(cx).as_deref(), Some("t-2"));
        let press = |cx: &mut gpui::VisualTestContext, direction| {
            cx.simulate_event(MouseDownEvent { button: MouseButton::Navigate(direction), position: gpui::point(gpui::px(50.0), gpui::px(50.0)), modifiers: Modifiers::default(), click_count: 1, first_mouse: false });
            frame(cx);
        };
        press(cx, NavigationDirection::Back);
        assert_eq!(selected(cx).as_deref(), Some("t-1"), "back selects the first task");
        press(cx, NavigationDirection::Forward);
        assert_eq!(selected(cx).as_deref(), Some("t-2"), "forward returns");
        view.update_in(cx, |this, window, cx| { this.run_as("nav.back", json!({}), false, window, cx); });
        assert_eq!(selected(cx).as_deref(), Some("t-1"), "the command does the same");
    }

    #[test]
    fn a_mod_registers_a_view_kind_that_opens_as_a_pane() {
        in_own_process("mod_view_kinds");
    }

    /// hc-8pn9wuyc slice 3: a mod declares a view kind in mod.json; it joins
    /// viewKinds() and opens through tab.new and pane.split as a mod pane.
    #[gpui::test]
    fn mod_view_kinds(cx: &mut gpui::TestAppContext) {
        use crate::layout::Content;
        use serde_json::json;
        if !running_alone("mod_view_kinds") { return; }
        let home = crate::mods::app_dir();
        let notes = home.join("mods/notes");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(notes.join("mod.json"), r#"{ "place": "none", "views": [{ "kind": "notes", "title": "Notes", "icon": "code", "where": ["sessions"] }] }"#).unwrap();
        std::fs::write(notes.join("main.js"), "export default () => null;").unwrap();
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.model.add_space("terminals", "", "/", crate::model::Tab::new("tt", "", "pt", "t9"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let kind = crate::features::views().into_iter().find(|k| k.kind == "notes").expect("the mod's kind is listed");
            assert_eq!((kind.title.as_str(), kind.mod_name.as_deref()), ("Notes", Some("notes")));
            let tab = this.run_as("tab.new", json!({ "space": "s-1", "view": "notes" }), false, window, cx);
            let pane = tab["pane"].as_str().unwrap_or_else(|| panic!("a pane: {tab}")).to_owned();
            let props = match this.model.tab(tab["tab"].as_str().unwrap()).unwrap().root.find(&pane).and_then(|n| n.content()) {
                Some(Content::Mod { name, props }) if name == "notes" => props.clone(),
                other => panic!("a notes pane: {other:?}"),
            };
            assert_eq!((&props["scope"], &props["space"], &props["session"], &props["cwd"]), (&json!("repo:a/app"), &json!("s-1"), &json!("s-1"), &json!("/r/app")), "it knows where it opened: {props}");
            let split = this.run_as("pane.split", json!({ "direction": "down", "pane": "pa", "view": "notes" }), false, window, cx);
            assert!(split["pane"].is_string(), "{split}");
            let plain = this.run_as("tab.new", json!({ "space": "terminals", "view": "notes" }), false, window, cx);
            assert!(plain["error"].as_str().is_some_and(|e| e.contains("only in a coding session")), "its where holds: {plain}");
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let panes = view.update(cx, |_, _| crate::mods::panes_for_test());
        let shown = panes.as_array().unwrap().iter().filter(|p| p["mod"] == "notes").collect::<Vec<_>>();
        assert_eq!(shown.len(), 2);
        assert!(shown.iter().all(|p| p["view"] == "notes" && p["title"] == "Notes" && p["icon"] == "code"), "a header names it as its kind: {shown:?}");
    }

    #[test]
    fn a_removed_session_color_stays_removed() {
        in_own_process("session_color_removal");
    }

    /// Hayden: a color could not be removed once set. Set, then clear: the
    /// plain space has no color left.
    #[gpui::test]
    fn session_color_removal(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("session_color_removal") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let color = |_: &gpui::Entity<super::AppWindow>, _: &mut gpui::VisualTestContext| crate::mods::shared(crate::sessions::SPACE_COLORS).and_then(|c| c.get("s1").cloned());
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
            this.run("session.color", json!({ "id": "s1", "color": "ansi5" }), window, cx);
        });
        assert_eq!(color(&view, cx), Some(json!("ansi5")));
        view.update_in(cx, |this, window, cx| this.run("session.color", json!({ "id": "s1", "color": null }), window, cx));
        assert_eq!(color(&view, cx), None);

        // t-rd1ourhx: the palette wrote a color for every session into this map.
        // A daemon session's color lives in its props, so those entries go.
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "terminals": []})]);
        crate::mods::set_shared(crate::sessions::SPACE_COLORS.into(), json!({ "s-1": "ansi6", "s1": "ansi5" }));
        view.update(cx, |this, cx| this.publish_model(cx));
        assert_eq!(crate::mods::shared(crate::sessions::SPACE_COLORS), Some(json!({ "s1": "ansi5" })));
        let tree_color = view.update(cx, |this, cx| this.sessions(cx).into_iter().find(|s| s.id == "s-1").map(|s| s.color));
        assert_eq!(tree_color, Some(None), "a session with no color prop shows none");
    }

    #[test]
    fn session_lifecycle_commands_belong_to_daemon_sessions() {
        in_own_process("session_lifecycle");
    }

    /// The lifecycle commands act on the daemon's sessions only; a stopped
    /// session keeps its row; the tree's X recycles a session; a person is
    /// asked before a delete and a script is not.
    #[gpui::test]
    fn session_lifecycle(cx: &mut gpui::TestAppContext) {
        use crate::sessions::tree::NodeId;
        use serde_json::json;
        if !running_alone("session_lifecycle") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![
            json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "owned": true, "terminals": []}),
            json!({"id": "s-2", "name": "old", "state": "stopped", "path": "/r/old", "repo": "a/app", "owned": false, "terminals": []}),
        ]);
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("p1", "plain", "", crate::model::Tab::new("a", "a", "pa", "t1"));
            for name in ["session.stop", "session.start", "session.recycle", "session.delete"] {
                let reply = this.run_as(name, json!({ "id": "p1" }), false, window, cx);
                assert!(reply["error"].as_str().unwrap().contains("not a daemon session"), "{name}: {reply}");
                let reply = this.run_as(name, json!({ "id": "nope" }), false, window, cx);
                assert!(reply["error"].as_str().unwrap().contains("not a daemon session"), "{name}: {reply}");
            }

            assert_eq!(this.tree_close_command(&NodeId::Session("s-1".into())), Some(("session.recycle", json!({ "id": "s-1" }))));
            assert_eq!(this.tree_close_command(&NodeId::Session("s-2".into())), Some(("session.recycle", json!({ "id": "s-2" }))));
            assert_eq!(this.tree_close_command(&NodeId::Session("p1".into())), None, "a plain space has no lifecycle");

            let rows = this.session_tree.rows(&this.sessions(cx));
            let stopped = rows.iter().find(|r| r.id == NodeId::Session("s-2".into())).expect("a stopped session keeps its row");
            assert!(stopped.stopped);
            assert!(!rows.iter().find(|r| r.id == NodeId::Session("s-1".into())).unwrap().stopped);

            let before = this.overlays.len();
            this.run("session.delete", json!({ "id": "s-2" }), window, cx);
            assert!(this.risk_waiting.is_some() && this.overlays.len() == before, "a person goes through the risk check before a delete");
        });
    }

    #[test]
    fn the_workspace_editor_opens_once_and_delete_asks_first() {
        in_own_process("workspace_editor_tabs");
    }

    /// `workspace.open` shows the editor as a tab, once per workspace; `workspace.new` always opens
    /// the create form; a person is asked before `workspace.delete`, with the machine and the chat count.
    #[gpui::test]
    fn workspace_editor_tabs(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("workspace_editor_tabs") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"chats"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        view.update(cx, |this, _| this.documents.entry(String::new()).or_default().available = true);
        crate::daemon::set_workspaces_for_test(vec![json!({"id": "local/workspace/homelab", "machine": "local", "name": "homelab", "key": "homelab", "external": false, "chats": 3})]);
        let id = "local/workspace/homelab";
        let opened = view.update_in(cx, |this, window, cx| this.run_as("workspace.open", json!({ "id": id }), false, window, cx));
        let tab = opened["tab"].as_str().unwrap_or_else(|| panic!("a tab: {opened}")).to_owned();
        let again = view.update_in(cx, |this, window, cx| this.run_as("workspace.open", json!({ "id": id }), false, window, cx));
        assert_eq!(again["tab"].as_str(), Some(tab.as_str()), "the same workspace is not opened twice");
        view.update(cx, |this, _| {
            assert_eq!(this.workspace_views.len(), 1);
            assert_eq!(this.model.tab(&tab).map(|t| t.name.as_str()), Some("homelab"));
        });
        // A click on the workspace row's name (or Enter on the row) asks for the editor: the shown tab, not a second one.
        view.update_in(cx, |this, window, cx| this.session_tree_open(Some(crate::sessions::tree::Action::Open(crate::sessions::tree::NodeId::Workspace(id.into()))), window, cx));
        view.update(cx, |this, _| assert_eq!(this.workspace_views.len(), 1, "the row's open focuses the editor tab it has"));
        let made = view.update_in(cx, |this, window, cx| this.run_as("workspace.new", json!({ "machine": "local" }), false, window, cx));
        assert_ne!(made["tab"], opened["tab"]);
        view.update(cx, |this, _| assert_eq!(this.workspace_views.len(), 2));

        view.update_in(cx, |this, window, cx| { this.run_as("workspace.delete", json!({ "id": id }), true, window, cx); });
        view.update(cx, |this, cx| {
            let question = this.question.as_ref().map(|(d, _)| (d.read(cx).title().to_owned(), d.read(cx).detail().to_owned()));
            assert_eq!(question, Some(("Delete workspace?".to_owned(), "homelab: its folder moves to the Trash on This computer and 3 chats are deleted.".to_owned())));
        });
    }

    #[test]
    fn a_workspace_editor_opens_by_its_own_chat_and_never_in_another_session() {
        in_own_process("workspace_editor_target");
    }

    /// t-rcj6xe8u: with another chat shown, Edit on a workspace whose chats
    /// are stopped (no space) or that has no chat opens the editor outside
    /// every session, never in the shown chat.
    #[gpui::test]
    fn workspace_editor_target(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("workspace_editor_target") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"chats"}},{"id":"main","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        view.update(cx, |this, _| this.documents.entry(String::new()).or_default().available = true);
        let ws = |key: &str| json!({"id": format!("local/workspace/{key}"), "machine": "local", "name": key, "key": key, "external": false, "chats": 1});
        crate::daemon::set_workspaces_for_test(vec![ws("homelab"), ws("notes"), ws("empty")]);
        let chat = |id: &str, workspace: &str, state: &str, created: &str| json!({"id": id, "machine": "local", "name": id, "kind": "chat", "workspace": format!("local/workspace/{workspace}"), "state": state, "created_at": created, "path": "/ws", "terminals": [], "refuses": []});
        crate::daemon::set_sessions_for_test(vec![
            chat("c-old", "homelab", "stopped", "2026-12-01T00:00:00Z"),
            chat("c-new", "homelab", "stopped", "2026-12-02T00:00:00Z"),
            chat("c-other", "notes", "active", "2026-12-03T00:00:00Z"),
        ]);
        view.update(cx, |this, _| {
            let tab = crate::model::Tab::with_pane("tb-other", "notes", crate::layout::Node::block("p-other".to_owned(), crate::layout::Content::View { view: "tasks".into(), props: serde_json::Value::Null }));
            this.model.add_space("c-other", "c-other", "/ws", tab);
            assert_eq!(this.model.active.as_deref(), Some("c-other"), "another workspace's chat is shown");
        });
        let opened = view.update_in(cx, |this, window, cx| this.run_as("workspace.open", json!({ "id": "local/workspace/homelab" }), false, window, cx));
        assert_eq!(opened["space"], crate::model::terminals_space(None), "a stopped chat has no space, and the shown chat is another workspace's: {opened}");
        view.update(cx, |this, _| assert_eq!(this.model.active.as_deref(), Some(crate::model::terminals_space(None).as_str()), "the editor is what shows"));
        let none = view.update_in(cx, |this, window, cx| this.run_as("workspace.open", json!({ "id": "local/workspace/empty" }), false, window, cx));
        assert_eq!(none["space"], crate::model::terminals_space(None), "no session's space: {none}");
        view.update_in(cx, |this, window, cx| { this.run_as("space.select", json!({ "id": "c-other" }), false, window, cx); });
        let own = view.update_in(cx, |this, window, cx| this.run_as("workspace.open", json!({ "id": "local/workspace/notes" }), false, window, cx));
        assert_eq!(own["space"], "c-other", "the shown chat is the workspace's own: {own}");
    }

    #[test]
    fn the_code_page_shows_every_chat_and_a_click_in_its_chats_section_shows_it() {
        in_own_process("chats_and_code_trees");
    }

    /// A chat hangs under its workspace in the Chats tree and never in the Sessions tree; the Code
    /// page shows every chat, and Pinned lists it while it is pinned. A workspace with no chat
    /// still has its row; another machine's workspace is grouped under its machine.
    #[gpui::test]
    fn chats_and_code_trees(cx: &mut gpui::TestAppContext) {
        use crate::sessions::tree::NodeId;
        use serde_json::json;
        if !running_alone("chats_and_code_trees") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"chats"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let chat = |id: &str, machine: &str, workspace: &str| json!({"id": id, "machine": machine, "name": "dns", "kind": "chat", "workspace": workspace, "state": "active", "path": "/ws", "terminals": []});
        crate::daemon::set_sessions_for_test(vec![
            chat("s-1", "local", "local/workspace/homelab"),
            json!({"id": "s-2", "machine": "local", "name": "app", "kind": "code", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []}),
        ]);
        let workspace = |id: &str, machine: &str, name: &str| json!({"id": id, "machine": machine, "name": name, "key": name});
        crate::daemon::set_workspaces_for_test(vec![workspace("local/workspace/homelab", "local", "homelab"), workspace("local/workspace/empty", "local", "empty")]);
        let code_ids = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| view.update(cx, |this, cx| this.session_tree.rows(&this.tree_sessions(cx)).into_iter().map(|r| r.id).collect::<Vec<_>>());
        let chat_rows = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| view.update(cx, |this, cx| this.chats_tree_rows(cx).1.into_iter().map(|r| (r.id, r.depth)).collect::<Vec<_>>());
        let pinned_ids = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| view.update(cx, |this, cx| this.pinned_snapshot(cx).map(|(_, _, rows)| rows.into_iter().map(|r| r.id).collect::<Vec<_>>()));
        let code_page = crate::pages::Tab { id: "code".into(), kind: "code".into(), ..Default::default() };
        let on_code_page = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, id: &str| view.update(cx, |this, _| this.page_shows(&code_page, id));

        crate::daemon::set_pins_for_test(vec![]);
        assert!(on_code_page(&view, cx, "s-1"), "an unpinned chat is on the Code page");
        assert!(on_code_page(&view, cx, "s-2"), "a code session always is");
        assert_eq!(pinned_ids(&view, cx), Some(vec![]), "Pinned is empty, and it knows it is loaded so it can say how to pin");
        let rows = chat_rows(&view, cx);
        assert_eq!(rows, [(NodeId::Workspace("local/workspace/homelab".into()), 0), (NodeId::Session("s-1".into()), 1)], "the empty workspace has no row, and code sessions stay out");

        crate::daemon::set_pins_for_test(vec![json!({"machine": "local", "kind": "session", "target": "s-1", "pinned_at": "2026-12-05T10:00:00Z"})]);
        assert!(on_code_page(&view, cx, "s-1"), "a pinned chat is on the Code page");
        assert_eq!(pinned_ids(&view, cx), Some(vec![NodeId::Session("s-1".into())]), "and in Pinned");
        assert!(!code_ids(&view, cx).contains(&NodeId::Session("s-1".into())), "never in the Sessions tree");
        assert!(chat_rows(&view, cx).contains(&(NodeId::Session("s-1".into()), 1)), "and it stays in the Chats tree");

        crate::daemon::set_pins_for_test(vec![]);
        assert!(on_code_page(&view, cx, "s-1"), "unpinned, it stays on the Code page");

        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "dns", "/ws", crate::model::Tab::new("a", "a", "pc", "t-c"));
            let row = this.chats_tree_rows(cx).1.into_iter().find(|r| r.id == NodeId::Session("s-1".into())).unwrap();
            let action = this.chats_tree.click(&row);
            this.session_tree_open(action, window, cx);
            assert_eq!(this.model.active.as_deref(), Some("s-1"), "a click on a chat row in the Chats section shows that chat");
        });

        crate::daemon::apply_snapshot_for_test(1, json!({"machine": "box", "sessions": [chat("box/s-9", "box", "box/workspace/gtm")], "workspaces": [workspace("box/workspace/gtm", "box", "gtm")], "runs": []}));
        let rows = chat_rows(&view, cx);
        assert!(rows.contains(&(NodeId::Machine(Some("box".into())), 0)) && rows.contains(&(NodeId::Workspace("box/workspace/gtm".into()), 1)) && rows.contains(&(NodeId::Session("box/s-9".into()), 2)), "{rows:?}");
    }

    #[test]
    fn agents_list_covers_sessions_and_chats_the_window_has_no_pane_for() {
        in_own_process("unplaced_agents");
    }

    /// A finished, unseen chat agent is in `agents()` although the window placed no pane for it
    /// (it was never opened here), and leaves once the person has seen it. A coding session's agent
    /// in a pane stays listed from its pane, with its pane and tab.
    #[gpui::test]
    fn unplaced_agents(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("unplaced_agents") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"chats"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let session = |id: &str, machine: &str, kind: &str, agent: &str, status: &str| json!({
            "id": id, "machine": machine, "name": format!("name {id}"), "kind": kind, "state": "active", "path": "/ws",
            "terminals": [{"name": "claude", "role": "agent", "address": agent, "status": status}, {"name": "sh", "role": "shell", "address": format!("{agent}-sh"), "status": null}]});
        crate::daemon::set_sessions_for_test(vec![session("s-chat", "local", "chat", "t4r", "done"), session("s-code", "local", "code", "t5c", "done")]);
        crate::daemon::apply_snapshot_for_test(1, json!({"machine": "box", "sessions": [session("box/s-9", "box", "chat", "box/t7", "working")], "workspaces": [], "runs": []}));
        let published = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| {
            view.update_in(cx, |this, _, cx| this.publish_model(cx));
            crate::mods::agents_for_test().as_array().unwrap().iter().map(|a| (a["address"].as_str().unwrap().to_owned(), a["status"].as_str().unwrap().to_owned(), a["pane"] != "")).collect::<Vec<_>>()
        };

        view.update(cx, |this, _| {
            this.model.add_space("s-code", "name s-code", "/ws", crate::model::Tab::new("a", "a", "pc", "t5c"));
            for addr in ["t4r", "t5c", "box/t7"] {
                this.model.set_word(addr, Some("working".into()), None, false);
                this.model.set_word(addr, Some("idle".into()), None, false);
            }
            this.model.set_word("box/t7", Some("working".into()), None, false);
        });
        let all = published(&view, cx);
        assert!(all.contains(&("t5c".into(), "done".into(), true)), "a session agent in a pane keeps its pane: {all:?}");
        assert!(all.contains(&("t4r".into(), "done".into(), false)), "a finished chat agent with no pane is listed: {all:?}");
        assert!(all.contains(&("box/t7".into(), "working".into(), false)), "another machine's chat agent is listed by its qualified address: {all:?}");
        assert!(!all.iter().any(|a| a.0.ends_with("-sh")), "only agents: {all:?}");

        view.update(cx, |this, _| { this.model.mark_seen(&["t4r".to_owned()]); });
        let all = published(&view, cx);
        assert!(all.contains(&("t4r".into(), "idle".into(), false)), "seen, it is idle and the Agents filter drops it: {all:?}");

        view.update_in(cx, |this, window, cx| { this.run_as("pane.focus", json!({ "terminal": "t4r" }), true, window, cx); });
        assert_eq!(view.update(cx, |this, _| this.shown_empty_session()).as_deref(), Some("s-chat"), "a row without a pane shows its session");
    }

    #[test]
    fn a_pinned_plain_terminal_reads_like_its_terminals_row() {
        in_own_process("pinned_plain_terminal");
    }

    /// A terminal in the Terminals space is no daemon session's: Pinned finds it through the
    /// model and names it by `terminal_name`'s rule, so a bare shell reads as its folder, not "t1".
    #[gpui::test]
    fn pinned_plain_terminal(cx: &mut gpui::TestAppContext) {
        use crate::sessions::tree::NodeId;
        use serde_json::json;
        if !running_alone("pinned_plain_terminal") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"pinned"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![]);
        crate::daemon::set_pins_for_test(vec![json!({"machine": "local", "kind": "terminal", "target": "t1", "pinned_at": "2026-12-05T10:00:00Z"})]);
        view.update(cx, |this, _| {
            this.model.add_space("terminals", "terminals", "/", crate::model::Tab::new("a", "", "pa", "t1"));
            this.live.insert("t1".into(), json!({ "address": "t1", "title": "t1", "argv": ["zsh"] }));
            this.cwds.insert("t1".into(), "/work/api".into());
        });
        let want = "api".to_owned();
        let rows = view.update(cx, |this, cx| this.pinned_snapshot(cx).map(|(_, _, rows)| rows)).expect("pins and sessions loaded");
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].missing, "the terminal is in the model, so its pin is not missing");
        assert_eq!(rows[0].label, want, "the Terminals row's label: the folder of a bare shell, not the address");
        assert_eq!(rows[0].id, NodeId::Terminal { session: String::new(), pane: "pa".into() });
    }

    #[test]
    fn a_chat_offers_and_runs_only_what_its_kind_supports() {
        in_own_process("chat_actions");
    }

    /// hc-ehr1pugp: the daemon's `refuses` decides. A chat's Recycle, Tasks and
    /// agent open are refused before any call, its row menu carries the list
    /// for the mod, and closing its space or its row stops it; a code session
    /// still recycles.
    #[gpui::test]
    fn chat_actions(cx: &mut gpui::TestAppContext) {
        use crate::sessions::tree::NodeId;
        use serde_json::json;
        if !running_alone("chat_actions") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let chat_refuses = json!(["session.recycle", "session.tasks", "session.open:agent"]);
        crate::daemon::set_sessions_for_test(vec![
            json!({"id": "c-1", "name": "dns", "kind": "chat", "workspace": "local/workspace/homelab", "state": "active", "path": "/ws", "terminals": [], "refuses": chat_refuses}),
            json!({"id": "s-1", "name": "app", "kind": "code", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": [], "refuses": []}),
        ]);
        let fake = FakeCalls::new();
        view.update_in(cx, |this, window, cx| {
            this.session_calls = fake.clone();
            for command in ["session.recycle", "session.tasks"] {
                let reply = this.run_as(command, json!({ "id": "c-1" }), false, window, cx);
                assert!(reply["error"].as_str().is_some_and(|e| e.contains("is a chat")), "{command}: {reply}");
            }
            let reply = this.run_as("session.open", json!({ "id": "c-1", "terminal": "agent" }), false, window, cx);
            assert!(reply["error"].as_str().is_some_and(|e| e.contains("session.open:agent")), "{reply}");

            let menu = this.row_menu(&NodeId::Session("c-1".into())).unwrap();
            assert_eq!(menu["props"]["refuses"], chat_refuses, "the mod's menu leaves out what the chat refuses");
            assert_eq!(this.tree_close_command(&NodeId::Session("c-1".into())).map(|(c, _)| c), Some("session.stop"));
            assert_eq!(this.tree_close_command(&NodeId::Session("s-1".into())).map(|(c, _)| c), Some("session.recycle"));

            this.documents.entry(String::new()).or_default().available = true;
            this.model.add_space("c-1", "dns", "/ws", crate::model::Tab::new("a", "a", "pa", "t1"));
            let reply = this.run_as("space.close", json!({ "id": "c-1" }), false, window, cx);
            assert_eq!(reply, json!({ "ok": true }));
        });
        cx.run_until_parked();
        assert_eq!(fake.calls.lock().unwrap().as_slice(), [("session.stop".to_owned(), json!({ "session": "c-1" }))], "nothing reached the daemon but the chat's stop");
        assert!(fake.risked.lock().unwrap().is_empty());
    }

    #[test]
    fn sessions_of_two_machines_stay_apart_and_send_their_qualified_ids() {
        in_own_process("remote_sessions");
    }

    /// The same name and id suffix on this machine and on box make two rows. A box snapshot
    /// or `missed` leaves this machine's rows alone, a stale list dims box's rows, and every
    /// lifecycle call carries the id as the daemon sent it.
    #[gpui::test]
    fn remote_sessions(cx: &mut gpui::TestAppContext) {
        use crate::sessions::tree::NodeId;
        use serde_json::json;
        if !running_alone("remote_sessions") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let row = |id: &str, machine: &str| json!({"id": id, "machine": machine, "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []});
        crate::daemon::set_sessions_for_test(vec![row("s-1a2b", "local")]);
        let box_snapshot = |sessions: Vec<serde_json::Value>| json!({"machine": "box", "sessions": sessions, "runs": []});
        crate::daemon::apply_snapshot_for_test(1, box_snapshot(vec![row("box/s-1a2b", "box")]));
        let fake = FakeCalls::new();
        view.update(cx, |this, _| this.session_calls = fake.clone());
        let tree = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| {
            view.update(cx, |this, cx| this.session_tree.rows(&this.sessions(cx)).into_iter().map(|r| (r.id, r.offline.is_some())).collect::<Vec<_>>())
        };
        let local = NodeId::Session("s-1a2b".into());
        let remote = NodeId::Session("box/s-1a2b".into());
        let listed = tree(&view, cx);
        assert!(listed.contains(&(local.clone(), false)) && listed.contains(&(remote.clone(), false)), "{listed:?}");

        view.update_in(cx, |this, window, cx| this.run("session.stop", json!({ "id": "box/s-1a2b" }), window, cx));
        view.update_in(cx, |this, window, cx| this.run("session.recycle", json!({ "id": "box/s-1a2b" }), window, cx));
        view.update_in(cx, |this, window, cx| this.run("session.delete", json!({ "id": "box/s-1a2b" }), window, cx));
        cx.run_until_parked();
        assert_eq!(fake.risked.lock().unwrap().as_slice(), ["box/s-1a2b"], "the risk dialog asks about the qualified id");
        assert_eq!(
            fake.calls.lock().unwrap().as_slice(),
            [("session.stop".to_owned(), json!({ "session": "box/s-1a2b" })), ("session.recycle".to_owned(), json!({ "session": "box/s-1a2b" }))]
        );
        view.update_in(cx, |this, window, cx| this.close_session_risk(window, cx));

        view.update(cx, |this, _| this.pending.clear());
        crate::daemon::apply_listed_for_test(&json!({
            "sessions": [row("s-1a2b", "local"), {"id": "box/s-1a2b", "machine": "box", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": [], "stale": true}],
            "machines": [{"name": "local", "state": "connected"}, {"name": "box", "state": "offline", "as_of": "2026-12-05T10:00:00Z", "stale": true}],
        }));
        let listed = tree(&view, cx);
        assert!(listed.contains(&(local.clone(), false)) && listed.contains(&(remote.clone(), true)), "box dims, this computer does not: {listed:?}");

        crate::daemon::apply_snapshot_for_test(9, box_snapshot(vec![]));
        let listed = tree(&view, cx);
        assert!(listed.iter().any(|(id, _)| *id == local) && !listed.iter().any(|(id, _)| *id == remote), "a box snapshot replaces box only: {listed:?}");
    }

    #[test]
    fn new_chat_entry_points_start_chats() {
        in_own_process("new_chat_entry_points");
    }

    /// The + on a workspace row starts a chat there at once (`chat.new`), on the workspace's own
    /// machine; the Chats header's + opens the dialog on its Chats segment; a broken or offline
    /// workspace is refused and the palette's list leaves it out.
    #[gpui::test]
    fn new_chat_entry_points(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("new_chat_entry_points") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"chats"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let fake = FakeCalls::new();
        view.update(cx, |this, _| this.session_calls = fake.clone());
        let chat = |id: &str, machine: &str, workspace: &str| json!({"id": id, "machine": machine, "name": "dns", "kind": "chat", "workspace": workspace, "state": "active", "path": "/ws", "terminals": []});
        let workspace = |id: &str, machine: &str, name: &str| json!({"id": id, "machine": machine, "name": name, "key": name});
        crate::daemon::set_machines_for_test(vec![json!({ "name": "box", "link": "connected" })]);
        crate::daemon::set_sessions_for_test(vec![chat("s-1", "local", "local/workspace/homelab"), json!({"id": "s-2", "machine": "local", "name": "homelab", "kind": "chat", "workspace": "local/workspace/other", "state": "active", "path": "/ws", "terminals": []})]);
        crate::daemon::set_workspaces_for_test(vec![workspace("local/workspace/homelab", "local", "homelab")]);
        crate::daemon::apply_snapshot_for_test(1, json!({"machine": "box", "sessions": [chat("box/s-9", "box", "box/workspace/gtm")], "workspaces": [workspace("box/workspace/gtm", "box", "gtm")], "runs": []}));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let dialog = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.new_session.as_ref().map(|(d, _)| d.clone()));

        let plus = cx.debug_bounds("sessions-band-new-local/workspace/homelab").expect("the workspace row has a +").center();
        cx.simulate_click(plus, Default::default());
        cx.run_until_parked();
        assert!(dialog(&view, cx).is_none(), "the row's + opens no dialog");
        let plus = cx.debug_bounds("sessions-band-new-box/workspace/gtm").expect("another machine's workspace row has a +").center();
        cx.simulate_click(plus, Default::default());
        cx.run_until_parked();
        assert!(dialog(&view, cx).is_none());
        assert_eq!(
            fake.calls.lock().unwrap().as_slice(),
            [
                ("session.create".to_owned(), json!({ "name": "homelab-2", "machine": "local", "workspace": "local/workspace/homelab" })),
                ("session.create".to_owned(), json!({ "name": "gtm", "machine": "box", "workspace": "box/workspace/gtm" })),
            ],
            "each + creates in its own workspace and machine; the name skips the one a session already has"
        );

        view.update_in(cx, |this, window, cx| this.run("chat.new", json!({ "workspace": "local/workspace/nope" }), window, cx));
        assert_eq!(fake.calls.lock().unwrap().len(), 2, "an unknown workspace calls nothing");
        let reply = view.update_in(cx, |this, window, cx| this.run_as("chat.new", json!({ "workspace": "local/workspace/nope" }), false, window, cx));
        assert!(reply["error"].as_str().unwrap().contains("no workspace"), "{reply}");

        let broken = json!({"id": "local/workspace/broken", "machine": "local", "name": "broken", "problems": ["agent-workspace.yaml is not valid"]});
        crate::daemon::set_workspaces_for_test(vec![workspace("local/workspace/homelab", "local", "homelab"), broken]);
        let reply = view.update_in(cx, |this, window, cx| this.run_as("chat.new", json!({ "workspace": "local/workspace/broken" }), false, window, cx));
        assert!(reply["error"].as_str().unwrap().contains("not valid"), "{reply}");
        assert_eq!(super::startable_workspaces(), json!([{ "id": "local/workspace/homelab", "machine": "local", "name": "homelab" }]));

        let plus = cx.debug_bounds("sessions-new").expect("the Chats header has a +").center();
        cx.simulate_click(plus, Default::default());
        cx.run_until_parked();
        let opened = dialog(&view, cx).expect("the header's + opens the dialog");
        assert_eq!(cx.read(|cx| opened.read(cx).mode()), crate::new_session::Mode::Chat);
    }

    #[test]
    fn the_plus_on_a_machine_grouped_repo_heading_opens_the_dialog_on_that_machine() {
        in_own_process("band_new_machine");
    }

    #[gpui::test]
    fn band_new_machine(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("band_new_machine") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let row = |id: &str, machine: &str| json!({"id": id, "machine": machine, "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []});
        crate::daemon::set_machines_for_test(vec![json!({ "name": "box", "link": "connected" })]);
        crate::daemon::set_sessions_for_test(vec![row("s-1a2b", "local")]);
        crate::daemon::apply_snapshot_for_test(1, json!({"machine": "box", "sessions": [row("box/s-1a2b", "box")], "runs": []}));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let dialog = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.new_session.as_ref().map(|(d, _)| d.clone()));
        assert!(dialog(&view, cx).is_none());

        let plus = cx.debug_bounds("sessions-band-new-box-a/app").expect("box's repo heading has a +").center();
        cx.simulate_click(plus, Default::default());
        cx.run_until_parked();
        let opened = dialog(&view, cx).expect("the + opens the dialog");
        assert_eq!(cx.read(|cx| opened.read(cx).machine().to_owned()), "box");
        view.update_in(cx, |this, window, cx| this.close_new_session(window, cx));

        let plus = cx.debug_bounds("sessions-band-new--a/app").or_else(|| cx.debug_bounds("sessions-band-new-local-a/app")).expect("this computer's repo heading has a +").center();
        cx.simulate_click(plus, Default::default());
        cx.run_until_parked();
        let opened = dialog(&view, cx).expect("the + opens the dialog");
        assert_eq!(cx.read(|cx| opened.read(cx).machine().to_owned()), "local");
    }

    /// Answers the daemon calls a lifecycle makes, and remembers them.
    struct FakeCalls {
        risked: std::sync::Mutex<Vec<String>>,
        risk: std::sync::Mutex<Result<crate::session_risk::Risk, String>>,
        fail: std::sync::Mutex<Option<ktrlr_proto::RpcError>>,
        calls: std::sync::Mutex<Vec<(String, serde_json::Value)>>,
        /// What a command answers; `{}` when it has no entry.
        answers: std::sync::Mutex<std::collections::BTreeMap<String, serde_json::Value>>,
    }

    impl FakeCalls {
        fn new() -> std::sync::Arc<FakeCalls> {
            std::sync::Arc::new(FakeCalls { risked: Default::default(), risk: std::sync::Mutex::new(Ok(Default::default())), fail: std::sync::Mutex::new(None), calls: Default::default(), answers: Default::default() })
        }

        fn answer(&self, command: &str, answer: serde_json::Value) {
            self.answers.lock().unwrap().insert(command.to_owned(), answer);
        }
    }

    impl crate::sessions::calls::SessionCalls for FakeCalls {
        fn risk(&self, session: &str) -> Result<crate::session_risk::Risk, String> {
            self.risked.lock().unwrap().push(session.to_owned());
            self.risk.lock().unwrap().clone()
        }

        fn lifecycle(&self, command: &str, params: serde_json::Value) -> Result<serde_json::Value, ktrlr_proto::RpcError> {
            self.calls.lock().unwrap().push((command.to_owned(), params));
            match self.fail.lock().unwrap().clone() {
                Some(e) => Err(e),
                None => Ok(self.answers.lock().unwrap().get(command).cloned().unwrap_or_else(|| serde_json::json!({}))),
            }
        }
    }

    #[test]
    fn a_session_with_no_tabs_shows_an_empty_view_that_starts_terminals() {
        in_own_process("empty_session_view");
    }

    /// hc-atd43o7v: closing every tab of a session leaves its row and an
    /// empty view; its buttons start terminals through `session.open`. With
    /// no space at all the pane area offers a New terminal button.
    #[gpui::test]
    fn empty_session_view(cx: &mut gpui::TestAppContext) {
        use crate::sessions::tree::{Action, NodeId};
        use serde_json::json;
        if !running_alone("empty_session_view") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[
            {"id":"tree","type":"block","content":{"view":"sessions"}},
            {"id":"main","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        view.update(cx, |this, _| this.documents.entry(String::new()).or_default().available = true);
        cx.run_until_parked();
        assert!(cx.debug_bounds("empty-new-terminal").is_some(), "no space open: the pane area has a New terminal button");

        let item = |state: &str| json!({"id": "s-1", "name": "app", "state": state, "path": "/r/app", "repo": "a/app", "branch": "main", "machine": "local", "terminals": []});
        let fake = FakeCalls::new();
        view.update(cx, |this, _| this.session_calls = fake.clone());
        for state in ["stopped", "active"] {
            crate::daemon::set_sessions_for_test(vec![item(state)]);
            view.update_in(cx, |this, window, cx| this.session_tree_open(Some(Action::Open(NodeId::Session("s-1".into()))), window, cx));
            cx.run_until_parked();
            assert_eq!(view.update(cx, |this, _| this.shown_empty_session()).as_deref(), Some("s-1"), "{state}: the empty view shows");
            assert!(cx.debug_bounds("empty-session-buttons").is_some(), "{state}: its buttons are drawn");
            assert!(cx.debug_bounds("empty-new-terminal").is_none());
            let rows = view.update(cx, |this, cx| this.session_tree.rows(&this.sessions(cx)));
            assert!(rows.iter().any(|r| r.id == NodeId::Session("s-1".into()) && r.active), "{state}: the row stays and is the shown one");
        }

        fake.calls.lock().unwrap().clear();
        view.update_in(cx, |this, window, cx| this.run("session.open", json!({ "id": "s-1", "terminal": "shell" }), window, cx));
        cx.run_until_parked();
        assert_eq!(fake.calls.lock().unwrap().as_slice(), [("session.open".to_owned(), json!({ "session": "s-1", "terminal": "shell" }))]);
        assert!(view.update(cx, |this, _| this.pending_space.is_some()), "the new terminal's space is shown once it is adopted");
    }

    #[test]
    fn recycle_and_delete_feel_instant() {
        in_own_process("session_lifecycle_is_optimistic");
    }

    /// hc-dn5aeo4z, hc-az9er13m: a person's recycle goes straight to the daemon, and the risk
    /// dialog opens only when the daemon refuses it for work at risk; a confirmed
    /// recycle or delete takes the session and its terminals out of the tree
    /// at once; a failed call puts the row back marked; a stop dims at once.
    #[gpui::test]
    fn session_lifecycle_is_optimistic(cx: &mut gpui::TestAppContext) {
        use crate::session_risk::{Risk, RiskState};
        use crate::sessions::tree::NodeId;
        use ktrlr_proto::{ErrorKind, RpcError};
        use serde_json::json;
        if !running_alone("session_lifecycle_is_optimistic") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let both = || vec![
            json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "owned": true,
                "terminals": [{"name": "claude", "role": "agent", "address": "t1"}]}),
            json!({"id": "s-2", "name": "other", "state": "active", "path": "/r/o", "repo": "a/app", "owned": false, "terminals": []}),
        ];
        crate::daemon::set_sessions_for_test(both());
        let fake = FakeCalls::new();
        let ids = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| {
            view.update(cx, |this, cx| this.session_tree.rows(&this.sessions(cx)).into_iter().map(|r| r.id).collect::<Vec<_>>())
        };
        let session = NodeId::Session("s-1".into());
        let terminal = NodeId::Terminal { session: "s-1".into(), pane: "t1".into() };
        view.update(cx, |this, _| this.session_calls = fake.clone());
        let before = ids(&view, cx);
        assert!(before.contains(&session) && before.contains(&terminal));

        // No check up front and no dialog: a slow check showed a loading dialog that closed itself (hc-az9er13m).
        view.update_in(cx, |this, window, cx| this.run("session.recycle", json!({ "id": "s-1" }), window, cx));
        assert!(view.update(cx, |this, _| this.session_risk.is_none() && this.pending.contains_key("s-1")), "the row leaves at once, with no dialog");
        cx.run_until_parked();
        cx.executor().advance_clock(super::RISK_LOADING_DELAY * 2);
        cx.run_until_parked();
        assert!(view.update(cx, |this, _| this.session_risk.is_none()));
        assert!(fake.risked.lock().unwrap().is_empty(), "the daemon's recycle checks for work at risk itself");
        assert_eq!(fake.calls.lock().unwrap().as_slice(), [("session.recycle".to_owned(), json!({ "session": "s-1" }))], "no force when nothing was at risk");

        // The daemon refuses for work at risk: the dialog opens with what it found, and confirming sends force.
        let refusal = RpcError::new(ErrorKind::Conflict, "session s-1 has 1 changed file").detail(json!({ "session": "s-1", "owned": true, "dirty": ["?? a"], "unpushed": [] }));
        *fake.fail.lock().unwrap() = Some(refusal);
        view.update_in(cx, |this, window, cx| {
            this.pending.clear();
            this.run("session.recycle", json!({ "id": "s-1" }), window, cx);
        });
        cx.run_until_parked();
        let dialog = view.update(cx, |this, _| this.session_risk.as_ref().map(|(d, _)| d.clone())).expect("work at risk opens the dialog");
        dialog.update(cx, |d, _| assert!(matches!(d.state(), RiskState::Ready(r) if !r.is_empty()) && d.needs_force()));
        fake.calls.lock().unwrap().clear();
        dialog.update(cx, |_, cx| cx.emit(crate::session_risk::SessionRiskEvent::Confirm));
        view.update(cx, |this, _| {
            assert!(this.session_risk.is_none() && this.pending.contains_key("s-1"));
        });
        assert!(!ids(&view, cx).iter().any(|id| matches!(id, NodeId::Session(s) if s == "s-1") || matches!(id, NodeId::Terminal { session, .. } if session == "s-1")), "the session and its terminals leave together");
        assert!(ids(&view, cx).contains(&NodeId::Session("s-2".into())));

        // A failed call gives the row back with a marker, and a toast.
        *fake.fail.lock().unwrap() = Some(RpcError::new(ErrorKind::Internal, "git broke"));
        let toasts = view.update(cx, |this, _| this.overlays.len());
        cx.run_until_parked();
        assert_eq!(fake.calls.lock().unwrap()[0], ("session.recycle".to_owned(), json!({ "session": "s-1", "force": true })));
        view.update(cx, |this, cx| {
            assert!(this.pending.is_empty());
            let rows = this.session_tree.rows(&this.sessions(cx));
            let row = rows.iter().find(|r| r.id == NodeId::Session("s-1".into())).expect("the row comes back");
            let note = row.note.clone().expect("marked failed");
            assert_eq!((note.text.as_str(), note.failed), ("recycle failed", true));
            assert!(rows.iter().any(|r| r.id == NodeId::Terminal { session: "s-1".into(), pane: "t1".into() }));
            assert_eq!(this.overlays.len(), toasts + 1, "a toast names the failure");
        });

        // The failure stays until the session changes state or the person tries again.
        view.update(cx, |this, cx| {
            this.settle_sessions(cx);
            assert!(this.failures.contains_key("s-1"));
        });
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "stopped", "path": "/r/app", "terminals": []})]);
        view.update(cx, |this, cx| {
            this.settle_sessions(cx);
            assert!(this.failures.is_empty());
        });
        crate::daemon::set_sessions_for_test(both());

        // A daemon event that removes the session retires its pending entry.
        *fake.fail.lock().unwrap() = None;
        view.update_in(cx, |this, window, cx| this.run("session.delete", json!({ "id": "s-2", "force": true }), window, cx));
        assert!(!ids(&view, cx).contains(&NodeId::Session("s-2".into())));
        cx.run_until_parked();
        assert!(view.update(cx, |this, _| this.pending.contains_key("s-2")), "success waits for the daemon's event");
        crate::daemon::set_sessions_for_test(vec![both().remove(0)]);
        view.update(cx, |this, cx| {
            this.settle_sessions(cx);
            assert!(this.pending.is_empty());
        });

        // A stop dims at once, with its terminals out of the tree, and a failure restores the row.
        crate::daemon::set_sessions_for_test(both());
        *fake.fail.lock().unwrap() = Some(RpcError::new(ErrorKind::Internal, "no"));
        view.update_in(cx, |this, window, cx| this.run("session.stop", json!({ "id": "s-1" }), window, cx));
        view.update(cx, |this, cx| {
            let rows = this.session_tree.rows(&this.sessions(cx));
            let row = rows.iter().find(|r| r.id == NodeId::Session("s-1".into())).unwrap();
            assert_eq!(row.note.as_ref().map(|n| (n.text.as_str(), n.failed)), Some(("stopping\u{2026}", false)));
            assert!(!row.stopped && !rows.iter().any(|r| matches!(&r.id, NodeId::Terminal { session, .. } if session == "s-1")));
        });
        cx.run_until_parked();
        view.update(cx, |this, cx| {
            let rows = this.session_tree.rows(&this.sessions(cx));
            let row = rows.iter().find(|r| r.id == NodeId::Session("s-1".into())).unwrap();
            assert_eq!(row.note.as_ref().map(|n| n.text.as_str()), Some("stop failed"));
            assert_eq!(row.count, 1);
        });

        // A failed risk check leaves Cancel and no primary.
        *fake.risk.lock().unwrap() = Err("daemon down".into());
        view.update_in(cx, |this, window, cx| this.run("session.delete", json!({ "id": "s-2" }), window, cx));
        cx.run_until_parked();
        let dialog = view.update(cx, |this, _| this.session_risk.as_ref().map(|(d, _)| d.clone())).expect("the dialog stays for Cancel");
        dialog.update(cx, |d, _| assert_eq!((d.state().clone(), d.can_confirm()), (RiskState::Failed("daemon down".into()), false)));

        // An agent's call has no loading dialog: straight to the op.
        view.update_in(cx, |this, window, cx| {
            this.close_session_risk(window, cx);
            this.session_calls = FakeCalls::new();
            let reply = this.run_as("session.recycle", json!({ "id": "s-1" }), false, window, cx);
            assert_eq!(reply, json!({ "ok": true }));
            assert!(this.session_risk.is_none() && this.pending.is_empty(), "an agent's call is not optimistic until the daemon accepts it");
        });
    }

    #[test]
    fn edit_opens_one_dialog_for_a_daemon_sessions_name_and_tags() {
        in_own_process("session_edit_dialog");
    }

    /// hc-nkvw2nl6: Edit, Shift-F2's rename and `session.tags` with no tags all open
    /// one Edit dialog for a daemon session; a space that is not the daemon's has none.
    #[gpui::test]
    fn session_edit_dialog(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("session_edit_dialog") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "tags": ["Bug"], "terminals": []})]);
        for (command, args) in [("session.edit", json!({ "id": "s-1" })), ("session.tags", json!({ "id": "s-1" })), ("space.rename", json!({ "id": "s-1" }))] {
            view.update_in(cx, |this, window, cx| {
                this.run(command, args.clone(), window, cx);
                assert!(this.item_edit.is_some(), "{command} opens Edit");
            });
            cx.run_until_parked();
            view.update_in(cx, |this, _, cx| {
                let dialog = this.item_edit.as_ref().map(|(d, _)| d.clone()).unwrap();
                assert_eq!(dialog.read(cx).id(), "s-1");
                assert_eq!(dialog.read(cx).name_selection(cx), 0..3, "{command}: the name \"app\" opens selected, to type over");
                dialog.update(cx, |_, cx| cx.emit(crate::item_edit::ItemEditEvent::Cancel));
            });
            view.update_in(cx, |this, _, _| assert!(this.item_edit.is_none(), "Cancel closes it"));
        }
        view.update_in(cx, |this, window, cx| {
            let reply = this.run_as("session.edit", json!({ "id": "s-nope" }), false, window, cx);
            assert!(reply["error"].is_string() && this.item_edit.is_none(), "a space that is not the daemon's has no Edit: {reply}");
        });
        crate::daemon::set_terminal_tags_for_test(&[("t1", &["hack"])]);
        crate::daemon::set_tasks_for_test(vec![json!({"id": "t-1", "title": "port", "tags": ["ui"], "status": "open"})]);
        view.update_in(cx, |this, _, _| this.model.add_space("plain", "", "/r/x", crate::model::Tab::new("a", "", "pa", "t1")));
        for (command, args, id) in [("terminal.edit", json!({ "terminal": "t1" }), "t1"), ("task.edit", json!({ "id": "t-1" }), "t-1")] {
            view.update_in(cx, |this, window, cx| {
                let reply = this.run_as(command, args, false, window, cx);
                assert!(reply.get("error").is_none(), "{command}: {reply}");
                let dialog = this.item_edit.as_ref().map(|(d, _)| d.clone()).expect("Edit opens");
                assert_eq!(dialog.read(cx).id(), id);
                dialog.update(cx, |_, cx| cx.emit(crate::item_edit::ItemEditEvent::Cancel));
            });
        }
        view.update_in(cx, |this, window, cx| {
            let reply = this.run_as("task.edit", json!({ "id": "t-nope" }), false, window, cx);
            assert!(reply["error"].is_string() && this.item_edit.is_none(), "{reply}");
        });
    }

    #[test]
    fn a_session_update_republishes_the_spaces_at_once() {
        in_own_process("session_update_republishes");
    }

    /// hc-vwcpr824: Notify me, Color and the like are session props the spaces list carries. A
    /// `session.updated` event must publish the model again, or a reopened menu shows the old state.
    #[gpui::test]
    fn session_update_republishes(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("session_update_republishes") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"main","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "chat", "state": "active", "path": "/d/c", "props": {}, "terminals": []})]);
        view.update_in(cx, |this, _, cx| {
            this.settle_sessions(cx);
            assert_eq!(this.sessions_published, super::published_daemon_state(), "a snapshot publishes");
        });
        let before = view.update(cx, |this, _| this.sessions_published);
        crate::daemon::apply_session_event_for_test(2, json!({"id": "s-1", "name": "chat", "state": "active", "path": "/d/c", "props": {crate::sessions::notify::SESSION_PROP: "always"}, "terminals": []}));
        cx.run_until_parked();
        view.update(cx, |this, _| {
            assert!(this.sessions_published.0 > before.0, "the daemon's change wakes the window, and it publishes again");
            assert_eq!(this.session_notify_mode("s-1"), crate::sessions::notify::Mode::Always, "what the next menu reads has the new state");
        });
        crate::daemon::apply_session_event_for_test(2, json!({"id": "s-1", "name": "chat", "state": "active", "path": "/d/c", "props": {}, "terminals": []}));
        let unchanged = view.update(cx, |this, _| this.sessions_published);
        view.update_in(cx, |this, _, cx| this.settle_sessions(cx));
        assert_eq!(view.update(cx, |this, _| this.sessions_published), unchanged, "an old seq changes nothing, so nothing publishes");

        let pins = view.update(cx, |this, _| this.sessions_published.1);
        crate::daemon::apply_event_for_test(json!({"seq": pins + 1, "machine": "local", "type": "pins", "data": {"pins": [{"machine": "local", "kind": "terminal", "target": "t7", "pinned_at": "2026-12-05T10:00:00Z"}]}}));
        cx.run_until_parked();
        assert_eq!(view.update(cx, |this, _| this.sessions_published.1), pins + 1, "a pin publishes again too");
    }

    #[test]
    fn notification_settings_and_item_modes_change_delivery_live() {
        in_own_process("notification_delivery_live");
    }

    /// settings.json `notifications` and a session's or agent's mode decide what a history row does
    /// as soon as the file changes, with no restart; the row itself is untouched.
    #[gpui::test]
    fn notification_delivery_live(cx: &mut gpui::TestAppContext) {
        use crate::sessions::notify::Delivery;
        use serde_json::json;
        if !running_alone("notification_delivery_live") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"main","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        std::fs::create_dir_all(crate::mods::app_dir()).unwrap();
        crate::daemon::set_sessions_for_test(vec![
            json!({"id": "s-1", "name": "chat", "kind": "chat", "state": "active", "path": "/d/c", "props": {}, "tags": ["noisy"], "terminals": []}),
        ]);
        let row = |event: &str, level: &str, machine: &str| json!({"id": 1, "machine": machine, "kind": "agent", "level": level, "event": event, "session": "s-1", "terminal": "t1", "read_at": null});
        let write = |text: &str| std::fs::write(crate::settings::path(), text).unwrap();
        let delivery = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, row: &serde_json::Value| {
            view.update_in(cx, |this, window, cx| {
                this.reload_config(window, cx);
                this.window_active = false;
                this.delivery_for(row, Some("t1"), false)
            })
        };
        let needs = row("needs_you", "needs", "local");
        let everything = Delivery { sound: true, toast: true, desktop: true, bounce: true };
        write("{}");
        assert_eq!(delivery(&view, cx, &needs), Delivery { sound: crate::settings::get().sounds.enabled, ..everything });

        write(r#"{"notifications":{"desktop":"never"}}"#);
        assert!(!delivery(&view, cx, &needs).desktop, "desktop never");
        write(r#"{"notifications":{"do_not_disturb":true}}"#);
        assert_eq!(delivery(&view, cx, &needs), Delivery { toast: true, ..Delivery::default() }, "do not disturb leaves a toast");
        write(r#"{"notifications":{"events":["finished"]}}"#);
        assert!(delivery(&view, cx, &needs).is_silent(), "needs_you is no longer wanted");
        assert!(!delivery(&view, cx, &row("finished", "info", "local")).is_silent());
        write(r#"{"notifications":{"kinds":["code"]}}"#);
        assert!(delivery(&view, cx, &needs).is_silent(), "a chat is not a wanted kind");
        write(r#"{"notifications":{"kinds":["chat"]}}"#);
        assert!(!delivery(&view, cx, &needs).is_silent());
        assert!(delivery(&view, cx, &row("needs_you", "needs", "box")).is_silent(), "another machine is its own kind");
        write(r#"{"notifications":{"mute_tags":["Noisy"]}}"#);
        assert!(delivery(&view, cx, &needs).is_silent(), "the session's tag is muted");
        write("{}");
        assert!(!delivery(&view, cx, &needs).is_silent());

        view.update_in(cx, |this, window, cx| {
            this.run_as("agent.notify", json!({ "terminal": "t1", "mode": "mute" }), false, window, cx);
            assert_eq!(this.agent_own_notify("t1"), "mute");
            assert!(this.delivery_for(&needs, Some("t1"), false).is_silent(), "a muted agent delivers nothing");
            assert!(this.run_as("agent.notify", json!({ "terminal": "t1", "mode": "loud" }), false, window, cx)["error"].is_string(), "an unknown mode is refused");
            this.run_as("agent.notify", json!({ "terminal": "t1", "mode": "default" }), false, window, cx);
            assert_eq!(this.agent_own_notify("t1"), "default");
            assert!(!this.delivery_for(&needs, Some("t1"), false).is_silent());
        });
        // Every global filter off: an item set to Always still alerts, one left on Default does not (t-x272ej8t).
        write(r#"{"notifications":{"events":[],"kinds":[]}}"#);
        assert!(delivery(&view, cx, &needs).is_silent(), "default follows the settings");
        view.update_in(cx, |this, window, cx| {
            this.run_as("agent.notify", json!({ "terminal": "t1", "mode": "always" }), false, window, cx);
            let d = this.delivery_for(&needs, Some("t1"), false);
            assert!(d.toast && d.desktop, "always opts the agent back in: {d:?}");
            this.run_as("agent.notify", json!({ "terminal": "t1", "mode": "default" }), false, window, cx);
            assert!(this.delivery_for(&needs, Some("t1"), false).is_silent());
            for args in [json!({ "id": "s-1" }), json!({ "id": "s-1", "mode": "on" }), json!({ "id": "s-1", "on": true })] {
                assert!(this.run_as("session.notify", args, false, window, cx)["error"].is_string(), "session.notify needs a known mode");
            }
        });
    }

    #[test]
    fn sound_set_copies_the_file_writes_the_setting_and_reset_removes_the_copy() {
        in_own_process("sound_set_round_trip");
    }

    #[gpui::test]
    fn sound_set_round_trip(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("sound_set_round_trip") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"main","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let home = crate::mods::app_dir();
        let source = home.join("elsewhere.wav");
        std::fs::write(&source, b"RIFF").unwrap();
        std::fs::write(home.join("notes.txt"), b"x").unwrap();
        let saved = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(crate::settings::path()).unwrap()).unwrap();
        let run = |cx: &mut gpui::VisualTestContext, args: serde_json::Value| view.update_in(cx, |this, window, cx| this.run_as("sound.set", args, false, window, cx));

        assert!(run(cx, json!({ "path": home.join("notes.txt") }))["error"].is_string(), "a bad extension is refused");
        assert!(run(cx, json!({ "path": home.join("gone.wav") }))["error"].is_string(), "a missing file is refused");
        assert!(!home.join("sounds").exists());

        let reply = run(cx, json!({ "path": source }));
        assert!(reply.get("error").is_none(), "{reply}");
        assert_eq!(std::fs::read(home.join("sounds/elsewhere.wav")).unwrap(), b"RIFF");
        assert_eq!(saved()["sounds"], json!({ "enabled": true, "file": "sounds/elsewhere.wav" }));
        assert_eq!(crate::settings::get().sounds.file.as_deref(), Some("sounds/elsewhere.wav"), "live reload sees it");

        run(cx, json!({ "path": null }));
        assert!(!home.join("sounds/elsewhere.wav").exists(), "reset deletes the copy");
        assert!(source.exists());
        assert_eq!(saved()["sounds"], json!({ "enabled": true }));
        assert_eq!(crate::settings::get().sounds.file, None);
    }

    #[test]
    fn runs_show_in_the_tree_the_toast_and_a_tab() {
        in_own_process("runs_slice");
    }

    /// hc-d84sdud5, slice 3: a creating row shows its step, a failed one its
    /// state and actions, a failed create toasts once and sticks, and a run
    /// opens as a tab that holds each live line once.
    #[gpui::test]
    fn runs_slice(cx: &mut gpui::TestAppContext) {
        use crate::sessions::tree::NodeId;
        use serde_json::json;
        if !running_alone("runs_slice") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[
            {"id":"tree","type":"block","size":{"px":260},"content":{"view":"sessions"}},
            {"id":"main","type":"block","content":{"tab":"active"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let detail = |id: &str, status: &str, error: Option<&str>, steps: serde_json::Value| json!({"run": {"id": id, "machine": "local", "kind": "session.create", "title": format!("Create session {id}"), "status": status, "error": error,
            "created_at": "2026-12-05T10:00:00Z", "started_at": "2026-12-05T10:00:00Z", "links": {"session_id": "s-2"}}, "steps": steps});
        crate::daemon::set_runs_for_test(vec![
            detail("r-1", "running", None, json!([{"idx": 0, "title": "Clone", "status": "succeeded"}, {"idx": 1, "title": "Start terminals", "status": "running"}])),
            detail("r-2", "failed", Some("fatal: repository 'x' not found"), json!([{"idx": 0, "title": "Clone", "status": "failed", "started_at": "2026-12-05T10:00:00Z", "ended_at": "2026-12-05T10:00:02Z"}])),
        ]);
        crate::daemon::set_sessions_for_test(vec![
            json!({"id": "s-1", "name": "slow", "state": "creating", "path": "/d/app-1", "remote": "git@github.com:acme/app.git", "repo": "", "run_id": "r-1", "terminals": []}),
            json!({"id": "s-2", "name": "broken", "state": "failed", "path": "/d/app-2", "remote": "git@github.com:acme/app.git", "repo": "", "run_id": "r-2", "terminals": []}),
        ]);
        let fake = FakeCalls::new();
        view.update_in(cx, |this, window, cx| {
            this.session_calls = fake.clone();
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let rows = this.session_tree.rows(&this.sessions(cx));
            let note = |id: &str| rows.iter().find(|r| r.id == NodeId::Session(id.into())).and_then(|r| r.note.clone()).expect("a note");
            let (creating, failed) = (note("s-1"), note("s-2"));
            assert_eq!((creating.text.as_str(), creating.busy, creating.failed), ("Start terminals", true, false), "the row shows the step the run is on");
            assert_eq!((failed.text.as_str(), failed.failed, failed.tip.as_deref()), ("failed", true, Some("fatal: repository 'x' not found")), "the tooltip is the headline");
            let groups: Vec<_> = rows.iter().filter(|r| matches!(r.id, NodeId::Repo { .. })).map(|r| r.label.clone()).collect();
            assert_eq!(groups, ["acme/app"], "both sessions group under the remote's repo, not their folders");
            let menu = |id: &str| this.row_menu(&NodeId::Session(id.into())).expect("a menu");
            assert_eq!((menu("s-2")["props"]["state"].clone(), menu("s-2")["props"]["run"].clone()), (json!("failed"), json!("r-2")), "the menu mod gets what it needs for Retry, Open log and Delete");
            assert_eq!(menu("s-1")["props"]["state"], json!("creating"));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("sessions-retry-s\0s-2").is_some(), "a failed row has Retry on hover");
        assert!(cx.debug_bounds("sessions-add-s\0s-2").is_none() && cx.debug_bounds("sessions-add-s\0s-1").is_none(), "no terminal can be added before the checkout exists");
        assert!(cx.debug_bounds("sessions-more-s\0s-1").is_some() && cx.debug_bounds("sessions-more-s\0s-2").is_some());

        // A create that fails while the app runs: one toast, once the run says why, and it stays.
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-3", "name": "late", "state": "creating", "path": "/d/late", "run_id": "r-3", "terminals": []})]);
        crate::daemon::apply_run_event_for_test(2, "run.created", detail("r-3", "running", None, json!([])));
        let toasts = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.overlays.iter().filter(|o| o.kind == super::OverlayKind::Toast).count());
        let before = toasts(&view, cx);
        view.update_in(cx, |this, window, cx| this.toast_failed_creates(window, cx));
        assert_eq!(toasts(&view, cx), before, "nothing failed yet");
        crate::daemon::apply_session_event_for_test(3, json!({"id": "s-3", "name": "late", "state": "failed", "path": "/d/late", "run_id": "r-3"}));
        view.update_in(cx, |this, window, cx| this.toast_failed_creates(window, cx));
        assert_eq!(toasts(&view, cx), before, "the run has not ended, so there is no headline yet");
        crate::daemon::apply_run_event_for_test(4, "run.updated", detail("r-3", "failed", Some("fatal: no such remote"), json!([])));
        view.update_in(cx, |this, window, cx| this.toast_failed_creates(window, cx));
        assert_eq!(toasts(&view, cx), before + 1, "the failure toasts");
        view.update(cx, |this, _| assert!(this.overlays.iter().rev().find(|o| o.kind == super::OverlayKind::Toast).is_some_and(|o| o.expires.is_none()), "it stays until dismissed"));
        view.update_in(cx, |this, window, cx| this.toast_failed_creates(window, cx));
        assert_eq!(toasts(&view, cx), before + 1, "once");

        // A bad daemon.json: one toast per new error, not one per reload that repeats it.
        let before = toasts(&view, cx);
        crate::daemon::apply_event_for_test(json!({"seq": 5, "machine": "local", "type": "config.invalid", "data": {"file": "daemon.json", "error": "expected `,` at line 3"}}));
        view.update_in(cx, |this, window, cx| this.toast_config_error(window, cx));
        assert_eq!(toasts(&view, cx), before + 1, "the error toasts");
        crate::daemon::apply_event_for_test(json!({"seq": 6, "machine": "local", "type": "config.invalid", "data": {"file": "daemon.json", "error": "expected `,` at line 3"}}));
        view.update_in(cx, |this, window, cx| this.toast_config_error(window, cx));
        assert_eq!(toasts(&view, cx), before + 1, "the same error again is not news");
        crate::daemon::apply_event_for_test(json!({"seq": 7, "machine": "box", "type": "config.invalid", "data": {"file": "daemon.json", "error": "remote"}}));
        view.update_in(cx, |this, window, cx| this.toast_config_error(window, cx));
        assert_eq!(toasts(&view, cx), before + 1, "another machine's daemon.json is its own");
        crate::daemon::apply_event_for_test(json!({"seq": 8, "machine": "local", "type": "config.changed", "data": {"file": "daemon.json", "error": null}}));
        crate::daemon::apply_event_for_test(json!({"seq": 9, "machine": "local", "type": "config.invalid", "data": {"file": "daemon.json", "error": "expected `,` at line 3"}}));
        view.update_in(cx, |this, window, cx| this.toast_config_error(window, cx));
        assert_eq!(toasts(&view, cx), before + 2, "fixed, then broken again, toasts again");

        // The run opens as a tab, once, and holds each live line once.
        let opened = view.update_in(cx, |this, window, cx| this.run_as("run.open", json!({ "id": "r-2" }), false, window, cx));
        let tab = opened["tab"].as_str().expect("a tab").to_owned();
        let again = view.update_in(cx, |this, window, cx| this.run_as("run.open", json!({ "id": "r-2" }), false, window, cx));
        assert_eq!(again["tab"].as_str(), Some(tab.as_str()), "the same run is not opened twice");
        view.update(cx, |this, _| {
            assert_eq!(this.run_views.len(), 1);
            assert_eq!(this.model.tab(&tab).map(|t| t.name.as_str()), Some("Create session r-2"));
        });
        let line = |id: i64, stream: &str, text: &str| json!({"id": id, "run_id": "r-2", "step": 0, "stream": stream, "text": text, "at": "2026-12-05T10:00:01Z"});
        crate::daemon::apply_run_event_for_test(5, "run.log", json!({"run_id": "r-2", "lines": [line(1, "system", "$ git clone x"), line(2, "stderr", "fatal: repository 'x' not found")]}));
        crate::daemon::apply_run_event_for_test(6, "run.log", json!({"run_id": "r-2", "lines": [line(2, "stderr", "fatal: repository 'x' not found"), line(3, "system", "exited with code 128")]}));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        assert_eq!(crate::daemon::with_runs(|r| r.lines_of("r-2").len()), 3, "line 2 came twice and is held once");
        assert!(cx.debug_bounds("run-step-0").is_some(), "the failed step is drawn");
        for selector in ["run-line-1", "run-line-2", "run-line-3"] {
            assert!(cx.debug_bounds(selector).is_some(), "failed steps are open: {selector}");
        }
        assert!(cx.debug_bounds("run-empty").is_none());

        // Cancel and Retry go to the daemon through the window.
        view.update_in(cx, |this, window, cx| {
            this.run("run.retry", json!({ "id": "r-2" }), window, cx);
            this.run("run.cancel", json!({ "id": "r-1" }), window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fake.calls.lock().unwrap().as_slice(), [("run.retry".to_owned(), json!({ "run": "r-2" })), ("run.cancel".to_owned(), json!({ "run": "r-1" }))]);
    }

    #[test]
    fn the_runs_page_lists_filters_and_shows_a_run() {
        in_own_process("runs_page");
    }

    /// hc-d84sdud5, slice 4: the Runs page lists runs newest first, filters
    /// them, shows the selected one beside the list, follows live events, and
    /// `runs.open` selects a run or narrows to a session.
    #[gpui::test]
    fn runs_page(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("runs_page") { return; }
        let layout = json!({ "id":"root", "type":"block", "content":{"view":"runs"} });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let detail = |id: &str, kind: &str, status: &str, at: &str, session: &str, steps: serde_json::Value| json!({"run": {"id": id, "machine": "local", "kind": kind, "title": format!("Run {id}"), "status": status, "error": null,
            "created_at": at, "started_at": at, "links": {"session_id": session}}, "steps": steps});
        let failed_step = json!([{"idx": 0, "title": "Clone", "status": "failed"}]);
        crate::daemon::set_runs_for_test(vec![
            detail("r-1", "session.create", "running", "2026-12-05T10:00:00Z", "s-1", json!([])),
            detail("r-2", "session.create", "failed", "2026-12-05T10:01:00Z", "s-2", failed_step),
            detail("r-3", "command", "succeeded", "2026-12-05T10:02:00Z", "", json!([])),
        ]);
        let listed = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| view.update(cx, |this, cx| this.runs_view.read(cx).listed());
        cx.run_until_parked();
        assert_eq!(listed(&view, cx), ["r-3", "r-2", "r-1"], "newest first");
        for selector in ["runs-row-r-1", "runs-row-r-2", "runs-row-r-3"] {
            assert!(cx.debug_bounds(selector).is_some(), "a row: {selector}");
        }
        assert!(cx.debug_bounds("runs-detail-empty").is_some(), "nothing is selected yet");

        // Filters narrow the list and are offered only for what exists.
        view.update(cx, |this, cx| this.runs_view.update(cx, |v, cx| v.pick("status:failed", cx)));
        assert_eq!(listed(&view, cx), ["r-2"]);
        view.update(cx, |this, cx| this.runs_view.update(cx, |v, cx| { v.pick("status:", cx); v.pick("kind:command", cx) }));
        assert_eq!(listed(&view, cx), ["r-3"]);
        view.update(cx, |this, cx| this.runs_view.update(cx, |v, cx| v.pick("kind:", cx)));

        // A run selected shows its steps beside the list.
        view.update_in(cx, |this, window, cx| this.run("runs.open", json!({ "id": "r-2" }), window, cx));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        view.update(cx, |this, cx| assert_eq!(this.runs_view.read(cx).selected(), Some("r-2")));
        assert!(cx.debug_bounds("runs-detail-empty").is_none());
        assert!(cx.debug_bounds("run-step-0").is_some(), "the failed run's step is drawn in the detail");

        // A live update changes the row's run: r-1 fails, so the failed filter lists it too.
        view.update(cx, |this, cx| this.runs_view.update(cx, |v, cx| v.pick("status:failed", cx)));
        assert_eq!(listed(&view, cx), ["r-2"]);
        crate::daemon::apply_run_event_for_test(2, "run.updated", detail("r-1", "session.create", "failed", "2026-12-05T10:00:00Z", "s-1", json!([])));
        cx.run_until_parked();
        assert_eq!(listed(&view, cx), ["r-2", "r-1"]);

        // runs.open with an id selects that run and clears the filters so it shows.
        view.update_in(cx, |this, window, cx| this.run("runs.open", json!({ "id": "r-3" }), window, cx));
        view.update(cx, |this, cx| {
            let runs = this.runs_view.read(cx);
            assert_eq!(runs.selected(), Some("r-3"));
            assert_eq!(runs.filters(), (None, None, None));
            assert_eq!(runs.listed(), ["r-3", "r-2", "r-1"]);
        });

        // runs.open with a session narrows the list to its runs and drops the selection.
        view.update_in(cx, |this, window, cx| this.run("runs.open", json!({ "session": "s-2" }), window, cx));
        view.update(cx, |this, cx| {
            let runs = this.runs_view.read(cx);
            assert_eq!(runs.filters().2, Some("s-2"));
            assert_eq!(runs.listed(), ["r-2"]);
            assert_eq!(runs.selected(), None);
        });
    }

    #[test]
    fn closing_a_space_follows_what_it_holds() {
        in_own_process("close_space_flows");
    }

    /// hc-atd43o7v: closing a session's space is a Recycle; the last tab of
    /// a session leaves the session in the tree; a plain space asks on the
    /// shared dialog with plurals and its display name.
    #[gpui::test]
    fn close_space_flows(cx: &mut gpui::TestAppContext) {
        use crate::sessions::tree::NodeId;
        use serde_json::json;
        if !running_alone("close_space_flows") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        let fake = FakeCalls::new();
        view.update_in(cx, |this, window, cx| {
            this.session_calls = fake.clone();
            this.documents.entry(String::new()).or_default().available = true;
            this.model.add_space("s-1", "app", "/r/app", crate::model::Tab::new("a", "a", "pa", "t1"));
            this.model.add_space("p1", "scratch", "/tmp", crate::model::Tab::new("b", "b", "pb", "t2"));
            this.model.space_mut("p1").unwrap().tabs.push(crate::model::Tab::new("c", "c", "pc", "t3"));
            let overlays = this.overlays.len();
            this.run("space.close", json!({ "id": "s-1" }), window, cx);
            assert!(this.pending.contains_key("s-1") && this.question.is_none() && this.overlays.len() == overlays, "a session's close is its Recycle, never the close-space confirm");
            this.pending.clear();

            // The last tab of a session closes the tab and keeps the session.
            this.run("tab.close", json!({ "id": "a" }), window, cx);
            assert!(this.model.space("s-1").is_none() && this.question.is_none());
            assert_eq!(this.tab_target(Some("s-1".into())), Ok("s-1".into()), "a new terminal can bring the session's space back");
            assert!(this.session_tree.rows(&this.sessions(cx)).iter().any(|r| r.id == NodeId::Session("s-1".into())), "the session stays in the tree");

            // A plain space asks, with plurals and its name.
            this.run("space.close", json!({ "id": "p1" }), window, cx);
            let (_, _) = this.question.as_ref().map(|(d, s)| (d.clone(), s)).expect("a plain space asks");
            let dialog = this.question.as_ref().unwrap().0.clone();
            assert_eq!((dialog.read(cx).title(), dialog.read(cx).detail()), ("Close 2 terminals?", "scratch - 2 tabs"));
            dialog.update(cx, |_, cx| cx.emit(crate::confirm::ConfirmEvent::Cancel));
        });
        cx.run_until_parked();
        view.update_in(cx, |this, window, cx| {
            assert!(this.question.is_none() && this.model.space("p1").is_some(), "Cancel keeps the space");
            this.run("space.close", json!({ "id": "p1" }), window, cx);
            let dialog = this.question.as_ref().unwrap().0.clone();
            dialog.update(cx, |_, cx| cx.emit(crate::confirm::ConfirmEvent::Confirm));
        });
        cx.run_until_parked();
        view.update(cx, |this, _| assert!(this.model.space("p1").is_none(), "Confirm closes it"));
    }

    #[test]
    fn a_press_on_a_divider_over_a_section_header_resizes_and_lets_go() {
        in_own_process("section_divider_press");
    }

    /// Hayden (hc-k2zm3wvp): dragging a section header sometimes moved a few
    /// pixels and stuck. The divider's grab area reaches into the header
    /// below it, so a press there started the divider and the section drag
    /// together; once the section drag occluded the window, the divider
    /// never saw its moves or its release.
    #[gpui::test]
    fn section_divider_press(cx: &mut gpui::TestAppContext) {
        use gpui::MouseButton;
        use serde_json::json;
        if !running_alone("section_divider_press") { return; }
        let block = |id: &str, title: &str| json!({ "id": id, "title": title, "type": "block", "size": { "weight": 1 }, "content": { "mod": "unused" } });
        let layout = json!({ "id":"root", "type":"row", "children":[
            { "id": super::session_tree::SECTIONS, "type": "column", "divider": { "width": 1, "color": "border" }, "children": [block("a", "A"), block("b", "B")] }
        ] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let top = view.update(cx, |this, _| this.bounds.borrow().get("b").copied().expect("section b drawn"));
        let press = gpui::point(top.center().x, top.top() + gpui::px(1.0));
        let state = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| (this.drag.is_some(), this.section_drag.is_some()));
        cx.simulate_mouse_down(press, MouseButton::Left, Default::default());
        for step in 1..=6 {
            cx.simulate_mouse_move(gpui::point(press.x, press.y + gpui::px(5.0 * step as f32)), MouseButton::Left, Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        assert_eq!(state(&view, cx), (true, false), "the divider has the press, not the section drag");
        cx.simulate_mouse_up(gpui::point(press.x, press.y + gpui::px(30.0)), MouseButton::Left, Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(state(&view, cx), (false, false), "the release ends it: nothing stays latched");
        let after = view.update(cx, |this, _| this.bounds.borrow().get("b").copied().unwrap());
        assert!((after.top() - top.top() - gpui::px(30.0)).abs() <= gpui::px(3.0), "the divider followed the pointer: {top:?} -> {after:?}");
        // Every press across both headers (the divider strip included), dragged
        // up and down by small and large steps: each gesture lets go on release.
        for section in ["a", "b"] {
            for offset in (0..40).step_by(3) {
                for dy in [-60.0f32, -6.0, 3.0, 6.0, 60.0] {
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                    let b = view.update(cx, |this, _| this.bounds.borrow().get(section).copied().unwrap());
                    let at = gpui::point(b.center().x, b.top() + gpui::px(offset as f32));
                    cx.simulate_mouse_down(at, MouseButton::Left, Default::default());
                    for k in 1..=4 {
                        cx.simulate_mouse_move(gpui::point(at.x, at.y + gpui::px(dy * k as f32 / 4.0)), MouseButton::Left, Default::default());
                        cx.update(|window, cx| window.draw(cx).clear(cx));
                    }
                    cx.simulate_mouse_up(gpui::point(at.x, at.y + gpui::px(dy)), MouseButton::Left, Default::default());
                    cx.run_until_parked();
                    assert_eq!(state(&view, cx), (false, false), "latched after {section} +{offset}px by {dy}");
                }
            }
        }
        // A double-click on the divider gives both sections the file's sizes again.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let moved = view.update(cx, |this, _| this.bounds.borrow().get("b").copied().unwrap());
        assert!((moved.top() - top.top()).abs() > gpui::px(10.0), "the sweep left the divider elsewhere");
        let on_line = gpui::point(moved.center().x, moved.top() - gpui::px(0.5));
        cx.simulate_event(gpui::MouseDownEvent { position: on_line, button: MouseButton::Left, modifiers: Default::default(), click_count: 2, first_mouse: false });
        cx.simulate_mouse_up(on_line, MouseButton::Left, Default::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let reset = view.update(cx, |this, _| this.bounds.borrow().get("b").copied().unwrap());
        assert!((reset.top() - top.top()).abs() < gpui::px(1.0), "back to {top:?}, at {reset:?}");
        assert_eq!(state(&view, cx), (false, false));
    }

    #[test]
    fn an_auto_section_follows_its_rows_up_to_a_cap_and_a_drag_makes_it_manual() {
        in_own_process("section_auto_height");
    }

    /// The sections column sizes an auto section from what its view reports, the last open one
    /// fills, and a drag on a section's edge or `layout.auto` turns auto off (hc-7vq78gni).
    #[gpui::test]
    fn section_auto_height(cx: &mut gpui::TestAppContext) {
        use gpui::MouseButton;
        use serde_json::json;
        if !running_alone("section_auto_height") { return; }
        let block = |id: &str, extra: serde_json::Value| {
            let mut b = json!({ "id": id, "title": id, "type": "block", "size": { "weight": 1 }, "content": { "mod": "unused" } });
            b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            b
        };
        let layout = json!({ "id":"root", "type":"row", "children":[
            { "id": super::session_tree::SECTIONS, "type": "column", "divider": { "width": 1, "color": "border" }, "children": [
                block("a", json!({ "auto": true })), block("b", json!({ "auto": true })), block("c", json!({})), block("d", json!({ "collapsed": true }))
            ] }
        ] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
        let bounds = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, id: &str| view.update(cx, |this, _| this.bounds.borrow().get(id).copied().unwrap());
        cx.run_until_parked();
        draw(cx);
        draw(cx);
        let column = bounds(&view, cx, super::session_tree::SECTIONS).size.height;

        view.update(cx, |this, _| {
            let mut content = this.section_content.borrow_mut();
            content.insert("a".into(), 120.0);
            content.insert("b".into(), 100_000.0);
        });
        draw(cx);
        draw(cx);
        assert_eq!(bounds(&view, cx, "a").size.height, gpui::px(120.0), "as tall as its rows");
        let cap = bounds(&view, cx, "b").size.height;
        assert!((cap - (column - gpui::px(3.0)) * 0.4).abs() <= gpui::px(1.0), "capped at 40% of the column: {cap:?} of {column:?}");
        let (c, d) = (bounds(&view, cx, "c").size.height, bounds(&view, cx, "d").size.height);
        assert_eq!(d, gpui::px(super::COLLAPSED), "a folded section is its header row");
        assert!((c + d + cap + gpui::px(120.0) + gpui::px(3.0) - column).abs() <= gpui::px(2.0), "the last open one takes the rest: {c:?}");

        // Dragging the edge under a: it keeps that height from now on.
        let edge = view.update(cx, |this, _| { let a = this.bounds.borrow().get("a").copied().unwrap(); gpui::point(a.center().x, a.bottom() + gpui::px(0.5)) });
        cx.simulate_mouse_down(edge, MouseButton::Left, Default::default());
        for step in 1..=4 {
            cx.simulate_mouse_move(gpui::point(edge.x, edge.y + gpui::px(10.0 * step as f32)), MouseButton::Left, Default::default());
            draw(cx);
        }
        cx.simulate_mouse_up(gpui::point(edge.x, edge.y + gpui::px(40.0)), MouseButton::Left, Default::default());
        cx.run_until_parked();
        draw(cx);
        view.update(cx, |this, _| {
            let a = this.shown_chrome().find("a").unwrap();
            assert!(!a.auto && matches!(a.size, Some(super::Span::Px { .. })), "a is manual now: {:?}", (a.auto, a.size));
            assert!(this.shown_chrome().find("b").unwrap().auto, "its neighbour is not touched");
        });
        let dragged = bounds(&view, cx, "a").size.height;
        assert!((dragged - gpui::px(160.0)).abs() <= gpui::px(3.0), "{dragged:?}");
        view.update(cx, |this, _| { this.section_content.borrow_mut().insert("a".into(), 20.0); });
        draw(cx);
        assert_eq!(bounds(&view, cx, "a").size.height, dragged, "rows no longer change it");

        // The command flips it: off keeps the height shown, on follows the rows again.
        view.update_in(cx, |this, window, cx| this.run("layout.auto", json!({ "id": "b" }), window, cx));
        draw(cx);
        view.update(cx, |this, _| {
            let b = this.shown_chrome().find("b").unwrap();
            assert!(!b.auto && matches!(b.size, Some(super::Span::Px { px }) if (px - f32::from(cap)).abs() < 1.5), "{:?}", (b.auto, b.size));
        });
        view.update_in(cx, |this, window, cx| this.run("layout.auto", json!({ "id": "b", "auto": true }), window, cx));
        assert!(view.update(cx, |this, _| this.shown_chrome().find("b").unwrap().auto));
    }

    #[test]
    fn the_task_detail_resizes_from_its_edge_and_a_double_click_resets_it() {
        in_own_process("task_detail_resize");
    }

    #[gpui::test]
    fn task_detail_resize(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton, MouseDownEvent};
        use serde_json::json;
        if !running_alone("task_detail_resize") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "tasks": true }"#).unwrap();
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"content","type":"block","content":{"view":"tasks"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_tasks_for_test(vec![json!({ "id": "t-1", "title": "Parser rework", "status": "open", "type": "task", "tags": [], "repo": "", "session_id": "", "blocked": false })]);
        view.update_in(cx, |this, window, cx| { this.run_as("tasks.open", json!({ "id": "t-1", "view": "list" }), false, window, cx); });
        cx.run_until_parked();
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
        draw(cx);
        draw(cx);
        let tasks = view.update(cx, |this, _| this.tasks_view.clone());
        let widths = |cx: &mut gpui::VisualTestContext| tasks.update(cx, |t, _| t.detail_widths());
        let (kept, drawn) = widths(cx);
        assert!(kept.is_none() && drawn > gpui::px(0.0), "the default width at first: {kept:?} {drawn:?}");
        let size = cx.update(|window, _| window.viewport_size());
        let edge = gpui::point(size.width - drawn, size.height / 2.0);
        cx.simulate_mouse_down(edge, MouseButton::Left, Default::default());
        for k in 1..=4 {
            cx.simulate_mouse_move(gpui::point(edge.x - gpui::px(25.0 * k as f32), edge.y), MouseButton::Left, Default::default());
            draw(cx);
        }
        cx.simulate_mouse_up(gpui::point(edge.x - gpui::px(100.0), edge.y), MouseButton::Left, Default::default());
        draw(cx);
        let zoom = crate::settings::zoom();
        let (kept, after) = widths(cx);
        let want = f32::from(drawn + gpui::px(100.0)) / zoom;
        assert!(kept.is_some_and(|k| (k - want).abs() < 2.0), "dragging the edge left by 100 px widens it: {kept:?}, want {want}");
        assert!((after - drawn - gpui::px(100.0)).abs() <= gpui::px(3.0), "drawn {drawn:?} -> {after:?}");
        let saved = crate::mods::shared("tasks.detail-width").and_then(|v| v["page"].as_f64());
        assert!(saved.is_some_and(|s| (s as f32 - want).abs() < 2.0), "kept per page in shared.json: {saved:?}");
        let edge = gpui::point(size.width - after, size.height / 2.0);
        cx.simulate_event(MouseDownEvent { position: edge, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 2, first_mouse: false });
        cx.simulate_mouse_up(edge, MouseButton::Left, Default::default());
        draw(cx);
        assert_eq!(widths(cx).0, None, "a double-click goes back to the default width");
        assert_eq!(crate::mods::shared("tasks.detail-width").and_then(|v| v.get("page").cloned()), None, "and forgets the kept one");
    }

    #[test]
    fn a_tasks_tab_keeps_its_search_and_board_across_a_restart() {
        in_own_process("tasks_tab_scope");
    }

    /// hc-bsqvyci8: a Tasks tab's query lived only in its view, so a restart showed everything.
    #[gpui::test]
    fn tasks_tab_scope(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("tasks_tab_scope") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "tasks": true }"#).unwrap();
        let code = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let tasks = json!({ "id":"root", "type":"row", "children":[{"id":"content","type":"block","content":{"view":"tasks"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", code.clone());
        std::fs::create_dir_all(crate::window::layout_path("code").parent().unwrap()).unwrap();
        std::fs::write(crate::window::layout_path("code"), code.to_string()).unwrap();
        std::fs::write(crate::window::layout_path("tasks"), tasks.to_string()).unwrap();
        let tab = |id: &str| crate::pages::load(&crate::pages::kinds()).get(id).cloned().unwrap_or_else(|| panic!("no tab {id}"));
        view.update_in(cx, |this, window, cx| {
            this.run_as("tasks.open", json!({ "query": "tag:orchestrator", "view": "board" }), false, window, cx);
        });
        cx.run_until_parked();
        let id = crate::pages::load(&crate::pages::kinds()).active.expect("a Tasks tab");
        assert_eq!((tab(&id).query.as_deref(), tab(&id).mode.as_deref()), (Some("tag:orchestrator"), Some("board")), "tasks.open writes the tab");
        view.update_in(cx, |this, window, cx| {
            this.run_as("page.filter", json!({ "filter": "is:assigned" }), false, window, cx);
            assert_eq!(this.shown_tasks_view().read(cx).scope(cx), ("is:assigned".to_owned(), true), "page.filter sets a Tasks tab's search");
            assert_eq!(this.code_filter.read(cx).text(cx), "", "and leaves the Code sidebar's field alone");
            // A restart: the views are made again from the saved tabs.
            this.tasks_views.clear();
            this.run_as("layout.switch", json!({ "name": "code" }), false, window, cx);
            this.run_as("page.select", json!({ "id": id }), false, window, cx);
            assert_eq!(this.shown_tasks_view().read(cx).scope(cx), ("is:assigned".to_owned(), true), "the tab opens on its own search and board");
        });
        let tabs = crate::pages::load(&crate::pages::kinds());
        assert!(tabs.open.iter().filter(|t| t.kind == "code").all(|t| t.query.is_none()), "a Tasks search never lands on a Code tab: {:?}", tabs.open);
    }

    #[test]
    fn saved_views_open_as_tabs_and_save_back_to_settings() {
        in_own_process("saved_views");
    }

    /// hc-bsqvyci8, hc-ql3lreiy (option A): a view opens as its own tab titled after it; Save
    /// updates the view and the tabs that still showed it; Save as makes one; delete keeps tabs.
    #[gpui::test]
    fn saved_views(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("saved_views") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "tasks": true }"#).unwrap();
        std::fs::write(crate::settings::path(), r#"{ "views": { "tasks": [{ "id": "orch", "name": "Orchestrator Backlog", "query": "tag:orchestrator", "mode": "board" }], "code": [{ "id": "watched", "name": "Watched Sessions", "query": "tag:watched" }] } }"#).unwrap();
        let code = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let tasks = json!({ "id":"root", "type":"row", "children":[{"id":"content","type":"block","content":{"view":"tasks"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", code.clone());
        std::fs::create_dir_all(crate::window::layout_path("code").parent().unwrap()).unwrap();
        std::fs::write(crate::window::layout_path("code"), code.to_string()).unwrap();
        std::fs::write(crate::window::layout_path("tasks"), tasks.to_string()).unwrap();
        let shown = |id: &str| crate::pages::load(&crate::pages::kinds()).shown(&crate::pages::kinds()).into_iter().find(|p| p["id"] == id).unwrap_or_else(|| panic!("no tab {id}"));
        let saved = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(crate::settings::path()).unwrap()).unwrap()["views"].clone();
        let (one, two) = view.update_in(cx, |this, window, cx| {
            this.reload_config(window, cx);
            let one = this.run_as("view.open", json!({ "kind": "tasks", "id": "orch" }), false, window, cx)["id"].as_str().expect("a tab").to_owned();
            assert_eq!(this.shown_tasks_view().read(cx).scope(cx), ("tag:orchestrator".to_owned(), true), "the tab shows the view's search and board");
            let two = this.run_as("view.open", json!({ "kind": "tasks", "id": "orch" }), false, window, cx)["id"].as_str().expect("a tab").to_owned();
            assert_ne!(one, two, "each open is its own tab");
            assert!(this.run_as("view.open", json!({ "kind": "code", "id": "watched" }), false, window, cx)["id"].is_string(), "a Code view opens a Code tab");
            assert_eq!(this.code_filter.read(cx).text(cx), "tag:watched", "a Code view fills the sidebar's filter");
            assert!(this.run_as("view.open", json!({ "kind": "tasks", "id": "nope" }), false, window, cx)["error"].is_string());
            (one, two)
        });
        assert_eq!(shown(&one)["title"], "Orchestrator Backlog", "titled after its view");
        assert_eq!(shown(&one)["view"], json!({ "id": "orch", "name": "Orchestrator Backlog", "edited": false }));
        view.update_in(cx, |this, window, cx| {
            this.run_as("page.filter", json!({ "id": one, "filter": "tag:orchestrator is:assigned" }), false, window, cx);
            this.run_as("page.filter", json!({ "id": two, "filter": "tag:other" }), false, window, cx);
        });
        assert_eq!(shown(&one)["view"]["edited"], true, "an edited query shows as edited");
        view.update_in(cx, |this, window, cx| {
            let reply = this.run_as("view.save", json!({ "id": one }), false, window, cx);
            assert_eq!(reply, json!({ "id": "orch" }), "Save updates the tab's view");
        });
        assert_eq!(saved()["tasks"][0]["query"], "tag:orchestrator is:assigned", "written to settings.json");
        assert_eq!(saved()["code"][0]["id"], "watched", "the other views stay");
        assert_eq!(shown(&one)["view"]["edited"], false);
        assert_eq!(shown(&two)["query"], "tag:other", "a tab someone edited keeps its own query");
        view.update_in(cx, |this, window, cx| {
            assert!(this.run_as("view.save", json!({ "id": two, "new": true }), false, window, cx)["error"].as_str().unwrap().contains("name"));
            let reply = this.run_as("view.save", json!({ "id": two, "new": true, "name": "Other work" }), false, window, cx);
            assert_eq!(reply, json!({ "id": "other-work" }), "Save as makes a view from the tab");
        });
        assert_eq!(shown(&two)["title"], "Other work");
        assert_eq!(saved()["tasks"][1], json!({ "id": "other-work", "name": "Other work", "query": "tag:other", "mode": "board" }));
        view.update_in(cx, |this, window, cx| {
            assert!(this.run_as("view.delete", json!({ "kind": "tasks", "id": "other-work" }), false, window, cx).get("error").is_none());
        });
        assert_eq!((shown(&two)["view"].clone(), shown(&two)["query"].clone()), (json!(null), json!("tag:other")), "a deleted view's tab keeps its query");
        assert_eq!(saved()["tasks"].as_array().map(Vec::len), Some(1));
        // Option B: the switcher puts a view in the tab, or shows everything again.
        view.update_in(cx, |this, window, cx| {
            this.run_as("page.select", json!({ "id": two }), false, window, cx);
            assert!(this.run_as("view.apply", json!({ "id": two, "view": "orch" }), false, window, cx).get("error").is_none());
            assert_eq!(this.shown_tasks_view().read(cx).scope(cx), ("tag:orchestrator is:assigned".to_owned(), true), "the tab shows the view's search and board");
            assert!(this.run_as("view.apply", json!({ "id": two, "view": "nope" }), false, window, cx)["error"].is_string());
        });
        assert_eq!(shown(&two)["view"], json!({ "id": "orch", "name": "Orchestrator Backlog", "edited": false }));
        view.update_in(cx, |this, window, cx| {
            this.run_as("view.apply", json!({ "id": two }), false, window, cx);
            assert_eq!(this.shown_tasks_view().read(cx).scope(cx), (String::new(), false), "no view: everything");
            let menus = this.overlays.len();
            assert!(this.run_as("view.menu", json!({ "id": two }), false, window, cx).get("error").is_none());
            assert_eq!(this.overlays.len(), menus + 1, "view.menu opens the menu");
        });
        assert_eq!((shown(&two)["view"].clone(), shown(&two)["query"].clone()), (json!(null), json!(null)));
    }

    #[test]
    fn a_code_view_shows_its_sidebar_sections_and_saves_them() {
        in_own_process("code_view_sections");
    }

    /// Hayden on #182: a Code view carries its filter and which sidebar sections show, not the panes.
    #[gpui::test]
    fn code_view_sections(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("code_view_sections") { return; }
        std::fs::create_dir_all(crate::mods::app_dir()).unwrap();
        std::fs::write(crate::settings::path(), r#"{ "views": { "code": [{ "id": "watched", "name": "Watched", "query": "tag:watched", "sections": ["sessions", "nope"] }] } }"#).unwrap();
        let block = |id: &str, title: &str| json!({ "id": id, "title": title, "type": "block", "size": { "weight": 1 }, "content": { "mod": "unused" } });
        let code = json!({ "id":"root", "type":"row", "children":[
            { "id": super::session_tree::SECTIONS, "type": "column", "children": [block("sessions", "Sessions"), block("terminals", "Terminals"), block("agents", "Agents")] }
        ] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", code.clone());
        std::fs::create_dir_all(crate::window::layout_path("code").parent().unwrap()).unwrap();
        std::fs::write(crate::window::layout_path("code"), code.to_string()).unwrap();
        let shown = |this: &super::AppWindow| this.sidebar_sections().into_iter().filter(|(_, s)| *s).map(|(id, _)| id).collect::<Vec<_>>();
        view.update_in(cx, |this, window, cx| {
            this.reload_config(window, cx);
            this.run_as("layout.switch", json!({ "name": "code" }), false, window, cx);
            assert_eq!(shown(this), ["sessions", "terminals", "agents"]);
            let reply = this.run_as("view.open", json!({ "kind": "code", "id": "watched" }), false, window, cx);
            let page = reply["id"].as_str().unwrap_or_else(|| panic!("a tab: {reply}")).to_owned();
            assert_eq!(shown(this), ["sessions"], "the view's sections show and the others hide; one the layout lacks is skipped");
            this.run_as("layout.show", json!({ "id": "agents" }), false, window, cx);
            assert_eq!(this.run_as("view.save", json!({ "id": page }), false, window, cx), json!({ "id": "watched" }));
            let first = crate::pages::load(&crate::pages::kinds()).open.iter().find(|t| t.kind == "code" && t.id != page).map(|t| t.id.clone()).expect("the first Code tab");
            this.run_as("page.select", json!({ "id": first }), false, window, cx);
            assert_eq!(shown(this), ["sessions", "terminals", "agents"], "another Code tab keeps its own sections");
            this.run_as("view.apply", json!({ "id": first, "view": "watched" }), false, window, cx);
            assert_eq!(shown(this), ["sessions", "agents"], "Save kept the sections the tab showed");
        });
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(crate::settings::path()).unwrap()).unwrap();
        assert_eq!(saved["views"]["code"][0]["sections"], json!(["sessions", "agents"]));
    }

    #[test]
    fn the_inbox_panel_swaps_with_the_sessions_sections_and_an_inbox_opens_once() {
        in_own_process("inbox_swap");
    }

    /// Hayden: the inbox panel takes the sessions panel's place in a tab and gives it back; an inbox opens as one tab.
    #[gpui::test]
    fn inbox_swap(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("inbox_swap") { return; }
        std::fs::create_dir_all(crate::mods::app_dir()).unwrap();
        std::fs::write(crate::mods::app_dir().join("features.json"), r#"{ "inbox": true }"#).unwrap();
        let block = |id: &str, title: &str, hidden: bool| json!({ "id": id, "title": title, "type": "block", "hidden": hidden, "size": { "weight": 1 }, "content": { "mod": "unused" } });
        let code = json!({ "id":"root", "type":"row", "children":[
            { "id": super::session_tree::SECTIONS, "type": "column", "children": [block("sessions", "Sessions", false), block("terminals", "Terminals", false), block("agents", "Agents", true), block("inbox", "Inbox", true)] }
        ] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", code.clone());
        std::fs::create_dir_all(crate::window::layout_path("code").parent().unwrap()).unwrap();
        std::fs::write(crate::window::layout_path("code"), code.to_string()).unwrap();
        let shown = |this: &super::AppWindow| this.sidebar_sections().into_iter().filter(|(_, s)| *s).map(|(id, _)| id).collect::<Vec<_>>();
        view.update_in(cx, |this, window, cx| {
            this.reload_config(window, cx);
            this.run_as("layout.switch", json!({ "name": "code" }), false, window, cx);
            assert_eq!(shown(this), ["sessions", "terminals"], "the inbox section starts hidden");
            assert_eq!(this.run_as("inbox.panel", json!({}), false, window, cx), json!({ "panel": "inbox" }));
            assert_eq!(shown(this), ["inbox"]);
            assert_eq!(this.run_as("inbox.panel", json!({ "show": "inbox" }), false, window, cx), json!({ "panel": "inbox" }), "asking for what shows changes nothing");
            assert_eq!(this.run_as("inbox.panel", json!({}), false, window, cx), json!({ "panel": "sessions" }));
            assert_eq!(shown(this), ["sessions", "terminals"], "the tab gets its own sections back, not agents");
            assert!(this.run_as("inbox.panel", json!({ "show": "both" }), false, window, cx)["error"].is_string());

            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let opened = this.run_as("inbox.open", json!({ "inbox": "box/work/mine" }), false, window, cx);
            let tab = opened["tab"].as_str().unwrap_or_else(|| panic!("a tab: {opened}")).to_owned();
            let again = this.run_as("inbox.open", json!({ "inbox": "box/work/mine" }), false, window, cx);
            assert_eq!(again["tab"], json!(tab), "the same inbox is one tab");
            let other = this.run_as("inbox.open", json!({ "inbox": "box/work/team" }), false, window, cx);
            assert_ne!(other["tab"], json!(tab));
            assert!(this.run_as("inbox.open", json!({ "inbox": "work/mine" }), false, window, cx)["error"].is_string());
            assert_eq!(this.inbox_views.len(), 2);
        });
    }

    #[test]
    fn the_new_task_picker_follows_the_machines_and_the_selected_task() {
        in_own_process("tasks_machine_picker");
    }

    #[gpui::test]
    fn tasks_machine_picker(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("tasks_machine_picker") { return; }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "tasks": true }"#).unwrap();
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"content","type":"block","content":{"view":"tasks"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let task = |id: &str, machine: &str| json!({ "id": id, "machine": machine, "title": "Task", "status": "open", "type": "epic", "tags": [], "repo": "", "session_id": "", "blocked": false });
        crate::daemon::set_tasks_for_test(vec![task("t-1", "local")]);
        view.update_in(cx, |this, window, cx| { this.run_as("tasks.open", json!({ "view": "list" }), false, window, cx); });
        cx.run_until_parked();
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
        draw(cx);
        let tasks = view.update(cx, |this, _| this.tasks_view.clone());
        assert_eq!(tasks.update(cx, |t, _| t.machine_picker()), None, "one machine: no picker");

        crate::daemon::set_machines_for_test(vec![json!({ "name": "box", "link": "connected" }), json!({ "name": "vps", "link": "offline" })]);
        crate::daemon::set_tasks_for_test(vec![task("t-1", "local"), task("box/t-1", "box")]);
        cx.run_until_parked();
        draw(cx);
        draw(cx);
        let picker = tasks.update(cx, |t, _| t.machine_picker());
        assert_eq!(picker, Some((vec![("local".into(), true), ("box".into(), true), ("vps".into(), false)], "local".into(), false)));

        tasks.update(cx, |t, cx| t.select("box/t-1".into(), cx));
        draw(cx);
        draw(cx);
        let picker = tasks.update(cx, |t, _| t.machine_picker());
        assert_eq!(picker.map(|(_, shown, locked)| (shown, locked)), Some(("box".into(), true)), "a child shows its parent's machine and cannot change it");
    }

    #[test]
    fn a_person_confirms_a_task_delete() {
        in_own_process("task_delete_asks");
    }

    #[gpui::test]
    fn task_delete_asks(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("task_delete_asks") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_tasks_for_test(vec![json!({ "id": "t-1", "title": "Parser rework" })]);
        view.update_in(cx, |this, window, cx| {
            let reply = this.run_as("tasks.delete", json!({ "id": "t-nope" }), false, window, cx);
            assert!(reply.get("error").is_some(), "an unknown task fails: {reply}");
            this.run_as("tasks.delete", json!({ "id": "t-1" }), true, window, cx);
            assert!(this.question.is_some(), "a person is asked before a task is deleted");
            this.close_question(window, cx);
            this.run_as("tasks.delete", json!({ "id": "t-1", "confirmed": true }), true, window, cx);
            assert!(this.question.is_none(), "the confirmed run asks no second time");
        });
    }

    #[test]
    fn a_right_click_on_a_tasks_pane_opens_the_pane_menu() {
        in_own_process("view_pane_menu");
    }

    /// Hayden: right-click did nothing on a Tasks pane. A view pane in a tab
    /// opens the pane menu terminals get; the same view in a layout block has
    /// no pane to act on and opens nothing.
    #[gpui::test]
    fn view_pane_menu(cx: &mut gpui::TestAppContext) {
        use gpui::MouseButton;
        use serde_json::json;
        if !running_alone("view_pane_menu") { return; }
        let layout = json!({ "id":"root", "type":"column", "children":[
            {"id":"main","type":"block","content":{"tab":"active"}},
            {"id":"page","type":"block","size":{"px":120},"content":{"view":"tasks"}}
        ] });
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "tasks": true }"#).unwrap();
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "app", "state": "active", "path": "/r/app", "repo": "a/app", "terminals": []})]);
        let pane = view.update_in(cx, |this, window, cx| {
            this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let split = this.run_as("pane.split", json!({ "direction": "down", "pane": "pa", "view": "tasks" }), false, window, cx);
            split["pane"].as_str().expect("a pane").to_owned()
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let size = cx.update(|window, _| window.viewport_size());
        let menus = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.overlays.len());
        let before = menus(&view, cx);
        let page = gpui::point(size.width / 2.0, size.height - gpui::px(20.0));
        cx.simulate_mouse_down(page, MouseButton::Right, Default::default());
        cx.run_until_parked();
        assert_eq!(menus(&view, cx), before, "a layout block's view has no pane menu");
        // The split's lower half, above the page block.
        let split = gpui::point(size.width / 2.0, (size.height - gpui::px(120.0)) * 0.8);
        cx.simulate_mouse_down(split, MouseButton::Right, Default::default());
        cx.run_until_parked();
        let target = view.update(cx, |this, _| this.overlays.last().and_then(|o| this.copies.get(&o.slot)).map(|c| c.inst.props.clone()));
        let target = target.expect("a menu opened");
        assert_eq!((&target["tab"], &target["target"]), (&json!("pane"), &json!({ "pane": pane })), "the pane menu, for the tasks pane");
    }

    #[test]
    fn the_session_tree_shows_its_cursor_only_for_the_keyboard() {
        in_own_process("tree_focus_visible");
    }

    /// Hayden: a click left a box around the clicked row. A click focuses
    /// the tree with no cursor; the keyboard brings it back.
    #[gpui::test]
    fn tree_focus_visible(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("tree_focus_visible") { return; }
        let layout = json!({ "id":"root", "type":"row", "children":[{"id":"tree","type":"block","content":{"view":"sessions"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
            this.sync(window, cx);
        });
        cx.run_until_parked();
        let shows_cursor = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            view.update(cx, |this, _| (this.session_tree_keys, this.session_tree_by_keyboard))
        };
        let size = cx.update(|window, _| window.viewport_size());
        cx.simulate_click(gpui::point(size.width / 2.0, size.height / 2.0), Default::default());
        cx.run_until_parked();
        assert_eq!(shows_cursor(&view, cx), (true, false), "a click gives the tree the keyboard and draws no cursor");
        cx.simulate_keystrokes("down");
        assert_eq!(shows_cursor(&view, cx), (true, true), "an arrow key shows where the keyboard is");
        cx.simulate_click(gpui::point(size.width / 2.0, size.height / 2.0), Default::default());
        cx.run_until_parked();
        assert_eq!(shows_cursor(&view, cx).1, false, "the next click hides it again");
        view.update_in(cx, |this, window, cx| this.run("sessions.focus", json!({}), window, cx));
        assert_eq!(shows_cursor(&view, cx), (true, true), "sessions.focus is the keyboard's way in");
    }

    #[test]
    fn a_hide_when_empty_block_hides_while_its_mod_reports_empty_and_returns_when_not() {
        in_own_process("hide_when_empty");
    }

    /// A block with `hide_when_empty` goes away whole while its mod calls
    /// `setSectionEmpty(true)`, and comes back when the mod says otherwise, which
    /// needs the mod to keep rendering while the block is out of the tree.
    #[gpui::test]
    fn hide_when_empty(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("hide_when_empty") { return; }
        let script = r#"
import { View, div } from "gpui-kit";
import { shared, setSectionEmpty } from "ktrlr";
export default class Section extends View {
  render() {
    setSectionEmpty(shared("section.empty") === true);
    return div().size_full();
  }
}
"#;
        let layout = json!({
            "id":"root", "type":"column",
            "children":[
                {"id":"above","type":"block","size":{"weight":1},"content":{"terminal":"none"}},
                {"id":"section","type":"block","size":{"weight":1},"hide_when_empty":true,"content":{"mod":"section"}},
                {"id":"plain","type":"block","size":{"weight":1},"content":{"mod":"section"}}
            ]
        });
        let (view, cx) = open_window(cx, "section", script, layout);
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.run_until_parked();
            }
        };
        let hidden = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, id: &str| view.update(cx, |this, _| this.shown_chrome().find(id).unwrap().hidden);
        settle(cx);
        assert!(!hidden(&view, cx, "section"), "it has something to show");

        crate::mods::set_shared("section.empty".into(), json!(true));
        settle(cx);
        assert!(hidden(&view, cx, "section"), "its mod reports empty");
        assert!(!hidden(&view, cx, "plain"), "a block without the flag stays, whatever its mod says");
        assert!(!view.update(cx, |this, _| this.chrome.find("section").unwrap().hidden), "the authored layout is untouched");

        crate::mods::set_shared("section.empty".into(), json!(false));
        settle(cx);
        assert!(!hidden(&view, cx, "section"), "the hidden mod kept rendering and reported something to show");
    }

    #[test]
    fn a_status_slot_shows_every_mod_that_fills_it() {
        in_own_process("status_slot");
    }

    /// hc-nodhzioi: `{ "slot": "status" }` in a layout shows each mod whose mod.json
    /// says `"slot": "status"`, at its `slot_size`, with props `{ slot }`; a slot
    /// nothing fills takes no room, and a mod whose feature is off leaves it.
    #[gpui::test]
    fn status_slot(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("status_slot") { return; }
        let script = r#"
import { View, div } from "gpui-kit";
import { props, setShared } from "ktrlr";
export default class Pill extends View {
  render() {
    setShared("pill.props", props());
    return div().w(20).h(20);
  }
}
"#;
        let layout = json!({
            "id":"root", "type":"column",
            "children":[
                {"id":"topbar","type":"row","size":{"px":40},"children":[
                    {"id":"title","type":"block","size":{"weight":1},"content":{"terminal":"none"}},
                    {"id":"status","type":"block","content":{"slot":"status"}}
                ]},
                {"id":"page","type":"block","content":{"terminal":"none"}}
            ]
        });
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "tasks": true }"#).unwrap();
        let (view, cx) = open_window(cx, "pill", script, layout);
        let status = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| {
            let node = this.shown_chrome().find("status").unwrap().clone();
            let copies: Vec<String> = this.copies.keys().filter(|k| k.starts_with("status-")).cloned().collect();
            (node, copies)
        });
        let (empty, copies) = status(&view, cx);
        assert!(empty.hidden && copies.is_empty(), "nothing fills it: no room taken");
        assert!(matches!(view.update(cx, |this, _| this.chrome.find("status").unwrap().content().cloned()), Some(crate::layout::Content::Slot { .. })), "the layout keeps its slot");

        let pill = crate::mods::mods_dir().join("pill");
        std::fs::write(pill.join("mod.json"), r#"{ "place": "none", "slot": "status", "slot_size": 52, "feature": "tasks" }"#).unwrap();
        view.update_in(cx, |this, window, cx| { this.sync_folders(window, cx); this.sync(window, cx); });
        cx.run_until_parked();
        let (filled, copies) = status(&view, cx);
        assert!(!filled.hidden);
        assert_eq!(filled.size, Some(crate::layout::Size::Px { px: 52.0 }));
        assert_eq!(copies, ["status-pill"]);
        assert_eq!(crate::mods::shared("pill.props"), Some(json!({"slot":"status"})));

        std::fs::write(crate::features::path(), r#"{ "tasks": false }"#).unwrap();
        view.update_in(cx, |this, window, cx| {
            this.watched.features = None;
            this.reload_config(window, cx);
        });
        cx.run_until_parked();
        let (off, copies) = status(&view, cx);
        assert!(off.hidden && copies.is_empty(), "its feature is off: {off:?} {copies:?}");
    }

    #[test]
    fn a_mod_opens_from_its_own_slot_and_a_toast_opens_popups_centered() {
        in_own_process("popup_openers");
    }

    /// hc-3scsj1xu: a toast's click opened the Approvals list hanging from the
    /// toast, in a corner and over the sidebar. A mod with a slot on screen
    /// opens from it however it was asked; a popup a toast opens, from no slot,
    /// hangs centered from the top.
    #[gpui::test]
    fn popup_openers(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("popup_openers") { return; }
        let script = r#"
import { View, div } from "gpui-kit";
export default class Pill extends View {
  render() { return div().w(20).h(20); }
}
"#;
        let layout = json!({
            "id":"root", "type":"column",
            "children":[
                {"id":"topbar","type":"row","size":{"px":40},"children":[
                    {"id":"title","type":"block","size":{"weight":1},"content":{"terminal":"none"}},
                    {"id":"status","type":"block","content":{"slot":"status"}}
                ]},
                {"id":"page","type":"block","content":{"terminal":"none"}}
            ]
        });
        let (view, cx) = open_window(cx, "pill", script, layout);
        let mods = crate::mods::mods_dir();
        std::fs::write(mods.join("pill/mod.json"), r#"{ "place": "none", "slot": "status", "slot_size": 44, "overlay": { "kind": "popup", "width": 300, "height": 400 } }"#).unwrap();
        std::fs::create_dir_all(mods.join("plain")).unwrap();
        std::fs::write(mods.join("plain/main.js"), script).unwrap();
        std::fs::write(mods.join("plain/mod.json"), r#"{ "place": "none", "overlay": { "kind": "popup", "width": 300, "height": 400 } }"#).unwrap();
        view.update_in(cx, |this, window, cx| { this.sync_folders(window, cx); this.sync(window, cx); });
        cx.run_until_parked();
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
        draw(cx);
        let slot = view.update(cx, |this, _| this.bounds.borrow().get("status-pill").copied()).expect("the pill's slot is drawn");
        let opened = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, id: &str| view.update(cx, |this, _| this.overlays.iter().find(|o| o.id == id).map(|o| (o.anchor, o.top)));

        view.update_in(cx, |this, window, cx| this.run_as("mod.open", json!({"name":"pill"}), false, window, cx));
        assert_eq!(opened(&view, cx, "mod-pill"), Some((Some(slot), None)), "the palette or a script: from the pill");
        view.update_in(cx, |this, window, cx| this.run_as("mod.open", json!({"name":"pill"}), false, window, cx));

        view.update_in(cx, |this, window, cx| this.open_overlay("toast-1".into(), json!({"kind":"toast","notification":{"title":"Approval needed","level":"warning"}}), window, cx));
        cx.run_until_parked();
        draw(cx);
        let toast = view.update(cx, |this, _| this.bounds.borrow().get("overlay:toast-1").copied()).expect("the toast is drawn");
        let from_toast = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, name: &str| view.update_in(cx, |this, window, cx| {
            this.pointer = toast.center();
            ktrlr_shell::clicked::set(toast);
            this.run_as("mod.open", json!({"name": name}), false, window, cx);
        });
        from_toast(&view, cx, "pill");
        assert_eq!(opened(&view, cx, "mod-pill"), Some((Some(slot), None)), "a toast: from the pill too");
        from_toast(&view, cx, "plain");
        assert_eq!(opened(&view, cx, "mod-plain"), Some((None, Some(super::POPUP_FROM_TOAST_TOP))), "no slot: centered, not from the toast");

        // A press on the pill while its popup is open closes it, and that press's click does not open it again.
        view.update_in(cx, |this, window, cx| { this.close_overlay("mod-plain", window, cx); this.close_overlay("mod-pill", window, cx); });
        let from_pill = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| view.update_in(cx, |this, window, cx| {
            this.pointer = slot.center();
            ktrlr_shell::clicked::set(slot);
            this.run_as("mod.open", json!({"name":"pill"}), false, window, cx);
        });
        from_pill(&view, cx);
        cx.run_until_parked();
        draw(cx);
        assert!(opened(&view, cx, "mod-pill").is_some());
        cx.simulate_mouse_down(slot.center(), gpui::MouseButton::Left, gpui::Modifiers::none());
        assert!(opened(&view, cx, "mod-pill").is_none(), "the press closes it");
        from_pill(&view, cx);
        assert!(opened(&view, cx, "mod-pill").is_none(), "its click is the same press: still closed");
        from_pill(&view, cx);
        assert!(opened(&view, cx, "mod-pill").is_some(), "the next click opens it");
    }

    #[test]
    fn popups_stay_inside_the_window_and_scroll_instead() {
        use gpui::{Bounds, point, px, size};
        let window = size(px(800.), px(400.));
        let tall = px(520.);
        assert_eq!(super::popup_max_height(tall, window, None, None), px(384.), "anywhere: the window less its margins");
        assert_eq!(super::popup_max_height(px(200.), window, None, None), px(200.), "it asked for less");
        let pill = Bounds::new(point(px(700.), px(8.)), size(px(44.), px(26.)));
        assert_eq!(super::popup_max_height(tall, window, Some(pill), None), px(400. - 34. - 4. - 8.), "below its pill");
        let low = Bounds::new(point(px(20.), px(340.)), size(px(200.), px(40.)));
        assert_eq!(super::popup_max_height(tall, window, Some(low), None), px(340. - 4. - 8.), "above a button near the bottom");
        assert_eq!(super::popup_max_height(tall, window, None, Some(px(60.))), px(332.), "hanging from the top");
    }

    #[test]
    fn features_json_shows_and_hides_a_features_ui_live() {
        in_own_process("feature_toggles");
    }

    #[gpui::test]
    fn feature_toggles(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("feature_toggles") { return; }
        let script = r#"
import { View, div } from "gpui-kit";
import { featureEnabled, modEnabled, setShared } from "ktrlr";
export default class Probe extends View {
  render() {
    setShared("probe.seen", [featureEnabled("tasks"), modEnabled("task-probe")]);
    return div().w(20).h(20);
  }
}
"#;
        let layout = json!({
            "id":"root", "type":"row",
            "children":[
                {"id":"keep","type":"block","content":{"mod":"task-probe"}},
                {"id":"side","type":"column","children":[{"id":"todo","type":"block","content":{"mod":"task-probe"}}]},
                {"id":"closed","type":"column","hidden":true,"children":[{"id":"later","type":"block","content":{"mod":"task-probe"}}]}
            ]
        });
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("features.json"), r#"{ "tasks": true }"#).unwrap();
        let (view, cx) = open_window(cx, "task-probe", script, layout);
        std::fs::write(crate::mods::mods_dir().join("task-probe/mod.json"), r#"{ "place": "none", "feature": "tasks" }"#).unwrap();
        view.update_in(cx, |this, window, cx| { this.sync_folders(window, cx); this.sync(window, cx); });
        cx.run_until_parked();
        let hidden = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, id: &str| view.update(cx, |this, _| this.shown_chrome().find(id).unwrap().hidden);
        assert!(!hidden(&view, cx, "side"));
        assert_eq!(crate::mods::shared("probe.seen"), Some(json!([true, true])));

        let edit = |cx: &mut gpui::VisualTestContext, text: &str| {
            std::fs::write(crate::features::path(), text).unwrap();
            view.update_in(cx, |this, window, cx| {
                this.watched.features = None;
                this.reload_config(window, cx);
            });
            cx.run_until_parked();
        };
        edit(cx, r#"{ "tasks": false }"#);
        assert!(hidden(&view, cx, "todo") && hidden(&view, cx, "side") && hidden(&view, cx, "keep"));
        assert!(!home.join("features.error").exists());
        view.update_in(cx, |this, window, cx| {
            let reply = this.run_as("mod.open", json!({"name":"task-probe"}), false, window, cx);
            assert!(reply["error"].as_str().unwrap().contains("Tasks is turned off"), "{reply}");
            let reply = this.run_as("task-probe.refresh", json!({}), false, window, cx);
            assert!(reply["error"].as_str().unwrap().contains("Tasks is turned off"), "{reply}");
            for id in ["side", "closed"] {
                let reply = this.run_as("layout.show", json!({"id":id}), false, window, cx);
                assert!(reply["error"].as_str().unwrap().contains("turned off"), "{id}: {reply}");
            }
            assert!(this.chrome.find("closed").unwrap().hidden, "a refused show leaves the click alone");
        });

        edit(cx, r#"{ "tasks": tru"#);
        assert!(home.join("features.error").exists(), "a broken edit says why");
        assert!(hidden(&view, cx, "todo"), "and keeps the last good choices");

        view.update_in(cx, |this, window, cx| {
            this.run_as("feature.used", json!({"id":"tasks"}), false, window, cx);
            assert_eq!(this.question.as_ref().map(|(d, _)| d.read(cx).title().to_owned()).as_deref(), Some("Turn on Tasks?"), "the offer to turn it on");
            let offer = this.question.as_ref().map(|(d, _)| d.entity_id());
            this.run_as("feature.used", json!({"id":"tasks"}), false, window, cx);
            assert_eq!(this.question.as_ref().map(|(d, _)| d.entity_id()), offer, "offered once");
            std::fs::write(crate::features::path(), r#"{ "tasks": false }"#).unwrap();
            let reply = this.run_as("feature.set", json!({"id":"tasks","enabled":true}), false, window, cx);
            assert_eq!(reply, json!({"ok": true}));
        });
        cx.run_until_parked();
        assert!(!home.join("features.error").exists());
        assert!(!hidden(&view, cx, "todo") && !hidden(&view, cx, "side"));
        assert_eq!(crate::mods::shared("probe.seen"), Some(json!([true, true])));
    }

    #[test]
    fn initial_options_preserve_saved_clicks() {
        in_own_process("saved_clicks_with_options");
    }

    #[gpui::test]
    fn saved_clicks_with_options(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("saved_clicks_with_options") { return; }
        let authored = json!({
            "id":"root", "type":"row",
            "children":[{"id":"sidebar","type":"row","size":{"px":268},"children":[]}],
            "options":{"compact":{"kind":"switch","label":"Compact","default":false,
                "set":{"on":{"root":{"padding":6}}}}}
        });
        let (view, cx) = open_window(cx, "unused", "export default () => null;", json!({"id":"test","type":"row","children":[]}));
        std::fs::write(super::layout_path("mine"), authored.to_string()).unwrap();
        let path = super::state_path("mine");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(crate::settings::path(), r#"{"layouts":{"mine":{"compact":true}}}"#).unwrap();
        let mut old = authored.clone();
        old.as_object_mut().unwrap().remove("options");
        for saved in [old, authored.clone()] {
            std::fs::write(&path, json!({"file":saved,"nodes":{"sidebar":{"size":{"px":44}}}}).to_string()).unwrap();
            view.update_in(cx, |this, window, cx| {
                let fallback: super::Node = serde_json::from_value(authored.clone()).unwrap();
                this.layout_name = "mine".into();
                this.file_chrome = fallback.clone();
                this.chrome = fallback;
                this.option_projection = None;
                this.feature_tree = None;
                this.written_state.clear();
                this.watched.settings = None;
                crate::mods::set_shared("layout".into(), json!("mine"));
                assert!(this.load_initial_layout(window, cx).is_none());
                assert_eq!(this.shown_chrome().find("sidebar").unwrap().size, Some(super::Span::Px { px: 44.0 }));
                assert!(this.shown_chrome().padding.is_some());
                assert!(super::read_state("mine").nodes.contains_key("sidebar"));
            });
        }
    }

    #[test]
    fn initial_mods_see_saved_options_and_snapshot() {
        in_own_process("startup_mod_inputs");
    }

    #[gpui::test]
    fn startup_mod_inputs(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("startup_mod_inputs") { return; }
        std::fs::create_dir_all(crate::mods::app_dir()).unwrap();
        std::fs::write(crate::settings::path(), r#"{"layouts":{"test":{"compact":true}}}"#).unwrap();
        std::fs::write(crate::keys::path(), r#"{"global":{"ctrl-shift-f8":"app.settings"}}"#).unwrap();
        let layout = json!({
            "id": "root", "type": "block", "content": {"mod": "init-probe"},
            "options": {"compact": {"kind": "switch", "label": "Compact", "default": false,
                "set": {"on": {"root": {"padding": 6}}}}}
        });
        let probe = r#"
import { View } from "gpui-kit";
import { keys, layoutOptions, machines, setShared } from "ktrlr";
export default class Probe extends View {
  init() {
    setShared("init.inputs", {
      compact: layoutOptions().compact,
      shortcut: keys().find(binding => binding.keys === "ctrl-shift-f8")?.action,
      local: machines().some(machine => machine.name === null),
    });
  }
  render() { return null; }
}
"#;
        let (_, cx) = open_window(cx, "init-probe", probe, layout);
        cx.run_until_parked();
        assert_eq!(crate::mods::shared("init.inputs"), Some(json!({
            "compact": true, "shortcut": "app.settings", "local": true
        })));
    }

    #[test]
    fn cloning_copies_choices_or_keeps_a_broken_settings_file() {
        use serde_json::{Value, json};
        let home = crate::test_tmp().join(format!("ktrlr-layout-option-clone-{}", std::process::id()));
        let dir = home.join("layouts");
        let path = home.join("settings.json");
        std::fs::create_dir_all(dir.join(".state")).unwrap();
        std::fs::write(dir.join("source.json"), r#"{"type":"row","children":[]}"#).unwrap();
        std::fs::write(dir.join(".state/source.json"), "{}").unwrap();

        assert!(super::clone_layout(&home, "source", "missing").unwrap().is_none());
        assert!(!path.exists());
        for (name, broken) in [("broken", "{"), ("wrong_type", r#"{"zoom":"bad"}"#), ("array", "[]")] {
            std::fs::write(&path, broken).unwrap();
            assert_eq!(super::clone_layout(&home, "source", name).unwrap().unwrap().has_choices, None);
            assert!(dir.join(format!("{name}.json")).exists());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        }

        let dormant = r#"{"layouts":{"reused":{"compact":true}},"extra":"keep"}"#;
        std::fs::write(&path, dormant).unwrap();
        std::fs::write(dir.join(".state/reused.json"), "dormant clicks").unwrap();
        let error = super::clone_layout(&home, "source", "reused").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(!dir.join("reused.json").exists());
        assert_eq!(std::fs::read_to_string(dir.join(".state/reused.json")).unwrap(), "dormant clicks");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), dormant);

        let reserved = json!({"layouts":{"source-copy":{"compact":true},"matching":{"compact":true},"source":{"compact":true}}});
        std::fs::write(&path, reserved.to_string()).unwrap();
        std::fs::write(dir.join("source-copy-2.json"), "{}").unwrap();
        assert_eq!(super::clone_destination(&home, "source", None, &Value::Null).unwrap(), "source-copy-3");
        assert_eq!(super::clone_destination(&home, "source", Some("matching".into()), &Value::Null).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists);
        assert_eq!(super::clone_layout(&home, "source", "matching").unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        std::fs::write(&path, "{").unwrap();
        let cached = &reserved["layouts"];
        assert_eq!(super::clone_destination(&home, "source", None, cached).unwrap(), "source-copy-3");
        assert_eq!(super::clone_destination(&home, "source", Some("matching".into()), cached).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");

        let raw = json!({"layouts":{"source":{"compact":true,"retired":1},"reused":{"compact":true}},"extra":"keep"});
        std::fs::write(&path, raw.to_string()).unwrap();
        assert!(super::clone_layout(&home, "source", "fresh").unwrap().is_none());
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["extra"], raw["extra"]);
        assert_eq!(saved["layouts"]["reused"], raw["layouts"]["reused"]);
        assert_eq!(saved["layouts"]["fresh"], raw["layouts"]["source"]);

        let too_large = json!({"layouts":{"source":{"retired":"x".repeat(crate::mod_files::LIMIT as usize * 3 / 4)}}}).to_string();
        std::fs::write(&path, &too_large).unwrap();
        assert_eq!(super::clone_layout(&home, "source", "default-options").unwrap().unwrap().has_choices, Some(true));
        assert!(dir.join("default-options.json").exists());
        assert_eq!(std::fs::read_to_string(dir.join(".state/default-options.json")).unwrap(), "{}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), too_large);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn option_layout_is_current_when_mods_start_and_floats_land() {
        in_own_process("option_layout_window");
    }

    #[gpui::test]
    fn option_layout_window(cx: &mut gpui::TestAppContext) {
        use gpui::{point, px};
        use serde_json::{json, Value};
        if !running_alone("option_layout_window") { return; }
        let script = r#"
import { View, div } from "gpui-kit";
import { layout, layoutOptions, props, setShared } from "ktrlr";
export default class Probe extends View {
  init() {
    const shown = layout();
    const meter = shown?.children?.find((node) => node.id === "meter");
    setShared("init." + props().key, [shown?.id, layoutOptions().meter, meter?.hidden === true]);
  }
  render() { return div().w(45).h(35); }
}
"#;
        let meter_mod = crate::mods::mods_dir().join("meter-probe");
        std::fs::create_dir_all(&meter_mod).unwrap();
        std::fs::write(meter_mod.join("mod.json"), r#"{"place":"none"}"#).unwrap();
        std::fs::write(meter_mod.join("main.js"), script).unwrap();
        let source = json!({
            "id":"root", "type":"row", "background":"chrome",
            "options":{"meter":{"kind":"switch","label":"Meter","default":false,
                "set":{"on":{"meter":{"hidden":false,"size":{"px":100}}}}}},
            "floating":[{"id":"float","edge":"left","align":"center","content":{"mod":"option-probe","props":{"key":"float"}}}],
            "children":[
                {"id":"start","type":"block","content":{"mod":"option-probe","props":{"key":"startup"}}},
                {"id":"meter","type":"block","hidden":true,"content":{"mod":"meter-probe","props":{"key":"meter"}}}
            ]
        });
        let (view, cx) = open_window(cx, "option-probe", script, source.clone());
        cx.run_until_parked();
        assert_eq!(crate::mods::shared("init.startup"), Some(json!(["root", false, true])));
        assert!(crate::mods::shared("init.meter").is_none());

        let set_meter = |cx: &mut gpui::VisualTestContext, on: bool| {
            std::fs::write(crate::settings::path(), json!({"layouts":{"test":{"meter":on},"alternate":{"meter":true}}}).to_string()).unwrap();
            view.update_in(cx, |this, window, cx| {
                this.watched.settings = None;
                this.reload_config(window, cx);
            });
            cx.run_until_parked();
        };
        set_meter(cx, true);
        assert_eq!(crate::mods::shared("init.meter"), Some(json!(["root", true, true])));
        view.update_in(cx, |this, window, cx| {
            for name in ["layout.show", "layout.hide", "layout.toggle", "layout.resize"] {
                this.dispatch(name, &json!({"id":"meter","px":150}), false, window, cx);
                assert!(this.reply.take().unwrap()["error"].as_str().unwrap().contains("layout option"));
            }
            assert!(this.resizable_divider(this.shown_chrome(), 0).is_none());
        });

        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update_in(cx, |this, window, cx| {
            let owner = this.bounds.borrow()["root"];
            let start = this.bounds.borrow()[&super::floats::slot("float")].center();
            let end = point(owner.right() - px(1.0), owner.center().y);
            this.float_press("float", "root", start);
            this.float_move(end, true, cx);
            assert!(this.float_release(end, window, cx));
            assert_eq!(this.shown_chrome().floating[0].edge, crate::layout::Edge::Right);
            assert_eq!(this.file_chrome.floating[0].edge, crate::layout::Edge::Left);
            assert_eq!(super::read_state("test").floats["float"].edge, Some(crate::layout::Edge::Right));
        });

        set_meter(cx, false);
        view.update_in(cx, |this, window, cx| {
            this.run("layout.show", json!({"id":"meter"}), window, cx);
            assert!(!this.shown_chrome().find("meter").unwrap().hidden);
        });
        set_meter(cx, true);
        let retired = meter_mod.with_file_name(".meter-probe");
        std::fs::rename(&meter_mod, &retired).unwrap();
        view.update_in(cx, |this, window, cx| {
            this.sync_folders(window, cx);
            this.load_layout("test");
            this.sync(window, cx);
            assert!(this.shown_chrome().find("meter").unwrap().hidden);
            for name in ["layout.show", "layout.hide", "layout.toggle"] {
                this.dispatch(name, &json!({"id":"meter"}), false, window, cx);
                assert_eq!(this.reply.take().unwrap()["error"], "\"meter\" needs the mod meter-probe");
            }
            assert_eq!(super::read_state("test").nodes["meter"].hidden, Some(false));
        });
        std::fs::rename(retired, meter_mod).unwrap();
        set_meter(cx, false);
        view.update_in(cx, |this, window, cx| {
            this.sync_folders(window, cx);
            assert!(!this.shown_chrome().find("meter").unwrap().hidden);
        });

        let mut alternate = source.clone();
        alternate["id"] = json!("alternate");
        let path = super::layout_path("alternate");
        std::fs::write(&path, alternate.to_string()).unwrap();
        view.update_in(cx, |this, window, cx| this.switch_layout(Some("alternate"), window, cx));
        cx.run_until_parked();
        assert_eq!(crate::mods::shared("init.meter"), Some(json!(["alternate", true, true])));

        alternate["options"]["meter"]["set"]["off"] = json!({"alternate":{"font_size":0,"background":"accent"}});
        std::fs::write(&path, alternate.to_string()).unwrap();
        view.update_in(cx, |this, window, cx| {
            this.check_layout_file(window, cx);
            assert!(!this.layout_file_ok);
            let shown = serde_json::to_value(this.shown_chrome()).unwrap();
            assert_eq!(shown["background"], "chrome");
            assert_eq!(shown["font_size"], Value::Null);
        });
    }

    #[test]
    fn layout_round_trips_match_set_free_layouts() {
        in_own_process("layout_set_uses_clicked_tree");
    }

    #[gpui::test]
    fn layout_set_uses_clicked_tree(cx: &mut gpui::TestAppContext) {
        use serde_json::{json, Value};
        if !running_alone("layout_set_uses_clicked_tree") { return; }
        let script = r#"
import { View, div } from "gpui-kit";
import { layout, nextCommand, run, setShared } from "ktrlr";
export default class Probe extends View {
  init(_, cx) {
    cx.spawn(async () => {
      for (;;) {
        const command = await nextCommand();
        const tree = layout();
        setShared("roundtrip.input", tree);
        if (command === "background") tree.background = "accent";
        if (command === "hide-detail") tree.children[2].children[0].hidden = true;
        if (command === "remove-pane") {
          run("app.zoom_in");
          delete tree.children[0].content.pane;
          delete tree.options.gap;
        }
        run("layout.set", { layout: tree });
      }
    });
  }
  render() { return div(); }
}
"#;
        let folder = crate::mods::mods_dir().join("roundtrip-detail");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mod.json"), r#"{"place":"none"}"#).unwrap();
        std::fs::write(folder.join("main.js"), "export default () => null;").unwrap();
        let source = json!({
            "id":"root", "type":"row", "background":"chrome",
            "children":[
                {"id":"main","type":"block","size":{"px":160},"content":{"tab":"active","pane":{"gap":1}}},
                {"id":"meter","type":"block","hidden":true,"content":{"mod":"roundtrip-detail"}},
                {"id":"panel","type":"row","hidden":true,"children":[
                    {"id":"detail","type":"block","content":{"mod":"roundtrip-detail"}}
                ]},
                {"id":"probe","type":"block","content":{"mod":"roundtrip-probe"}}
            ],
            "options":{
                "gap":{"kind":"choice","label":"Gap","default":"off",
                    "choices":[{"value":"off","label":"Off"},{"value":"4","label":"4"},{"value":"6","label":"6"}],
                    "set":{
                        "4":{"main":{"size":{"px":240},"content":{"pane":{"gap":4}}}},
                        "6":{"main":{"size":{"px":280},"content":{"pane":{"gap":6}}}}
                    }},
                "meter":{"kind":"switch","label":"Meter","default":false,
                    "set":{"on":{"meter":{"hidden":false,"size":{"px":180}}}}}
            }
        });
        let (view, cx) = open_window(cx, "roundtrip-probe", script, source.clone());
        let strip_sets = |tree: &mut Value| {
            if let Some(options) = tree.get_mut("options").and_then(Value::as_object_mut) {
                for option in options.values_mut() {
                    option.as_object_mut().unwrap().remove("set");
                }
            }
        };
        let seed = |cx: &mut gpui::VisualTestContext, name: &str, with_sets: bool, gap: &str, meter: bool| {
            let mut tree = source.clone();
            if !with_sets { strip_sets(&mut tree); }
            std::fs::write(super::layout_path(name), tree.to_string()).unwrap();
            let state = super::state_path(name);
            std::fs::create_dir_all(state.parent().unwrap()).unwrap();
            std::fs::write(state, r#"{"nodes":{"meter":{"hidden":false,"size":{"px":180}}}}"#).unwrap();
            view.update_in(cx, |this, window, cx| {
                this.person.layouts = json!({(name):{"gap":gap,"meter":meter}});
                this.load_layout(name);
                this.apply_look(window, cx);
                this.sync(window, cx);
                let expected = if with_sets { gap.parse().unwrap_or(1.0) } else { 1.0 };
                let shown = serde_json::to_value(this.shown_chrome()).unwrap();
                assert_eq!(shown["children"][0]["content"]["pane"]["gap"], expected);
            });
            cx.run_until_parked();
        };
        let send = |cx: &mut gpui::VisualTestContext, command: &str| {
            assert!(crate::mods::send_command("roundtrip-probe", command));
            cx.run_until_parked();
            let input = crate::mods::shared("roundtrip.input").unwrap();
            assert_eq!(input["children"][0]["content"]["pane"]["gap"], 1.0);
            assert_eq!(input["children"][0]["size"]["px"], 160.0);
            assert_eq!(input["children"][1]["size"]["px"], 180.0);
            assert_eq!(input["children"][1]["hidden"], Value::Null);
        };
        let persisted = |name| -> (Value, Value) {
            let tree = serde_json::from_str(&std::fs::read_to_string(super::layout_path(name)).unwrap()).unwrap();
            let clicks = std::fs::read_to_string(super::state_path(name)).ok()
                .map(|text| serde_json::from_str(&text).unwrap()).unwrap_or(Value::Null);
            (tree, clicks)
        };

        for name in ["test", "main"] {
            for gap in ["off", "4", "6"] {
                for meter in [false, true] {
                    for command in ["unchanged", "background", "hide-detail"] {
                        seed(cx, name, false, gap, meter);
                        send(cx, command);
                        let expected = persisted(name);
                        seed(cx, name, true, gap, meter);
                        send(cx, command);
                        let (mut tree, mut clicks) = persisted(name);
                        assert_eq!(tree["options"], source["options"]);
                        strip_sets(&mut tree);
                        if let Some(file) = clicks.get_mut("file") { strip_sets(file); }
                        assert_eq!((tree, clicks), expected, "{name} {gap} {meter} {command}");

                        // A personal write promotes the input clicks to the file.
                        // A shipped write leaves its authored bytes alone.
                        let (file, clicks) = expected;
                        if name == "test" {
                            assert_eq!(file["children"][1]["hidden"], Value::Null);
                            assert_eq!(file["children"][1]["size"]["px"], 180);
                            assert!(clicks.is_null());
                        } else {
                            assert_eq!(file["children"][1]["hidden"], true);
                            assert_eq!(clicks["nodes"]["meter"]["hidden"], false);
                            assert_eq!(clicks["nodes"]["meter"]["size"]["px"], 180.0);
                        }
                        if command == "hide-detail" {
                            let hidden = if name == "test" { &file["children"][2]["children"][0]["hidden"] }
                                else { &clicks["nodes"]["detail"]["hidden"] };
                            assert_eq!(hidden, true);
                        }
                        if command == "background" {
                            let background = if name == "test" { &file["background"] } else { &clicks["nodes"]["root"]["background"] };
                            assert_eq!(background, "accent");
                        }
                    }
                }
            }
        }

        // A queued edit can remove a pane and its binding without saving the
        // selected option's width, even if settings change first.
        seed(cx, "test", true, "4", true);
        std::fs::write(crate::settings::path(), r#"{"layouts":{"test":{"gap":"off"}}}"#).unwrap();
        send(cx, "remove-pane");
        let (file, clicks) = persisted("test");
        assert_eq!(file["children"][0]["content"]["pane"], Value::Null);
        assert_eq!(file["children"][0]["size"]["px"], 160);
        assert!(clicks.is_null());

        seed(cx, "test", true, "6", true);
        std::fs::write(crate::settings::path(), r#"{"layouts":{"test":{"gap":"6","meter":true}}}"#).unwrap();
        view.update_in(cx, |this, window, cx| this.run("layout.clone", json!({"name":"test","as":"copy"}), window, cx));
        let (file, clicks) = persisted("copy");
        assert_eq!(file["children"], source["children"]);
        assert_eq!(clicks["nodes"]["meter"]["hidden"], false);
        assert_eq!(clicks["nodes"]["meter"]["size"]["px"], 180.0);
        view.update(cx, |this, _| {
            assert_eq!(this.layout_name, "copy");
            assert_eq!(serde_json::to_value(this.shown_chrome()).unwrap()["children"][0]["content"]["pane"]["gap"], 6.0);
        });

        seed(cx, "main", true, "6", true);
        view.update_in(cx, |this, window, cx| this.run("layout.reset", json!({"name":"main"}), window, cx));
        assert_eq!(std::fs::read_to_string(super::layout_path("main")).unwrap(), include_str!("../defaults/layouts/main.json"));
        assert!(!super::state_path("main").exists());
    }

    #[test]
    fn a_saved_float_show_waits_for_its_missing_mod() {
        in_own_process("missing_optional_float");
    }

    #[gpui::test]
    fn missing_optional_float(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("missing_optional_float") { return; }
        let mut source = json!({
            "id":"root", "type":"row",
            "options":{"compact":{"kind":"switch","label":"Compact","default":false,
                "set":{"on":{"root":{"padding":6}}}}},
            "children":[{"id":"owner","type":"row","children":[
                {"id":"probe","type":"block","content":{"mod":"float-owner"}}
            ],"floating":[{"id":"float","hidden":true,"content":{"mod":"optional-float"}}]}]
        });
        let state = super::state_path("test");
        std::fs::create_dir_all(state.parent().unwrap()).unwrap();
        std::fs::write(&state, r#"{"floats":{"float":{"hidden":false}}}"#).unwrap();
        let script = r#"
import { View, div } from "gpui-kit";
import { layout, setShared } from "ktrlr";
export default class Probe extends View {
  init() { setShared("float.hidden", layout().children[0].floating[0].hidden === true); }
  render() { return div(); }
}
"#;
        let (view, cx) = open_window(cx, "float-owner", script, source.clone());
        cx.run_until_parked();
        assert_eq!(crate::mods::shared("float.hidden"), Some(json!(false)));
        let slot = super::floats::slot("float");
        view.update(cx, |this, _| {
            assert!(!this.shown_chrome().find("owner").unwrap().hidden);
            assert!(this.shown_chrome().find("owner").unwrap().floating[0].hidden);
            assert!(!this.chrome.find("owner").unwrap().floating[0].hidden);
            assert!(!this.copies.contains_key(&slot));
            assert_eq!(super::read_state("test").floats["float"].hidden, Some(false));
        });
        source["options"]["owner"] = json!({"kind":"switch","label":"Owner","default":false,
            "set":{"off":{"owner":{"hidden":true}},"on":{"owner":{"hidden":false}}}});
        std::fs::write(super::layout_path("test"), source.to_string()).unwrap();
        view.update_in(cx, |this, window, cx| this.check_layout_file(window, cx));
        let select = |cx: &mut gpui::VisualTestContext, on: bool| {
            std::fs::write(crate::settings::path(), json!({"layouts":{"test":{"owner":on}}}).to_string()).unwrap();
            view.update_in(cx, |this, window, cx| {
                this.watched.settings = None;
                this.reload_config(window, cx);
            });
            cx.run_until_parked();
        };
        select(cx, true);
        view.update(cx, |this, _| {
            let p = this.option_projection.as_ref().unwrap();
            assert_eq!(p.unavailable["owner"]["blocked"]["on"], json!(["optional-float"]));
            assert!(!this.copies.contains_key(&slot));
        });
        select(cx, false);
        let folder = crate::mods::mods_dir().join("optional-float");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mod.json"), r#"{"place":"none"}"#).unwrap();
        std::fs::write(folder.join("main.js"), script).unwrap();
        view.update_in(cx, |this, window, cx| this.sync_folders(window, cx));
        assert!(!view.update(cx, |this, _| this.copies.contains_key(&slot)));
        select(cx, true);
        view.update(cx, |this, _| {
            assert!(!this.shown_chrome().find("owner").unwrap().floating[0].hidden);
            assert!(this.copies.contains_key(&slot));
            assert_eq!(super::read_state("test").floats["float"].hidden, Some(false));
        });
    }

    #[test]
    fn changing_options_keeps_the_mod_copy() {
        in_own_process("layout_option_changes");
    }

    #[gpui::test]
    fn layout_option_changes(cx: &mut gpui::TestAppContext) {
        use serde_json::Value;
        if !running_alone("layout_option_changes") {
            return;
        }
        let probe = r#"
import { View, div } from "gpui-kit";
import { layout, layoutOptions, nextCommand, run, setShared } from "ktrlr";
export default class Probe extends View {
  init(_, cx) {
    this.initial = layoutOptions().compact;
    cx.spawn(async () => {
      for (;;) {
        const command = await nextCommand();
        if (command === "read") setShared("probe.options", [this.initial, this.latest]);
        if (command === "round-trip") {
          const shown = layout();
          setShared("probe.keys", Object.keys(shown.options));
          shown.background = "accent";
          run("layout.set", {layout: shown});
        }
      }
    });
  }
  render() {
    this.latest = layoutOptions().compact;
    return div();
  }
}
"#;
        let source = r#"{"id":"probe","type":"block","content":{"mod":"probe"},"options":{
            "compact":{"kind":"switch","label":"Compact labels","default":false,"set":{"on":{"probe":{"padding":6}}}},
            "zebra":{"kind":"switch","label":"First written","default":true,"set":{"on":{"probe":{"radius":3}}},"future_field":1},
            "future":{"kind":"slider","label":"Future control"},
            "apple":{"kind":"switch","label":"Second written","default":false}
        }}"#;
        let (view, cx) = open_window(cx, "probe", probe, serde_json::from_str(source).unwrap());
        assert_eq!(view.update(cx, |this, _| this.shown_chrome().radius), Some(3.0));
        let read = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            assert!(crate::mods::send_command("probe", "read"));
            cx.run_until_parked();
            crate::mods::shared("probe.options").unwrap()
        };
        assert_eq!(read(cx), serde_json::json!([false, false]));
        let frame = crate::mods::app_dir().join("frame/settings");
        std::fs::rename(frame.join("main.js"), frame.join("settings.js")).unwrap();
        std::fs::write(frame.join("main.js"), r#"
import Settings from "./settings.js";
export default class TestSettings extends Settings {
  async load() {}
  loadPreviews(names) { this.previewsOf = names.join("\\n"); }
}
"#).unwrap();
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.run("app.settings", serde_json::json!({ "section": "look" }), window, cx);
        }));
        let settings_tree = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                view.read(cx).copies["overlay:settings"].root.as_ref().unwrap()
                    .read(cx).content().clone().downcast::<ktrlr_shell::ScriptView>().unwrap()
                    .read(cx).snapshot().unwrap().debug_tree()
            })
        };
        let selection = |cx: &mut gpui::VisualTestContext| {
            settings_tree(cx).lines().find(|line| line.contains("st-opt-compact")).unwrap().contains(".justify_end")
        };
        let settings_order = |cx: &mut gpui::VisualTestContext| {
            let tree = settings_tree(cx);
            assert!(!tree.contains("Future control"));
            tree.find("First written").unwrap() < tree.find("Second written").unwrap()
        };
        assert!(settings_order(cx));
        assert!(!selection(cx));
        let path = crate::settings::path();
        let text = r#"{"layouts":{"test":{"compact":true,"unused":"preserved"}}}"#;
        std::fs::write(&path, text).unwrap();
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.run("app.zoom_in", serde_json::json!({}), window, cx);
        }));
        assert_eq!(read(cx), serde_json::json!([false, true]));
        assert!(selection(cx));
        assert_eq!(view.update(cx, |this, _| serde_json::to_value(this.shown_chrome()).unwrap())["padding"], 6.0);
        assert!(view.update(cx, |this, _| this.chrome.padding.is_none()));
        assert_eq!(std::fs::read_to_string(super::layout_path("test")).unwrap(),
            serde_json::from_str::<Value>(source).unwrap().to_string());
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(saved["layouts"]["test"], serde_json::json!({"compact":true,"unused":"preserved"}));
        assert!((saved["zoom"].as_f64().unwrap() - 1.1).abs() < 1e-5);

        let round_trip = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            assert!(crate::mods::send_command("probe", "round-trip"));
            cx.run_until_parked();
            assert_eq!(crate::mods::shared("probe.keys").unwrap(), serde_json::json!(["compact", "zebra", "future", "apple"]));
            assert!(settings_order(cx));
        };
        round_trip(cx);
        let path = super::layout_path("test");
        let mut written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["background"], "accent");
        assert!(written.get("padding").is_none());
        assert_eq!(view.update(cx, |this, _| serde_json::to_value(this.shown_chrome()).unwrap())["padding"], 6.0);
        assert_eq!(written["options"]["zebra"]["future_field"], 1);
        assert_eq!(written["options"]["future"]["kind"], "slider");
        let options = written["options"].as_object_mut().unwrap();
        assert_eq!(options.keys().map(String::as_str).collect::<Vec<_>>(), ["compact", "zebra", "future", "apple"]);
        let zebra = options.shift_remove("zebra").unwrap();
        options.insert("zebra".into(), zebra);
        std::fs::write(&path, written.to_string()).unwrap();
        cx.update(|window, cx| view.update(cx, |this, cx| this.check_layout_file(window, cx)));
        assert!(!settings_order(cx));

        let shipped = super::layout_path("main");
        let shipped_text = source.replace(r#""default":false,"set""#, r#""default":true,"set""#);
        std::fs::write(&shipped, &shipped_text).unwrap();
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.switch_layout(Some("main"), window, cx);
            assert_eq!(serde_json::to_value(this.shown_chrome()).unwrap()["padding"], 6.0);
        }));
        round_trip(cx);
        assert_eq!(view.update(cx, |this, _| serde_json::to_value(&this.chrome).unwrap())["background"], "accent");
        assert_eq!(std::fs::read_to_string(shipped).unwrap(), shipped_text);

        std::fs::write(crate::mods::app_dir().join("layouts/no-options.json"),
            r#"{"id":"probe","type":"block","content":{"mod":"probe"}}"#).unwrap();
        cx.update(|window, cx| view.update(cx, |this, cx| this.switch_layout(Some("no-options"), window, cx)));
        assert_eq!(read(cx), serde_json::json!([null, null]));
    }

    /// A mod whose every version keeps `mib` MiB alive at module scope, in
    /// 1 MiB strings so no single allocation is large.
    fn heavy_mod(version: usize, mib: usize) -> String {
        format!("import {{ View, div }} from \"gpui-kit\";\n\
            const kept = Array.from({{ length: {mib} }}, (_, i) => \"{version}-\".padEnd(1 << 20, String(i)));\n\
            export default class Heavy extends View {{ render() {{ return div().child(String(kept.length)); }} }}\n")
    }

    /// Saves `heavy`'s main.js as `version` and lets the window apply it, then
    /// returns the mounted copies and their errors.
    fn edit_heavy(view: &gpui::Entity<super::AppWindow>, version: usize, mib: usize, cx: &mut gpui::VisualTestContext) -> (usize, Vec<String>) {
        std::fs::write(crate::mods::app_dir().join("mods/heavy/main.js"), heavy_mod(version, mib)).unwrap();
        cx.update(|window, cx| view.update(cx, |this, cx| this.files_changed(vec!["mods/heavy/main.js".into()], window, cx)));
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        view.update(cx, |this, _| (
            this.copies.values().filter(|c| c.root.is_some()).count(),
            this.copies.values().filter_map(|c| c.error.clone()).collect(),
        ))
    }

    fn open_heavy(cx: &mut gpui::TestAppContext, mib: usize) -> (gpui::Entity<super::AppWindow>, &mut gpui::VisualTestContext) {
        let (view, cx) = open_window(cx, "heavy", &heavy_mod(0, mib), serde_json::json!({ "id": "heavy", "type": "block", "content": { "mod": "heavy" } }));
        cx.run_until_parked();
        assert_eq!(view.update(cx, |this, _| this.copies.values().filter(|c| c.root.is_some()).count()), 1, "the mod loads");
        (view, cx)
    }

    #[test]
    fn repeated_mod_edits_start_a_new_vm_before_the_old_one_fills() {
        in_own_process("edits_restart_full_vm");
    }

    /// QuickJS frees evaluated modules only with their context, so each edit
    /// leaves the replaced version in the window's VM. At 16 MiB a version the
    /// 256 MiB ceiling fails a reload within twenty edits unless the window
    /// moves its mods to a new VM first. The full VM and its code cache go away.
    #[gpui::test]
    fn edits_restart_full_vm(cx: &mut gpui::TestAppContext) {
        if !running_alone("edits_restart_full_vm") {
            return;
        }
        let (view, cx) = open_heavy(cx, 16);
        let first = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
        for version in 1..=40 {
            assert_eq!(edit_heavy(&view, version, 16, cx), (1, vec![]), "edit {version}");
        }
        assert!(first.upgrade().is_none(), "the replaced VM, with its code cache, is freed");
        let share = view.update(cx, |this, _| this.runtime.as_ref().unwrap().memory_share());
        assert!(share < super::RESTART_MODS_AT, "the current VM has room: {share}");
    }

    #[test]
    fn a_reload_that_runs_out_of_memory_starts_a_new_vm() {
        in_own_process("out_of_memory_restarts_vm");
    }

    /// One version fills more than half the VM, so the first edit cannot fit
    /// beside it. The reload fails with out of memory. The window then loads
    /// the saved code in a new VM instead of leaving the failed view.
    #[gpui::test]
    fn out_of_memory_restarts_vm(cx: &mut gpui::TestAppContext) {
        if !running_alone("out_of_memory_restarts_vm") {
            return;
        }
        let (view, cx) = open_heavy(cx, 140);
        let first = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
        assert!(view.update(cx, |this, _| this.runtime.as_ref().unwrap().memory_share()) < super::RESTART_MODS_AT);
        assert_eq!(edit_heavy(&view, 1, 140, cx), (1, vec![]));
        assert!(first.upgrade().is_none(), "the exhausted VM is freed");
    }

    #[test]
    fn reload_errors_share_the_load_recovery_cap() {
        in_own_process("reload_recovery_cap");
    }

    #[gpui::test]
    fn reload_recovery_cap(cx: &mut gpui::TestAppContext) {
        if !running_alone("reload_recovery_cap") {
            return;
        }
        let (view, cx) = open_heavy(cx, 140);
        assert_eq!(edit_heavy(&view, 1, 140, cx), (1, vec![]));
        let fresh = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
        let (loaded, errors) = edit_heavy(&view, 2, 140, cx);
        assert_eq!(loaded, 1, "a failed reload keeps the previous view");
        assert_eq!(errors.len(), 1, "the capped reload error is reported");
        view.update(cx, |this, _| {
            assert!(std::rc::Rc::ptr_eq(&fresh.upgrade().unwrap(), this.runtime.as_ref().unwrap()));
            this.load_recovery = Some(std::time::Instant::now() - std::time::Duration::from_secs(61));
        });
        assert_eq!(edit_heavy(&view, 3, 140, cx), (1, vec![]));
        assert!(fresh.upgrade().is_none(), "a later edit can recover again");
    }

    #[test]
    fn unchanged_mod_events_do_not_restart_a_healthy_vm() {
        in_own_process("unchanged_mod_events");
    }

    #[gpui::test]
    fn unchanged_mod_events(cx: &mut gpui::TestAppContext) {
        if !running_alone("unchanged_mod_events") {
            return;
        }
        let (view, cx) = open_heavy(cx, 200);
        let first = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
        std::fs::write(crate::mods::app_dir().join("mods/heavy/gpui-kit.d.ts"), "generated").unwrap();
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.files_changed(vec!["mods/heavy".into(), "mods/heavy/main.js".into()], window, cx);
        }));
        cx.run_until_parked();
        view.update(cx, |this, _| {
            assert!(std::rc::Rc::ptr_eq(&first.upgrade().unwrap(), this.runtime.as_ref().unwrap()));
            assert!(this.copies.values().all(|c| c.error.is_none()));
        });
        assert_eq!(edit_heavy(&view, 1, 200, cx), (1, vec![]));
        assert!(first.upgrade().is_none(), "a real edit refreshes the healthy full VM");
        assert_eq!(edit_heavy(&view, 2, 200, cx), (1, vec![]), "healthy proactive refreshes are not capped");
    }

    #[test]
    fn failed_mass_mounts_retry_on_a_fresh_vm() {
        in_own_process("mounts_restart_full_vm");
    }

    #[gpui::test]
    fn mounts_restart_full_vm(cx: &mut gpui::TestAppContext) {
        if !running_alone("mounts_restart_full_vm") {
            return;
        }
        let (view, cx) = open_heavy(cx, 140);
        let first = view.update(cx, |this, _| {
            std::rc::Rc::downgrade(this.runtime.as_ref().unwrap())
        });
        cx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.chrome = serde_json::from_value(
                    serde_json::json!({"id":"empty","type":"column","children":[]}),
                )
                .unwrap();
                this.sync(window, cx);
            })
        });
        assert_eq!(edit_heavy(&view, 1, 140, cx), (0, vec![]));
        let share = view.update(cx, |this, _| this.runtime.as_ref().unwrap().memory_share());
        eprintln!("heap share before mount: {share}");
        assert!(share < super::RESTART_MODS_AT);
        cx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.chrome = serde_json::from_value(serde_json::json!({
                    "id":"many","type":"column","children": (0..20).map(|i| serde_json::json!({
                        "id":format!("copy{i}"),"type":"block","content":{"mod":"heavy"}
                    })).collect::<Vec<_>>()
                }))
                .unwrap();
                this.sync(window, cx);
                eprintln!(
                    "heap share after mount: {}",
                    this.runtime.as_ref().unwrap().memory_share()
                );
            })
        });
        cx.run_until_parked();
        let (loaded, errors) = view.update(cx, |this, _| {
            (
                this.copies.values().filter(|c| c.root.is_some()).count(),
                this.copies
                    .values()
                    .filter_map(|c| c.error.clone())
                    .collect::<Vec<_>>(),
            )
        });
        assert_eq!(loaded, 20, "{errors:?}");
        assert!(errors.is_empty());
        assert!(first.upgrade().is_none(), "the exhausted VM is freed");
    }

    #[test]
    fn opaque_load_errors_near_the_limit_retry_only_once() {
        in_own_process("opaque_load_recovery");
    }

    #[gpui::test]
    fn opaque_load_recovery(cx: &mut gpui::TestAppContext) {
        if running_alone("opaque_load_recovery") {
            check_failed_load_recovery(cx, 200, "throw null;");
        }
    }

    #[test]
    fn oversized_mods_do_not_restart_forever() {
        in_own_process("oversized_load_recovery");
    }

    #[gpui::test]
    fn oversized_load_recovery(cx: &mut gpui::TestAppContext) {
        if running_alone("oversized_load_recovery") {
            check_failed_load_recovery(cx, 1, &heavy_mod(0, 300));
        }
    }

    fn check_failed_load_recovery(cx: &mut gpui::TestAppContext, held_mib: usize, broken: &str) {
        let (view, cx) = open_heavy(cx, held_mib);
        let folder = crate::mods::app_dir().join("mods/broken");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mod.json"), r#"{"place":"none"}"#).unwrap();
        std::fs::write(folder.join("main.js"), broken).unwrap();
        crate::mods::set_shared("vmdead.sentinel".into(), serde_json::json!(42));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.open_overlay("dialog".into(), serde_json::json!({"kind":"dialog","mod":"heavy"}), window, cx);
        }));
        let first = view.update(cx, |this, _| {
            std::rc::Rc::downgrade(this.runtime.as_ref().unwrap())
        });
        cx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.sync_folders(window, cx);
                this.chrome = serde_json::from_value(serde_json::json!({
                    "id":"root","type":"row","children":[
                        {"id":"heavy","type":"block","content":{"mod":"heavy"}},
                        {"id":"broken","type":"block","content":{"mod":"broken"}}
                    ]
                }))
                .unwrap();
                this.sync(window, cx);
            })
        });
        cx.run_until_parked();
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert!(first.upgrade().is_none(), "a failed load gets one fresh VM");
        let fresh = view.update(cx, |this, _| {
            std::rc::Rc::downgrade(this.runtime.as_ref().unwrap())
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
        view.update(cx, |this, _| {
            assert!(std::rc::Rc::ptr_eq(
                &fresh.upgrade().unwrap(),
                this.runtime.as_ref().unwrap()
            ));
            assert_eq!(this.copies.values().filter(|c| c.root.is_some()).count(), 2);
            assert_eq!(crate::mods::shared("vmdead.sentinel"), Some(serde_json::json!(42)));
            let errors: Vec<_> = this
                .copies
                .values()
                .filter_map(|c| c.error.as_ref())
                .collect();
            assert_eq!(errors.len(), 1, "the broken mod's error is still reported");
            if held_mib == 200 {
                assert!(this.runtime.as_ref().unwrap().memory_share() >= super::RESTART_MODS_AT);
                assert!(!errors[0].contains("out of memory"), "{errors:?}");
            }
        });
        cx.update(|window, cx| {
            let this = view.read(cx);
            let dialog = this.overlays.iter().find(|o| o.id == "dialog").unwrap();
            assert!(this.copies[&dialog.slot].root.is_some());
            assert!(dialog.focus.contains_focused(window, cx), "the reopened dialog keeps the keyboard");
        });
    }


    #[test]
    fn persistent_load_errors_do_not_restart_on_layout_switches() {
        in_own_process("load_recovery_survives_switches");
    }

    #[gpui::test]
    fn load_recovery_survives_switches(cx: &mut gpui::TestAppContext) {
        if !running_alone("load_recovery_survives_switches") {
            return;
        }
        let home = crate::mods::app_dir();
        std::fs::create_dir_all(home.join("layouts")).unwrap();
        for name in ["broken", "other"] {
            let folder = home.join("mods").join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("mod.json"), r#"{"place":"none"}"#).unwrap();
            std::fs::write(folder.join("main.js"), "export default class {").unwrap();
        }
        for (layout, bad) in [("bad-a", "broken"), ("bad-b", "broken"), ("bad-other", "other")] {
            std::fs::write(home.join(format!("layouts/{layout}.json")), serde_json::json!({
                "id":"root","type":"row","children":[
                    {"id":"heavy","type":"block","content":{"mod":"heavy"}},
                    {"id":"bad","type":"block","content":{"mod":bad}}
                ]
            }).to_string()).unwrap();
        }
        let (view, cx) = open_heavy(cx, 200);
        let first = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.sync_folders(window, cx);
            this.switch_layout(Some("bad-a"), window, cx);
        }));
        cx.run_until_parked();
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert!(first.upgrade().is_none(), "the initial load failure gets one recovery");
        let fresh = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
        for (layout, expired) in [("bad-b", false), ("bad-a", false), ("bad-other", false), ("bad-b", true)] {
            if expired {
                view.update(cx, |this, _| this.load_recovery = Some(std::time::Instant::now() - std::time::Duration::from_secs(61)));
            }
            cx.update(|window, cx| view.update(cx, |this, cx| {
                this.switch_layout(Some(layout), window, cx);
                this.files_changed(vec!["layouts/.state/bad-a.json".into()], window, cx);
                this.files_changed(vec!["mods/heavy".into()], window, cx);
            }));
            cx.run_until_parked();
            if layout == "bad-b" && !expired {
                let (_, errors) = edit_heavy(&view, 1, 200, cx);
                assert_eq!(errors.len(), 2, "a real edit reports its reload error during the cooldown");
                let (_, errors) = edit_heavy(&view, 2, 1, cx);
                assert_eq!(errors.len(), 1, "a small repair can still reload in the current VM");
            }
            view.update(cx, |this, _| {
                assert!(std::rc::Rc::ptr_eq(&fresh.upgrade().unwrap(), this.runtime.as_ref().unwrap()), "{layout} must not restart the VM");
                assert!(this.runtime.as_ref().unwrap().memory_share() >= super::RESTART_MODS_AT);
                assert_eq!(this.copies.values().filter(|c| c.error.is_some()).count(), 1);
                assert_eq!(this.copies.values().filter(|c| c.root.is_some()).count(), 1);
            });
        }
        std::fs::write(home.join("mods/broken/main.js"), "throw null;").unwrap();
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.files_changed(vec!["mods/broken/main.js".into()], window, cx);
        }));
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        let state = view.update(cx, |this, _| format!("cooldown={:?} suppressed={:?} copies={:?}", this.load_recovery.map(|t| t.elapsed()), this.failed_loads, this.copies.values().map(|c| (&c.inst.name, &c.error)).collect::<Vec<_>>()));
        assert!(fresh.upgrade().is_none(), "its own source edit allows another recovery: {state}");
        view.update(cx, |this, _| {
            assert_eq!(this.copies.values().filter(|c| c.error.is_some()).count(), 1);
        });
    }

    #[test]
    fn layout_terminals_survive_stream_loss_until_confirmed_closed() {
        in_own_process("layout_terminal_stream_loss");
    }

    #[gpui::test]
    fn layout_terminal_stream_loss(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("layout_terminal_stream_loss") {
            return;
        }
        let (view, cx) = open_window(cx, "neighbor", "", json!({
            "id": "root", "type": "row", "children": [
                { "id": "left", "type": "column", "children": [
                    { "id": "terminal", "type": "block", "content": { "terminal": "t1" } }
                ] },
                { "id": "right", "type": "column", "children": [
                    { "id": "neighbor", "type": "block", "content": { "mod": "neighbor" } }
                ] }
            ]
        }));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            let saved = |this: &mut super::AppWindow| -> crate::layout::Node {
                this.save();
                serde_json::from_str(&std::fs::read_to_string(super::layout_path("test")).unwrap()).unwrap()
            };
            let original = this.chrome.clone();
            this.terms["terminal"].view.update(cx, |v, _| v.ended = Some("holder_lost".into()));
            this.terminal_ended("terminal", window, cx);
            assert_eq!(this.chrome, original);
            assert_eq!(saved(this), original, "saving while disconnected must retain the slot");
            this.live.insert("t1".into(), json!({"pid": 1, "state": "live"}));
            this.tend_terminals(false, window, cx);
            assert!(this.terms["terminal"].view.read(cx).ended.is_none(), "recovered terminal reattaches");

            let mut closed = original.clone();
            closed.remove_slot("terminal");
            this.terms["terminal"].view.update(cx, |v, _| v.ended = Some("exited".into()));
            this.terminal_ended("terminal", window, cx);
            assert_eq!(this.chrome, closed, "exit removes only the slot");
            assert_eq!(saved(this), closed);

            let error = |kind| Err(core_client::RpcError(json!({"data": {"kind": kind}})).into());
            for (result, stale, removed) in [
                (Ok(json!({"state": "finished", "reason": "holder_lost"})), false, true),
                (error("not_found"), false, false),
                (error("unavailable"), false, false),
                (Ok(json!({"state": "finished", "reason": "holder_lost"})), true, false),
                (Ok(json!({"state": "live", "reason": "holder_lost"})), false, false),
            ] {
                this.chrome = original.clone();
                this.sync(window, cx);
                let generation = this.core_generation;
                if stale { this.core_generation += 1; }
                this.checking_closed = true;
                this.checked_closed(generation, vec![("terminal".into(), "t1".into(), result)], window, cx);
                assert!(!this.checking_closed);
                let expected = if removed { &closed } else { &original };
                assert_eq!(&this.chrome, expected);
                assert_eq!(&saved(this), expected);
            }
        }));
    }

    #[test]
    fn a_new_vm_loads_the_open_popup_again() {
        in_own_process("new_vm_keeps_popup");
    }

    /// A popup's copy loads when it opens, not with the layout's. When the
    /// window moves its mods to a new VM, the open popup loads there too
    /// instead of staying an empty frame that holds the keyboard.
    #[gpui::test]
    fn new_vm_keeps_popup(cx: &mut gpui::TestAppContext) {
        if !running_alone("new_vm_keeps_popup") {
            return;
        }
        let (view, cx) = open_heavy(cx, 1);
        cx.update(|window, cx| view.update(cx, |this, cx| this.open_overlay("menu".into(), serde_json::json!({ "kind": "popup", "mod": "heavy" }), window, cx)));
        cx.run_until_parked();
        let popup = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                let this = view.read(cx);
                let o = this.overlays.iter().find(|o| o.id == "menu").expect("the popup stays open");
                let copy = this.copies.get(&o.slot);
                (copy.is_some_and(|c| c.root.is_some() && c.error.is_none()), o.focus.contains_focused(window, cx))
            })
        };
        assert_eq!(popup(&view, cx), (true, true), "the popup shows its mod and holds the keyboard");
        let note = serde_json::json!({ "kind": "toast", "notification": { "title": "Saved", "body": "", "level": "info" } });
        cx.update(|window, cx| view.update(cx, |this, cx| this.open_overlay("note".into(), note, window, cx)));
        let first = view.update(cx, |this, _| std::rc::Rc::downgrade(this.runtime.as_ref().unwrap()));
        cx.update(|window, cx| view.update(cx, |this, cx| this.restart_mods(window, cx)));
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert!(first.upgrade().is_none(), "the old VM is freed");
        assert_eq!(popup(&view, cx), (true, true), "on the new VM the popup shows its mod again");
        assert!(view.update(cx, |this, _| !this.overlays.iter().any(|o| o.id == "note")), "a toast is not shown twice");
        assert_eq!(view.update(cx, |this, _| this.copies.values().filter(|c| c.root.is_some()).count()), 2, "the block and the popup");
    }

    #[test]
    fn showing_the_tab_again_gives_its_pane_the_keyboard() {
        in_own_process("tab_shown_again");
    }

    /// A home page in a stack beside the tab: a space made while it shows
    /// gets the keyboard once `layout.select` shows the tab again.
    #[gpui::test]
    fn tab_shown_again(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("tab_shown_again") {
            return;
        }
        let (view, cx) = open_window(cx, "home", "", json!({
            "id": "center", "type": "stack", "active": "main", "children": [
                { "id": "main", "type": "block", "content": { "tab": "active" } },
                { "id": "home", "type": "block", "content": { "mod": "home" } }
            ]
        }));
        let select = |child: &str, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| view.update(cx, |this, cx| this.run("layout.select", json!({ "stack": "center", "child": child }), window, cx)));
            cx.run_until_parked();
        };
        select("home", cx);
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.add_space("sp1", "", "/tmp", crate::model::Tab::new("tb1", "", "p1", "t1"));
            this.sync(window, cx);
        }));
        cx.run_until_parked();
        let pane_focused = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| view.read(cx).pane_focus("p1", cx).unwrap().is_focused(window));
        assert!(!pane_focused(cx), "hidden, the pane can't hold the keyboard");
        select("main", cx);
        assert!(pane_focused(cx));
    }

    #[test]
    fn close_keys_dismiss_the_top_dialog_without_closing_the_tab() {
        in_own_process("close_keys_dismiss_dialog");
    }

    #[gpui::test]
    fn close_keys_dismiss_dialog(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("close_keys_dismiss_dialog") {
            return;
        }
        let (view, cx) = open_window(cx, "unused", "", json!({
            "id": "root", "type": "block", "content": { "tab": "active" }
        }));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.add_space("sp1", "", "/tmp", crate::model::Tab::new("tb1", "", "p1", "t1"));
            this.sync(window, cx);
            this.open_overlay("bottom".into(), json!({"kind": "dialog"}), window, cx);
            for kind in ["dialog", "popup"] {
                for name in ["tab.close", "pane.close"] {
                    let mut bindings = vec![None, Some(json!({}))];
                    if name == "tab.close" {
                        bindings.extend([Some(json!({"confirmed": true})), Some(json!({"id": null})), Some(json!({"id": null, "confirmed": true}))]);
                    } else {
                        bindings.push(Some(json!({"pane": null})));
                    }
                    for args in bindings {
                        this.open_overlay("top".into(), json!({"kind": kind}), window, cx);
                        if let Some(args) = args {
                            this.run_key(name, args, window, cx);
                        } else {
                            this.run_action(name, window, cx);
                        }
                        assert!(!this.overlays.iter().any(|o| o.id == "top"));
                        assert!(this.overlays.iter().any(|o| o.id == "bottom"));
                        assert_eq!(this.model.focused_pane().as_deref(), Some("p1"));
                        assert!(this.model.tab("tb1").is_some());
                    }
                }
            }
        }));
    }

    #[test]
    fn a_second_rename_press_closes_the_prompt() {
        in_own_process("rename_prompt_opens_once");
    }

    #[gpui::test]
    fn rename_prompt_opens_once(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("rename_prompt_opens_once") {
            return;
        }
        let (view, cx) = open_window(cx, "unused", "", json!({
            "id": "root", "type": "block", "content": { "tab": "active" }
        }));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.add_space("sp1", "", "/tmp", crate::model::Tab::new("tb1", "", "p1", "t1"));
            this.sync(window, cx);
            let prompts = |this: &super::AppWindow| this.overlays.iter().filter(|o| o.id == "rename").count();
            this.run("tab.rename", json!({}), window, cx);
            assert_eq!(prompts(this), 1);
            this.run("tab.rename", json!({}), window, cx);
            assert_eq!(prompts(this), 0, "a second press closes the prompt");
            this.run("tab.rename", json!({}), window, cx);
            assert_eq!(prompts(this), 1, "and a third opens it again");
        }));
    }

    #[test]
    fn agent_select_uses_the_list_order() {
        in_own_process("agent_select_position");
    }

    #[gpui::test]
    fn agent_select_position(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("agent_select_position") {
            return;
        }
        let (view, cx) = open_window(cx, "order", r#"
            import { View, div } from "gpui-kit";
            import { setAgentOrder } from "ktrlr";
            export default class Order extends View {
                render() {
                    setAgentOrder(["t2", "t1"]);
                    return div();
                }
            }
        "#, json!({
            "id": "root", "type": "block", "content": { "mod": "order" }
        }));
        cx.update(|_, cx| view.update(cx, |this, _| {
            this.folders.retain(|id, _| id == "order");
            this.model = crate::model::Model::default();
            let mut tab = crate::model::Tab::new("tb1", "", "p1", "t1");
            tab.root.split("p1", super::Axis::Row, crate::model::pane("p2", "t2"), "split".into());
            this.model.add_space("sp1", "", "/tmp", tab);
            this.model.set_word("t1", Some("idle".into()), Some("claude".into()), false);
            this.model.set_word("t2", Some("idle".into()), Some("codex".into()), false);
        }));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            for (index, pane) in [(1, "p2"), (2, "p1")] {
                let reply = this.run_as("agent.select", json!({ "index": index }), false, window, cx);
                assert!(reply.get("error").is_none(), "{reply}");
                assert_eq!(this.model.focused_pane().as_deref(), Some(pane));
            }
            for index in [json!(0), json!(3), json!(-1), json!(1.5)] {
                let reply = this.run_as("agent.select", json!({ "index": index }), false, window, cx);
                assert!(reply.get("error").is_some(), "{reply}");
                assert_eq!(this.model.focused_pane().as_deref(), Some("p1"), "invalid index {index} leaves focus alone");
            }
        }));
    }

    #[test]
    fn panes_resize_from_the_keyboard() {
        in_own_process("pane_resize_checks_direction");
    }

    #[gpui::test]
    fn pane_resize_checks_direction(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("pane_resize_checks_direction") {
            return;
        }
        let (view, cx) = open_window(cx, "unused", "", json!({
            "id": "root", "type": "block", "content": { "tab": "active" }
        }));
        cx.simulate_resize(gpui::size(gpui::px(1000.0), gpui::px(600.0)));
        let mut split = crate::model::Tab::new("tb1", "", "p1", "t1");
        split.root.split("p1", super::Axis::Row, crate::model::pane("p2", "t2"), "row".into());
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("sp1", "", "/tmp", split);
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let sizes = |this: &super::AppWindow| serde_json::to_value(&this.model.tab("tb1").unwrap().root).unwrap();
        view.update_in(cx, |this, window, cx| {
            let before = sizes(this);
            let r = this.run_as("pane.resize", json!({ "pane": "p1", "direction": "sideways" }), false, window, cx);
            assert!(r.get("error").is_some(), "{r}");
            assert!(this.run_as("pane.resize", json!({ "pane": "nope", "direction": "left" }), false, window, cx).get("error").is_some());
            this.documents.get_mut("").unwrap().available = false;
            let r = this.run_as("pane.resize", json!({ "pane": "p1", "direction": "right" }), false, window, cx);
            assert!(r.get("error").is_some(), "its machine's layout is unavailable: {r}");
            assert_eq!(sizes(this), before);
            this.documents.get_mut("").unwrap().available = true;
            let r = this.run_as("pane.resize", json!({ "pane": "p1", "direction": "right" }), false, window, cx);
            assert!(r.get("error").is_none(), "{r}");
            assert_ne!(sizes(this), before, "the divider moved");
            this.model.tab_mut("tb1").unwrap().root.split("p1", super::Axis::Column, crate::model::pane("p3", "t3"), "col".into());
            this.sync(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let hide = |this: &mut super::AppWindow, hidden: bool| this.model.tab_mut("tb1").unwrap().root.find_mut("col").unwrap().hidden = hidden;
        view.update_in(cx, |this, window, cx| {
            hide(this, true);
            let before = sizes(this);
            let r = this.run_as("pane.resize", json!({ "pane": "p1", "direction": "down" }), false, window, cx);
            assert!(r.get("error").is_some(), "drawn before, but in a hidden branch now: {r}");
            assert_eq!(sizes(this), before);
            hide(this, false);
            let stack = this.model.tab_mut("tb1").unwrap().root.find_mut("col").unwrap();
            stack.kind = super::Kind::Stack { children: stack.children().to_vec(), active: Some("p3".into()), header: None };
            let before = sizes(this);
            for pane in ["p1", "col"] {
                let r = this.run_as("pane.resize", json!({ "pane": pane, "direction": "right" }), false, window, cx);
                assert!(r.get("error").is_some(), "the inactive pane and its container cannot resize the visible row: {r}");
                assert_eq!(sizes(this), before);
            }
            this.model.add_tab("sp1", crate::model::Tab::new("tb2", "", "q1", "u1"));
            this.sync(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update_in(cx, |this, window, cx| {
            let before = sizes(this);
            let r = this.run_as("pane.resize", json!({ "pane": "p1", "direction": "left" }), false, window, cx);
            assert!(r.get("error").is_some(), "drawn before, but not on screen now: {r}");
            assert_eq!(sizes(this), before);
            let r = this.run_as("pane.resize", json!({ "direction": "left" }), false, window, cx);
            assert!(r.get("error").is_none(), "the focused pane, with nothing beside it: nothing to move, {r}");
        });
    }

    #[test]
    fn panes_take_names() {
        in_own_process("pane_rename_names_and_clears");
    }

    #[gpui::test]
    fn pane_rename_names_and_clears(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("pane_rename_names_and_clears") {
            return;
        }
        let (view, cx) = open_window(cx, "unused", "", json!({
            "id": "root", "type": "block", "content": { "tab": "active" }
        }));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.add_space("sp1", "", "/tmp", crate::model::Tab::new("tb1", "", "p1", "t1"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            let title = |this: &super::AppWindow| this.model.tab("tb1").and_then(|c| c.root.find("p1")).and_then(|n| n.title.clone());
            let r = this.run_as("pane.rename", json!({ "pane": "p1", "name": "  server  " }), false, window, cx);
            assert!(r.get("error").is_none(), "{r}");
            assert_eq!(title(this).as_deref(), Some("server"), "trimmed");
            assert!(this.run_as("pane.rename", json!({ "name": "" }), false, window, cx).get("error").is_none());
            assert_eq!(title(this), None, "empty: unnamed again (default: the focused pane)");
            assert!(this.run_as("pane.rename", json!({ "pane": "nope", "name": "x" }), false, window, cx).get("error").is_some());
            assert!(this.run_as("pane.rename", json!({ "pane": "p1" }), false, window, cx).get("error").is_some(), "scripts get no prompt");
            this.run("pane.rename", json!({}), window, cx);
            assert_eq!(this.overlays.iter().filter(|o| o.id == "rename").count(), 1, "a person is asked");
        }));
    }

    #[test]
    fn pane_ring_follows_keyboard_focus() {
        in_own_process("pane_ring_focus");
    }

    #[gpui::test]
    fn pane_ring_focus(cx: &mut gpui::TestAppContext) {
        if !running_alone("pane_ring_focus") {
            return;
        }
        let (view, cx) = open_window(cx, "unused", "", serde_json::json!({
            "id": "pane", "type": "block", "content": { "terminal": "t1" }
        }));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.focused_pane = Some("pane".into());
            let pane = this.pane_focus("pane", cx).unwrap();
            pane.focus(window, cx);
            assert!(this.focused_path(window, cx).contains("pane"));
            let input = cx.focus_handle();
            input.focus(window, cx);
            assert!(this.focused_path(window, cx).is_empty());
            assert_eq!(this.focused_pane.as_deref(), Some("pane"));
            pane.focus(window, cx);
            assert!(this.focused_path(window, cx).contains("pane"));
        }));
        cx.deactivate_window();
        cx.update(|window, cx| view.update(cx, |this, cx| {
            assert!(this.focused_path(window, cx).contains("pane"));
        }));
    }

    #[test]
    fn the_veil_covers_the_panes_that_are_not_selected() {
        in_own_process("pane_veil");
    }

    /// A frame's `veil` fades every pane but the tab's selected one. It
    /// follows the selection, not the keyboard: a dialog or input taking the
    /// keyboard veils nothing more. A zoomed tab shows one pane, unveiled.
    #[gpui::test]
    fn pane_veil(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("pane_veil") {
            return;
        }
        let (view, cx) = open_window(cx, "unused", "", json!({
            "id": "main", "type": "block", "content": { "tab": "active", "pane": { "veil": 0.5 } }
        }));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
            assert!(this.model.split("pa", crate::layout::Axis::Row, "pb", "t2"));
            this.model.select_tab("a");
            assert!(this.model.focus_pane("pa"));
            this.sync(window, cx);
            let veils = |this: &super::AppWindow| {
                let v = this.pane_frame().and_then(|f| f.style.veil);
                (this.veil(v, "pa"), this.veil(v, "pb"))
            };
            assert_eq!(veils(this), (None, Some(0.5)));
            let input = cx.focus_handle();
            input.focus(window, cx);
            assert_eq!(veils(this), (None, Some(0.5)), "the keyboard elsewhere veils nothing more");
            assert!(this.model.focus_pane("pb"));
            this.sync(window, cx);
            assert_eq!(veils(this), (Some(0.5), None));
        }));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let veiled = cx.update(|_, cx| view.read_with(cx, |this, _| this.bounds.borrow().get("pa").copied())).expect("pa was painted");
        cx.simulate_click(veiled.center(), Default::default());
        cx.update(|window, cx| view.update(cx, |this, cx| {
            assert_eq!(this.model.focused_pane().as_deref(), Some("pa"), "a click goes through the veil");
            assert_eq!((this.veil(Some(0.5), "pa"), this.veil(Some(0.5), "pb")), (None, Some(0.5)));
            // Zooming the other pane selects it: it's the one drawn.
            this.run("pane.zoom", json!({ "pane": "pb" }), window, cx);
            assert_eq!(this.model.focused_pane().as_deref(), Some("pb"));
            assert_eq!((this.veil(Some(0.5), "pa"), this.veil(Some(0.5), "pb")), (None, None), "a zoomed tab isn't veiled");
        }));
    }

    #[test]
    fn new_tabs_without_focus_leave_the_shown_tab() {
        in_own_process("tab_new_without_focus");
    }

    /// `tab.new {mod, focus: false}` adds the tab at the end of its space,
    /// in the shown space or another, and keeps what is shown; without focus the
    /// new tab is shown.
    #[gpui::test]
    fn tab_new_without_focus(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("tab_new_without_focus") {
            return;
        }
        let (view, cx) = open_window(cx, "board", "", json!({
            "id": "main", "type": "block", "content": { "tab": "active" }
        }));
        let shown = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| view.read_with(cx, |this, _| {
            (this.model.active.clone().unwrap_or_default(), this.model.active_tab().map(|c| c.id.clone()).unwrap_or_default())
        }));
        let new_tab = |args: serde_json::Value, cx: &mut gpui::VisualTestContext| cx.update(|window, cx| view.update(cx, |this, cx| {
            // No core here: count its layout as read, as a connected core's would be.
            this.documents.entry(String::new()).or_default().available = true;
            this.run_as("tab.new", args, false, window, cx)
        }));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
            this.model.add_space("s2", "two", "", crate::model::Tab::new("b", "b", "pb", "t2"));
            this.model.select_tab("a");
            this.sync(window, cx);
        }));
        assert_eq!(shown(cx), ("s1".into(), "a".into()));

        let here = new_tab(json!({ "space": "s1", "mod": "board", "focus": false }), cx);
        assert_eq!(here["space"], "s1", "{here}");
        assert_eq!(shown(cx), ("s1".into(), "a".into()));
        let s1_tabs = cx.update(|_, cx| view.read_with(cx, |this, _| this.model.space("s1").unwrap().tabs.len()));
        assert_eq!(s1_tabs, 2);
        let refused = new_tab(json!({ "space": "s1", "mod": "board", "focus": "false" }), cx);
        assert!(refused["error"].as_str().is_some_and(|e| e.contains("true or false")), "{refused}");
        let there = new_tab(json!({ "space": "s2", "mod": "board", "focus": false }), cx);
        assert_eq!(there["space"], "s2", "{there}");
        assert_eq!(shown(cx), ("s1".into(), "a".into()));
        let s2_selected = cx.update(|_, cx| view.read_with(cx, |this, _| this.model.space("s2").unwrap().active.clone()));
        assert_eq!(s2_selected.as_deref(), Some("b"), "s2 still opens on its own tab");

        let shown_now = new_tab(json!({ "space": "s2", "mod": "board" }), cx);
        let tab = shown_now["tab"].as_str().unwrap().to_owned();
        assert_eq!(shown(cx), ("s2".into(), tab));
    }

    #[test]
    fn new_tabs_with_no_space_go_to_the_plain_terminals_space() {
        in_own_process("tab_new_with_no_space");
    }

    /// With no space open, `tab.new` (a person's or an agent's) lands in this
    /// machine's plain terminals space instead of failing, and that space is no
    /// session in the sidebar.
    #[gpui::test]
    fn tab_new_with_no_space(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("tab_new_with_no_space") {
            return;
        }
        let (view, cx) = open_window(cx, "board", "", json!({
            "id": "main", "type": "block", "content": { "tab": "active" }
        }));
        for person in [true, false] {
            let made = cx.update(|window, cx| view.update(cx, |this, cx| {
                this.documents.entry(String::new()).or_default().available = true;
                this.run_as("tab.new", json!({ "mod": "board" }), person, window, cx)
            }));
            assert_eq!(made["space"], crate::model::TERMINALS_SPACE, "{made}");
        }
        let (spaces, tabs, active, sessions) = cx.update(|_, cx| view.read_with(cx, |this, cx| {
            let space = this.model.space(crate::model::TERMINALS_SPACE).unwrap();
            (this.model.spaces.len(), space.tabs.len(), this.model.active.clone(), this.sessions(cx).len())
        }));
        assert_eq!((spaces, tabs), (1, 2), "the second tab joins the first");
        assert_eq!(active.as_deref(), Some(crate::model::TERMINALS_SPACE));
        assert_eq!(sessions, 0, "plain terminals are not a session");
        let refused = cx.update(|window, cx| view.update(cx, |this, cx| this.run_as("tab.new", json!({ "space": "nope", "mod": "board" }), false, window, cx)));
        assert!(refused["error"].as_str().is_some_and(|e| e.contains("no session")), "{refused}");
    }

    #[test]
    fn find_focus_survives_tab_and_space_switches() {
        in_own_process("find_focus_switches");
    }

    #[gpui::test]
    fn find_focus_switches(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("find_focus_switches") {
            return;
        }
        cx.update(gpui_base::init);
        let (view, cx) = open_window(cx, "unused", "", json!({
            "id": "main", "type": "block", "content": { "tab": "active" }
        }));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
            this.model.add_tab("s1", crate::model::Tab::new("b", "b", "pb", "t2"));
            this.model.add_space("s2", "two", "", crate::model::Tab::new("c", "c", "pc", "t3"));
            this.model.select_tab("a");
            this.sync(window, cx);
            this.dispatch("terminal.search", &json!({}), true, window, cx);
        }));
        cx.run_until_parked();
        cx.simulate_keystrokes("n e e d l e");
        for (action, args) in [
            ("tab.select", json!({"id": "b"})),
            ("tab.select", json!({"id": "a"})),
            ("space.select", json!({"id": "s2"})),
            ("space.select", json!({"id": "s1"})),
        ] {
            cx.update(|window, cx| view.update(cx, |this, cx| {
                this.dispatch(action, &args, true, window, cx);
            }));
            cx.run_until_parked();
            if args["id"] == "a" || args["id"] == "s1" {
                cx.update(|window, cx| view.update(cx, |this, cx| {
                    let term = this.pane_term("pa").unwrap();
                    assert!(!term.focus.is_focused(window), "returning must not send a find query to the program");
                    assert!(this.pane_focus("pa", cx).unwrap().is_focused(window));
                    assert!(this.focused_path(window, cx).contains("pa"), "Find focus must keep the pane ring");
                }));
                cx.simulate_keystrokes("x");
            }
        }
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| view.update(cx, |this, _| {
            assert!(this.pane_term("pa").unwrap().focus.is_focused(window));
        }));
    }

    #[test]
    fn the_toast_clock_runs_only_while_a_toast_is_up() {
        in_own_process("toast_clock");
    }

    /// No mod root wakes for toasts it doesn't have: the clock starts with a
    /// toast and stops once the last one has left.
    #[gpui::test]
    fn toast_clock(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("toast_clock") {
            return;
        }
        let (view, cx) = open_window(cx, "probe", "import { View, div } from \"gpui-kit\";\nexport default class P extends View { render() { return div(); } }", json!({ "id": "probe", "type": "block", "content": { "mod": "probe" } }));
        cx.run_until_parked();
        let roots: Vec<_> = view.update(cx, |this, _| this.copies.values().filter_map(|c| c.root.clone()).collect());
        assert!(!roots.is_empty(), "no mod loaded");
        let running = |cx: &mut gpui::VisualTestContext| roots.iter().filter(|r| r.read_with(cx, |r, _| r.toast_clock_running())).count();
        assert_eq!(running(cx), 0, "no toasts, no clock");
        let root = roots[0].clone();
        cx.update(|window, cx| root.update(cx, |r, cx| r.push_toast(ktrlr_shell::ToastRequest::new("Saved"), window, cx)));
        assert_eq!(running(cx), 1, "a toast starts its root's clock, and only its");
        cx.executor().advance_clock(ktrlr_shell::ToastRequest::DEFAULT_TIMEOUT / 2);
        cx.run_until_parked();
        assert_eq!((running(cx), root.read_with(cx, |r, _| r.toast_count())), (1, 1), "still up, still ticking");
        cx.executor().advance_clock(ktrlr_shell::ToastRequest::DEFAULT_TIMEOUT * 2);
        cx.run_until_parked();
        assert_eq!(root.read_with(cx, |r, _| r.toast_count()), 0, "the toast timed out and left");
        assert_eq!(running(cx), 0, "and the clock stopped with it");
    }

    #[test]
    fn text_blur_gives_the_keyboard_back_to_the_terminal() {
        in_own_process("text_blur_handoff");
    }

    #[gpui::test]
    fn text_blur_handoff(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("text_blur_handoff") {
            return;
        }
        let probe = r#"import { View, div } from "gpui-kit";
import { Input, InputState } from "gpui-base";
import { nextCommand, setShared } from "ktrlr";

export default class Probe extends View {
  init(_, cx) {
    this.field = InputState.new({ value: "search" });
    this.field.on("focus", () => setShared("probe.focused", true));
    this.field.on("blur", () => setShared("probe.blurred", this.field.value()));
    cx.spawn(async () => {
      for (;;) {
        if (await nextCommand() === "focus") this.field.focus();
      }
    });
  }
  render() {
    return div().size_full()
      .on_key_down((event, cx) => {
        if (event.key === "escape") {
          this.field.blur();
          cx.stop_propagation();
        }
      })
      .child(Input.new(this.field));
  }
}
"#;
        let (view, cx) = open_window(cx, "probe", probe, json!({
            "id": "root", "type": "row", "children": [
                { "id": "main", "type": "block", "content": { "tab": "active" } },
                { "id": "probe", "type": "block", "content": { "mod": "probe" } }
            ]
        }));
        cx.update(|window, cx| {
            window.activate_window();
            view.update(cx, |this, cx| {
                this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
                this.live.insert("t1".into(), json!({ "address": "t1" }));
                this.sync(window, cx);
            });
        });
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.update(|window, cx| {
                    window.simulate_next_frame(cx);
                    window.draw(cx).clear(cx);
                });
                cx.run_until_parked();
            }
        };
        settle(cx);
        cx.update(|window, cx| view.update(cx, |this, cx| this.focus_block("probe", window, cx)));
        settle(cx);
        assert_eq!(crate::mods::shared("probe.focused"), Some(json!(true)));

        cx.simulate_keystrokes("escape");
        settle(cx);

        assert_eq!(crate::mods::shared("probe.blurred"), Some(json!("search")));
        cx.update(|window, cx| {
            let this = view.read(cx);
            assert!(this.terms["pa"].focus.is_focused(window));
        });
    }

    #[test]
    fn pane_background_tracks_the_drawable_alternate_screen() {
        in_own_process("pane_background");
    }

    #[gpui::test]
    fn pane_background(cx: &mut gpui::TestAppContext) {
        use crate::layout::{Content, Kind};
        use serde_json::json;
        if !running_alone("pane_background") {
            return;
        }
        let probe = r#"
import { View, div } from "gpui-kit";
import { panes, props, setShared } from "ktrlr";
export default class Probe extends View {
  render() {
    setShared("probe.color", panes().find(p => p.pane === props().pane).program_background);
    return div().size_full();
  }
}
"#;
        let (view, cx) = open_window(cx, "probe", probe, json!({
            "id": "main", "type": "block", "content": {
                "tab": "active",
                "pane": {"lone": true, "radius": 0, "header": {
                    "content": {"mod": "probe"}, "program_background": true
                }}
            }
        }));
        let term = cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
            this.live.insert("t1".into(), json!({"address": "t1"}));
            this.sync(window, cx);
            this.terms["pa"].view.clone()
        }));
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        draw(cx);
        assert_eq!(crate::mods::shared("probe.color"), Some(json!(null)));

        let fill = |rows, rgb| (1..=rows).map(|row| format!("\x1b[{row};1H\x1b[48;2;{rgb}m\x1b[2K")).collect::<String>();
        let output = |cx: &mut gpui::VisualTestContext, bytes: &[u8]| {
            term.update(cx, |t, cx| t.ingest_test_output(bytes, cx));
            cx.executor().advance_clock(std::time::Duration::from_millis(34));
            draw(cx);
        };
        let rows = term.update(cx, |t, _| t.dimensions().1);
        let blue = fill(rows, "24;87;149");
        let red = fill(rows, "173;55;79");
        output(cx, format!("\x1b[?1049h{blue}\x1b[?2026h{red}").as_bytes());
        assert_eq!(crate::mods::shared("probe.color"), Some(json!("#185795")));
        output(cx, b"\x1b[?2026l");
        assert_eq!(crate::mods::shared("probe.color"), Some(json!("#ad374f")));
        output(cx, b"\x1b[?2026h\x1b[?1049l");
        assert_eq!(crate::mods::shared("probe.color"), Some(json!("#ad374f")));
        output(cx, b"\x1b[?2026l");
        assert_eq!(crate::mods::shared("probe.color"), Some(json!(null)));

        term.update(cx, |t, cx| {
            t.ingest_test_output(format!("\x1b[?1049h{blue}").as_bytes(), cx);
            t.ingest_test_output(b"\x1b[?1049l", cx);
        });
        draw(cx);
        assert_eq!(crate::mods::shared("probe.color"), Some(json!(null)));

        // A picker covers most cells but leaves the surrounding program visible.
        output(cx, format!("\x1b[?1049h{blue}").as_bytes());
        let (cols, rows) = term.update(cx, |t, _| t.dimensions());
        let fill_popup = " ".repeat(usize::from(cols - 4));
        let popup: String = (3..rows - 1).map(|row| format!("\x1b[{row};3H\x1b[48;2;173;55;79m{fill_popup}")).collect();
        output(cx, popup.as_bytes());
        assert_eq!(crate::mods::shared("probe.color"), Some(json!("#185795")));

        // Shrinking truncates the blue part of this screen without any program output.
        let red_strip = " ".repeat(10);
        let strip: String = (1..=rows).map(|row| format!("\x1b[{row};1H\x1b[48;2;173;55;79m{red_strip}")).collect();
        output(cx, format!("{blue}{strip}").as_bytes());
        assert_eq!(crate::mods::shared("probe.color"), Some(json!("#185795")));
        let height = cx.update(|window, _| window.viewport_size().height);
        cx.simulate_resize(gpui::size(gpui::px(88.), height));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(term.update(cx, |t, _| t.dimensions().0) <= 10);
        assert_eq!(term.update(cx, |t, _| t.program_background()), Some(crate::vt::Rgb(173, 55, 79)));
        assert_eq!(crate::mods::shared("probe.color"), Some(json!("#ad374f")));

        // Ghostty releases the hold during resize. The first resized draw is normal.
        output(cx, b"\x1b[?2026h\x1b[?1049l");
        assert_eq!(crate::mods::shared("probe.color"), Some(json!("#ad374f")));
        cx.simulate_resize(gpui::size(gpui::px(184.), height));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(term.update(cx, |t, _| t.program_background()), None);
        assert_eq!(crate::mods::shared("probe.color"), Some(json!(null)));

        let rows = term.update(cx, |t, _| t.dimensions().1);
        let mixed: String = (1..=rows).map(|row| {
            let rgb = if row <= rows * 3 / 5 { "173;55;79" } else { "24;87;149" };
            format!("\x1b[{row};1H\x1b[48;2;{rgb}m\x1b[2K")
        }).collect();
        output(cx, format!("\x1b[?1049h\x1b]11;#234567\x07{mixed}").as_bytes());
        assert_eq!(crate::mods::shared("probe.color"), Some(json!(null)));
        output(cx, b"\x1b[49m\x1b[2J");
        assert_eq!(crate::mods::shared("probe.color"), Some(json!("#234567")));
        output(cx, mixed.as_bytes());
        assert_eq!(crate::mods::shared("probe.color"), Some(json!(null)));
        output(cx, b"\x1b]111\x07");
        output(cx, format!("\x1b[?1049h{}", fill(rows, "24;87;149")).as_bytes());
        assert_eq!(crate::mods::shared("probe.color"), Some(json!("#185795")));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            let Kind::Block { content: Content::Context { pane: Some(frame), .. } } = &mut this.chrome.kind else { panic!("expected a pane frame") };
            frame.header.as_mut().unwrap().program_background = false;
            this.sync(window, cx);
        }));
        draw(cx);
        assert_eq!(crate::mods::shared("probe.color"), Some(json!(null)));
    }

    /// Mods see window().active follow the focus, losing it too: a probe mod
    /// notes every value it renders with while the window is focused and
    /// blurred, and the poll that checks the focus runs in between.
    #[test]
    fn mods_see_the_window_lose_and_regain_focus() {
        in_own_process("focus_window");
    }

    #[gpui::test]
    fn focus_window(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("focus_window") {
            return;
        }
        let probe = r#"import { View, div } from "gpui-kit";
import { window, shared, setShared } from "ktrlr";

export default class Probe extends View {
  render() {
    const active = window().active;
    if (active !== this.last) {
      this.last = active;
      setShared("probe.seen", [...(shared("probe.seen") ?? []), active]);
    }
    return div();
  }
}
"#;
        let layout = json!({ "id": "root", "type": "row", "children": [
            { "id": "probe", "type": "block", "content": { "mod": "active-probe" } }
        ] });
        let (_view, cx) = open_window(cx, "active-probe", probe, layout);
        // What the probe saw last, after the focus poll (every 400 ms) had its turn.
        let seen = |cx: &mut gpui::VisualTestContext| {
            cx.executor().advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
            crate::mods::shared("probe.seen").and_then(|v| v.as_array()?.last().cloned())
        };
        for _ in 0..2 {
            cx.update(|window, _| window.activate_window());
            assert_eq!(seen(cx), Some(json!(true)), "focused: {:?}", crate::mods::shared("probe.seen"));
            cx.deactivate_window();
            assert_eq!(seen(cx), Some(json!(false)), "blurred: {:?}", crate::mods::shared("probe.seen"));
        }
    }

    /// Mods see window().visible follow the platform from a timer, which is
    /// all a hidden window runs: it draws no frame to publish it in.
    #[test]
    fn mods_see_the_window_hide_and_show_without_a_frame() {
        in_own_process("visible_window");
    }

    #[gpui::test]
    fn visible_window(cx: &mut gpui::TestAppContext) {
        use gpui::WindowVisibility::{Hidden, Visible};
        use serde_json::json;
        if !running_alone("visible_window") {
            return;
        }
        let probe = r#"import { View, div } from "gpui-kit";
import { window, setShared } from "ktrlr";

export default class Probe extends View {
  init(_props, cx) {
    cx.timer.every(100, () => setShared("probe.visible", window()?.visible ?? null));
  }
  render() {
    return div();
  }
}
"#;
        let layout = json!({ "id": "root", "type": "row", "children": [
            { "id": "probe", "type": "block", "content": { "mod": "visible-probe" } }
        ] });
        let (_view, cx) = open_window(cx, "visible-probe", probe, layout);
        let seen = |cx: &mut gpui::VisualTestContext| {
            cx.executor().advance_clock(std::time::Duration::from_millis(300));
            cx.run_until_parked();
            crate::mods::shared("probe.visible")
        };
        assert_eq!(seen(cx), Some(json!(true)), "a shown window is visible");
        for _ in 0..2 {
            cx.simulate_visibility_change(Hidden);
            assert_eq!(seen(cx), Some(json!(false)), "hidden");
            cx.simulate_visibility_change(Visible);
            assert_eq!(seen(cx), Some(json!(true)), "shown again");
        }
    }

    #[test]
    fn focused_selection_follows_the_terminal_receiving_commands() {
        in_own_process("selection_view_focus");
    }

    #[gpui::test]
    fn selection_view_focus(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("selection_view_focus") {
            return;
        }
        let probe = r#"import { View, div } from "gpui-kit";
import { focused, setShared } from "ktrlr";
export default class Probe extends View {
  render() {
    const value = focused();
    const text = JSON.stringify(value);
    if (text !== this.last) {
      this.last = text;
      setShared("probe.focused", value);
    }
    return div();
  }
}
"#;
        let (view, cx) = open_window(cx, "selection-probe", probe, json!({
            "id": "root", "type": "row", "children": [
                {"id": "main", "type": "block", "content": {"tab": "active"}},
                {"id": "agent", "type": "block", "content": {"agent": "focused"}},
                {"id": "probe", "type": "block", "content": {"mod": "selection-probe"}}
            ],
            "floating": [{"id": "float", "content": {"terminal": "t2"}}]
        }));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
            for address in ["t1", "t2", "t3"] {
                this.live.insert(address.into(), json!({"address": address}));
            }
            this.agent = Some("t3".into());
            this.sync(window, cx);
        }));
        cx.run_until_parked();
        for (slot, col) in [("pa", 1), ("float:float", 2), ("agent", 3)] {
            cx.update(|window, cx| view.update(cx, |this, cx| {
                this.terms[slot].focus.focus(window, cx);
                let result = this.run_as("terminal.select", json!({"at": {"row": 0, "col": col}}), false, window, cx);
                assert!(result.get("error").is_none(), "{result}");
                assert_eq!(this.focused_terminal(window, cx).unwrap().address, this.terms[slot].address);
            }));
            cx.run_until_parked();
            let focused = crate::mods::shared("probe.focused").unwrap();
            assert_eq!(focused["terminal"], "t1", "logical identity stays with the model pane");
            assert_eq!(focused["selection"]["end"], json!({"row": 0, "col": col}), "{slot}: {focused}");
        }
        // Moving the keyboard alone must publish the destination's existing selection.
        for (slot, col) in [("float:float", 2), ("pa", 1), ("agent", 3)] {
            cx.update(|window, cx| view.update(cx, |this, cx| this.terms[slot].focus.focus(window, cx)));
            cx.run_until_parked();
            let focused = crate::mods::shared("probe.focused").unwrap();
            assert_eq!(focused["selection"]["end"], json!({"row": 0, "col": col}), "{slot}: {focused}");
        }
    }

    #[test]
    fn terminal_rows_reads_the_current_view_without_reacting_to_output() {
        in_own_process("terminal_rows_host_bridge");
    }

    #[gpui::test]
    fn terminal_rows_host_bridge(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("terminal_rows_host_bridge") {
            return;
        }
        let probe = r#"import { View, div } from "gpui-kit";
import { nextCommand, setShared, terminalRows } from "ktrlr";

export default class Probe extends View {
  init(_, cx) {
    cx.spawn(async () => {
      for (;;) {
        const command = await nextCommand();
        if (command === "read") {
          setShared("probe.rows", terminalRows("t1", 0, 1));
        } else if (command === "validate") {
          const rejected = [[-1, 1], [0.5, 1], [0, -1], [0, 0.5]].map(([from, count]) => {
            try { terminalRows("t1", from, count); } catch (_) { return true; }
            return false;
          });
          setShared("probe.rejected", rejected);
        } else if (command === "remember") {
          this.before = this.renders;
        } else if (command === "compare") {
          setShared("probe.stable", this.before > 0 && this.renders === this.before);
        }
      }
    });
  }
  render() {
    this.renders = (this.renders ?? 0) + 1;
    terminalRows("t1", 0, 1);
    return div();
  }
}
"#;
        let (view, cx) = open_window(cx, "row-probe", probe, json!({
            "id": "root", "type": "row", "children": [
                {"id": "main", "type": "block", "content": {"tab": "active"}},
                {"id": "probe", "type": "block", "content": {"mod": "row-probe"}}
            ],
            "floating": [{"id": "float", "content": {"terminal": "t1"}}]
        }));
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.add_space("s1", "one", "", crate::model::Tab::new("a", "a", "pa", "t1"));
            this.model.add_tab("s1", crate::model::Tab::new("b", "b", "pb", "t2"));
            this.model.select_tab("a");
            for address in ["t1", "t2"] {
                this.live.insert(address.into(), json!({"address": address}));
            }
            this.sync(window, cx);
        }));
        cx.run_until_parked();
        let (pane, float) = view.update(cx, |this, _| {
            (this.terms["pa"].view.clone(), this.terms["float:float"].view.clone())
        });
        cx.update(|window, cx| {
            pane.update(cx, |term, cx| {
                term.ingest_test_output(format!("界{}", "\r\nhistory".repeat(60)).as_bytes(), cx);
                term.focus_handle().focus(window, cx);
            });
            float.update(cx, |term, cx| term.ingest_test_output(b"float", cx));
            view.update(cx, |this, cx| this.scroll_terminal(&json!({"terminal": "t1", "to": "top"}), window, cx).unwrap());
        });
        cx.run_until_parked();

        let command = |cx: &mut gpui::VisualTestContext, command| {
            assert!(crate::mods::send_command("row-probe", command));
            cx.run_until_parked();
        };
        let read = |cx: &mut gpui::VisualTestContext| {
            command(cx, "read");
            crate::mods::shared("probe.rows").unwrap()
        };
        let rows = read(cx);
        assert_eq!(rows["rows"][0]["cells"][0], json!({"text": "界", "wide": true}));
        assert_eq!(rows["rows"][0]["wrapped"], false);
        assert!(rows["total"].as_u64().unwrap() >= 61);
        command(cx, "validate");
        assert_eq!(crate::mods::shared("probe.rejected"), Some(json!([true, true, true, true])));

        let from_bottom = pane.update(cx, |term, _| term.scroll_metrics().unwrap().from_bottom);
        command(cx, "remember");
        pane.update(cx, |term, cx| term.ingest_test_output(b"\r\nmore", cx));
        cx.executor().advance_clock(std::time::Duration::from_millis(40));
        cx.run_until_parked();
        assert!(pane.update(cx, |term, _| term.scroll_metrics().unwrap().from_bottom) > from_bottom);
        command(cx, "compare");
        assert_eq!(crate::mods::shared("probe.stable"), Some(json!(true)), "output repainted the terminal without refreshing a row reader");

        cx.update(|window, cx| float.update(cx, |term, cx| term.focus_handle().focus(window, cx)));
        cx.run_until_parked();
        assert_eq!(read(cx)["rows"][0]["cells"][0]["text"], "f", "prefer the view with keyboard focus");
        cx.update(|window, cx| view.update(cx, |this, cx| this.focus.focus(window, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            for term in [&pane, &float] {
                assert!(term.read(cx).on_screen_this_frame());
                assert!(!term.read(cx).owns_keyboard_focus(window, cx));
            }
        });
        assert_eq!(read(cx)["rows"][0]["cells"][0]["text"], "界", "prefer the owning pane when both views are equally visible");
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.select_tab("b");
            this.sync(window, cx);
            this.terms["pb"].focus.focus(window, cx);
        }));
        cx.run_until_parked();
        assert_eq!(read(cx)["rows"][0]["cells"][0]["text"], "f", "prefer the visible view to the hidden owning pane");

        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.chrome.floating.clear();
            this.sync(window, cx);
        }));
        cx.run_until_parked();
        assert_eq!(read(cx)["rows"][0]["cells"][0]["text"], "界");
        cx.update(|window, cx| view.update(cx, |this, cx| {
            this.model.remove_tab("a");
            this.sync(window, cx);
        }));
        cx.run_until_parked();
        assert_eq!(read(cx), serde_json::Value::Null);
        drop((pane, float)); // Detached views still exist when the mod receives null.
    }

    #[test]
    fn mods_set_the_window_title() {
        in_own_process("window_title");
    }

    #[gpui::test]
    fn window_title(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("window_title") {
            return;
        }
        let probe = r#"import { View, div } from "gpui-kit";
import { setWindowTitle, shared } from "ktrlr";

export default class Probe extends View {
  render() {
    const title = shared("probe.title");
    if (title !== undefined) setWindowTitle(title);
    return div();
  }
}
"#;
        let layout = json!({ "id": "root", "type": "row", "children": [
            { "id": "probe", "type": "block", "content": { "mod": "title-probe" } }
        ] });
        let (_view, cx) = open_window(cx, "title-probe", probe, layout);
        let title = |value, cx: &mut gpui::VisualTestContext| {
            crate::mods::set_shared("probe.title".into(), value);
            cx.run_until_parked();
            cx.window_title()
        };
        assert_eq!(title(json!("acorn"), cx), Some(crate::build_info::window_title(Some("acorn"))));
        assert_eq!(title(json!(null), cx), Some(crate::build_info::window_title(None)));
    }

    include!("window/pane_size_tests.rs");

    /// What a `{"command":"tab.move","args":{"by":-1}}` key runs.
    #[test]
    fn tab_move_by_steps_the_active_tab() {
        in_own_process("tab_move_by");
    }

    #[gpui::test]
    fn tab_move_by(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("tab_move_by") { return; }
        let (view, cx) = open_window(cx, "unused", "", json!({
            "id": "context", "type": "block", "content": { "tab": "active" }
        }));
        let order = |this: &super::AppWindow|this.model.active_space().unwrap().tabs.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("space", "test", "/", super::Tab::new("t1", "", "a", "term-a"));
            this.model.add_tab_unselected("space", super::Tab::new("t2", "", "b", "term-b"));
            this.model.add_tab_unselected("space", super::Tab::new("t3", "", "c", "term-c"));
            this.documents.entry(String::new()).or_default().available = true;
            this.sync(window, cx);
            for (by, expected) in [(1, ["t2", "t1", "t3"]), (1, ["t2", "t3", "t1"]), (1, ["t1", "t2", "t3"]), (-1, ["t2", "t3", "t1"])] {
                let out = this.run_as("tab.move", json!({ "by": by }), false, window, cx);
                assert!(out.get("error").is_none(), "{out}");
                assert_eq!(order(this), expected, "by {by}");
                assert_eq!(this.model.active_tab().unwrap().id, "t1");
            }
            let out = this.run_as("tab.move", json!({ "index": 1 }), false, window, cx);
            assert!(out.get("error").is_none(), "{out}");
            assert_eq!(order(this), ["t1", "t2", "t3"]);
            for args in [json!({}), json!({ "index": 1, "by": 1 })] {
                let out = this.run_as("tab.move", args.clone(), false, window, cx);
                assert!(out.get("error").is_some(), "{args}: {out}");
                assert_eq!(order(this), ["t1", "t2", "t3"]);
            }
        });
    }

    #[test]
    fn conflicting_pane_style_suppresses_sheet_corners() {
        in_own_process("conflicting_tab_area");
    }

    #[gpui::test]
    fn conflicting_tab_area(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("conflicting_tab_area") {
            return;
        }
        let mut layout = json!({
            "id": "sheet",
            "type": "row",
            "titlebar": "none",
            "background": "#101010",
            "corners": {"radii": [11, 11, 11, 11], "outside": "#d8295f"},
            "children": [{
                "id": "tabs",
                "type": "block",
                "content": {
                    "tab": "active",
                    "pane": {
                        "lone": false,
                        "focus_lone": false,
                        "focus": {"width": 1, "color": "#00ff0080"}
                    }
                }
            }]
        });
        let (view, cx) = open_window(cx, "unused", "", layout.clone());
        let cover_painted = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.painted_quads().iter().any(|quad| quad.border_color == super::c("#d8295f"))
            })
        };
        assert!(!cover_painted(cx), "no space");

        view.update_in(cx, |this, window, cx| {
            this.model.add_space("space", "test", "/", super::Tab::new("tab", "", "a", "term-a"));
            this.sync(window, cx);
        });
        assert!(!cover_painted(cx), "one pane");

        view.update_in(cx, |this, window, cx| {
            let tab = this.model.tab_mut("tab").unwrap();
            tab.root.split("a", super::Axis::Row, crate::model::pane("b", "term-b"), "row".into());
            tab.zoomed = Some("a".into());
            this.sync(window, cx);
        });
        assert!(!cover_painted(cx), "zoomed split");

        layout["children"][0]["content"]["pane"]["focus"]["color"] = json!("#00ff00");
        view.update_in(cx, |this, window, cx| this.run("layout.set", json!({"layout": layout}), window, cx));
        assert!(cover_painted(cx), "an opaque focus line allows the cover");
    }

    #[test]
    fn pane_corners_follow_the_tab_style() {
        in_own_process("pane_corners_across_tab_states");
    }

    #[gpui::test]
    fn pane_corners_across_tab_states(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("pane_corners_across_tab_states") {
            return;
        }

        let desk = "#101010";
        let outside = "#d8295f";
        let border = "#3a7bd5";
        let block = json!({
            "id": "tabs",
            "type": "block",
            "titlebar": "none",
            "background": desk,
            "content": {
                "tab": "active",
                "pane": {
                    "lone": false,
                    "focus_lone": false,
                    "border": { "width": 2, "color": border },
                    "corners": { "radii": [11, 11, 11, 11], "outside": desk }
                }
            }
        });
        let (view, cx) = open_window(cx, "unused", "", block.clone());
        let painted = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.painted_quads()
            })
        };
        let corner_masks = |quads: &[gpui::Quad], color, rounded| {
            let mut groups: Vec<(gpui::Bounds<gpui::ScaledPixels>, gpui::Bounds<gpui::ScaledPixels>)> = Vec::new();
            for quad in quads {
                if quad.border_color != color || (rounded && quad.corner_radii == Default::default()) {
                    continue;
                }
                if let Some((_, mask)) = groups.iter_mut().find(|(bounds, _)| *bounds == quad.bounds) {
                    *mask = mask.union(&quad.content_mask.bounds);
                } else {
                    groups.push((quad.bounds, quad.content_mask.bounds));
                }
            }
            let mut masks = groups.into_iter().map(|(_, mask)| mask).collect::<Vec<_>>();
            masks.sort_by(|a, b| {
                a.origin.y.0.total_cmp(&b.origin.y.0)
                    .then_with(|| a.origin.x.0.total_cmp(&b.origin.x.0))
            });
            masks
        };
        let covers = |cx: &mut gpui::VisualTestContext, color| corner_masks(&painted(cx), super::c(color), false);
        let corners_with_border_arcs = |cx: &mut gpui::VisualTestContext| {
            let quads = painted(cx);
            let arcs = corner_masks(&quads, super::c(border), true);
            corner_masks(&quads, super::c(desk), false).iter().filter(|cover| {
                arcs.iter().any(|line| cover.intersect(line) == *line)
            }).count()
        };
        assert!(covers(cx, desk).is_empty(), "no tab");

        view.update_in(cx, |this, window, cx| {
            let one = super::Tab::new("one", "", "a", "term-a");
            let mut split = super::Tab::new("split", "", "b", "term-b");
            split.root.split("b", super::Axis::Row, crate::model::pane("c", "term-c"), "row".into());
            let mut empty = super::Tab::new("empty", "", "unused", "unused");
            empty.root = super::Node::new("empty-row", super::Kind::Row { children: vec![] });
            empty.focused = None;
            this.model.add_space("space", "test", "/", one);
            this.model.add_tab_unselected("space", split);
            this.model.add_tab_unselected("space", empty);
            this.sync(window, cx);
        });
        let single = covers(cx, desk);
        assert!(!single.is_empty(), "the lone pane rounds without its frame");
        assert!(covers(cx, border).is_empty(), "the unframed pane has no border");

        let mut framed = block.clone();
        framed["content"]["pane"]["lone"] = json!(true);
        for (layout, expected) in [(framed, 4), (block.clone(), 0)] {
            view.update_in(cx, |this, window, cx| {
                this.run("layout.set", json!({ "layout": layout }), window, cx);
            });
            assert_eq!(corners_with_border_arcs(cx), expected, "border arcs on the lone pane");
        }

        let select = |cx: &mut gpui::VisualTestContext, id| {
            view.update_in(cx, |this, window, cx| {
                assert!(this.model.select_tab(id));
                this.sync(window, cx);
            });
        };
        select(cx, "split");
        assert_eq!(covers(cx, desk).len(), single.len() * 2, "both split panes round");
        assert_eq!(corners_with_border_arcs(cx), 8, "both pane borders follow all four corners");
        view.update_in(cx, |this, window, cx| {
            this.model.tab_mut("split").unwrap().zoomed = Some("b".into());
            this.sync(window, cx);
        });
        assert_eq!(covers(cx, desk), single, "the zoomed pane occupies the same corners");
        assert_eq!(corners_with_border_arcs(cx), 4, "the zoomed pane keeps its border arcs");
        select(cx, "one");
        assert_eq!(covers(cx, desk), single, "returning to the lone pane keeps its shape");
        select(cx, "empty");
        assert!(covers(cx, desk).is_empty(), "an empty tab has no pane cut");

        view.update_in(cx, |this, window, cx| {
            let tab = this.model.tab_mut("split").unwrap();
            tab.root.find_mut("c").unwrap().background = Some(super::Paint::Color("#222222".into()));
            this.sync(window, cx);
        });
        select(cx, "split");
        assert!(covers(cx, desk).is_empty(), "zoom cannot hide a conflicting backdrop");

        select(cx, "one");
        let layout = json!({
            "id": "outer",
            "type": "row",
            "titlebar": "none",
            "corners": { "radii": [11, 11, 11, 11], "outside": outside },
            "children": [block]
        });
        view.update_in(cx, |this, window, cx| {
            this.run("layout.set", json!({ "layout": layout }), window, cx);
        });
        assert!(!covers(cx, outside).is_empty(), "the container cover is painted");
        assert!(covers(cx, desk).is_empty(), "the pane does not add a second cover");
    }

    #[test]
    fn directional_navigation_moves_zoom_and_keyboard_focus() {
        in_own_process("zoomed_navigation");
    }

    #[gpui::test]
    fn zoomed_navigation(cx: &mut gpui::TestAppContext) {
        use crate::model::pane;
        use serde_json::json;
        if !running_alone("zoomed_navigation") { return; }
        let (view, cx) = open_window(cx, "unused", "", json!({
            "id": "context", "type": "block", "content": { "tab": "active" }
        }));
        let mut tab = super::Tab::new("tab", "", "a", "term-a");
        tab.root.split("a", super::Axis::Row, pane("b", "term-b"), "row".into());
        tab.root.split("b", super::Axis::Column, pane("c", "term-c"), "column".into());
        tab.focus("c");
        tab.zoomed = Some("c".into());
        view.update_in(cx, |this, window, cx| {
            this.model.add_space("space", "test", "/", tab);
            this.sync(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update(cx, |this, _| {
            assert!(!this.bounds.borrow().contains_key("a"), "start without cached split bounds");
            assert!(!this.bounds.borrow().contains_key("b"));
        });
        for (direction, expected) in [("up", "b"), ("down", "c"), ("left", "a"), ("right", "c"), ("right", "c")] {
            view.update_in(cx, |this, window, cx| this.run("pane.go", json!({"direction": direction}), window, cx));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            view.update_in(cx, |this, window, _| {
                let tab = this.model.active_tab().unwrap();
                assert_eq!(tab.zoomed.as_deref(), Some(expected), "{direction}");
                assert_eq!(tab.focused.as_deref(), Some(expected));
                assert_eq!(tab.shown().id, expected);
                assert!(this.terms[expected].focus.is_focused(window));
            });
        }
        let (left, right) = if cfg!(target_os = "macos") { ("cmd-alt-left", "cmd-alt-right") } else { ("alt-h", "alt-l") };
        cx.simulate_keystrokes(left);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update_in(cx, |this, window, cx| {
            assert_eq!(this.model.active_tab().unwrap().zoomed.as_deref(), Some("a"));
            assert!(this.terms["a"].focus.is_focused(window));
            this.run("pane.zoom", json!({}), window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes(right);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update_in(cx, |this, window, _| {
            let tab = this.model.active_tab().unwrap();
            assert_eq!(tab.zoomed, None);
            assert_eq!(tab.focused.as_deref(), Some("c"));
            assert!(this.terms["c"].focus.is_focused(window));
        });
    }

    include!("window/drag_tests.rs");

    /// The whole path, in a real window: a layout names the toast mod, a
    /// notification opens it with its props, and it can close itself (as one
    /// that hands notifications to the system does). Unknown: the shipped toast.
    #[test]
    fn a_layout_s_toast_mod_gets_every_notification() {
        in_own_process("toast_window");
    }

    #[test]
    fn agent_toasts_name_the_session_and_what_it_did() {
        in_own_process_with("agent_toast_window", &[("KTRLR_APP_NO_SOUND", "1")]);
    }

    /// t-8mbryxol: the toast for an agent that finished or blocked names its session (not the checkout
    /// folder), its task in progress or what it waits on, and its repo; a click goes to the agent.
    #[gpui::test]
    fn agent_toast_window(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("agent_toast_window") {
            return;
        }
        let record = r#"import { View, div } from "gpui-kit";
import { props, closeOverlay, shared, setShared } from "ktrlr";

export default class Probe extends View {
  render() {
    const p = props();
    setShared("agent-toast.seen", [...(shared("agent-toast.seen") ?? []), { title: p.title, body: p.body, detail: p.detail, level: p.level, action: p.action, read: p.read }]);
    closeOverlay(p.overlay);
    return div();
  }
}
"#;
        let layout = json!({ "id": "root", "type": "row", "toast": "probe", "children": [] });
        let (view, cx) = open_window(cx, "probe", record, layout);
        crate::daemon::set_sessions_for_test(vec![json!({"id": "s-1", "name": "ktrlr-gate", "repo": "hay-kot/ktrlr", "machine": "local", "state": "active", "terminals": []})]);
        crate::daemon::set_tasks_for_test(vec![json!({"id": "t-1", "machine": "local", "title": "Fix the sidebar rows", "status": "in_progress", "session_id": "s-1", "updated_at": "2026-12-05T11:00:00Z"})]);
        let seen = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            crate::mods::shared("agent-toast.seen").and_then(|v| v.as_array().cloned()).unwrap_or_default().last().cloned().unwrap_or_default()
        };
        view.update_in(cx, |this, window, cx| {
            this.live.insert("t1".into(), json!({ "address": "t1", "title": "✳ Sidebar pass", "labels": { "ktrlr.session": "s-1" },
                "status": { "app": "claude-code", "state": "blocked", "msg": "approve Bash: rm -rf target" }, "report": { "app": "claude-code" } }));
            crate::daemon::push_notification_for_test(notification_row(1, "finished", "t1", "local"));
            this.deliver_notifications(window, cx);
        });
        let done = seen(cx);
        assert_eq!((done["title"].as_str(), done["body"].as_str(), done["detail"].as_str(), done["level"].as_str()),
            (Some("ktrlr-gate finished"), Some("Fix the sidebar rows"), Some("hay-kot/ktrlr · Claude"), Some("info")), "{done}");
        assert_eq!(done["action"], json!({ "name": "agent.focus", "args": { "terminal": "t1" } }));
        view.update_in(cx, |this, window, cx| {
            crate::daemon::push_notification_for_test(notification_row(2, "needs_you", "t1", "local"));
            this.deliver_notifications(window, cx);
        });
        let blocked = seen(cx);
        assert_eq!((blocked["title"].as_str(), blocked["body"].as_str(), blocked["level"].as_str()),
            (Some("ktrlr-gate needs you"), Some("approve Bash: rm -rf target"), Some("error")), "{blocked}");
        // A terminal the window no longer holds, on another machine: the row's own words, and its qualified address.
        view.update_in(cx, |this, window, cx| {
            crate::daemon::push_notification_for_test(notification_row(3, "stopped", "t9", "box"));
            this.deliver_notifications(window, cx);
        });
        let gone = seen(cx);
        assert_eq!((gone["title"].as_str(), gone["level"].as_str()), (Some("An agent stopped"), Some("info")), "{gone}");
        assert_eq!(gone["action"], json!({ "name": "agent.focus", "args": { "terminal": "box/t9" } }));
        assert_eq!(gone["read"], json!({ "ids": [3] }), "the toast's x reads its row without the action");
        // A row a mod or `ktrl notify` raised: its title and body, level needs as the error look, and a click goes to its terminal.
        view.update_in(cx, |this, window, cx| {
            let mut row = notification_row(4, "raised", "t1", "local");
            row["kind"] = json!("mod");
            row["level"] = json!("needs");
            row["title"] = json!("Settings were not saved");
            row["body"] = json!("disk full");
            crate::daemon::push_notification_for_test(row);
            this.deliver_notifications(window, cx);
        });
        let raised = seen(cx);
        assert_eq!((raised["title"].as_str(), raised["body"].as_str(), raised["level"].as_str()), (Some("Settings were not saved"), Some("disk full"), Some("error")), "{raised}");
        assert_eq!(raised["action"], json!({ "name": "agent.focus", "args": { "terminal": "t1" } }));
        assert_eq!(raised["read"], json!({ "ids": [4] }));
    }

    /// A history row as the daemon lists it.
    fn notification_row(id: i64, event: &str, terminal: &str, machine: &str) -> serde_json::Value {
        use serde_json::json;
        let title = match event {
            "needs_you" => "An agent needs you",
            "finished" => "An agent finished",
            "stopped" => "An agent stopped",
            _ => "Raised",
        };
        json!({ "id": id, "machine": machine, "at": "2026-12-05T12:00:00Z", "kind": "agent", "level": if event == "needs_you" { "needs" } else { "info" },
            "event": event, "title": title, "terminal": terminal, "read_at": null })
    }

    fn read_calls() -> Vec<serde_json::Value> {
        crate::daemon::READ_CALLS_FOR_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    #[test]
    fn rows_for_the_agent_in_view_make_no_toast_and_are_read() {
        in_own_process_with("looking_notify_window", &[("KTRLR_APP_NO_SOUND", "1")]);
    }

    /// A finished or blocked row for the agent the person looks at: no toast, and the row is read at once. Out of view,
    /// the row toasts, and seeing the agent later reads what it left by its target.
    #[gpui::test]
    fn looking_notify_window(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("looking_notify_window") {
            return;
        }
        let layout = json!({ "id": "root", "type": "row", "children": [{"id": "agent", "type": "block", "content": {"agent": "focused"}}] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let toasts = |this: &super::AppWindow| this.overlays.iter().filter(|o| o.kind == super::OverlayKind::Toast).count();
        let before = view.update(cx, |this, _| toasts(this));
        view.update_in(cx, |this, window, cx| {
            for addr in ["t1", "t2"] {
                this.live.insert(addr.into(), json!({ "address": addr, "status": { "app": "claude-code", "state": "idle" } }));
            }
            this.agent = Some("t1".into());
            this.window_active = true;
            crate::daemon::push_notification_for_test(notification_row(7, "finished", "t1", "local"));
            crate::daemon::push_notification_for_test(notification_row(8, "needs_you", "t1", "local"));
            this.deliver_notifications(window, cx);
            assert_eq!(toasts(this), before, "looking: no toast");
            assert!(this.notified.is_empty() && this.unread_terminals.is_empty());
        });
        assert_eq!(read_calls(), [json!({ "ids": [7] }), json!({ "ids": [8] })]);
        view.update_in(cx, |this, window, cx| {
            crate::daemon::push_notification_for_test(notification_row(9, "finished", "t2", "local"));
            this.deliver_notifications(window, cx);
            assert_eq!(toasts(this), before + 1, "not in view: a toast");
            assert!(this.unread_terminals.contains("t2"));
            this.agent = Some("t2".into());
            this.sync(window, cx);
            assert!(this.unread_terminals.is_empty(), "seeing the agent reads its rows");
        });
        assert_eq!(read_calls().last(), Some(&json!({ "machine": "local", "terminal": "t2" })));
    }

    #[test]
    fn away_from_the_app_agents_notify_the_desktop_and_toasts_wait() {
        in_own_process_with("away_notify_window", &[("KTRLR_APP_NO_SOUND", "1")]);
    }

    /// t-7s1dqvdf: with the window in the back, every agent notifies the desktop
    /// (in front, only the opted-in ones do), seeing the agent takes it back, and
    /// a toast keeps its full time for when the person comes back.
    #[gpui::test]
    fn away_notify_window(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("away_notify_window") {
            return;
        }
        let layout = json!({ "id": "root", "type": "row", "children": [] });
        let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
        let toasts = |this: &super::AppWindow| this.overlays.iter().filter(|o| o.kind == super::OverlayKind::Toast).count();
        let before = view.update(cx, |this, _| toasts(this));
        view.update_in(cx, |this, window, cx| {
            for addr in ["t1", "t2"] {
                this.live.insert(addr.into(), json!({ "address": addr, "status": { "app": "claude-code", "state": "blocked" } }));
            }
            this.window_active = false;
            crate::daemon::push_notification_for_test(notification_row(1, "needs_you", "t1", "local"));
            this.deliver_notifications(window, cx);
            assert!(this.notified.contains("t1"), "away: the desktop is told");
            this.window_active = true;
            crate::daemon::push_notification_for_test(notification_row(2, "finished", "t2", "local"));
            this.deliver_notifications(window, cx);
            assert!(!this.notified.contains("t2"), "in front and not opted in: the toast is enough");
        });
        cx.run_until_parked();
        view.update_in(cx, |this, window, cx| {
            let shown = toasts(this);
            assert_eq!(shown, before + 2, "both toasts are up");
            let later = std::time::Instant::now() + std::time::Duration::from_secs(3600);
            this.window_active = false;
            this.close_expired_toasts(later, window, cx);
            assert_eq!(toasts(this), shown, "nobody saw them: they stay");
            this.window_active = true;
            this.restart_toast_clocks(later);
            this.close_expired_toasts(later, window, cx);
            assert_eq!(toasts(this), shown, "back in front, each gets its full time again");
            this.close_expired_toasts(later + std::time::Duration::from_secs(3600), window, cx);
            assert!(this.overlays.iter().all(|o| o.lasts.is_none()), "and then runs out");
        });
    }

    #[gpui::test]
    fn toast_window(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("toast_window") {
            return;
        }
        let forward = r#"import { View, div } from "gpui-kit";
import { props, closeOverlay, shared, setShared } from "ktrlr";

export default class SystemToast extends View {
  render() {
    const p = props();
    // A real one would exec("notify-send", [p.title, p.body]) here.
    setShared("toast-test.seen", [...(shared("toast-test.seen") ?? []), `${p.title}: ${p.body}`]);
    closeOverlay(p.overlay);
    return div();
  }
}
"#;
        let layout = json!({ "id": "root", "type": "row", "toast": "system-toast", "children": [] });
        let (view, cx) = open_window(cx, "system-toast", forward, layout);
        let notify = |cx: &mut gpui::VisualTestContext| {
            view.update_in(cx, |this, window, cx| {
                this.sync_folders(window, cx);
                let note = json!({ "kind": "toast", "notification": { "title": "Build finished", "body": "All green", "level": "success" } });
                let id = crate::mods::new_overlay_id();
                this.open_overlay(id.clone(), note, window, cx);
                (id.clone(), this.copies[&format!("overlay:{id}")].inst.name.clone())
            })
        };
        // Ktrlr's own notes ("Your edits are in …") may show up too.
        let shown = |id: &str, cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            view.update(cx, |this, _| this.overlays.iter().any(|o| o.id == id))
        };

        let (id, name) = notify(cx);
        assert_eq!(name, "system-toast");
        assert!(!shown(&id, cx), "the layout's mod closed the notification");
        let seen = crate::mods::shared("toast-test.seen").unwrap_or_default();
        assert!(seen.as_array().unwrap().contains(&json!("Build finished: All green")), "the mod got the notification's props: {seen}");

        view.update(cx, |this, _| this.chrome.toast = Some("no-such-mod".into()));
        let (id, name) = notify(cx);
        assert_eq!(name, "toast");
        assert!(shown(&id, cx), "an unknown mod falls back to the shipped toast, which stays");
    }

    /// A key bound to something that fails, pressed again and again, keeps one
    /// toast up rather than stacking one per press (cmd-p on a removed mod).
    #[test]
    fn a_repeated_failure_shows_one_toast() {
        in_own_process("repeated_failure_toast");
    }

    #[gpui::test]
    fn repeated_failure_toast(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("repeated_failure_toast") {
            return;
        }
        let probe = "import { View, div } from \"gpui-kit\";\nexport default class P extends View { render() { return div(); } }";
        let (view, cx) = open_window(cx, "probe", probe, json!({ "id": "root", "type": "block", "content": { "mod": "probe" } }));
        cx.run_until_parked();
        let errors = |cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.overlays.iter().filter(|o| o.kind == super::OverlayKind::Toast && o.id.starts_with("error-")).map(|o| (o.id.clone(), o.expires)).collect::<Vec<_>>());
        let press = |cx: &mut gpui::VisualTestContext| view.update_in(cx, |this, window, cx| this.run("mod.open", json!({ "name": "no-such-mod" }), window, cx));
        press(cx);
        cx.run_until_parked();
        let first = errors(cx);
        assert_eq!(first.len(), 1, "the failure shows a toast");
        press(cx);
        press(cx);
        cx.run_until_parked();
        let again = errors(cx);
        assert_eq!(again.len(), 1, "repeats keep the one toast");
        assert_eq!(again[0].0, first[0].0);
        assert!(again[0].1 >= first[0].1, "a repeat keeps it up at least as long");
    }

    #[test]
    fn overlapping_toasts_and_dialogs_route_input_in_opening_order() {
        in_own_process("toast_dialog_order");
    }

    #[gpui::test]
    fn toast_dialog_order(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("toast_dialog_order") {
            return;
        }
        let fixture = r#"import { View, div } from "gpui-kit";
import { closeOverlay, props } from "ktrlr";
export default class Fixture extends View {
  render() {
    return div().id("fixture").size_full().on_click(() => closeOverlay(props().overlay));
  }
}
"#;
        let layout = json!({ "id": "root", "type": "row", "toast": "layer-fixture", "children": [] });
        let (view, cx) = open_window(cx, "layer-fixture", fixture, layout);
        let position = cx.update(|window, _| {
            let viewport = window.viewport_size();
            gpui::point(viewport.width - gpui::px(100.0), viewport.height - gpui::px(64.0))
        });

        let dialog = json!({ "kind": "dialog", "mod": "layer-fixture", "width": 150, "height": 100 });
        for (order, expected) in [(["toast", "dialog"], "toast"), (["dialog", "toast"], "dialog")] {
            view.update_in(cx, |this, window, cx| {
                for kind in order {
                    let spec = match kind {
                        "toast" => json!({ "kind": "toast", "notification": { "title": "Saved" } }),
                        _ => dialog.clone(),
                    };
                    this.open_overlay(kind.into(), spec, window, cx);
                }
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
            cx.simulate_mouse_move(position, None, gpui::Modifiers::default());
            cx.simulate_click(position, gpui::Modifiers::default());
            cx.run_until_parked();
            view.update_in(cx, |this, window, cx| {
                let left: Vec<_> = this.overlays.iter().filter(|o| order.contains(&o.id.as_str())).map(|o| o.id.as_str()).collect();
                assert_eq!(left, [expected], "the click goes to the later overlay");
                this.close_overlay(expected, window, cx);
            });
        }

        view.update_in(cx, |this, window, cx| {
            this.open_overlay("dialog".into(), dialog, window, cx);
            let note = json!({ "kind": "toast", "height": 94, "notification": { "title": "Saved" } });
            for index in 0..16 {
                this.open_overlay(format!("toast-{index}"), note.clone(), window, cx);
            }
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-120.0))),
            ..Default::default()
        });
        let scroll_y = view.update(cx, |this, _| this.toast_scroll.offset().y);
        assert_eq!(scroll_y, gpui::px(-120.0), "the visible card scrolls the stack over the dialog");
    }

    #[test]
    fn link_runtimes_and_the_live_view_share_one_store() {
        in_own_process("link_calls_share_view_storage");
    }

    #[gpui::test]
    fn link_calls_share_view_storage(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        use std::{cell::RefCell, rc::Rc, time::Duration};

        if !running_alone("link_calls_share_view_storage") {
            return;
        }
        let (view, cx) = open_window(cx, "viewer", r#"
            import { View, div } from "gpui-kit";
            export default class Viewer extends View {
                init(_, cx) {
                    localStorage.setItem("view", "ready");
                    cx.spawn(async (cx) => {
                        await cx.sleep(300);
                        const values = [localStorage.getItem("fast"), localStorage.getItem("slow")];
                        localStorage.setItem("view", values.join(" "));
                        await localStorage.flush();
                    });
                }
                render() { return div(); }
            }
        "#, json!({ "id": "mod", "type": "block", "content": { "mod": "viewer" } }));
        let home = crate::mods::app_dir();
        let folder = home.join("mods/viewer").canonicalize().unwrap();
        #[cfg(windows)]
        assert!(folder.to_string_lossy().starts_with(r"\\?\"));
        std::fs::write(folder.join("link.js"), r#"
            let calls = 0;
            export async function handleLink({ key, delay, link }) {
                if (++calls !== 1) throw new Error("reused a handler runtime");
                if (link === "hang") await __sleep(60000);
                if (localStorage.getItem("view") !== "ready") throw new Error("missing live view storage");
                if (delay) await __sleep(delay);
                localStorage.setItem(key, key);
                await localStorage.flush();
                return "handled";
            }
        "#).unwrap();

        let completed = Rc::new(RefCell::new(Vec::new()));
        let start = |key, delay, cx: &mut gpui::VisualTestContext| {
            let call = view.update_in(cx, |_, window, cx| {
                crate::mods::handle_link("viewer", &folder, &json!({ "key": key, "delay": delay }), window, cx)
            });
            let completed = completed.clone();
            cx.spawn(move |_| async move {
                assert_eq!(call.await.unwrap(), "handled");
                completed.borrow_mut().push(key);
            }).detach();
            cx.run_until_parked();
        };
        start("slow", 100, cx);
        assert!(completed.borrow().is_empty());
        start("fast", 0, cx);
        assert_eq!(*completed.borrow(), ["fast"]);

        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(*completed.borrow(), ["fast", "slow"]);
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        let store: serde_json::Value = serde_json::from_slice(&std::fs::read(home.join("data/viewer/store.json")).unwrap()).unwrap();
        assert_eq!(store, json!({ "view": "fast slow", "fast": "fast", "slow": "slow" }));

        view.update_in(cx, |this, window, cx| {
            let click = crate::links::Click { handlers: vec![("viewer".into(), json!("hang"))], native: None };
            this.handle_link("mod", "t1", &click, window, cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(29));
        cx.run_until_parked();
        view.update(cx, |this, _| {
            assert_eq!(this.link_tasks.len(), 1, "{:?}", this.link_errors);
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        view.update(cx, |this, _| {
            assert!(this.link_tasks.is_empty());
            assert!(this.link_errors["viewer"].contains("did not answer within 30 seconds"));
        });
    }

    #[test]
    fn link_enrollment_retries_after_an_external_layout_edit() {
        in_own_process("link_enrollment_loses_to_external_edit");
    }

    #[gpui::test]
    fn link_enrollment_loses_to_external_edit(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("link_enrollment_loses_to_external_edit") {
            return;
        }
        let layout = json!({ "id": "root", "type": "row", "children": [] });
        let (view, cx) = open_window(cx, "example", "", layout.clone());
        let home = crate::mods::app_dir();
        let path = home.join("layouts/test.json");
        let folder = home.join("mods/example");
        std::fs::write(folder.join("link.js"), "export function handleLink() {}").unwrap();
        std::fs::write(folder.join("mod.json"), r#"{"place":"none","link_handlers":[{"kind":"file","pattern":"\\.png$"}]}"#).unwrap();
        let mut external = layout;
        external["gap"] = json!(8);
        std::fs::write(&path, external.to_string()).unwrap();

        view.update_in(cx, |this, window, cx| {
            this.sync_folders(window, cx);
            assert!(this.chrome.link_handlers.is_empty());
            assert!(!this.seen.contains("links:example"));
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), external.to_string());
        let seen = home.join("seen.json");
        assert!(!std::fs::read_to_string(&seen).unwrap_or_default().contains("links:example"));

        // The same loaded layout would save now, but an ordinary sync must not retry.
        let original = json!({ "id": "root", "type": "row", "children": [] });
        std::fs::write(&path, original.to_string()).unwrap();
        view.update_in(cx, |this, window, cx| this.sync(window, cx));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original.to_string());

        // Installing a different handler gets a first attempt without retrying the first.
        let new_handler = home.join("mods/new-link");
        std::fs::create_dir(&new_handler).unwrap();
        std::fs::copy(folder.join("link.js"), new_handler.join("link.js")).unwrap();
        std::fs::copy(folder.join("mod.json"), new_handler.join("mod.json")).unwrap();
        view.update_in(cx, |this, window, cx| {
            this.sync_folders(window, cx);
            this.sync(window, cx);
            assert!(this.seen.contains("links:new-link"));
            assert!(!this.seen.contains("links:example"));
        });
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["link_handlers"], json!(["new-link"]));

        std::fs::write(&path, external.to_string()).unwrap();
        view.update_in(cx, |this, window, cx| this.check_layout_file(window, cx));
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["gap"], 8);
        assert_eq!(saved["link_handlers"], json!(["example"]));
        assert!(std::fs::read_to_string(&seen).unwrap().contains("links:example"));

        // Even with an unwritable seen marker, a removal must stick in this session.
        std::fs::remove_file(&seen).unwrap();
        std::fs::create_dir(&seen).unwrap();
        let other = home.join("mods/other");
        std::fs::create_dir(&other).unwrap();
        std::fs::copy(folder.join("link.js"), other.join("link.js")).unwrap();
        std::fs::copy(folder.join("mod.json"), other.join("mod.json")).unwrap();
        view.update_in(cx, |this, window, cx| {
            this.sync_folders(window, cx);
            assert!(this.seen.contains("links:other"));
        });
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["link_handlers"], json!(["example", "other"]));
        std::fs::write(&path, external.to_string()).unwrap();
        view.update_in(cx, |this, window, cx| this.check_layout_file(window, cx));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), external.to_string());
    }

    #[test]
    fn new_link_rules_enroll_after_the_layout_is_repaired() {
        in_own_process("link_enrollment_waits_for_layout_repair");
    }

    #[gpui::test]
    fn link_enrollment_waits_for_layout_repair(cx: &mut gpui::TestAppContext) {
        if !running_alone("link_enrollment_waits_for_layout_repair") {
            return;
        }
        let layout = serde_json::json!({ "id": "root", "type": "row", "children": [] });
        let (view, cx) = open_window(cx, "existing", "", layout.clone());
        let home = crate::mods::app_dir();
        let path = home.join("layouts/test.json");
        std::fs::write(&path, "{").unwrap();
        let folder = home.join("mods/existing");
        std::fs::write(folder.join("link.js"), r#"export function handleLink() { return "handled"; }"#).unwrap();
        std::fs::write(folder.join("mod.json"), r#"{"place":"none","link_handlers":[{"kind":"url","pattern":"^https://example.com/"}]}"#).unwrap();

        view.update_in(cx, |this, window, cx| {
            this.check_layout_file(window, cx);
            this.sync_folders(window, cx);
            assert!(this.chrome.link_handlers.is_empty());
            assert!(!this.seen.contains("links:existing"));
        });

        std::fs::write(&path, layout.to_string()).unwrap();
        view.update_in(cx, |this, window, cx| {
            this.check_layout_file(window, cx);
            this.sync_folders(window, cx);
        });
        let saved: super::Node = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(saved.link_handlers, ["existing"]);
    }

    #[test]
    fn mods_and_layouts_named_with_any_characters_render() {
        in_own_process("odd_names_render");
    }

    #[gpui::test]
    fn odd_names_render(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("odd_names_render") {
            return;
        }
        let name = "zz-probe.off";
        let probe = r#"import { View, div } from "gpui-kit";
export default class Probe extends View { render() { return div().child("probe"); } }
"#;
        let layout = json!({
            "id": "root", "type": "row",
            "children": [{"id": "block", "type": "block", "content": {"mod": name}}],
            "floating": [{"id": "float", "content": {"mod": name}}]
        });
        let (view, cx) = open_window(cx, name, probe, layout.clone());
        view.update_in(cx, |this, window, cx| this.run("mod.open", json!({ "name": name }), window, cx));
        cx.run_until_parked();
        std::fs::write(crate::mods::app_dir().join("layouts/my.copy.json"), layout.to_string()).unwrap();
        view.update_in(cx, |this, window, cx| {
            this.load_layout("my.copy");
            this.sync(window, cx);
        });
        cx.run_until_parked();
        view.update(cx, |this, _| {
            assert_eq!(this.layout_name, "my.copy");
            let mounted: Vec<&str> = this.copies.iter().filter(|(_, c)| c.inst.name == name && c.root.is_some()).map(|(slot, _)| slot.as_str()).collect();
            assert_eq!(mounted.len(), 3, "block, float and popup: {mounted:?}");
        });
        for (section, kind, value) in [("mod:zz-probe.off", "mod", name), ("layout:my.copy", "layout", "my.copy")] {
            let bindings = cx.read(|app| crate::keys::parse(&json!({ (section): { "f6": "app.help" }, "global": { "f7": "app.help" } }).to_string(), app)).unwrap();
            assert_eq!(bindings.len(), 2);
            let predicate = gpui::KeyBindingContextPredicate::Equal(kind.into(), value.into());
            assert!(bindings.iter().any(|binding| binding.predicate().as_deref() == Some(&predicate)));
        }
    }

    #[test]
    fn docking_keeps_the_layouts_notification_and_menu_mods() {
        in_own_process("dock_root_choices");
    }

    #[gpui::test]
    fn dock_root_choices(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        if !running_alone("dock_root_choices") {
            return;
        }
        let layout = json!({
            "id": "root", "type": "row", "toast": "chosen", "terminal_menu": "chosen", "children": []
        });
        let (view, cx) = open_window(cx, "chosen", "", layout);
        let check_handlers = |cx: &mut gpui::VisualTestContext| {
            view.update_in(cx, |this, window, cx| {
                let id = crate::mods::new_overlay_id();
                this.open_overlay(id.clone(), json!({
                    "kind": "toast", "notification": { "title": "After docking", "body": "Still chosen" }
                }), window, cx);
                assert_eq!(this.copies[&format!("overlay:{id}")].inst.name, "chosen");
                this.close_overlay(&id, window, cx);
                this.open_menu("tab", json!({}), None, window, cx);
                let id = this.overlays.last().unwrap().id.clone();
                assert_eq!(this.copies[&format!("overlay:{id}")].inst.name, "chosen");
                this.close_overlay(&id, window, cx);
            });
        };
        check_handlers(cx);
        let folder = crate::mods::app_dir().join("mods/new-top");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mod.json"), r#"{"place":"top"}"#).unwrap();
        std::fs::write(folder.join("main.js"), "").unwrap();
        view.update_in(cx, |this, window, cx| {
            this.sync_folders(window, cx);
            assert_eq!(this.chrome.axis(), Some(crate::layout::Axis::Column));
            assert!(this.chrome.walk().iter().any(|n| matches!(
                n.content(), Some(crate::layout::Content::Mod { name, .. }) if name == "new-top"
            )));
            this.save();
        });
        check_handlers(cx);
        view.update_in(cx, |this, window, cx| {
            this.load_layout("test");
            this.sync(window, cx);
        });
        check_handlers(cx);
    }

    #[test]
    fn toast_is_a_root_layout_choice_that_roundtrips() {
        let mut root = super::default_layout("main");
        assert_eq!(root.toast, None);
        assert!(serde_json::to_value(&root).unwrap().get("toast").is_none());
        root.toast = Some("system-toast".into());
        let restored: super::Node = serde_json::from_value(serde_json::to_value(&root).unwrap()).unwrap();
        assert_eq!(restored.toast.as_deref(), Some("system-toast"));
    }

    #[test]
    fn terminal_menu_preserves_clicked_target_and_uses_mod_dimensions() {
        use serde_json::json;
        let target = json!({ "pane": "p2", "terminal": "t8" });
        let stock = super::terminal_menu_spec("menu", &json!({}), "pane", target.clone());
        assert_eq!(stock["width"], 220.0);
        assert_eq!(stock["height"], 260.0);
        let custom = super::terminal_menu_spec("personal-menu", &json!({"kind": "dialog", "width": 310, "height": 120}), "pane", target.clone());
        assert_eq!(custom["mod"], "personal-menu");
        assert_eq!(custom["kind"], "popup");
        assert_eq!(custom["width"], 310.0);
        assert_eq!(custom["height"], 120.0);
        assert_eq!(custom["props"], json!({"tab": "pane", "target": target}));
        let partial = super::terminal_menu_spec("personal-menu", &json!({"width": 0.4}), "pane", json!({}));
        assert_eq!(partial["width"], 0.4);
        assert_eq!(partial["height"], 260.0);
    }

    #[test]
    fn composition_focus_only_uses_visible_terminal_blocks() {
        let chrome: super::Node = serde_json::from_value(serde_json::json!({
            "id": "composition", "type": "row", "children": [
                { "id": "left", "type": "block", "content": {"terminal": "t1"} },
                { "id": "right", "type": "block", "content": {"terminal": "other/t2"} },
                { "id": "hidden", "type": "block", "hidden": true, "content": {"terminal": "t3"} },
                { "id": "tabs", "type": "block", "content": {"tab": "active"} }
            ]
        })).unwrap();
        assert_eq!(super::terminal_block(&chrome, Some("left")).and_then(|n| n.terminal()), Some("t1"));
        assert_eq!(super::terminal_block(&chrome, Some("right")).and_then(|n| n.terminal()), Some("other/t2"));
        for id in [None, Some("hidden"), Some("tabs"), Some("source-pane"), Some("overlay:term")] {
            assert!(super::terminal_block(&chrome, id).is_none());
        }
    }

    #[test]
    fn pane_swap_refuses_a_direction_that_is_not_a_string() {
        use serde_json::json;
        for direction in [json!(false), json!(1), json!(["left"]), json!({"to": "left"})] {
            for args in [json!({"direction": direction}), json!({"direction": direction, "target": "p2"})] {
                assert_eq!(super::swap_by(&args), Err("pane.swap direction must be a string (or null to omit it)".into()), "{args}");
            }
        }
        assert_eq!(super::swap_by(&json!({"direction": null, "target": "p2"})), Ok(super::SwapBy::Target("p2")));
    }

    fn swap_model() -> super::Model {
        use crate::layout::Axis;
        let mut m = super::Model::default();
        m.add_space("s1", "api", "/src", super::Tab::new("c1", "", "x1", "t1"));
        m.split("x1", Axis::Row, "x2", "t2");
        m.add_tab("s1", super::Tab::new("c2", "", "x3", "t3"));
        m.select_tab("c1");
        m.focus_pane("x1");
        m
    }

    fn swap_state(m: &super::Model) -> (Vec<String>, Vec<String>, Option<String>) {
        let order = |tab: &str| m.tab(tab).unwrap().root.panes().iter().map(|n| n.id.clone()).collect();
        (order("c1"), order("c2"), m.focused_pane())
    }

    #[test]
    fn an_explicit_pane_swaps_with_its_neighbor_in_the_shown_tab() {
        let mut m = swap_model();
        assert_eq!(super::swap_with_neighbor(&mut m, "x2", true, Some("x1".into())), Ok(()));
        assert_eq!(swap_state(&m), (vec!["x2".into(), "x1".into()], vec!["x3".into()], Some("x1".into())));
        assert_eq!(super::swap_with_neighbor(&mut m, "x2", true, None), Ok(()));
        assert_eq!(swap_state(&m).0, ["x2", "x1"]);
    }

    #[test]
    fn an_explicit_pane_swap_by_direction_refuses_panes_it_cannot_place() {
        let mut m = swap_model();
        let container = m.tab("c1").unwrap().root.id.clone();
        let before = swap_state(&m);
        let cases = [
            ("nope".to_owned(), "no pane \"nope\"".to_owned()),
            (container.clone(), format!("no pane {container:?}")),
            ("x3".to_owned(), "pane.swap direction needs a pane in the shown tab, not \"x3\"".to_owned()),
        ];
        for (pane, error) in cases {
            assert_eq!(super::swap_with_neighbor(&mut m, &pane, true, Some("x1".into())), Err(error), "{pane}");
            assert_eq!(swap_state(&m), before, "{pane}");
        }
    }

    #[test]
    fn pane_swap_takes_exactly_one_of_direction_or_target() {
        use super::SwapBy;
        use serde_json::json;
        for dir in ["left", "right", "up", "down"] {
            assert_eq!(super::swap_by(&json!({"direction": dir})), Ok(SwapBy::Direction(dir)));
        }
        assert_eq!(super::swap_by(&json!({"target": "p2", "pane": "p1"})), Ok(SwapBy::Target("p2")));
        assert_eq!(super::swap_by(&json!({"direction": "left", "target": "p2"})), Err("pane.swap takes direction or target, not both".into()));
        for neither in [json!({}), json!(null), json!({"pane": "p1"}), json!({"direction": null, "target": null})] {
            assert_eq!(super::swap_by(&neither), Err("pane.swap needs direction or target".into()), "{neither}");
        }
        assert_eq!(super::swap_by(&json!({"direction": "sideways"})), Err("pane.swap direction is left, right, up or down, not \"sideways\"".into()));
    }

    #[test]
    fn composition_commands_never_default_to_a_source_pane() {
        use serde_json::json;
        for name in ["pane.split", "pane.close", "pane.zoom", "pane.go", "pane.swap", "terminal.show"] {
            assert!(super::needs_model_pane(name, &json!({})), "{name}");
            assert!(super::needs_model_pane(name, &json!({"pane": null})), "{name}");
        }
        for name in ["pane.split", "pane.close", "pane.zoom", "pane.swap", "terminal.show"] {
            assert!(!super::needs_model_pane(name, &json!({"pane": "explicit-pane"})), "{name}");
        }
        assert!(super::needs_model_pane("pane.go", &json!({"pane": "explicit-pane"})));
        for name in ["terminal.open", "terminal.keep"] {
            for place in ["right", "down"] {
                assert!(super::needs_model_pane(name, &json!({"place": place})), "{name} {place}");
            }
            assert!(!super::needs_model_pane(name, &json!({})), "{name}");
            assert!(!super::needs_model_pane(name, &json!({"place": "tab"})), "{name}");
        }
        for name in ["pane.focus", "terminal.copy", "terminal.paste", "terminal.paste_image", "terminal.right_click"] {
            assert!(!super::needs_model_pane(name, &json!({})), "{name}");
        }
    }

    #[test]
    fn a_folder_is_asked_again_only_when_its_answer_could_have_changed() {
        use super::{FOLDER_FALLBACK, FOLDER_RETRY, FolderCheck, recheck};
        use std::time::{Duration, Instant};
        let checked = |busy, repo, ago: Duration| FolderCheck { at: Instant::now() - ago, cwd: "/src".into(), busy, repo, retry: false };
        let (now, later) = (Duration::ZERO, FOLDER_FALLBACK + Duration::from_secs(1));
        assert!(recheck(None, "/src", false, false), "never asked");
        assert!(!recheck(Some(&checked(false, true, now)), "/src", false, true), "nothing happened");
        assert!(recheck(Some(&checked(false, true, now)), "/elsewhere", false, false), "it moved");
        assert!(recheck(Some(&checked(true, true, now)), "/src", false, false), "a command or turn ended");
        assert!(!recheck(Some(&checked(false, true, now)), "/src", true, true), "one started");
        assert!(recheck(Some(&checked(false, true, later)), "/src", false, true), "a repo, a minute on, in front");
        assert!(!recheck(Some(&checked(false, true, later)), "/src", false, false), "not while the window is behind");
        assert!(!recheck(Some(&checked(false, false, later)), "/src", false, true), "not a repo: never on a timer");
        let down = |ago| FolderCheck { retry: true, ..checked(false, true, ago) };
        assert!(!recheck(Some(&down(now)), "/src", false, false), "the daemon was just asked");
        assert!(recheck(Some(&down(FOLDER_RETRY + Duration::from_secs(1))), "/src", false, false), "the daemon was down: soon again, in front or not");
    }

    #[test]
    fn busy_is_an_agent_working_or_a_program_in_front_of_the_shell() {
        let rec = |status: &str, shell: bool, agent: bool| {
            serde_json::json!({ "status": status, "program": { "shell": shell, "agent": agent } })
        };
        assert!(super::busy(&rec("working", false, true)), "an agent's turn");
        assert!(!super::busy(&rec("done", false, true)), "an agent started from a shell, its turn over");
        assert!(super::busy(&rec("", false, false)), "vim in front of the shell");
        assert!(!super::busy(&rec("", true, false)), "the shell's prompt");
    }

    #[test]
    fn shipped_layouts_parse_and_show_what_they_promise() {
        let main = super::default_layout("main");
        assert!(main.find("main").is_some() && main.find("sidebar").is_some());
        assert!(main.walk().iter().any(|n| matches!(n.content(), Some(super::Content::Context { .. }))));
        let terminals = super::default_layout("terminals");
        assert!(terminals.find("tabs").is_some());
        assert!(matches!(terminals.find("main").and_then(|n| n.content()), Some(super::Content::Context { .. })));
    }

    #[test]
    fn a_created_sessions_space_shows_once_adoption_makes_it() {
        use std::time::Duration;
        let mut model = super::Model::default();
        assert_eq!(super::pending_space(&model, "sess1", Duration::from_secs(1)), super::Pending::Wait);
        super::adopt_layouts(&mut model, vec![("t1".into(), "sess1".into(), Some("sess1:shell".into()))], |_| "/code".into());
        assert_eq!(super::pending_space(&model, "sess1", Duration::from_secs(1)), super::Pending::Show);
        assert_eq!(super::pending_space(&model, "other", Duration::from_secs(61)), super::Pending::Wait, "a clone can take minutes");
        assert_eq!(super::pending_space(&model, "other", Duration::from_secs(601)), super::Pending::GiveUp);
    }

    #[test]
    fn automatic_adoption_matches_across_screens_and_machine_names() {
        use crate::{mirror::Document, model::Model};
        for tab in [None, Some("tab")] {
            let mut local = Model::default();
            let mut remote = Model::default();
            let local_results = ["t1", "t2"].map(|addr| (addr.into(), "space".into(), tab.map(str::to_owned)));
            let remote_results = ["server/t2", "server/t1"].map(|addr| (addr.into(), "server/space".into(), tab.map(|_| "server/tab".into())));
            super::adopt_layouts(&mut local, local_results.into(), |_| "/work".into());
            super::adopt_layouts(&mut remote, remote_results.into(), |_| "/work".into());
            let expected = Document::capture(&local, None);
            assert_eq!(expected, Document::capture(&remote, Some("server")));
            super::adopt_layout(&mut local, "t2", "space", tab, || "/work".into());
            assert_eq!(expected, Document::capture(&local, None));
        }
    }

    /// `ktrlr.keep=0` is any tool's way to keep core from bringing a signal-ended program back as a shell.
    #[test]
    fn a_terminal_labeled_keep_0_is_adopted_without_keep_and_closes_when_a_signal_ends_it() {
        use serde_json::json;
        let adopt = |labels: serde_json::Value| {
            let calls = std::cell::RefCell::new(Vec::new());
            let ready = super::ready_to_adopt(|method, params| {
                calls.borrow_mut().push(method.to_owned());
                Ok(match method {
                    "terminal.get" => json!({"state": "live", "keep": false, "labels": labels.clone()}),
                    _ => json!({}),
                })
            }, "t1", "space", None).unwrap();
            assert!(ready);
            calls.into_inner()
        };
        assert_eq!(adopt(json!({"ktrlr.space": "space"})), ["terminal.get", "terminal.keep"]);
        assert_eq!(adopt(json!({"ktrlr.space": "space", "ktrlr.keep": "1"})), ["terminal.get", "terminal.keep"]);
        assert_eq!(adopt(json!({"ktrlr.space": "space", "ktrlr.keep": "0"})), ["terminal.get"], "no keep for an opted-out terminal");

        // What core 0.1.23 answers for an unkept program that SIGINT ended.
        let interrupted = json!({"state": "finished", "reason": "exited", "signal": 2, "keep": false, "labels": {"ktrlr.keep": "0"}});
        assert!(super::pane_terminal_closed(&Ok(interrupted)));
        assert!(!super::pane_terminal_closed(&Ok(json!({"state": "live"}))));
    }

    #[test]
    fn adoption_preserves_private_tab_choices_and_shared_container_ids() {
        use crate::{layout::{Axis, Node}, mirror::Document, model::{self, Model, Tab}};
        let mut models = [Model::default(), Model::default()];
        for model in &mut models {
            let mut tab = Tab::new("tab", "", "p1", "t1");
            tab.root = Node::container("tab", Axis::Column, vec![model::pane("p1", "t1")]);
            model.add_space("space", "", "/work", tab);
        }
        models[0].tab_mut("tab").unwrap().zoomed = Some("p1".into());
        models[0].tab_mut("tab").unwrap().before = vec!["previous".into()];
        for model in &mut models {
            super::adopt_layout(model, "t2", "space", Some("tab"), || "/work".into());
        }
        assert_eq!(Document::capture(&models[0], None), Document::capture(&models[1], None));
        let tab = models[0].tab("tab").unwrap();
        assert_eq!(tab.focused.as_deref(), Some("p1"));
        assert_eq!(tab.zoomed.as_deref(), Some("p1"));
        assert_eq!(tab.before, ["previous"]);
    }

    #[test]
    fn readoption_does_not_reuse_a_surviving_container_id() {
        use crate::{layout::{Axis, Node}, model::{self, Model, Tab}};
        let mut model = Model::default();
        let mut tab = Tab::new("tab", "", "p1", "t1");
        tab.root = Node::container("tab", Axis::Column, vec![model::pane("p1", "t1")]);
        model.add_space("space", "", "/work", tab);
        super::adopt_layout(&mut model, "t2", "space", Some("tab"), || "/work".into());
        let container = super::adoption_id(&Model::default(), "s", "t2");
        assert!(model.tab("tab").unwrap().root.find(&container).is_some());
        super::adopt_layout(&mut model, "t3", "space", Some("tab"), || "/work".into());
        let pane = model.pane_of("t2").unwrap();
        model.remove_pane(&pane);
        assert!(model.tab("tab").unwrap().root.find(&container).is_some());
        let mut tab = Tab::new("other", "", "p4", "t4");
        tab.root = Node::container("other", Axis::Column, vec![model::pane("p4", "t4")]);
        model.add_tab("space", tab);
        super::adopt_layout(&mut model, "t2", "space", Some("other"), || "/work".into());
        assert!(model.tab("tab").unwrap().root.find(&container).is_some());
        assert!(model.tab("other").unwrap().root.find(&format!("{container}:1")).is_some());
        let expected = crate::mirror::Document::capture(&model, None);
        super::adopt_layout(&mut model, "t2", "space", Some("other"), || "/work".into());
        assert_eq!(expected, crate::mirror::Document::capture(&model, None));
    }

    #[test]
    fn automatic_tabs_append_regardless_of_the_selected_tab() {
        use crate::{mirror::Document, model::{Model, Tab}};
        for label in [None, Some("unknown-tab")] {
            let mut first = Model::default();
            first.add_space("space", "", "/work", Tab::new("one", "", "p1", "t1"));
            first.add_tab_unselected("space", Tab::new("two", "", "p2", "t2"));
            first.add_tab_unselected("space", Tab::new("three", "", "p3", "t3"));

            let mut last = Model::default();
            Document::capture(&first, None).replace(&mut last, None);
            assert!(last.select_tab("three"));

            for model in [&mut first, &mut last] {
                super::adopt_layout(model, "t4", "space", label, || "/work".into());
                let space = model.space("space").unwrap();
                let tabs = space.tabs.iter().map(|tab| tab.id.as_str()).collect::<Vec<_>>();
                assert_eq!(tabs, ["one", "two", "three", label.unwrap_or("adopt:tb:t4")]);
                assert_eq!(space.tabs[3].root.terminals()[0].terminal(), Some("t4"));
            }

            assert_eq!(first.space("space").unwrap().active.as_deref(), Some("one"));
            assert_eq!(last.space("space").unwrap().active.as_deref(), Some("three"));
            assert_eq!(Document::capture(&first, None), Document::capture(&last, None));
        }
    }

    #[test]
    fn a_finished_terminal_is_not_put_back_in_its_tab() {
        let record = |state: &str| serde_json::json!({ "state": state, "labels": { "ktrlr.space": "sp1", "ktrlr.tab": "tb1" } });
        assert!(super::adoptable(&record("live"), "sp1", Some("tb1"), None));
        assert!(!super::adoptable(&record("finished"), "sp1", Some("tb1"), None));
        assert!(!super::adoptable(&record("live"), "sp2", Some("tb1"), None));
        assert!(!super::adoptable(&record("live"), "sp1", Some("tb2"), None));
    }



    /// A button's menu hangs below the button, left edges aligned, and moves
    /// above it when the window has no room below: it never covers the button.
    #[gpui::test]
    fn a_button_menu_hangs_from_its_button_and_flips_above_near_the_bottom(cx: &mut TestAppContext) {
        struct PopupView { button: gpui::Bounds<gpui::Pixels> }
        impl Render for PopupView {
            fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(super::position_popup(
                    point(px(700.), px(50.)),
                    Some(self.button),
                    div().id("popup-body").debug_selector(|| "MENU".into()).w(px(220.)).h(px(140.)),
                ))
            }
        }
        let button = |y: f32| gpui::Bounds::new(point(px(100.), px(y)), size(px(80.), px(28.)));
        for (y, below) in [(40.0, true), (540.0, false)] {
            let window = cx.open_window(size(px(800.), px(600.)), move |_, _| PopupView { button: button(y) });
            cx.run_until_parked();
            let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
            let menu = visual.debug_bounds("MENU").expect("the menu never laid out");
            let b = button(y);
            assert_eq!(menu.left(), b.left(), "aligned to the button's left edge, not the pointer");
            if below {
                assert_eq!(menu.top(), b.bottom() + px(super::POPUP_GAP));
            } else {
                assert_eq!(menu.bottom(), b.top() - px(super::POPUP_GAP), "no room below: above the button");
            }
        }
    }

    /// A popup opened near the right edge must snap back inside the window
    /// with the 8 px margin: its body may not paint past the window border
    /// (the reported right-edge menu clip).
    #[gpui::test]
    fn popup_at_right_edge_snaps_inside(cx: &mut TestAppContext) {
        struct PopupView { at: gpui::Point<gpui::Pixels> }
        impl Render for PopupView {
            fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(super::position_popup(
                    self.at,
                    None,
                    div().id("popup-body").debug_selector(|| "POPUP".into()).w(px(220.)).h(px(140.)).bg(gpui::rgb(0x00ff00)),
                ))
            }
        }
        let window = cx.open_window(size(px(800.), px(600.)), |_, _| PopupView {
            at: point(px(770.), px(100.)),   // 220 wide: 770 + 220 = 990, well past the 800 px edge
        });
        cx.run_until_parked();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        let bounds = visual.debug_bounds("POPUP").expect("the popup body never laid out");
        // The right edge sits exactly 8 px inside the window: SwitchAnchor alone
        // would turn the anchor around and stop 220 px short (right at 770), so
        // this range pins the margin, not just "somewhere inside". A pixel of
        // rounding is allowed.
        assert!(
            bounds.right() >= gpui::px(780.) && bounds.right() <= gpui::px(793.),
            "popup is not snapped to the right margin: right = {:?}",
            bounds.right(),
        );
        assert!(
            bounds.left() >= gpui::px(8.),
            "popup lost its left margin: left = {:?}",
            bounds.left(),
        );
    }
}
