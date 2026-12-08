//! Features the person can switch on and off (progressive disclosure).
//!
//! The registry (`defaults/features.json`, built in) lists each feature with
//! its copy and what it adds to the UI. `features.json` in the home folder
//! says which are on; a missing id takes the registry default. The UI shows
//! only what enabled features added: everything a disabled feature owns is
//! hidden from layouts, menus, the palette and commands. Mods can also name
//! their feature in mod.json (`"feature": "tasks"`). Disclosure is the
//! window's only: the window's own commands for a disabled feature fail, but
//! the daemon, `ktrl`, `hc` and MCP keep every feature.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::LazyLock;

const REGISTRY: &str = include_str!("../defaults/features.json");

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Feature {
    pub id: String,
    pub title: String,
    /// What it is for, as onboarding and Settings > Features say it.
    pub about: String,
    pub default: bool,
    /// It will change: Settings > Features shows an Experimental badge next to it.
    #[serde(default)]
    pub experimental: bool,
    #[serde(default)]
    pub adds: Adds,
    /// What it stands in for while it is on: the plain spaces list gives way
    /// to the sessions tree, and comes back when sessions are turned off.
    #[serde(default)]
    pub hides: Hides,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hides {
    /// Layout node ids.
    pub nodes: Vec<String>,
}

/// What a feature adds to the UI. Each name belongs to at most one feature.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Adds {
    /// Mods: their panes, panels, dialogs and `<mod>.<command>` commands.
    pub mods: Vec<String>,
    /// Layouts (the top tabs people switch between).
    pub layouts: Vec<String>,
    /// Layout node ids, such as sidebar sections.
    pub nodes: Vec<String>,
    /// App commands.
    pub commands: Vec<String>,
    /// Settings sections.
    pub settings: Vec<String>,
    /// Pages: the top tabs. Each is a whole layout with its own sidebar.
    pub pages: Vec<Page>,
    /// Views a coding session can open as a tab beside its terminals.
    pub views: Vec<SessionView>,
}

/// A kind of view a pane can show (the + menu's Views group): from the
/// registry, drawn in Rust, or from a mod's mod.json `views`, drawn by it.
#[derive(Clone, Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionView {
    /// The kind's name, as `tab.new {"view": ...}` and `viewKinds()` name it. A name the app already has stays the app's.
    pub kind: String,
    /// The title the + menu, the split chooser and the pane header show.
    pub title: String,
    /// An icon name the tab bar knows (`mods/page-bar/<icon>.svg`).
    #[serde(default)]
    #[schemars(description = "An icon: <icon>.svg in the mod's folder first (icon.svg when left out), then the page bar's icons, then icons/ui/.")]
    pub icon: String,
    /// The svg every place draws the kind with, as `view_icon` resolves it. Never read from mod.json.
    #[serde(default, skip_deserializing, skip_serializing_if = "String::is_empty")]
    #[schemars(skip)]
    pub svg: String,
    /// The `{ "view": ... }` content id the app renders; empty for a mod's kind.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[schemars(skip)]
    pub view: String,
    /// The mod that draws it, as a mod pane (`Content::Mod`); set from its folder name.
    #[serde(default, rename = "mod", skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub mod_name: Option<String>,
    /// The spaces it belongs in: `code` (code sessions), `chats` (chat sessions), `sessions`
    /// (both), `terminals` (every other space: the plain terminals and spaces no session owns).
    /// Empty: all of them. `commands`: no space lists it; only its own commands open it (the
    /// workspace editor needs a workspace or a create flow, so a bare one from the + menu would
    /// be empty). `sessions` predates `code` and `chats` and is part of the mod contract.
    #[serde(default, rename = "where", skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "The spaces it opens in: code (code sessions), chats, sessions (both), terminals (every other space), or commands (no menu lists it; only its own commands open it). Empty: every space.")]
    pub places: Vec<String>,
    /// The view draws its own header row, so its pane frame draws none: one row above the content, not two.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_header: bool,
    /// The command that makes a new one of this kind for a person (`workflow.new`: a dialog, or
    /// at once). A space that holds this kind (`model::window_space_kind`) runs it from its tab
    /// bar's +, since a bare `tab.new {view}` of a commands-only kind has nothing to show.
    #[serde(default, rename = "new", skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The command a space of this kind runs from its tab bar's + to make a new one, such as workflow.new.")]
    pub create: Option<String>,
}

/// What the + of `space`'s tab bar makes when it is not a terminal or the new-tab menu: the
/// kind the space exists to hold, when that kind has a `new` command (a workflow's space makes a
/// new workflow). None for sessions, plain terminals and page spaces.
pub fn new_in_space<'a>(kinds: &'a [SessionView], space: &str) -> Option<&'a SessionView> {
    let kind = crate::model::window_space_kind(space)?;
    kinds.iter().find(|k| k.kind == kind && k.create.is_some())
}

/// The view kind a pane shows: a view by its kind, a mod pane by the kind its mod declares.
pub fn view_kind_of<'a>(kinds: &'a [SessionView], content: &crate::layout::Content) -> Option<&'a SessionView> {
    use crate::layout::Content;
    match content {
        Content::View { view, .. } => kinds.iter().find(|k| k.mod_name.is_none() && &k.kind == view),
        Content::Mod { name, .. } => kinds.iter().find(|k| k.mod_name.as_deref() == Some(name.as_str())),
        _ => None,
    }
}

/// The kind of space a view opens in, as `where` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Code,
    Chat,
    /// Plain terminals and any space no session owns.
    Terminals,
}

impl Place {
    fn named(self, place: &str) -> bool {
        match place {
            "sessions" => matches!(self, Place::Code | Place::Chat),
            "code" => self == Place::Code,
            "chats" => self == Place::Chat,
            "terminals" => self == Place::Terminals,
            _ => false,
        }
    }
}

impl SessionView {
    /// Whether it opens in a space of this kind. The one gate every menu
    /// and command uses (`viewKinds(space)`, `tab.new`, `pane.split`).
    pub fn fits(&self, place: Place) -> bool {
        self.places.is_empty() || self.places.iter().any(|w| place.named(w))
    }

    /// The error a command returns when it does not fit the space it was asked for.
    pub fn misplaced(&self) -> String {
        let has = |w: &str| self.places.iter().any(|p| p == w);
        if self.places.iter().all(|p| p == "commands") {
            return format!("{} opens only from its own commands", self.title);
        }
        let wheres = match (has("sessions") || (has("code") && has("chats")), has("code"), has("chats"), has("terminals")) {
            (true, _, _, false) => "a session",
            (false, true, false, false) => "a code session",
            (false, false, true, false) => "a chat",
            (false, false, false, true) => "the terminals",
            _ => "another kind of space",
        };
        format!("{} opens only in {wheres}", self.title)
    }
}

/// A top-level page. It is a whole layout (`layouts/<layout>.json`) with
/// its own sidebar, so switching pages switches layouts; every page still
/// shows the same spaces, tabs and panes underneath.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub layout: String,
    pub title: String,
    /// An icon name the tab bar knows (code, chats, tasks, inbox, board).
    pub icon: String,
    /// At most one tab: opening it again shows that tab. Otherwise each
    /// open is a new tab with its own view state (Tasks, Tasks 2).
    #[serde(default)]
    pub single: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    features: Vec<Feature>,
}

static FEATURES: LazyLock<Vec<Feature>> =
    LazyLock::new(|| serde_json::from_str::<Registry>(REGISTRY).expect("defaults/features.json").features);

pub fn registry() -> &'static [Feature] {
    &FEATURES
}

fn feature(id: &str) -> Option<&'static Feature> {
    registry().iter().find(|f| f.id == id)
}

pub fn title(id: &str) -> String {
    feature(id).map_or_else(|| id.to_owned(), |f| f.title.clone())
}

#[derive(Default)]
struct State {
    /// The person's choices from features.json; ids missing here take the default.
    chosen: BTreeMap<String, bool>,
    /// Mods that name their feature in mod.json, by mod.
    manifest_owners: BTreeMap<String, String>,
    /// The view kinds mods declare in mod.json.
    mod_views: Vec<SessionView>,
    /// The group of each page a mod declares in mod.json, by layout.
    mod_page_groups: BTreeMap<String, String>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

pub fn path() -> PathBuf {
    crate::mods::app_dir().join("features.json")
}

fn defaults() -> BTreeMap<String, bool> {
    registry().iter().map(|f| (f.id.clone(), f.default)).collect()
}

/// Features that only hid a page from the bar. The page menu opens any page
/// now, so they went away; a features.json that still names them loads.
const RETIRED: &[&str] = &[];

/// features.json: `{ "<id>": true|false }`. Unknown ids are an error, so a
/// typo doesn't silently leave a feature at its default.
pub fn parse(text: &str) -> Result<BTreeMap<String, bool>, String> {
    let raw: BTreeMap<String, Value> = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut chosen = BTreeMap::new();
    for (id, on) in raw {
        if RETIRED.contains(&id.as_str()) {
            continue;
        }
        if feature(&id).is_none() {
            let known: Vec<&str> = registry().iter().map(|f| f.id.as_str()).collect();
            return Err(format!("{id:?} is not a feature (features are {})", known.join(", ")));
        }
        let Value::Bool(on) = on else { return Err(format!("{id:?} must be true or false")) };
        chosen.insert(id, on);
    }
    Ok(chosen)
}

/// Reads features.json (writing the defaults when it's missing). On an error
/// the last good choices stay. Ok says whether what's on changed.
pub fn load() -> Result<bool, String> {
    let p = path();
    if !p.exists() {
        let _ = crate::persist::write_atomic(&p, serde_json::to_string_pretty(&defaults()).unwrap() + "\n");
    }
    let text = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
    Ok(install(parse(&text)?))
}

fn install(chosen: BTreeMap<String, bool>) -> bool {
    let before = enabled_ids();
    STATE.with_borrow_mut(|s| s.chosen = chosen);
    before != enabled_ids()
}

/// Turns a feature on or off in features.json, keeping the other choices.
pub fn set(id: &str, on: bool) -> Result<(), String> {
    if feature(id).is_none() {
        return Err(format!("{id:?} is not a feature"));
    }
    let p = path();
    let previous = crate::mod_files::read(&p)?;
    let mut chosen = match previous.as_deref() {
        Some(text) => parse(text).map_err(|e| format!("features.json has a problem, fix it first: {e}"))?,
        None => defaults(),
    };
    chosen.insert(id.to_owned(), on);
    let text = serde_json::to_string_pretty(&chosen).unwrap() + "\n";
    crate::mod_files::write(&p, &text, previous.as_deref())?;
    install(chosen);
    Ok(())
}

pub fn enabled(id: &str) -> bool {
    // A mod may name a feature this registry doesn't know: nothing can turn it off.
    let Some(f) = feature(id) else { return true };
    STATE.with_borrow(|s| s.chosen.get(id).copied().unwrap_or(f.default))
}

fn enabled_ids() -> Vec<&'static str> {
    registry().iter().filter(|f| enabled(&f.id)).map(|f| f.id.as_str()).collect()
}

/// Mods that name their feature in mod.json, from the latest scan.
pub fn set_manifest_owners(owners: BTreeMap<String, String>) -> bool {
    STATE.with_borrow_mut(|s| std::mem::replace(&mut s.manifest_owners, owners) != s.manifest_owners)
}

/// The page-bar icon a page or view kind shows: its own when ktrlr ships it, else the plain page.
/// Every menu, tab and palette row takes the name from here, so no mod keeps a list of its own.
pub fn page_icon(name: &str) -> &str {
    let shipped = |name: &str| crate::mods::DEFAULT_MODS.iter().any(|(path, _)| path.strip_prefix("page-bar/").and_then(|f| f.strip_suffix(".svg")) == Some(name));
    if shipped(name) { name } else { "page" }
}

/// Where a view kind's icon comes from, as an asset path for `svg(...)`: the mod's own folder
/// (`<icon>.svg`, or `icon.svg` when the kind names none), then the page bar's icons, then the
/// shared `icons/ui/`. A name that none of them has draws the plain page, never a blank square.
/// `owner` is the mod's name and folder. A folder outside the app home (a plugin's) is named as
/// `mods/<name>/<file>`, which the app's asset source reads from that folder (`mods::plugin_asset`).
pub fn view_icon(owner: Option<(&str, &std::path::Path)>, name: &str) -> String {
    let own = owner.and_then(|(mod_name, dir)| {
        let file = own_icon(dir, name)?;
        Some(match dir.strip_prefix(crate::mods::app_dir()).ok().and_then(|home| home.to_str()) {
            Some(home) => format!("{}/{file}", home.replace('\\', "/")),
            None => format!("mods/{mod_name}/{file}"),
        })
    });
    own.or_else(|| shipped_icon(name)).unwrap_or_else(|| "mods/page-bar/page.svg".to_owned())
}

/// Whether a mod's view icon resolves to something other than the plain page fallback: `ktrlr check` warns when not.
pub fn view_icon_resolves(mod_dir: &std::path::Path, name: &str) -> bool {
    own_icon(mod_dir, name).is_some() || shipped_icon(name).is_some()
}

/// The icon file in a mod's folder. Only a plain file name is looked up, so no name reaches outside the folder.
fn own_icon(dir: &std::path::Path, name: &str) -> Option<String> {
    let stem = if name.is_empty() { "icon" } else { name };
    let plain = stem.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let file = format!("{stem}.svg");
    (plain && dir.join(&file).is_file()).then_some(file)
}

fn shipped_icon(name: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    if page_icon(name) == name {
        return Some(format!("mods/page-bar/{name}.svg"));
    }
    crate::programs::UI_ICONS.iter().any(|(file, _)| file.strip_suffix(".svg") == Some(name)).then(|| format!("icons/ui/{name}.svg"))
}

/// The view kinds mods declare in mod.json, from the latest scan. Each comes with its `svg` resolved.
pub fn set_mod_views(mut views: Vec<SessionView>) -> bool {
    for v in &mut views {
        v.icon = page_icon(&v.icon).to_owned();
    }
    STATE.with_borrow_mut(|s| {
        let changed = serde_json::to_value(&views).ok() != serde_json::to_value(&s.mod_views).ok();
        s.mod_views = views;
        changed
    })
}

/// A page a mod ships (`"pages"` in mod.json): its layout, and the group the
/// page lists show it in (a built-in one or a new name; none: Mods).
#[derive(Clone, Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModPage {
    /// The layout the page opens: a `layouts/<name>.json` with `page`, of the mod's plugin or the config home.
    pub layout: String,
    /// The group the + menu and the palette list it under: Work, Docs, Activity, or a new name. None: Mods.
    #[serde(default)]
    pub group: Option<String>,
}

/// The page groups mods declare in mod.json, from the latest scan.
pub fn set_mod_page_groups(groups: BTreeMap<String, String>) -> bool {
    STATE.with_borrow_mut(|s| {
        let changed = s.mod_page_groups != groups;
        s.mod_page_groups = groups;
        changed
    })
}

/// The feature a mod belongs to: the registry's word wins over the mod's own.
pub fn mod_owner(name: &str) -> Option<String> {
    let name = name.strip_prefix("frame-").unwrap_or(name);
    registry()
        .iter()
        .find(|f| f.adds.mods.iter().any(|m| m == name))
        .map(|f| f.id.clone())
        .or_else(|| STATE.with_borrow(|s| s.manifest_owners.get(name).cloned()))
}

pub fn mod_enabled(name: &str) -> bool {
    mod_owner(name).is_none_or(|id| enabled(&id))
}

/// The feature owning a command: an app command the registry lists, or a
/// mod's `<mod>.<command>`.
pub fn command_owner(name: &str) -> Option<String> {
    registry()
        .iter()
        .find(|f| f.adds.commands.iter().any(|c| c == name))
        .map(|f| f.id.clone())
        .or_else(|| {
            let is_mod_command = crate::commands::find(name).is_none();
            name.split_once('.').filter(|_| is_mod_command).and_then(|(m, _)| mod_owner(m))
        })
}

pub fn command_enabled(name: &str) -> bool {
    command_owner(name).is_none_or(|id| enabled(&id))
}

pub fn layout_enabled(name: &str) -> bool {
    registry().iter().all(|f| enabled(&f.id) || !(f.adds.layouts.iter().any(|l| l == name) || f.adds.pages.iter().any(|p| p.layout == name)))
}

pub fn node_enabled(id: &str) -> bool {
    registry().iter().all(|f| {
        let on = enabled(&f.id);
        let owns = |names: &[String]| names.iter().any(|n| n == id);
        (on || !owns(&f.adds.nodes)) && (!on || !owns(&f.hides.nodes))
    })
}

/// The groups every page list shows page kinds in, in order, and the built-in
/// kinds each one takes in order (Hayden, t-tmrddmzx). A mod's page goes where
/// its mod.json says (`"pages": [{"layout", "group"}]`): after a built-in
/// group's own kinds, or in a group of its own name after the built-in ones.
/// Any other page, a mod's that names no group or a person's own layout, goes
/// in [`OTHER_PAGES`], last.
pub const PAGE_GROUPS: &[(&str, &[&str])] = &[
    ("Work", &["code", "tasks"]),
    ("Docs", &["drive"]),
    ("Activity", &["runs"]),
];
pub const OTHER_PAGES: &str = "Mods";

/// A page kind's group and its sort key in the page lists: the group's rank,
/// its name (for groups mods name), and the kind's place in a built-in group.
fn page_group(layout: &str) -> (String, (usize, String, usize)) {
    let built_in = PAGE_GROUPS.iter().enumerate().find_map(|(g, (title, kinds))| kinds.iter().position(|k| *k == layout).map(|at| (*title, g, at)));
    if let Some((title, g, at)) = built_in {
        return (title.to_owned(), (g, String::new(), at));
    }
    let declared = STATE.with_borrow(|s| s.mod_page_groups.get(layout).cloned());
    match declared {
        Some(name) => match PAGE_GROUPS.iter().enumerate().find(|(_, (title, _))| title.eq_ignore_ascii_case(&name)) {
            Some((g, (title, kinds))) => (title.to_string(), (g, String::new(), kinds.len())),
            None => (name.clone(), (PAGE_GROUPS.len(), name.to_lowercase(), 0)),
        },
        None => (OTHER_PAGES.to_owned(), (PAGE_GROUPS.len() + 1, String::new(), 0)),
    }
}

/// The kinds of page there are now, grouped: each enabled feature's and each
/// layout's whose root says `"page": {"title", "icon"}`, ordered by
/// [`PAGE_GROUPS`], then by name. Each names its `group`, so every menu draws
/// the same groups from this one list. `layouts` are the layout names offered
/// now; `page` gives a layout's `page` object (`window::layout_page`).
pub fn pages(layouts: &[String], page: impl Fn(&str) -> Option<Value>) -> Vec<Value> {
    let registered = |name: &str| registry().iter().any(|f| f.adds.pages.iter().any(|p| p.layout == name));
    let mut list: Vec<((usize, String, usize, String), Value)> = registry()
        .iter()
        .filter(|f| enabled(&f.id))
        .flat_map(|f| f.adds.pages.iter().map(move |p| (f, p)))
        .filter(|(_, p)| layouts.contains(&p.layout))
        .map(|(f, p)| {
            let (group, (rank, name, at)) = page_group(&p.layout);
            ((rank, name, at, p.title.to_lowercase()), json!({ "layout": p.layout, "title": p.title, "icon": page_icon(&p.icon), "feature": f.id, "single": p.single, "group": group }))
        })
        .collect();
    for name in layouts.iter().filter(|n| !registered(n)) {
        if let Some(Value::Object(page)) = page(name) {
            let title = page.get("title").and_then(Value::as_str).unwrap_or(name);
            let icon = page_icon(page.get("icon").and_then(Value::as_str).unwrap_or("page"));
            let single = page.get("single").and_then(Value::as_bool).unwrap_or(false);
            let (group, (rank, named, at)) = page_group(name);
            list.push(((rank, named, at, title.to_lowercase()), json!({ "layout": name, "title": title, "icon": icon, "single": single, "group": group })));
        }
    }
    list.sort_by(|a, b| a.0.cmp(&b.0));
    list.into_iter().map(|(_, kind)| kind).collect()
}

/// The session view kinds offered now: each enabled feature's, in registry order.
/// Every view kind that can open now: the registry's, then the mods' (a
/// kind already taken keeps its first owner; a mod whose feature is off adds none).
pub fn views() -> Vec<SessionView> {
    let mut out: Vec<SessionView> = registry().iter().filter(|f| enabled(&f.id)).flat_map(|f| f.adds.views.iter().cloned()).map(|mut v| {
        v.svg = view_icon(None, &v.icon);
        v
    }).collect();
    for v in STATE.with_borrow(|s| s.mod_views.clone()) {
        if !out.iter().any(|o| o.kind == v.kind) && v.mod_name.as_deref().is_none_or(mod_enabled) {
            out.push(v);
        }
    }
    out
}

/// Why a mod or command can't run now, if a disabled feature owns it.
pub fn refusal(owner: Option<String>) -> Option<String> {
    let id = owner.filter(|id| !enabled(id))?;
    Some(format!("{} is turned off (Settings > Features, or features.json)", title(&id)))
}

/// What mods read as `features()`: every feature, whether it's on, and what
/// it adds (mods that name it in mod.json included).
pub fn snapshot() -> Value {
    let owners = STATE.with_borrow(|s| s.manifest_owners.clone());
    let list: Vec<Value> = registry()
        .iter()
        .map(|f| {
            let mut adds = f.adds.clone();
            let declared: Vec<String> = owners.iter().filter(|(m, id)| **id == f.id && !adds.mods.contains(m)).map(|(m, _)| m.clone()).collect();
            adds.mods.extend(declared);
            json!({ "id": f.id, "title": f.title, "about": f.about, "experimental": f.experimental, "enabled": enabled(&f.id), "adds": adds })
        })
        .collect();
    Value::Array(list)
}

#[cfg(test)]
pub(crate) fn reset_for_test() {
    STATE.with_borrow_mut(|s| *s = State::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spaces_plus_makes_the_kind_the_space_holds() {
        let kinds: Vec<SessionView> = registry().iter().flat_map(|f| f.adds.views.iter().cloned()).collect();
        let new = |space: &str| new_in_space(&kinds, space).and_then(|k| k.create.as_deref());
        assert_eq!(new(&crate::model::workflow_space("local/w1")), Some("workflow.new"));
        assert_eq!(new(&crate::model::workflow_space("box/w1")), Some("workflow.new"));
        assert_eq!(new(&crate::model::inbox_space("local/i1")), Some("inbox.new"));
        for space in ["terminals", "box/terminals", "hive-y940sb", &crate::model::page_space("tasks")] {
            assert_eq!(new(space), None, "{space}: a terminal or the new-tab menu");
        }
        let without: Vec<SessionView> = kinds.iter().filter(|k| k.kind != "workflow").cloned().collect();
        assert!(new_in_space(&without, &crate::model::workflow_space("local/w1")).is_none(), "a kind that is off makes nothing");
    }

    #[test]
    fn each_where_value_fits_its_places() {
        use Place::{Chat, Code, Terminals};
        let cases: [(&str, &[Place]); 7] = [
            ("[]", &[Code, Chat, Terminals]),
            (r#"["sessions"]"#, &[Code, Chat]),
            (r#"["code"]"#, &[Code]),
            (r#"["chats"]"#, &[Chat]),
            (r#"["terminals"]"#, &[Terminals]),
            (r#"["chats", "terminals"]"#, &[Chat, Terminals]),
            (r#"["commands"]"#, &[]),
        ];
        for (places, fits) in cases {
            let view: SessionView = serde_json::from_str(&format!(r#"{{ "kind": "x", "title": "X", "where": {places} }}"#)).unwrap();
            for place in [Code, Chat, Terminals] {
                assert_eq!(view.fits(place), fits.contains(&place), "where {places} in {place:?}");
            }
        }
        let anywhere: SessionView = serde_json::from_str(r#"{ "kind": "x", "title": "X" }"#).unwrap();
        assert!([Code, Chat, Terminals].into_iter().all(|p| anywhere.fits(p)), "no where: everywhere");
    }

    #[test]
    fn shipped_views_use_the_narrowest_place() {
        let view = |kind: &str| registry().iter().flat_map(|f| &f.adds.views).find(|v| v.kind == kind).unwrap();
        let tasks = view("tasks");
        assert!(tasks.fits(Place::Code) && tasks.fits(Place::Chat), "a chat's Tasks pane shows the tasks assigned to it (t-y1mxjt83)");
        assert!(view("diff").fits(Place::Chat), "diff.open in a chat shows why it has nothing to show");
        assert!(view("drive").fits(Place::Chat), "a chat has its workspace's Drive project");
    }

    #[test]
    fn a_refusal_names_where_the_view_opens() {
        let view = |places: &str| serde_json::from_str::<SessionView>(&format!(r#"{{ "kind": "x", "title": "Notes", "where": {places} }}"#)).unwrap().misplaced();
        assert_eq!(view(r#"["sessions"]"#), "Notes opens only in a session");
        assert_eq!(view(r#"["code"]"#), "Notes opens only in a code session");
        assert_eq!(view(r#"["chats"]"#), "Notes opens only in a chat");
        assert_eq!(view(r#"["code", "chats"]"#), "Notes opens only in a session");
        assert_eq!(view(r#"["commands"]"#), "Notes opens only from its own commands");
    }

    #[test]
    fn the_registry_parses_and_names_each_thing_once() {
        let all = registry();
        assert!(all.iter().any(|f| f.id == "sessions"));
        let mut seen = std::collections::BTreeSet::new();
        for f in all {
            assert!(seen.insert(format!("feature:{}", f.id)), "duplicate feature {}", f.id);
            assert!(!f.title.is_empty() && !f.about.is_empty(), "{} needs onboarding copy", f.id);
            let a = &f.adds;
            for (kind, names) in [("mod", &a.mods), ("layout", &a.layouts), ("node", &a.nodes), ("command", &a.commands), ("settings", &a.settings)] {
                for n in names {
                    assert!(seen.insert(format!("{kind}:{n}")), "{kind} {n} belongs to two features");
                }
            }
            for v in &a.views {
                assert!(seen.insert(format!("view:{}", v.kind)), "view {} belongs to two features", v.kind);
            }
            for p in &a.pages {
                assert!(seen.insert(format!("page:{}", p.layout)), "page {} belongs to two features", p.layout);
                assert!(crate::window::shipped_layouts().contains(&p.layout.as_str()), "page {} has no shipped layout", p.layout);
            }
            for c in &a.commands {
                assert!(crate::commands::COMMANDS.iter().any(|k| k.name == *c), "{} adds unknown command {c}", f.id);
            }
        }
    }

    #[test]
    fn page_kinds_come_grouped_in_one_order() {
        let layouts: Vec<String> = ["runs", "zeta", "board", "notes", "drive", "tasks", "code", "alpha", "beta"].map(String::from).into();
        let page = |title: &str| Some(json!({ "title": title, "icon": "page" }));
        let declared = |name: &str| match name {
            // A group in the layout's own page object counts for nothing: mod.json names it.
            "zeta" => Some(json!({ "title": "Zeta", "icon": "page", "group": "Docs" })),
            "board" => page("Board"),
            "notes" => page("Notes"),
            "alpha" => page("Alpha"),
            "beta" => page("Beta"),
            _ => None,
        };
        set_mod_page_groups(BTreeMap::from([("board".into(), "activity".into()), ("beta".into(), "Reading".into())]));
        let shown: Vec<(String, String)> = pages(&layouts, declared)
            .iter()
            .map(|k| (k["group"].as_str().unwrap().to_owned(), k["layout"].as_str().unwrap().to_owned()))
            .collect();
        set_mod_page_groups(BTreeMap::new());
        let order: Vec<&str> = shown.iter().map(|(_, l)| l.as_str()).collect();
        let want: Vec<&str> = ["code", "tasks", "drive", "runs", "board", "beta", "alpha", "notes", "zeta"].into_iter().filter(|l| order.contains(l)).collect();
        assert_eq!(order, want);
        assert!(order.contains(&"code") && order.contains(&"board"));
        for (group, layout) in &shown {
            let expected = match layout.as_str() {
                "code" | "tasks" => "Work",
                "drive" => "Docs",
                "runs" | "board" => "Activity",
                "beta" => "Reading",
                _ => OTHER_PAGES,
            };
            assert_eq!(group, expected, "{layout}");
        }
    }

    #[test]
    fn a_view_icon_comes_from_its_mod_then_the_page_bar_then_ui_icons_and_never_draws_blank() {
        let dir = crate::mods::app_dir().join("mods").join(format!("icon-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let home = dir.strip_prefix(crate::mods::app_dir()).unwrap().to_str().unwrap().replace('\\', "/");
        std::fs::write(dir.join("feed.svg"), "<svg/>").unwrap();
        std::fs::write(dir.join("inbox.svg"), "<svg/>").unwrap();
        assert_eq!(view_icon(Some(("icon-test", &dir)), "feed"), format!("{home}/feed.svg"), "the mod's own file");
        assert_eq!(view_icon(Some(("icon-test", &dir)), "inbox"), format!("{home}/inbox.svg"), "the mod's own file wins over a built-in of that name");
        assert_eq!(view_icon(Some(("icon-test", &dir)), "tasks"), "mods/page-bar/tasks.svg");
        assert_eq!(view_icon(Some(("icon-test", &dir)), "panel-right"), "icons/ui/panel-right.svg", "the shared ui icons come last");
        assert_eq!(view_icon(Some(("icon-test", &dir)), "no-such-icon"), "mods/page-bar/page.svg", "never a blank square");
        assert_eq!(view_icon(Some(("icon-test", &dir)), ""), "mods/page-bar/page.svg", "no name and no icon.svg");
        std::fs::write(dir.join("icon.svg"), "<svg/>").unwrap();
        assert_eq!(view_icon(Some(("icon-test", &dir)), ""), format!("{home}/icon.svg"), "no name: the folder's icon.svg");
        assert_eq!(view_icon(None, "feed"), "mods/page-bar/page.svg", "a built-in kind has no folder");
        let plugin = crate::test_tmp().join(format!("icon-plugin-{}", std::process::id()));
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(plugin.join("feed.svg"), "<svg/>").unwrap();
        assert_eq!(view_icon(Some(("lab:feed", &plugin)), "feed"), "mods/lab:feed/feed.svg", "a plugin mod's own file, by its full name");
        let _ = std::fs::remove_dir_all(&plugin);
        std::fs::write(dir.parent().unwrap().join("outside.svg"), "<svg/>").unwrap();
        assert_eq!(view_icon(Some(("icon-test", &dir)), "../outside"), "mods/page-bar/page.svg", "no name reaches outside the mod's folder");
        assert!(view_icon_resolves(&dir, "feed") && view_icon_resolves(&dir, "panel-right"));
        assert!(!view_icon_resolves(&dir, "no-such-icon") && !view_icon_resolves(&dir, "../outside"));
        let _ = std::fs::remove_file(dir.parent().unwrap().join("outside.svg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ktrlr_check_warns_about_a_view_icon_that_resolves_nowhere() {
        let dir = crate::test_tmp().join(format!("ktrlr-check-icons-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("feed.svg"), "<svg/>").unwrap();
        let views = r#"{ "place": "none", "views": [
            { "kind": "feed", "title": "Feed", "icon": "feed" },
            { "kind": "split", "title": "Split", "icon": "panel-right" },
            { "kind": "lost", "title": "Lost", "icon": "../feed/icon" },
            { "kind": "bare", "title": "Bare" } ] }"#;
        std::fs::write(dir.join("mod.json"), views).unwrap();
        let warnings = crate::mods::view_icon_warnings(&dir);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("\"lost\"") && warnings[1].contains("\"bare\""), "{warnings:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_groups_name_only_built_in_page_kinds() {
        for (group, kinds) in PAGE_GROUPS {
            for kind in *kinds {
                assert!(crate::window::shipped_layouts().contains(kind), "{group} names {kind}, which is no shipped page");
            }
        }
    }

    /// The frame's pane header names the view; a view with its own top row (title, place, actions) would show two rows
    /// whose icons and titles never line up (t-v9lv6k24).
    #[test]
    fn views_that_draw_their_own_top_row_take_no_frame_header() {
        let kinds: Vec<SessionView> = registry().iter().flat_map(|f| f.adds.views.iter().cloned()).collect();
        for kind in ["inbox", "workflow", "workspace"] {
            let view = kinds.iter().find(|v| v.kind == kind).unwrap_or_else(|| panic!("no {kind} view"));
            assert!(view.own_header, "{kind} draws its own top row");
        }
    }

    #[test]
    fn every_page_and_view_kind_has_its_own_icon() {
        for f in registry() {
            let icons = f.adds.pages.iter().map(|p| (&p.title, &p.icon)).chain(f.adds.views.iter().map(|v| (&v.title, &v.icon)));
            for (title, icon) in icons {
                assert_ne!(page_icon(icon), "page", "{} ({}) has no page-bar icon {icon:?}", title, f.id);
            }
        }
        let layouts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("defaults/layouts");
        for entry in std::fs::read_dir(layouts).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let root: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            if let Some(icon) = root["page"]["icon"].as_str() {
                assert_ne!(page_icon(icon), "page", "{} has no page-bar icon {icon:?}", path.display());
            }
        }
        assert_eq!(page_icon("no-such-icon"), "page");
    }

    #[test]
    fn shipped_mods_the_registry_names_exist() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("defaults");
        for f in registry() {
            for m in &f.adds.mods {
                assert!(root.join("mods").join(m).is_dir() || root.join("frame").join(m).is_dir(), "{} adds missing mod {m}", f.id);
            }
        }
    }

    #[test]
    fn pages_follow_their_features_and_layouts_can_be_pages() {
        reset_for_test();
        let titles = |p: Vec<Value>| p.iter().map(|p| p["title"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let names: Vec<String> = ["main", "code", "tasks", "mine", "plain"].map(String::from).into();
        let read = |name: &str| match name {
            "mine" => Some(json!({ "title": "Mine", "icon": "board" })),
            "tasks" => Some(json!({ "title": "Not twice" })),
            _ => Some(Value::Null),
        };
        assert!(registry().iter().all(|f| f.adds.pages.iter().all(|p| p.layout != "chats")), "Chats is a section of Code, not a page");
        assert!(!crate::window::shipped_layouts().contains(&"chats"));
        assert_eq!(titles(pages(&names, read)), ["Code", "Mine"], "a feature's pages, then the layouts that are pages");
        assert!(!titles(pages(&names[2..], read)).contains(&"Code".to_owned()), "a page without its layout isn't offered");
        install(parse(r#"{ "tasks": true }"#).unwrap());
        assert_eq!(titles(pages(&names, read)), ["Code", "Tasks", "Mine"]);
        install(parse(r#"{ "sessions": false }"#).unwrap());
        assert!(!layout_enabled("code") && layout_enabled("main"));
        assert_eq!(titles(pages(&names, read)), ["Mine"]);
    }

    #[test]
    fn the_inbox_is_an_experimental_feature_that_is_off_by_default() {
        reset_for_test();
        let inbox = feature("inbox").expect("an inbox feature");
        assert!(inbox.experimental && !inbox.default);
        assert!(!enabled("inbox") && !node_enabled("inbox") && !command_enabled("inbox.open") && !command_enabled("inbox.refresh"));
        assert!(!views().iter().any(|v| v.kind == "inbox"), "no view kind while it is off");
        let listed = snapshot().as_array().unwrap().iter().find(|f| f["id"] == "inbox").cloned().unwrap();
        assert_eq!(listed["experimental"], json!(true));
        install(parse(r#"{ "inbox": true }"#).unwrap());
        assert!(node_enabled("inbox") && command_enabled("inbox.open"));
        assert!(views().iter().any(|v| v.kind == "inbox" && v.places == ["commands"]));
        let tasks = snapshot().as_array().unwrap().iter().find(|f| f["id"] == "tasks").cloned().unwrap();
        assert_eq!(tasks["experimental"], json!(false));
    }

    #[test]
    fn the_inbox_section_is_in_codes_sidebar_hidden_until_the_swap_and_gone_with_the_flag_off() {
        reset_for_test();
        let mut code: crate::layout::Node = serde_json::from_str(include_str!("../defaults/layouts/code.json")).unwrap();
        let section = code.find("inbox").expect("Code's sidebar has an inbox section");
        assert!(section.hidden && section.title.as_deref() == Some("Inbox"), "it shows only after the swap");
        assert!(matches!(section.content(), Some(crate::layout::Content::View { view, .. }) if view == "inbox-panel"));
        // The flag off: the feature owns the node, so the sections menu (nodeEnabled) never lists it.
        assert!(!node_enabled("inbox"));
        code.find_mut("inbox").unwrap().hidden = false;
        let off = code.hide_features(&|_| false, &|id| !node_enabled(id)).expect("a copy without the section");
        assert!(off.find("inbox").unwrap().hidden, "a layout that shows it still loses it while the flag is off");
        install(parse(r#"{ "inbox": true }"#).unwrap());
        assert!(code.hide_features(&|_| false, &|id| !node_enabled(id)).is_none_or(|on| !on.find("inbox").unwrap().hidden));
    }

    #[test]
    fn choices_fill_in_defaults_and_reject_unknown_ids() {
        reset_for_test();
        assert!(enabled("sessions"));
        assert!(!enabled("tasks"));
        assert!(install(parse(r#"{ "tasks": true }"#).unwrap()));
        assert!(enabled("tasks") && enabled("sessions"));
        assert!(parse(r#"{ "taks": true }"#).unwrap_err().contains("not a feature"));
        assert!(parse(r#"{ "tasks": "yes" }"#).unwrap_err().contains("true or false"));
        assert!(!install(parse(r#"{ "tasks": true, "sessions": true }"#).unwrap()), "same features on is no change");
    }

    #[test]
    fn a_disabled_feature_owns_its_mods_commands_layouts_and_nodes() {
        reset_for_test();
        assert!(mod_enabled("changes") && command_enabled("changes.refresh"));
        install(parse(r#"{ "sessions": false }"#).unwrap());
        assert!(!mod_enabled("changes") && !mod_enabled("files"));
        assert!(!command_enabled("changes.refresh"));
        assert!(mod_enabled("agents") && command_enabled("space.new") && command_enabled("agents.next"));
        assert!(refusal(mod_owner("files")).unwrap().contains("Coding sessions"));
        assert!(refusal(mod_owner("agents")).is_none());
        assert!(layout_enabled("main") && node_enabled("sidebar"));
    }

    #[test]
    fn the_diagram_view_kind_exists_only_while_drive_is_on() {
        reset_for_test();
        assert!(!views().iter().any(|v| v.kind == "diagram"));
        install(parse(r#"{ "drive": true }"#).unwrap());
        let kind = views().into_iter().find(|v| v.kind == "diagram").expect("a diagram kind");
        assert_eq!(kind.view, "diagram");
        assert_eq!(kind.places, ["commands"], "no menu lists it");
        install(parse(r#"{ "drive": false }"#).unwrap());
        assert!(!views().iter().any(|v| v.kind == "diagram"));
    }

    #[test]
    fn the_sessions_tree_stands_in_for_the_spaces_list() {
        reset_for_test();
        assert!(node_enabled("sessions") && !node_enabled("spaces"));
        install(parse(r#"{ "sessions": false }"#).unwrap());
        assert!(!node_enabled("sessions") && node_enabled("spaces"));
    }

    #[test]
    fn mods_can_name_their_feature() {
        reset_for_test();
        set_manifest_owners([("todo".to_owned(), "tasks".to_owned()), ("odd".to_owned(), "nope".to_owned())].into());
        assert_eq!(mod_owner("todo").as_deref(), Some("tasks"));
        assert!(!mod_enabled("todo"));
        assert!(mod_enabled("odd"), "an unknown feature can't hide a mod");
        let tasks = snapshot().as_array().unwrap().iter().find(|f| f["id"] == "tasks").cloned().unwrap();
        assert_eq!(tasks["adds"]["mods"], json!(["todo"]));
        assert_eq!(tasks["enabled"], json!(false));
        install(parse(r#"{ "tasks": true }"#).unwrap());
        assert!(mod_enabled("todo"));
    }

    #[test]
    fn features_json_reloads_and_keeps_the_last_good_choices() {
        // The home folder comes from the environment: keep it to a child process.
        if std::env::var_os("KTRLR_FEATURES_CHILD").is_none() {
            let home = std::env::temp_dir().join(format!("ktrlr-features-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "features::tests::features_json_reloads_and_keeps_the_last_good_choices", "--nocapture"])
                .env("KTRLR_FEATURES_CHILD", "1")
                .env(crate::mods::TEST_APP_HOME, &home)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&home);
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            return;
        }
        reset_for_test();
        assert_eq!(load(), Ok(false), "a first start writes the defaults");
        let written = parse(&std::fs::read_to_string(path()).unwrap()).unwrap();
        assert_eq!(written, defaults());
        std::fs::write(path(), r#"{ "sessions": false }"#).unwrap();
        assert_eq!(load(), Ok(true));
        assert!(!enabled("sessions"));
        std::fs::write(path(), r#"{ "sessions": tru"#).unwrap();
        assert!(load().is_err());
        assert!(!enabled("sessions"), "a broken edit keeps the last good choices");
        std::fs::write(path(), r#"{ "sessions": false }"#).unwrap();
        set("tasks", true).unwrap();
        assert_eq!(parse(&std::fs::read_to_string(path()).unwrap()).unwrap(), [("sessions".into(), false), ("tasks".into(), true)].into());
        assert!(enabled("tasks"));
        assert!(set("nope", true).is_err());
    }
}
