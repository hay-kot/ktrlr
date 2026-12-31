//! The inbox section of Code's sidebar: a tree drawn as Drive's file tree (`ui::tree::FILES`) of the inboxes with no folder and
//! the folders with their inboxes, each with its unread count, under a label per machine when more than one machine has rows. A
//! chain of single-child folders shows as one row (`Link`). The window draws the section heading (so it looks like the others)
//! and this draws the rows under it.

use crate::ui::tokens;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::daemon;
use crate::new_session::machine_label;
use crate::run_view::text;
use crate::sessions::filter::{Filter, InboxFacts, Kind};
use crate::settings::{self, color as c, z};
use crate::ui;
use crate::ui::section_meter::{SectionMeter, SectionPart};

const TAG: &[u8] = include_bytes!("../../assets/sessions/tag.svg");

/// The hover group of a row: its menu button shows while the row is hovered, and the tag mark and unread count give it the place.
const ROW: &str = "inbox-panel-row";

#[derive(Clone, Debug, PartialEq)]
pub struct MachineEntry {
    pub name: String,
    pub state: String,
    pub error: Option<String>,
}

impl MachineEntry {
    /// The `machines` of a panel reply: one row per machine, with the reason it gave none when it is down.
    pub fn list(reply: &Value) -> Vec<MachineEntry> {
        let error = |m: &Value| m["error"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        reply["machines"].as_array().into_iter().flatten().map(|m| MachineEntry { name: text(m, "name").to_owned(), state: text(m, "state").to_owned(), error: error(m) }).collect()
    }

    /// The connection strip's lines, one per machine that gives no live rows.
    pub fn strip_lines(machines: &[MachineEntry]) -> Vec<String> {
        let scope = crate::machine_scope::get();
        machines.iter().filter(|m| scope.shows(Some(&m.name))).filter_map(|m| m.problem().map(|why| ui::connection_strip::line(&machine_label(&m.name), &why))).collect()
    }

    /// Why the machine gave no live rows, for the connection strip. None while it answers.
    pub fn problem(&self) -> Option<String> {
        if self.error.is_none() && self.state == "connected" {
            return None;
        }
        Some(self.error.clone().unwrap_or_else(|| self.state.replace('_', " ")))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InboxEntry {
    /// `<machine>/<id>`.
    pub id: String,
    pub machine: String,
    pub title: String,
    /// The folder's id, `<machine>/<id>`.
    pub folder: Option<String>,
    pub position: i64,
    pub unread: u64,
    pub tags: Vec<String>,
    pub folder_tags: Vec<String>,
}

impl InboxEntry {
    /// The inbox's own tags, then its folder's that it does not repeat: what `tag:` matches.
    pub fn all_tags(&self) -> Vec<String> {
        let mut all = self.tags.clone();
        for tag in &self.folder_tags {
            if !all.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                all.push(tag.clone());
            }
        }
        all
    }

    fn passes(&self, filter: &Filter) -> bool {
        filter.matches_inbox(&self.machine, &self.all_tags(), &self.title)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FolderEntry {
    /// `<machine>/<id>`, the id `tag.edit` takes.
    pub id: String,
    pub machine: String,
    pub name: String,
    /// The folder it sits in, `<machine>/<id>`. None at the top.
    pub parent: Option<String>,
    pub position: i64,
    /// The tree shows it closed. The daemon keeps this per machine.
    pub collapsed: bool,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub machines: Vec<MachineEntry>,
    pub inboxes: Vec<InboxEntry>,
    pub folders: Vec<FolderEntry>,
}

impl Listing {
    pub fn from_reply(reply: &Value) -> Listing {
        let non_empty = |v: &Value, key: &str| v[key].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let list = |key: &str| reply[key].as_array().into_iter().flatten().collect::<Vec<_>>();
        let tags = |v: &Value| crate::session_tags::tags_of(&v["tags"]);
        // The app keeps this machine's ids bare (`daemon::own_ids`), but the panel's ids are `<machine>/<id>` everywhere: inbox.open, tag.edit and the tab props take that form.
        let qualified = |v: &Value, key: &str| non_empty(v, key).map(|id| if id.contains('/') { id } else { format!("{}/{id}", text(v, "machine")) });
        Listing {
            machines: MachineEntry::list(reply),
            inboxes: list("inboxes")
                .into_iter()
                .map(|i| InboxEntry {
                    id: qualified(i, "id").unwrap_or_default(),
                    machine: text(i, "machine").to_owned(),
                    title: non_empty(i, "title").unwrap_or_else(|| text(i, "id").to_owned()),
                    folder: qualified(i, "folder"),
                    position: i["position"].as_i64().unwrap_or(0),
                    unread: i["unread"].as_u64().unwrap_or(0),
                    tags: tags(i),
                    folder_tags: crate::session_tags::tags_of(&i["folder_tags"]),
                })
                .collect(),
            folders: list("folders")
                .into_iter()
                .map(|f| FolderEntry {
                    id: qualified(f, "id").unwrap_or_default(),
                    machine: text(f, "machine").to_owned(),
                    name: text(f, "name").to_owned(),
                    parent: qualified(f, "parent"),
                    position: f["position"].as_i64().unwrap_or(0),
                    collapsed: f["collapsed"].as_bool().unwrap_or(false),
                    tags: tags(f),
                })
                .collect(),
        }
    }

    /// The connection strip's lines, one per machine that gives no live rows.
    pub fn strip_lines(&self) -> Vec<String> {
        MachineEntry::strip_lines(&self.machines)
    }

    /// The unread items of the inboxes `filter` lets through.
    pub fn total_unread(&self, filter: &Filter) -> u64 {
        self.inboxes.iter().filter(|i| i.passes(filter)).map(|i| i.unread).sum()
    }

    /// Every inbox, for the Filter dropdown's counts: whatever the filter says now.
    pub fn facts(&self) -> Vec<InboxFacts> {
        self.inboxes.iter().map(|i| InboxFacts { machine: i.machine.clone(), tags: i.all_tags() }).collect()
    }

    /// The tags on every inbox and folder, each once, for tag suggestions.
    fn known_tags(&self) -> Vec<String> {
        let mut known: Vec<String> = Vec::new();
        for tag in self.inboxes.iter().flat_map(|i| i.tags.iter()).chain(self.folders.iter().flat_map(|f| f.tags.iter())) {
            if !known.iter().any(|k| k.eq_ignore_ascii_case(tag)) {
                known.push(tag.clone());
            }
        }
        known
    }

    /// The machines that answered, each a `machine` target of `workflow.refresh`.
    pub fn answering_machines(&self) -> Vec<String> {
        self.machines.iter().filter(|m| m.problem().is_none()).map(|m| m.name.clone()).collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PanelRow {
    /// `unreachable` dims the heading; the reason is in the connection strip.
    Machine {
        name: String,
        unreachable: bool,
    },
    /// `open` is None when the folder shows nothing inside it, else whether its children show. `unread` counts every inbox under it.
    Folder {
        name: String,
        id: String,
        depth: usize,
        open: Option<bool>,
        tags: Vec<String>,
        unread: u64,
        chain: Vec<Link>,
    },
    Inbox {
        id: String,
        title: String,
        unread: u64,
        depth: usize,
        tags: Vec<String>,
        chain: Vec<Link>,
    },
}

/// A folder joined into the row under it: its id and name. A folder whose only child is one folder or one inbox shows on that
/// child's row, as Zed and VS Code join a chain of folders (`Personal / scaffold`), so a deep chain costs one row and one level. The
/// listing is unchanged: this is how the panel draws it, not where the folders are.
pub type Link = (String, String);

impl PanelRow {
    /// The row's words: the names of the folders it joins, then its own.
    pub fn label(&self) -> String {
        let (chain, own) = match self {
            PanelRow::Machine { name, .. } => return name.clone(),
            PanelRow::Folder { chain, name, .. } => (chain, name),
            PanelRow::Inbox { chain, title, .. } => (chain, title),
        };
        chain.iter().map(|(_, name)| name.as_str()).chain([own.as_str()]).collect::<Vec<_>>().join(" / ")
    }

    fn level(&self) -> Option<usize> {
        match self {
            PanelRow::Machine { .. } => None,
            PanelRow::Folder { depth, .. } | PanelRow::Inbox { depth, .. } => Some(*depth),
        }
    }

    /// Puts `folder` at the front of the row's chain, one level up: the row now stands for it too.
    fn join_under(&mut self, folder: &FolderEntry) {
        if let PanelRow::Folder { chain, depth, .. } | PanelRow::Inbox { chain, depth, .. } = self {
            chain.insert(0, (folder.id.clone(), folder.name.clone()));
            *depth -= 1;
        }
        // An inbox's tags already carry its folders' (`all_tags`); a folder's do not.
        if let PanelRow::Folder { tags, .. } = self {
            for tag in folder.tags.iter().rev().filter(|t| !tags.iter().any(|own| own.eq_ignore_ascii_case(t))).cloned().collect::<Vec<_>>() {
                tags.insert(0, tag);
            }
        }
    }

    fn step_out(&mut self) {
        if let PanelRow::Folder { depth, .. } | PanelRow::Inbox { depth, .. } = self {
            *depth -= 1;
        }
    }

    /// What a drag of the row picks up: what a click on it opens. An inbox row is its inbox; a joined folder row is its top
    /// folder, which carries the rest of the chain along. The menu moves the other folders of a chain.
    fn held(&self) -> Option<(DragKind, String)> {
        match self {
            PanelRow::Machine { .. } => None,
            PanelRow::Folder { chain, id, .. } => Some((DragKind::Folder, chain.first().map_or(id, |(top, _)| top).clone())),
            PanelRow::Inbox { id, .. } => Some((DragKind::Inbox, id.clone())),
        }
    }

    /// Where drops on the row land. A folder dropped beside a joined row goes beside its top folder; anything dropped inside, and
    /// an inbox dropped anywhere on a folder row, goes into its deepest folder, the one that holds what the row shows.
    pub fn drop_target(&self) -> Option<DropTarget> {
        let (row, beside, into, inbox_row) = match self {
            PanelRow::Machine { .. } => return None,
            PanelRow::Folder { id, .. } => (id.clone(), self.held()?, Some(id.clone()), false),
            PanelRow::Inbox { id, chain, .. } => {
                let beside = chain.first().map_or((DragKind::Inbox, id.clone()), |(top, _)| (DragKind::Folder, top.clone()));
                (id.clone(), beside, chain.last().map(|(folder, _)| folder.clone()), true)
            }
        };
        Some(DropTarget { row, beside, into, inbox_row })
    }
}

/// The places a drop on one row can land: beside `beside`, beside the row's own inbox, or inside the folder `into`. `row` names
/// the row, for its drop line.
#[derive(Clone, Debug, PartialEq)]
pub struct DropTarget {
    row: String,
    beside: (DragKind, String),
    into: Option<String>,
    inbox_row: bool,
}

impl DropTarget {
    /// A row that takes a drop inside splits as a folder does.
    fn zones(&self) -> DragKind {
        if self.into.is_some() { DragKind::Folder } else { DragKind::Inbox }
    }

    fn plan(&self, listing: &Listing, dragged: &InboxDrag, zone: Zone) -> Option<Move> {
        match (&self.into, zone, dragged.kind) {
            (Some(folder), Zone::Into, _) => drop_plan(listing, dragged, DragKind::Folder, folder, Zone::Into),
            (_, _, DragKind::Inbox) if self.inbox_row => drop_plan(listing, dragged, DragKind::Inbox, &self.row, zone),
            (Some(folder), _, DragKind::Inbox) => drop_plan(listing, dragged, DragKind::Folder, folder, Zone::Into),
            _ => drop_plan(listing, dragged, self.beside.0, &self.beside.1, zone),
        }
    }
}

/// The rows top to bottom: per machine its label (only when more than one machine has rows), then the inboxes with no
/// folder, then each folder with its inboxes and then its folders, the same way down to any depth, each in position order. A
/// folder with one child shares that child's row (`Link`). A machine with rows that `machines` does not list still shows. A
/// folder whose parent is not listed shows at the top.
///
/// With a filter, only the inboxes it matches show, and a folder or machine with none of them left below
/// it goes too. A collapsed folder hides what is under it, except with a filter, which shows every match. An unreachable machine stays while its machine and the inbox kind pass, because hiding it would
/// hide why an inbox is missing. Without a filter an empty folder shows, so it can be filled.
pub fn rows(listing: &Listing, filter: &Filter) -> Vec<PanelRow> {
    let filtering = !filter.is_empty();
    let problems_show = |machine: &str| filter.shows(Kind::Inbox) && filter.shows_machine(Some(machine));
    let mut names: Vec<&str> = listing.machines.iter().map(|m| m.name.as_str()).collect();
    for machine in listing.folders.iter().map(|f| f.machine.as_str()).chain(listing.inboxes.iter().map(|i| i.machine.as_str())) {
        if !names.contains(&machine) {
            names.push(machine);
        }
    }
    let mut groups = Vec::new();
    for name in names.into_iter().filter(|n| filter.in_scope(n)) {
        let unreachable = listing.machines.iter().find(|m| m.name == name).and_then(MachineEntry::problem).is_some();
        let mut mine: Vec<&InboxEntry> = listing.inboxes.iter().filter(|i| i.machine == name && i.passes(filter)).collect();
        if filtering && mine.is_empty() && !(unreachable && problems_show(name)) {
            continue;
        }
        if !filtering && mine.is_empty() && !unreachable && !listing.folders.iter().any(|f| f.machine == name) {
            continue;
        }
        mine.sort_by_key(|i| i.position);
        let mut folders: Vec<&FolderEntry> = listing.folders.iter().filter(|f| f.machine == name).collect();
        folders.sort_by_key(|f| f.position);
        // A filter that hides none of this machine's inboxes (the Inbox view's own `kind:inbox`) leaves folds and empty folders as they are.
        let narrowing = filtering && listing.inboxes.iter().any(|i| i.machine == name && !i.passes(filter));
        let mut tree = Vec::new();
        Tree { folders, inboxes: mine, filtering: narrowing }.push_level(None, 0, &mut tree);
        groups.push((name, unreachable, tree));
    }
    // A machine's label sorts rows from different machines; over one machine's rows it costs a line and says nothing. A machine that
    // does not answer then shows only in the connection strip.
    let labelled = !filter.one_machine() && groups.iter().filter(|(_, _, tree)| !tree.is_empty()).count() > 1;
    let mut out = Vec::new();
    for (name, unreachable, mut tree) in groups {
        if labelled {
            out.push(PanelRow::Machine { name: name.to_owned(), unreachable });
        }
        out.append(&mut tree);
    }
    out
}

/// One machine's folders and the inboxes that pass the filter, laid out as a tree.
struct Tree<'a> {
    folders: Vec<&'a FolderEntry>,
    inboxes: Vec<&'a InboxEntry>,
    filtering: bool,
}

impl Tree<'_> {
    /// The folder `id` names when it is listed: an unknown folder is the top.
    fn known<'b>(&self, id: Option<&'b str>) -> Option<&'b str> {
        id.filter(|id| self.folders.iter().any(|f| f.id == *id))
    }

    /// Whether an inbox that passes sits in `folder` or below it. `depth` stops a loop in the rows.
    fn holds_an_inbox(&self, folder: &str, depth: usize) -> bool {
        depth <= self.folders.len()
            && (self.inboxes.iter().any(|i| i.folder.as_deref() == Some(folder)) || self.folders.iter().any(|f| f.parent.as_deref() == Some(folder) && self.holds_an_inbox(&f.id, depth + 1)))
    }

    /// The unread items of the inboxes that pass in `folder` and below it. `depth` stops a loop in the rows.
    fn unread_in(&self, folder: &str, depth: usize) -> u64 {
        if depth > self.folders.len() {
            return 0;
        }
        let own: u64 = self.inboxes.iter().filter(|i| i.folder.as_deref() == Some(folder)).map(|i| i.unread).sum();
        own + self.folders.iter().filter(|f| f.parent.as_deref() == Some(folder) && f.id != folder).map(|f| self.unread_in(&f.id, depth + 1)).sum::<u64>()
    }

    fn push_level(&self, parent: Option<&str>, depth: usize, out: &mut Vec<PanelRow>) {
        if depth > self.folders.len() {
            return;
        }
        for i in self.inboxes.iter().filter(|i| self.known(i.folder.as_deref()) == parent) {
            out.push(PanelRow::Inbox { id: i.id.clone(), title: i.title.clone(), unread: i.unread, depth, tags: i.all_tags(), chain: Vec::new() });
        }
        for folder in self.folders.iter().filter(|f| self.known(f.parent.as_deref()) == parent && Some(f.id.as_str()) != parent) {
            if self.filtering && !self.holds_an_inbox(&folder.id, 0) {
                continue;
            }
            let mut inside = Vec::new();
            self.push_level(Some(&folder.id), depth + 1, &mut inside);
            // The folder's own fold no longer shows once it is joined: the joined row folds the folder at its end.
            if inside.iter().filter(|row| row.level() == Some(depth + 1)).count() == 1 {
                inside[0].join_under(folder);
                inside[1..].iter_mut().for_each(PanelRow::step_out);
                out.append(&mut inside);
                continue;
            }
            let open = (!inside.is_empty()).then_some(self.filtering || !folder.collapsed);
            let unread = self.unread_in(&folder.id, 0);
            out.push(PanelRow::Folder { name: folder.name.clone(), id: folder.id.clone(), depth, open, tags: folder.tags.clone(), unread, chain: Vec::new() });
            if open != Some(false) {
                out.append(&mut inside);
            }
        }
    }
}

/// What a row in hand is, and what a row under it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragKind {
    Inbox,
    Folder,
}

/// Where on a row the pointer is, and so where a drop lands: ahead of it, after it, or inside it (a folder only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Before,
    After,
    Into,
}

/// A folder takes the middle half of its row for Into, so the edges still order it among its neighbours. An inbox has no inside.
pub fn zone_at(target: DragKind, top: f32, height: f32, y: f32) -> Zone {
    let at = if height > 0.0 { (y - top) / height } else { 0.5 };
    match target {
        DragKind::Folder if at < 0.25 => Zone::Before,
        DragKind::Folder if at > 0.75 => Zone::After,
        DragKind::Folder => Zone::Into,
        DragKind::Inbox if at < 0.5 => Zone::Before,
        DragKind::Inbox => Zone::After,
    }
}

/// An inbox or a folder in hand. A type of its own, so no other drop target takes it. It is drawn as the row itself, lifted (`ui::lifted_row`).
#[derive(Clone)]
pub struct InboxDrag {
    pub kind: DragKind,
    /// `<machine>/<id>`.
    pub id: String,
    pub machine: String,
    pub label: SharedString,
    width: Option<Pixels>,
}

impl Render for InboxDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let icon = match self.kind {
            DragKind::Inbox => ui::Icon::Inbox,
            DragKind::Folder => ui::Icon::Folder,
        };
        let row = ui::tree::FILES
            .row(0, None, ui::icon(icon, ui::sidebar_icons::ROW_ICON, c("dim")), self.label.clone())
            .mt(px(0.0))
            .debug_selector(|| "inbox-drag".into())
            .when_some(self.width, |d, w| d.w(w))
            .text_color(c("foreground"));
        ui::lifted_row(row)
    }
}

/// The place a drop gives the row in hand: the folder or parent it ends up in, and the sibling it lands before (None: last).
#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    kind: DragKind,
    id: String,
    container: Option<String>,
    before: Option<String>,
}

impl Move {
    /// The daemon op and its input. An empty text means the top, or last.
    pub fn call(&self) -> (&'static str, Value) {
        let container = self.container.clone().unwrap_or_default();
        let before = self.before.clone().unwrap_or_default();
        match self.kind {
            DragKind::Inbox => ("inbox.update", json!({ "inbox": self.id, "folder": container, "before": before })),
            DragKind::Folder => ("inbox_folder.update", json!({ "folder": self.id, "parent": container, "before": before })),
        }
    }
}

/// The ids of one container's inboxes or folders on a machine, in the order the panel shows them.
fn sibling_ids(listing: &Listing, kind: DragKind, machine: &str, container: Option<&str>) -> Vec<String> {
    match kind {
        DragKind::Inbox => {
            let mut inboxes: Vec<&InboxEntry> = listing.inboxes.iter().filter(|i| i.machine == machine && i.folder.as_deref() == container).collect();
            inboxes.sort_by_key(|i| i.position);
            inboxes.into_iter().map(|i| i.id.clone()).collect()
        }
        DragKind::Folder => {
            let mut folders: Vec<&FolderEntry> = listing.folders.iter().filter(|f| f.machine == machine && f.parent.as_deref() == container).collect();
            folders.sort_by_key(|f| f.position);
            folders.into_iter().map(|f| f.id.clone()).collect()
        }
    }
}

/// `siblings` with `moving` taken out and put before `before` (None: last), as the daemon's store renumbers them.
fn placed(mut siblings: Vec<String>, moving: &str, before: Option<&str>) -> Vec<String> {
    siblings.retain(|s| s != moving);
    let at = before.and_then(|b| siblings.iter().position(|s| s == b)).unwrap_or(siblings.len());
    siblings.insert(at, moving.to_owned());
    siblings
}

/// What dropping `dragged` on the row `target_id` (of kind `target`) at `zone` does, or None when the drop does nothing or is refused:
/// the other machine, a folder into itself or one inside it, a folder onto an inbox, the row on itself, and a place it already has.
/// An inbox dropped on a folder goes last inside it. Before and After put the row beside the target, in the target's folder.
pub fn drop_plan(listing: &Listing, dragged: &InboxDrag, target: DragKind, target_id: &str, zone: Zone) -> Option<Move> {
    if target == dragged.kind && target_id == dragged.id {
        return None;
    }
    let target_machine = match target {
        DragKind::Inbox => &listing.inboxes.iter().find(|i| i.id == target_id)?.machine,
        DragKind::Folder => &listing.folders.iter().find(|f| f.id == target_id)?.machine,
    };
    if *target_machine != dragged.machine {
        return None;
    }
    let (container, beside) = match (dragged.kind, target) {
        (DragKind::Folder, DragKind::Inbox) => return None,
        (DragKind::Inbox, DragKind::Folder) => (Some(target_id.to_owned()), None),
        (DragKind::Folder, DragKind::Folder) if zone == Zone::Into => (Some(target_id.to_owned()), None),
        (DragKind::Inbox, DragKind::Inbox) => (listing.inboxes.iter().find(|i| i.id == target_id)?.folder.clone(), Some(target_id)),
        (DragKind::Folder, DragKind::Folder) => (listing.folders.iter().find(|f| f.id == target_id)?.parent.clone(), Some(target_id)),
    };
    if dragged.kind == DragKind::Folder && container.as_deref().is_some_and(|c| is_within(&listing.folders, c, &dragged.id)) {
        return None;
    }
    let current_container = match dragged.kind {
        DragKind::Inbox => listing.inboxes.iter().find(|i| i.id == dragged.id)?.folder.clone(),
        DragKind::Folder => listing.folders.iter().find(|f| f.id == dragged.id)?.parent.clone(),
    };
    let current = sibling_ids(listing, dragged.kind, &dragged.machine, container.as_deref());
    let before = beside.and_then(|beside| match zone {
        Zone::Before => Some(beside.to_owned()),
        _ => {
            let others: Vec<&String> = current.iter().filter(|s| **s != dragged.id).collect();
            let at = others.iter().position(|s| **s == beside)?;
            others.get(at + 1).map(|s| (*s).clone())
        }
    });
    if current_container == container && placed(current.clone(), &dragged.id, before.as_deref()) == current {
        return None;
    }
    Some(Move { kind: dragged.kind, id: dragged.id.clone(), container, before })
}

impl Listing {
    /// Shows a move at once, the way the daemon will keep it: the row changes folder or parent, and its new siblings are numbered in order.
    fn apply(&mut self, mv: &Move) {
        let machine = match mv.kind {
            DragKind::Inbox => self.inboxes.iter_mut().find(|i| i.id == mv.id).map(|i| {
                i.folder = mv.container.clone();
                i.machine.clone()
            }),
            DragKind::Folder => self.folders.iter_mut().find(|f| f.id == mv.id).map(|f| {
                f.parent = mv.container.clone();
                f.machine.clone()
            }),
        };
        let Some(machine) = machine else { return };
        let order = placed(sibling_ids(self, mv.kind, &machine, mv.container.as_deref()), &mv.id, mv.before.as_deref());
        for (position, id) in order.iter().enumerate() {
            let position = position as i64;
            match mv.kind {
                DragKind::Inbox => self.inboxes.iter_mut().filter(|i| i.id == *id).for_each(|i| i.position = position),
                DragKind::Folder => self.folders.iter_mut().filter(|f| f.id == *id).for_each(|f| f.position = position),
            }
        }
    }
}

pub enum PanelEvent {
    Open {
        inbox: String,
    },
    /// The menu of an inbox (`kind` "inbox") or a folder heading ("folder"), by the id `tag.edit` takes. `anchor` is the row's menu
    /// button, which the menu hangs from; None for a right-click, which opens at the pointer.
    Menu {
        kind: &'static str,
        id: String,
        anchor: Option<Bounds<Pixels>>,
    },
}

impl EventEmitter<PanelEvent> for InboxPanel {}

pub struct InboxPanel {
    listing: Option<Listing>,
    filter: Filter,
    error: Option<String>,
    selected: Option<String>,
    events_seen: u64,
    /// How many reads of the inboxes were sent, and the number of the newest one shown.
    reads_sent: u64,
    read_shown: u64,
    anchors: ui::Anchors,
    focus: FocusHandle,
    /// The keyboard's row, an index into `rows`. It moves beside the selection: Enter opens it.
    cursor: Option<usize>,
    by_keyboard: ui::list_nav::ByKeyboard,
    scroll: ScrollHandle,
    meter: SectionMeter,
    /// The `(folder, collapsed)` pairs a toggle would send to the daemon, for tests: a window test has no daemon.
    #[cfg(test)]
    folds_sent: Vec<(String, bool)>,
    /// The `(op, input)` pairs a drop would send to the daemon, for tests.
    #[cfg(test)]
    moves_sent: Vec<(String, Value)>,
    /// The row the pointer is on while a row is in hand, and the zone of it, set only when a drop there does something. The rows read it
    /// while painting, because a drag that ends elsewhere cannot clear it through the panel.
    hover: std::rc::Rc<std::cell::RefCell<Option<(String, Zone)>>>,
    _watch: Task<()>,
}

impl ui::list_nav::NavItem for PanelRow {
    fn depth(&self) -> usize {
        match self {
            PanelRow::Machine { .. } => 0,
            PanelRow::Folder { depth, .. } | PanelRow::Inbox { depth, .. } => *depth,
        }
    }

    fn expanded(&self) -> Option<bool> {
        match self {
            PanelRow::Folder { open, .. } => *open,
            _ => None,
        }
    }

    fn skip(&self) -> bool {
        matches!(self, PanelRow::Machine { .. })
    }
}

impl Focusable for InboxPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl InboxPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let watch = daemon::watch_view(cx, |this: &mut Self, cx| {
            if this.read_again() {
                this.load(cx);
            }
        });
        let mut panel = InboxPanel {
            listing: None,
            filter: Filter::default(),
            error: None,
            selected: None,
            events_seen: daemon::inbox_changes(),
            reads_sent: 0,
            read_shown: 0,
            anchors: ui::Anchors::default(),
            focus: cx.focus_handle(),
            cursor: None,
            by_keyboard: ui::list_nav::ByKeyboard::default(),
            scroll: ScrollHandle::new(),
            meter: SectionMeter::default(),
            #[cfg(test)]
            folds_sent: Vec::new(),
            #[cfg(test)]
            moves_sent: Vec::new(),
            hover: Default::default(),
            _watch: watch,
        };
        panel.load(cx);
        panel
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        // A window test seeds the state it wants, and there is no daemon to ask.
        if cfg!(test) {
            return;
        }
        self.reads_sent += 1;
        let read = self.reads_sent;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async { daemon::call("inbox.list", json!({})) }).await;
            let _ = this.update(cx, |this, cx| this.apply_read(read, result.map(|r| Listing::from_reply(&r)).map_err(|e| e.message), cx));
        })
        .detach();
    }

    /// Takes the reply of read number `read`. Reads run side by side, so an older one can answer after a newer one, with the
    /// counts from before a change: it is dropped.
    fn apply_read(&mut self, read: u64, result: Result<Listing, String>, cx: &mut Context<Self>) {
        if read <= self.read_shown {
            return;
        }
        self.read_shown = read;
        self.apply(result, cx);
    }

    /// The inboxes read again when one changed, and on any news while the last read failed (`daemon::read_again`).
    fn read_again(&mut self) -> bool {
        daemon::read_again(&mut self.events_seen, daemon::inbox_changes(), self.error.is_some())
    }

    /// Takes the reply of a read. A failed read keeps the last list, faded under the error.
    pub fn apply(&mut self, result: Result<Listing, String>, cx: &mut Context<Self>) {
        match result {
            Ok(listing) => {
                self.error = None;
                daemon::set_inbox_tags(listing.known_tags());
                self.listing = Some(listing);
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    pub fn total_unread(&self) -> u64 {
        self.listing.as_ref().map_or(0, |l| l.total_unread(&self.filter))
    }

    /// The Code tab's filter, which decides which inboxes the panel lists.
    pub fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            cx.notify();
        }
    }

    /// Every inbox as the Filter dropdown counts it.
    pub fn facts(&self) -> Vec<InboxFacts> {
        self.listing.as_ref().map(Listing::facts).unwrap_or_default()
    }

    /// An inbox's or a folder's tags now, for the Edit dialog.
    pub fn tags_of(&self, kind: &str, id: &str) -> Vec<String> {
        let Some(listing) = &self.listing else { return Vec::new() };
        match kind {
            "folder" => listing.folders.iter().find(|f| f.id == id).map(|f| f.tags.clone()).unwrap_or_default(),
            _ => listing.inboxes.iter().find(|i| i.id == id).map(|i| i.tags.clone()).unwrap_or_default(),
        }
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn select(&mut self, inbox: Option<String>, cx: &mut Context<Self>) {
        self.selected = inbox;
        cx.notify();
    }

    /// The first inbox `filter` lists, in the panel's order: None before the first read, Some(None) when it lists none.
    pub fn first(&self, filter: &Filter) -> Option<Option<String>> {
        let listing = self.listing.as_ref()?;
        Some(rows(listing, filter).into_iter().find_map(|row| match row {
            PanelRow::Inbox { id, .. } => Some(id),
            _ => None,
        }))
    }

    /// The inbox `inbox.open` shows without a name: the selected one, else the first in the panel's order.
    pub fn default_inbox(&self) -> Option<String> {
        let listing = self.listing.as_ref()?;
        self.selected.clone().filter(|id| listing.inboxes.iter().any(|i| &i.id == id)).or_else(|| {
            rows(listing, &self.filter).into_iter().find_map(|row| match row {
                PanelRow::Inbox { id, .. } => Some(id),
                _ => None,
            })
        })
    }

    /// The machines that answered the last read, for a refresh of everything.
    pub fn answering_machines(&self) -> Vec<String> {
        self.listing.as_ref().map(Listing::answering_machines).unwrap_or_default()
    }

    pub fn title_of(&self, inbox: &str) -> Option<String> {
        self.listing.as_ref()?.inboxes.iter().find(|i| i.id == inbox).map(|i| i.title.clone())
    }

    pub fn inbox(&self, inbox: &str) -> Option<InboxEntry> {
        self.listing.as_ref()?.inboxes.iter().find(|i| i.id == inbox).cloned()
    }

    /// Every inbox to pick from, by name and id: its folders in its name, and its machine when more than one has inboxes.
    pub fn choices(&self) -> Vec<(String, String)> {
        self.listing.as_ref().map(inbox_choices).unwrap_or_default()
    }

    pub fn folder(&self, folder: &str) -> Option<FolderEntry> {
        self.listing.as_ref()?.folders.iter().find(|f| f.id == folder).cloned()
    }

    /// The menu of a row (`kind` "inbox" or "folder", its own id). A joined row's menu also has each folder it joins, by name, so
    /// no folder is out of reach while it shares a row.
    pub fn row_menu(&self, kind: &str, id: &str) -> Option<Vec<MenuRow>> {
        let chain = self.rows().into_iter().find_map(|row| match row {
            PanelRow::Folder { id: own, chain, .. } if kind == "folder" && own == id => Some(chain),
            PanelRow::Inbox { id: own, chain, .. } if kind == "inbox" && own == id => Some(chain),
            _ => None,
        });
        let chain: Vec<FolderEntry> = chain.unwrap_or_default().iter().filter_map(|(folder, _)| self.folder(folder)).collect();
        let (machine, mut rows) = match kind {
            "folder" => {
                let folder = self.folder(id)?;
                let folders = self.folders_on(&folder.machine);
                let mut own = if chain.is_empty() { folder_menu(&folder, &folders) } else { named_folder_menu(&folder, &folders) };
                if let Some(first) = own.first_mut() {
                    first.4 = false;
                }
                (folder.machine, own)
            }
            _ => {
                let inbox = self.inbox(id)?;
                let own = inbox_menu(&inbox, &self.folders_on(&inbox.machine));
                (inbox.machine, own)
            }
        };
        let folders = self.folders_on(&machine);
        for folder in chain.iter().rev() {
            rows.extend(named_folder_menu(folder, &folders));
        }
        Some(rows)
    }

    /// The folders of one machine, in the panel's order.
    pub fn folders_on(&self, machine: &str) -> Vec<FolderEntry> {
        let mut folders: Vec<FolderEntry> = self.listing.iter().flat_map(|l| l.folders.iter()).filter(|f| f.machine == machine).cloned().collect();
        folders.sort_by_key(|f| f.position);
        folders
    }

    /// The inboxes and the folders that sit right in `folder`, for the words of its delete confirm.
    pub fn contents_of(&self, folder: &str) -> (usize, usize) {
        let Some(listing) = &self.listing else { return (0, 0) };
        (listing.inboxes.iter().filter(|i| i.folder.as_deref() == Some(folder)).count(), listing.folders.iter().filter(|f| f.parent.as_deref() == Some(folder)).count())
    }

    /// The strip's lines: the machines that do not answer, or the whole call's failure when no machine answered.
    fn strip_lines(&self) -> Vec<String> {
        if let Some(error) = &self.error {
            return vec![ui::connection_strip::line("Inbox", error)];
        }
        self.listing.as_ref().map(Listing::strip_lines).unwrap_or_default()
    }

    /// Folds or opens a folder. The list changes at once and the daemon keeps the state; when it refuses, the daemon's list wins.
    fn set_collapsed(&mut self, folder: &str, collapsed: bool, cx: &mut Context<Self>) {
        let Some(entry) = self.listing.as_mut().and_then(|l| l.folders.iter_mut().find(|f| f.id == folder)) else { return };
        if entry.collapsed == collapsed {
            return;
        }
        entry.collapsed = collapsed;
        cx.notify();
        #[cfg(test)]
        self.folds_sent.push((folder.to_owned(), collapsed));
        if cfg!(test) {
            return;
        }
        let params = json!({ "folder": folder, "collapsed": collapsed });
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { daemon::call("inbox_folder.update", params) }).await;
            if result.is_err() {
                let _ = this.update(cx, |this, cx| this.load(cx));
            }
        })
        .detach();
    }

    /// Tracks the pointer over a row while a row is in hand. Only the row that holds the pointer sets the mark, and a row that does not hold it
    /// clears its own, so leaving a row takes the line away.
    fn hover_row(&mut self, target: &DropTarget, drag: &InboxDrag, bounds: Bounds<Pixels>, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        let next = bounds
            .contains(&pointer)
            .then(|| zone_at(target.zones(), f32::from(bounds.origin.y), f32::from(bounds.size.height), f32::from(pointer.y)))
            .filter(|zone| self.listing.as_ref().is_some_and(|l| target.plan(l, drag, *zone).is_some()));
        let mut hover = self.hover.borrow_mut();
        let now = hover.as_ref().filter(|(row, _)| *row == target.row).map(|(_, zone)| *zone);
        if now == next {
            return;
        }
        *hover = next.map(|zone| (target.row.clone(), zone));
        drop(hover);
        cx.notify();
    }

    /// A row dropped on `target`'s row: it lands where the line showed, at once here and then in the daemon. When the daemon refuses, its list wins.
    fn drop_on(&mut self, target: &DropTarget, drag: &InboxDrag, cx: &mut Context<Self>) {
        let hovered = self.hover.borrow_mut().take();
        cx.notify();
        let Some((_, zone)) = hovered.filter(|(row, _)| *row == target.row) else { return };
        let Some(listing) = self.listing.as_mut() else { return };
        let Some(mv) = target.plan(listing, drag, zone) else { return };
        listing.apply(&mv);
        let (op, params) = mv.call();
        #[cfg(test)]
        self.moves_sent.push((op.to_owned(), params.clone()));
        if cfg!(test) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { daemon::call(op, params) }).await;
            if result.is_err() {
                let _ = this.update(cx, |this, cx| this.load(cx));
            }
        })
        .detach();
    }

    /// Makes a row draggable (ui-design "Drag"): it is lifted in hand, the row under the pointer draws the line where the drop lands (a 2 px
    /// `drag` border above or below it, a 1 px one around a folder it goes into), and a drop moves it.
    /// The section the window draws this in, which takes the heights it reports.
    pub fn set_meter(&mut self, meter: SectionMeter) {
        self.meter = meter;
    }

    fn draggable(&self, row: Stateful<Div>, shown: &PanelRow, cx: &mut Context<Self>) -> Stateful<Div> {
        let (Some((kind, id)), Some(target)) = (shown.held(), shown.drop_target()) else { return row };
        let machine = match kind {
            DragKind::Inbox => self.listing.as_ref().and_then(|l| l.inboxes.iter().find(|i| i.id == id)).map(|i| i.machine.clone()),
            DragKind::Folder => self.listing.as_ref().and_then(|l| l.folders.iter().find(|f| f.id == id)).map(|f| f.machine.clone()),
        };
        let Some(machine) = machine else { return row };
        let drag = InboxDrag { kind, id, machine, label: shown.label().into(), width: None };
        let (anchors, anchor, held) = (self.anchors.clone(), format!("inbox-panel-drag-{}", target.row), self.hover.clone());
        let (over, line, moved, dropped) = (target.row.clone(), self.hover.clone(), target.clone(), target);
        row.child(self.anchors.track(anchor.clone()))
            .on_drag(drag, move |drag, _, _, cx| {
                held.borrow_mut().take();
                let width = anchors.bounds(&anchor).map(|b| b.size.width);
                cx.new(|_| InboxDrag { width, ..drag.clone() })
            })
            .on_drag_move(cx.listener(move |this, event: &DragMoveEvent<InboxDrag>, _, cx| {
                let drag = event.drag(cx).clone();
                this.hover_row(&moved, &drag, event.bounds, event.event.position, cx);
            }))
            .drag_over::<InboxDrag>(move |style, _, _, _| {
                let line_color = c(settings::DRAG);
                match line.borrow().as_ref().filter(|(row, _)| *row == over) {
                    Some((_, Zone::Before)) => style.border_t_2().border_color(line_color),
                    Some((_, Zone::After)) => style.border_b_2().border_color(line_color),
                    Some((_, Zone::Into)) => style.border_1().border_color(line_color),
                    None => style,
                }
            })
            .on_drop(cx.listener(move |this, drag: &InboxDrag, _, cx| this.drop_on(&dropped, drag, cx)))
    }

    /// Whether the folder's children show now; None when it has none to show.
    fn folder_open(&self, folder: &str) -> Option<bool> {
        self.rows().into_iter().find_map(|row| match row {
            PanelRow::Folder { id, open, .. } if id == folder => open,
            _ => None,
        })
    }

    fn rows(&self) -> Vec<PanelRow> {
        self.listing.as_ref().map(|l| rows(l, &self.filter)).unwrap_or_default()
    }

    /// The tree keys (ui-design "Tree"). With no cursor yet, the first key starts at the selected inbox.
    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.function || m.shift {
            return;
        }
        let Some(key) = ui::list_nav::nav_key(event.keystroke.key.as_str()) else { return };
        cx.stop_propagation();
        let rows = self.rows();
        let selected = self.selected.as_deref().and_then(|s| rows.iter().position(|r| matches!(r, PanelRow::Inbox { id, .. } if id == s)));
        let cursor = self.cursor.filter(|&c| c < rows.len()).or(selected);
        self.by_keyboard.key();
        match ui::list_nav::step(cursor, key, &rows, ui::list_nav::PAGE, ui::list_nav::Edge::Clamp) {
            ui::list_nav::Nav::Move(at) => {
                self.cursor = Some(at);
                self.scroll.scroll_to_item(at);
            }
            ui::list_nav::Nav::Activate(at) => {
                self.cursor = Some(at);
                if let Some(PanelRow::Inbox { id, .. }) = rows.get(at) {
                    self.selected = Some(id.clone());
                    cx.emit(PanelEvent::Open { inbox: id.clone() });
                }
            }
            ui::list_nav::Nav::Fold(at, open) => {
                self.cursor = Some(at);
                if let Some(PanelRow::Folder { id, .. }) = rows.get(at) {
                    self.set_collapsed(id, !open, cx);
                }
            }
            ui::list_nav::Nav::Stay => self.cursor = cursor,
        }
        cx.notify();
    }

    fn row(&self, row: PanelRow, cursor: bool, cx: &mut Context<Self>) -> AnyElement {
        let label = row.label();
        match &row {
            // The machine is a label over its tree, not a level of it (t-dalo9ohv).
            PanelRow::Machine { name, unreachable } => div()
                .flex_none()
                .px(z(16.0))
                .pt(z(10.0))
                .pb(z(4.0))
                .when(*unreachable, |d| d.opacity(tokens::fade::INACTIVE))
                .child(ui::section_label(machine_label(name).to_owned()))
                .into_any_element(),
            PanelRow::Folder { name, id, depth, open, tags, unread, .. } => {
                let selector = format!("inbox-panel-folder-{id}");
                let (menu, toggle) = (id.clone(), id.clone());
                let icon = ui::file_tree::for_folder(name, *open == Some(true));
                // Open, its inboxes show their own counts; folded, the folder stands in for them.
                let count = if *open == Some(false) { *unread } else { 0 };
                let el = ui::tree::FILES
                    .row(*depth, *open, ui::file_tree::row_icon(icon), label)
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .cursor_pointer()
                    .when(cursor, ui::keyboard_focus)
                    .when(!cursor, |d| d.hover(|s| s.bg(c("row_step"))))
                    .group(ROW)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(open) = this.folder_open(&toggle) {
                            this.set_collapsed(&toggle, open, cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(PanelEvent::Menu { kind: "folder", id: menu.clone(), anchor: None });
                        }),
                    )
                    .child(ui::hidden_on_hover(trailing(tags, count), ROW))
                    .child(self.more_button("folder", id.clone(), cx));
                self.draggable(el, &row, cx).into_any_element()
            }
            PanelRow::Inbox { id, unread, depth, tags, .. } => {
                let selected = self.selected.as_deref() == Some(id.as_str());
                let selector = format!("inbox-panel-row-{id}");
                let el = ui::tree::FILES
                    .row(*depth, None, ui::icon(ui::Icon::Inbox, ui::sidebar_icons::ROW_ICON, c("dim")), label)
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .cursor_pointer();
                let el = if selected {
                    ui::quiet_selection(el)
                } else if cursor {
                    ui::keyboard_focus(el)
                } else {
                    el.hover(|s| s.bg(c("row_step")))
                };
                let (open, menu) = (id.clone(), id.clone());
                let el = el
                    .group(ROW)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(open.clone());
                        cx.emit(PanelEvent::Open { inbox: open.clone() });
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(PanelEvent::Menu { kind: "inbox", id: menu.clone(), anchor: None });
                        }),
                    )
                    .child(ui::hidden_on_hover(trailing(tags, *unread), ROW))
                    .child(self.more_button("inbox", id.clone(), cx));
                self.draggable(el, &row, cx).into_any_element()
            }
        }
    }
}

/// A row's tag mark and unread count, which give way to its menu button on hover. No count shows at 0.
fn trailing(tags: &[String], unread: u64) -> Div {
    div().flex_none().flex().items_center().gap(z(6.0)).child(tag_slot(tags)).child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(ktrlr_card::unread_label(unread)))
}

impl InboxPanel {
    /// The row's menu button, in the trailing slot while the row is hovered. The same menu opens from a right-click.
    fn more_button(&self, kind: &'static str, id: String, cx: &mut Context<Self>) -> impl IntoElement {
        let anchors = self.anchors.clone();
        let anchor = format!("inbox-panel-more-{id}");
        ui::hover_only(
            div().absolute().right(z(8.0)).top_0().bottom_0().flex().items_center().child(
                ui::sidebar_icons::row_button(SharedString::from(anchor.clone()), ui::Icon::MoreVertical)
                    .child(self.anchors.track(anchor.clone()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(PanelEvent::Menu { kind, id: id.clone(), anchor: anchors.bounds(&anchor) });
                    })),
            ),
            ROW,
        )
    }
}

/// One line of a row's menu: label, icon name, command, its args, and whether a rule goes above it (`session_tree::items_menu`).
pub type MenuRow = (String, &'static str, &'static str, Value, bool);

/// The right-click and ⋮ menu of an inbox. Move to folder is there only when it has somewhere to go: the machine has a folder, or the inbox sits in one.
pub fn inbox_menu(inbox: &InboxEntry, folders: &[FolderEntry]) -> Vec<MenuRow> {
    let mut rows: Vec<MenuRow> = vec![("Edit...".to_owned(), "square-pen", "inbox.edit", json!({ "kind": "inbox", "id": inbox.id }), false)];
    if inbox.folder.is_some() || folders.iter().any(|f| f.machine == inbox.machine) {
        rows.push(("Move to folder...".to_owned(), "folder", "inbox.move", json!({ "inbox": inbox.id }), false));
    }
    rows.push(("Delete inbox".to_owned(), "x", "inbox.delete", json!({ "inbox": inbox.id }), true));
    rows
}

fn inbox_choices(listing: &Listing) -> Vec<(String, String)> {
    let mut machines: Vec<&str> = listing.machines.iter().map(|m| m.name.as_str()).collect();
    machines.extend(listing.inboxes.iter().map(|i| i.machine.as_str()).filter(|m| !listing.machines.iter().any(|known| known.name == *m)));
    let mut seen = std::collections::HashSet::new();
    machines.retain(|m| seen.insert(*m) && listing.inboxes.iter().any(|i| i.machine == *m));
    let many = machines.len() > 1;
    let mut choices = Vec::new();
    for machine in machines {
        let containers = in_tree_order(&listing.folders, machine).into_iter().map(|f| Some(f.id.as_str())).chain([None]);
        for container in containers {
            for id in sibling_ids(listing, DragKind::Inbox, machine, container) {
                let Some(inbox) = listing.inboxes.iter().find(|i| i.id == id) else { continue };
                let path = container.map(|f| format!("{} / ", folder_path(&listing.folders, f))).unwrap_or_default();
                let on = if many { format!(" ({})", crate::new_session::machine_label(machine)) } else { String::new() };
                choices.push((format!("{path}{}{on}", inbox.title), id));
            }
        }
    }
    choices
}

/// The folders an inbox can move to, each named by its path, then No folder while it sits in one. The folder it is in is no choice.
pub fn folder_choices(inbox: &InboxEntry, folders: &[FolderEntry]) -> Vec<MenuRow> {
    let mut rows: Vec<MenuRow> = in_tree_order(folders, &inbox.machine)
        .into_iter()
        .filter(|f| inbox.folder.as_deref() != Some(f.id.as_str()))
        .map(|f| (folder_path(folders, &f.id), "folder", "inbox.move", json!({ "inbox": inbox.id, "folder": f.id }), false))
        .collect();
    if inbox.folder.is_some() {
        rows.push(("No folder".to_owned(), "x", "inbox.move", json!({ "inbox": inbox.id, "folder": "" }), !rows.is_empty()));
    }
    rows
}

/// The folders `folder` can move into: every folder of its machine but itself, the folders inside it and the one it is in, then
/// Top level while it sits in one.
pub fn folder_move_choices(folder: &FolderEntry, folders: &[FolderEntry]) -> Vec<MenuRow> {
    let mut rows: Vec<MenuRow> = in_tree_order(folders, &folder.machine)
        .into_iter()
        .filter(|f| folder.parent.as_deref() != Some(f.id.as_str()) && !is_within(folders, &f.id, &folder.id))
        .map(|f| (folder_path(folders, &f.id), "folder", "inbox_folder.move", json!({ "folder": folder.id, "parent": f.id }), false))
        .collect();
    if folder.parent.is_some() {
        rows.push(("Top level".to_owned(), "x", "inbox_folder.move", json!({ "folder": folder.id, "parent": "" }), !rows.is_empty()));
    }
    rows
}

pub fn folder_menu(folder: &FolderEntry, folders: &[FolderEntry]) -> Vec<MenuRow> {
    let mut rows: Vec<MenuRow> = vec![
        ("Edit...".to_owned(), "square-pen", "inbox.edit", json!({ "kind": "folder", "id": folder.id }), false),
        ("New folder inside...".to_owned(), "folder", "inbox_folder.new", json!({ "parent": folder.id }), false),
    ];
    if !folder_move_choices(folder, folders).is_empty() {
        rows.push(("Move to folder...".to_owned(), "folder", "inbox_folder.move", json!({ "folder": folder.id }), false));
    }
    rows.push(("Delete folder".to_owned(), "x", "inbox_folder.delete", json!({ "folder": folder.id }), true));
    rows
}

/// A folder's menu with its name in every line, for a row that stands for more than one folder.
fn named_folder_menu(folder: &FolderEntry, folders: &[FolderEntry]) -> Vec<MenuRow> {
    let name = &folder.name;
    folder_menu(folder, folders)
        .into_iter()
        .enumerate()
        .map(|(at, (label, icon, command, args, rule))| {
            let label = match command {
                "inbox.edit" => format!("Edit {name}..."),
                "inbox_folder.new" => format!("New folder in {name}..."),
                "inbox_folder.move" => format!("Move {name} to folder..."),
                "inbox_folder.delete" => format!("Delete {name}"),
                _ => label,
            };
            (label, icon, command, args, rule || at == 0)
        })
        .collect()
}

/// Whether `id` is `ancestor` or sits somewhere inside it. A loop in the rows ends the walk.
fn is_within(folders: &[FolderEntry], id: &str, ancestor: &str) -> bool {
    let mut at = Some(id);
    for _ in 0..=folders.len() {
        match at {
            Some(id) if id == ancestor => return true,
            Some(id) => at = folders.iter().find(|f| f.id == id).and_then(|f| f.parent.as_deref()),
            None => return false,
        }
    }
    false
}

/// A folder's name with the names of the folders around it: `Work / PRs`.
pub fn folder_path(folders: &[FolderEntry], id: &str) -> String {
    let mut names = Vec::new();
    let mut at = folders.iter().find(|f| f.id == id);
    while let Some(folder) = at {
        if names.len() > folders.len() {
            break;
        }
        names.push(folder.name.as_str());
        at = folder.parent.as_deref().and_then(|p| folders.iter().find(|f| f.id == p));
    }
    names.reverse();
    names.join(" / ")
}

/// One machine's folders top to bottom as the panel lists them, parents before their children: the ones a joined row stands for and
/// the ones inside a folded folder too.
fn in_tree_order<'a>(folders: &'a [FolderEntry], machine: &str) -> Vec<&'a FolderEntry> {
    let open = |f: &FolderEntry| FolderEntry { collapsed: false, ..f.clone() };
    let listing = Listing { folders: folders.iter().filter(|f| f.machine == machine).map(open).collect(), ..Listing::default() };
    rows(&listing, &Filter::default())
        .into_iter()
        .flat_map(|row| match row {
            PanelRow::Folder { id, chain, .. } => chain.into_iter().map(|(id, _)| id).chain([id]).collect(),
            _ => Vec::new(),
        })
        .filter_map(|id| folders.iter().find(|f| f.id == id))
        .collect()
}

/// The tag glyph's slot, as a session row has it: it keeps its width while the item has no tags, so a row does not shift when the first one is added.
pub(crate) fn tag_slot(tags: &[String]) -> impl IntoElement {
    let mark = crate::session_tags::tag_mark(tags);
    div()
        .id("inbox-panel-tags")
        .flex_none()
        .size(z(ui::sidebar_icons::ROW_ICON))
        .opacity(if mark.shown { 1.0 } else { 0.0 })
        .when_some(mark.tooltip, |d, text| d.tooltip(move |_, cx| cx.new(|_| ui::Tip(text.clone().into())).into()))
        .child(svg().data(TAG).size(z(ui::sidebar_icons::ROW_ICON)).flex_none().text_color(c("dim")))
}

impl Render for InboxPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows();
        let filtered_out = self.listing.is_some() && !self.filter.is_empty() && !rows.iter().any(|r| matches!(r, PanelRow::Inbox { .. }));
        let empty = if filtered_out {
            Some("No inbox matches the filter.")
        } else {
            self.listing
                .as_ref()
                .is_some_and(|l| l.folders.is_empty() && l.inboxes.is_empty() && l.strip_lines().is_empty())
                .then_some("No inboxes yet. Make one with ktrl inbox create, then deliver to it from a workflow.")
        };
        let stale = self.error.is_some();
        let lines = self.strip_lines();
        let cursor = self.cursor.filter(|_| self.by_keyboard.shows() && self.focus.contains_focused(window, cx));
        let rows: Vec<AnyElement> = rows.into_iter().enumerate().map(|(i, r)| self.row(r, cursor == Some(i), cx)).collect();
        div()
            .id("inbox-panel")
            .track_focus(&self.focus)
            .key_context("InboxPanel")
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.key(event, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.by_keyboard.pointer();
                    this.focus.focus(window, cx);
                    cx.notify();
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .child(self.meter.measure(SectionPart::Note, div().when_some(empty, |d, t| d.child(ui::empty_hint(t).debug_selector(|| "inbox-panel-empty".into())))))
            .child(
                div()
                    .id("inbox-panel-rows")
                    .track_scroll(&self.scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(z(if empty.is_some() { tokens::size::SECTION_HINT_END } else { tokens::size::SECTION_ROWS_END }))
                    .when(stale, |d| d.opacity(tokens::fade::INACTIVE))
                    .children(rows)
                    .children(self.meter.rows_marks()),
            )
            .child(self.meter.measure(SectionPart::Foot, div().children(ui::connection_strip::strip("inbox-panel-error", lines))))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it re-exports gpui's own `test` attribute, which makes `#[test]` expand into itself.
    use super::{DragKind, FolderEntry, InboxDrag, InboxEntry, InboxPanel, Listing, MachineEntry, Move, PanelRow, Zone, drop_plan, rows, zone_at};
    use crate::sessions::filter::Filter;
    use serde_json::Value;

    fn inbox(machine: &str, id: &str, title: &str, folder: Option<&str>, unread: u64, position: i64) -> InboxEntry {
        InboxEntry {
            id: format!("{machine}/{id}"),
            machine: machine.into(),
            title: title.into(),
            folder: folder.map(|f| format!("{machine}/{f}")),
            position,
            unread,
            tags: Vec::new(),
            folder_tags: Vec::new(),
        }
    }

    fn folder(machine: &str, id: &str, name: &str, position: i64) -> FolderEntry {
        FolderEntry { id: format!("{machine}/{id}"), machine: machine.into(), name: name.into(), parent: None, position, collapsed: false, tags: Vec::new() }
    }

    fn inside(mut entry: FolderEntry, parent: &str) -> FolderEntry {
        entry.parent = Some(format!("{}/{parent}", entry.machine));
        entry
    }

    /// local: Work > (PRs > Bots), Later; an inbox in Bots and one in Work.
    fn nested() -> Listing {
        Listing {
            machines: vec![machine("local", "connected", None)],
            inboxes: vec![inbox("local", "in-bot", "Renovate", Some("fo-bots"), 1, 0), inbox("local", "in-work", "Work mail", Some("fo-work"), 0, 0)],
            folders: vec![
                inside(folder("local", "fo-bots", "Bots", 0), "fo-prs"),
                folder("local", "fo-work", "Work", 1),
                inside(folder("local", "fo-prs", "PRs", 2), "fo-work"),
                folder("local", "fo-later", "Later", 3),
            ],
        }
    }

    fn tagged(mut entry: InboxEntry, own: &[&str], folder: &[&str]) -> InboxEntry {
        entry.tags = own.iter().map(|t| (*t).to_owned()).collect();
        entry.folder_tags = folder.iter().map(|t| (*t).to_owned()).collect();
        entry
    }

    fn machine(name: &str, state: &str, error: Option<&str>) -> MachineEntry {
        MachineEntry { name: name.into(), state: state.into(), error: error.map(str::to_owned) }
    }

    fn listing() -> Listing {
        Listing {
            machines: vec![machine("local", "connected", None), machine("box", "connected", None), machine("gone", "offline", Some("ssh timed out"))],
            inboxes: vec![
                inbox("local", "in-review", "Review me", Some("fo-prs"), 3, 2),
                inbox("local", "in-mine", "Mine", None, 0, 0),
                inbox("local", "in-team", "Team", Some("fo-prs"), 120, 1),
                inbox("box", "in-mine", "Mine", None, 4, 0),
            ],
            folders: vec![folder("local", "fo-prs", "Pull requests", 0), folder("local", "fo-empty", "Later", 1)],
        }
    }

    fn at(row: &PanelRow) -> String {
        match row {
            PanelRow::Machine { name, .. } => format!("machine {name}"),
            PanelRow::Folder { depth, .. } => format!("{depth} folder {}", row.label()),
            PanelRow::Inbox { id, depth, chain, .. } if !chain.is_empty() => format!("{depth} {id} as {}", row.label()),
            PanelRow::Inbox { id, depth, .. } => format!("{depth} {id}"),
        }
    }

    #[test]
    fn the_daemons_list_reads_into_entries() {
        // Raw JSON: a json! literal this deep passes the macro recursion limit of the test harness.
        let reply: Value = serde_json::from_str(r#"{"machines": [{"name": "local", "state": "connected"}, {"name": "box", "state": "offline", "error": "down"}], "inboxes": [{"id": "local/in-a", "machine": "local", "title": "", "folder": null, "position": 3, "unread": 2}], "folders": []}"#).unwrap();
        let listing = Listing::from_reply(&reply);
        assert_eq!(listing.machines, [machine("local", "connected", None), machine("box", "offline", Some("down"))]);
        assert_eq!(listing.inboxes, [inbox("local", "in-a", "local/in-a", None, 2, 3)], "an inbox with no title shows its id");
        assert!(listing.folders.is_empty());
        assert_eq!(listing.answering_machines(), ["local"], "a refresh of everything asks only the machines that answer");
    }

    #[test]
    fn the_panel_lists_each_machine_then_its_loose_inboxes_then_its_folders() {
        let shown: Vec<String> = rows(&listing(), &Filter::default()).iter().map(at).collect();
        assert_eq!(
            shown,
            ["machine local", "0 local/in-mine", "0 folder Pull requests", "1 local/in-team", "1 local/in-review", "0 folder Later", "machine box", "0 box/in-mine", "machine gone"],
            "no workflow headings, position order, and an empty folder still shows"
        );
    }

    #[test]
    fn an_inbox_whose_folder_is_gone_shows_with_the_loose_ones() {
        let mut l = listing();
        l.folders.clear();
        let shown: Vec<String> = rows(&l, &Filter::default()).iter().map(at).collect();
        assert_eq!(&shown[..4], ["machine local", "0 local/in-mine", "0 local/in-team", "0 local/in-review"]);
    }

    #[test]
    fn tags_and_folders_read_from_the_list() {
        let reply: Value = serde_json::from_str(r#"{"machines": [], "inboxes": [{"id": "local/in-a", "machine": "local", "title": "A", "folder": "local/fo-prs", "position": 0, "unread": 0, "tags": ["work"], "folder_tags": ["Work", "mail"]}], "folders": [{"id": "local/fo-prs", "machine": "local", "name": "PRs", "position": 0, "tags": ["Work", "mail"]}]}"#).unwrap();
        let listing = Listing::from_reply(&reply);
        assert_eq!(listing.inboxes[0].all_tags(), ["work", "mail"], "its own tags, then its folder's that it does not repeat");
        assert_eq!(
            listing.folders,
            [FolderEntry { id: "local/fo-prs".into(), machine: "local".into(), name: "PRs".into(), parent: None, position: 0, collapsed: false, tags: vec!["Work".into(), "mail".into()] }]
        );
        assert_eq!(listing.known_tags(), ["work", "mail"]);
        let shown = rows(&listing, &Filter::default());
        assert!(matches!(&shown[..], [PanelRow::Inbox { tags, depth: 0, chain, .. }] if tags == &["work", "mail"] && chain[0].0 == "local/fo-prs"), "{shown:?}");
    }

    #[test]
    fn the_filter_keeps_the_inboxes_it_matches_and_drops_headings_with_none_left() {
        let mut l = listing();
        l.inboxes[0] = tagged(l.inboxes[0].clone(), &[], &["work"]);
        l.inboxes[3] = tagged(l.inboxes[3].clone(), &["work"], &[]);
        l.folders[0].tags = vec!["work".into()];
        let shown = |q: &str| rows(&l, &Filter::parse(q)).iter().map(at).collect::<Vec<_>>();
        assert_eq!(
            shown("tag:work machine:local"),
            ["0 local/in-review as Pull requests / Review me"],
            "a folder's tag reaches its inboxes; Mine, Team and the empty folder drop, and the folder left with one inbox joins it"
        );
        assert_eq!(shown("tag:work kind:inbox"), ["machine local", "0 local/in-review as Pull requests / Review me", "machine box", "0 box/in-mine", "machine gone"]);
        assert_eq!(shown("tag:work machine:box"), ["0 box/in-mine"]);
        assert!(shown("tag:nothing").is_empty(), "with no rows a machine label says nothing: the strip names the machine that does not answer");
        assert!(shown("kind:session").is_empty(), "a filter that leaves out the inbox kind hides every heading, problems too");
        assert_eq!(shown("review"), ["0 local/in-review as Pull requests / Review me"], "words match titles");
    }

    /// Reads of the inboxes run side by side, so an older one can answer last. It holds the counts from before a change, so it
    /// is dropped (t-hql4c3a6: a new inbox showed 3 unread of its 4 cards until the next change).
    #[gpui::test]
    fn an_older_read_that_answers_last_does_not_bring_back_old_counts(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let counted = |unread: u64| {
            Listing::from_reply(
                &serde_json::json!({"machines": [], "inboxes": [{"id": "local/in-a", "machine": "local", "title": "A", "folder": null, "position": 0, "unread": unread}], "folders": []}),
            )
        };
        let (panel, visual) = cx.add_window_view(|_, cx| InboxPanel::new(cx));
        panel.update(visual, |p, cx| {
            p.apply_read(2, Ok(counted(4)), cx);
            p.apply_read(1, Ok(counted(3)), cx);
            assert_eq!(p.total_unread(), 4, "the newer read's count stays");
            p.apply_read(3, Ok(counted(2)), cx);
            assert_eq!(p.total_unread(), 2);
        });
    }

    #[test]
    fn the_heading_counts_only_the_unread_items_the_filter_shows() {
        let l = listing();
        assert_eq!(l.total_unread(&Filter::parse("machine:box")), 4);
        assert_eq!(l.total_unread(&Filter::parse("team")), 120);
        assert_eq!(l.total_unread(&Filter::default()), 127);
        assert_eq!(Listing::default().total_unread(&Filter::default()), 0);
    }

    /// t-ot2x2ch6: under a one-machine scope only that machine's inboxes list, with no machine label, and the strip
    /// names only that machine.
    #[test]
    fn a_one_machine_scope_lists_that_machine_alone_without_its_label() {
        let scoped = Filter::default().within(crate::machine_scope::Scope(Some("local".into())));
        let shown = rows(&listing(), &scoped);
        assert!(shown.iter().all(|r| !matches!(r, PanelRow::Machine { .. })), "no machine label");
        assert!(shown.iter().all(|r| !matches!(r, PanelRow::Inbox { id, .. } if !id.starts_with("local/"))), "only this computer's inboxes");
        assert!(!shown.is_empty());
        crate::machine_scope::set(Some("local"));
        assert!(listing().strip_lines().is_empty(), "another machine's problem is not this scope's");
        crate::machine_scope::set(None);
        assert!(!listing().strip_lines().is_empty());
    }

    #[test]
    fn only_the_machine_that_does_not_answer_says_so() {
        let unreachable: Vec<bool> = rows(&listing(), &Filter::default()).into_iter().filter_map(|r| if let PanelRow::Machine { unreachable, .. } = r { Some(unreachable) } else { None }).collect();
        assert_eq!(unreachable, [false, false, true], "the heading carries no error text, only that it is down");
        assert_eq!(listing().strip_lines(), ["Couldn't connect to gone: ssh timed out"], "the strip names the machine that does not answer");
        assert_eq!(machine("box", "offline", None).problem().as_deref(), Some("offline"));
        assert_eq!(machine("local", "connected", None).problem(), None);
    }

    fn commands(rows: &[super::MenuRow]) -> Vec<(&str, &str)> {
        rows.iter().map(|(label, _, command, _, _)| (label.as_str(), *command)).collect()
    }

    #[test]
    fn an_inbox_menu_has_edit_move_and_delete() {
        let l = listing();
        let review = &l.inboxes[0];
        let rows = super::inbox_menu(review, &l.folders);
        assert_eq!(commands(&rows), [("Edit...", "inbox.edit"), ("Move to folder...", "inbox.move"), ("Delete inbox", "inbox.delete")]);
        assert_eq!(rows[0].3, serde_json::json!({ "kind": "inbox", "id": "local/in-review" }), "one Edit entry for the name and the tags");
        assert!(rows[2].4, "Delete sits under a rule");
    }

    #[test]
    fn move_to_folder_shows_only_where_there_is_somewhere_to_go() {
        let l = listing();
        let loose = &l.inboxes[1];
        assert!(commands(&super::inbox_menu(loose, &l.folders)).iter().any(|(_, c)| *c == "inbox.move"), "its machine has folders");
        assert!(!commands(&super::inbox_menu(loose, &[])).iter().any(|(_, c)| *c == "inbox.move"), "no folders and not in one: nothing to move to");
        let elsewhere = &l.inboxes[3];
        assert!(!commands(&super::inbox_menu(elsewhere, &l.folders)).iter().any(|(_, c)| *c == "inbox.move"), "the folders are another machine's");
        let kept = InboxEntry { folder: Some("local/fo-gone".into()), ..loose.clone() };
        assert!(commands(&super::inbox_menu(&kept, &[])).iter().any(|(_, c)| *c == "inbox.move"), "an inbox in a folder can always leave it");
    }

    #[test]
    fn the_folder_choices_are_the_machines_other_folders_and_no_folder_only_when_in_one() {
        let l = listing();
        let names = |inbox: &InboxEntry| super::folder_choices(inbox, &l.folders).iter().map(|r| (r.0.clone(), r.3["folder"].clone())).collect::<Vec<_>>();
        assert_eq!(names(&l.inboxes[1]), [("Pull requests".to_owned(), serde_json::json!("local/fo-prs")), ("Later".to_owned(), serde_json::json!("local/fo-empty"))]);
        assert_eq!(names(&l.inboxes[0]), [("Later".to_owned(), serde_json::json!("local/fo-empty")), ("No folder".to_owned(), serde_json::json!(""))], "not the folder it is in");
        assert!(names(&l.inboxes[3]).is_empty(), "box has no folder");
    }

    #[test]
    fn a_folder_menu_has_edit_new_folder_inside_move_and_delete() {
        let l = listing();
        let rows = super::folder_menu(&l.folders[0], &l.folders);
        assert_eq!(commands(&rows), [("Edit...", "inbox.edit"), ("New folder inside...", "inbox_folder.new"), ("Move to folder...", "inbox_folder.move"), ("Delete folder", "inbox_folder.delete")]);
        assert_eq!(rows[0].3, serde_json::json!({ "kind": "folder", "id": "local/fo-prs" }));
        assert_eq!(rows[1].3, serde_json::json!({ "parent": "local/fo-prs" }));
        let alone = &l.folders[..1];
        assert!(!commands(&super::folder_menu(&alone[0], alone)).iter().any(|(_, c)| *c == "inbox_folder.move"), "a lone top folder has nowhere to go");
    }

    #[test]
    fn nested_folders_list_their_inboxes_then_their_folders_one_level_deeper() {
        let shown: Vec<String> = rows(&nested(), &Filter::default()).iter().map(at).collect();
        assert_eq!(shown, ["0 folder Work", "1 local/in-work", "1 local/in-bot as PRs / Bots / Renovate", "0 folder Later"]);
    }

    #[test]
    fn a_filter_keeps_the_folders_on_the_way_to_a_matching_inbox() {
        let filter = Filter::parse("Renovate");
        let shown: Vec<String> = rows(&nested(), &filter).iter().map(at).collect();
        assert_eq!(shown, ["0 local/in-bot as Work / PRs / Bots / Renovate"], "the folders on the way join the match's row");
    }

    #[test]
    fn a_folder_whose_parent_is_gone_shows_at_the_top_and_a_loop_does_not_hang() {
        let mut l = nested();
        l.folders.retain(|f| f.name != "PRs");
        let shown: Vec<String> = rows(&l, &Filter::default()).iter().map(at).collect();
        assert_eq!(shown, ["0 local/in-bot as Bots / Renovate", "0 local/in-work as Work / Work mail", "0 folder Later"]);
        let mut l = nested();
        l.folders[1].parent = Some("local/fo-bots".into());
        let shown: Vec<String> = rows(&l, &Filter::default()).iter().map(at).collect();
        assert!(!shown.iter().any(|r| r.contains("Work")), "a loop has no way in from the top: {shown:?}");
    }

    #[test]
    fn a_folder_moves_into_any_folder_but_itself_its_own_and_where_it_is() {
        let l = nested();
        let choices = |id: &str| {
            let folder = l.folders.iter().find(|f| f.id == id).unwrap();
            super::folder_move_choices(folder, &l.folders).iter().map(|r| (r.0.clone(), r.3["parent"].clone())).collect::<Vec<_>>()
        };
        assert_eq!(choices("local/fo-work"), [("Later".to_owned(), serde_json::json!("local/fo-later"))], "not into PRs or Bots, which sit inside it");
        assert_eq!(
            choices("local/fo-bots"),
            [("Work".to_owned(), serde_json::json!("local/fo-work")), ("Later".to_owned(), serde_json::json!("local/fo-later")), ("Top level".to_owned(), serde_json::json!(""))],
            "not PRs, where it already is"
        );
    }

    #[test]
    fn an_inbox_picks_a_nested_folder_by_its_path() {
        let l = nested();
        let names: Vec<String> = super::folder_choices(&l.inboxes[1], &l.folders).into_iter().map(|r| r.0).collect();
        assert_eq!(names, ["Work / PRs", "Work / PRs / Bots", "Later", "No folder"], "the folders a joined row stands for are choices too");
        let mut l = nested();
        folded(&mut l, "local/fo-work");
        let names: Vec<String> = super::folder_choices(&l.inboxes[1], &l.folders).into_iter().map(|r| r.0).collect();
        assert_eq!(names, ["Work / PRs", "Work / PRs / Bots", "Later", "No folder"], "and the ones inside a folded folder");
    }

    #[test]
    fn this_machines_ids_come_back_bare_and_the_panel_keeps_them_qualified() {
        // `daemon::call` strips `local/` from every `id`, but a row's `folder` keeps it.
        let reply: Value = serde_json::from_str(r#"{"machines": [], "inboxes": [{"id": "in-a", "machine": "local", "title": "A", "folder": "local/fo-1", "position": 0, "unread": 0}, {"id": "box/in-b", "machine": "box", "title": "B", "folder": "fo-2", "position": 0, "unread": 0}], "folders": [{"id": "fo-1", "machine": "local", "name": "One", "position": 0}]}"#).unwrap();
        let l = Listing::from_reply(&reply);
        assert_eq!((l.inboxes[0].id.as_str(), l.inboxes[0].folder.as_deref()), ("local/in-a", Some("local/fo-1")));
        assert_eq!((l.inboxes[1].id.as_str(), l.inboxes[1].folder.as_deref()), ("box/in-b", Some("box/fo-2")));
        assert_eq!(l.folders[0].id, "local/fo-1");
        let shown: Vec<String> = rows(&l, &Filter::default()).iter().map(at).collect();
        assert_eq!(&shown[..2], ["machine local", "0 local/in-a as One / A"], "the inbox is found under its folder");
    }

    fn folded(listing: &mut Listing, folder: &str) {
        listing.folders.iter_mut().find(|f| f.id == folder).unwrap().collapsed = true;
    }

    fn shown(listing: &Listing, filter: &Filter) -> Vec<String> {
        rows(listing, filter).iter().map(at).collect()
    }

    #[test]
    fn a_filter_that_hides_no_inbox_keeps_folds_and_empty_folders() {
        let mut l = nested();
        folded(&mut l, "local/fo-work");
        l.folders.push(folder("local", "fo-empty", "Empty", 9));
        let kind = Filter::parse("kind:inbox");
        assert_eq!(shown(&l, &kind), shown(&l, &Filter::default()), "the Inbox view's own kind:inbox narrows nothing");
        assert!(shown(&l, &kind).contains(&"0 folder Empty".to_owned()));
    }

    #[test]
    fn a_collapsed_folder_hides_what_is_under_it_and_a_filter_shows_it_again() {
        let mut l = nested();
        folded(&mut l, "local/fo-work");
        assert_eq!(shown(&l, &Filter::default()), ["0 folder Work", "0 folder Later"]);
        let open_of = |l: &Listing, name: &str| {
            rows(l, &Filter::default()).into_iter().find_map(|r| match r {
                PanelRow::Folder { name: n, open, .. } if n == name => Some(open),
                _ => None,
            })
        };
        assert_eq!((open_of(&l, "Work"), open_of(&l, "Later")), (Some(Some(false)), Some(None)), "an empty folder has nothing to fold");
        let mut l = nested();
        l.inboxes[0].tags = vec!["bot".into()];
        folded(&mut l, "local/fo-work");
        let filter = Filter::parse("tag:bot");
        assert_eq!(shown(&l, &filter), ["0 local/in-bot as Work / PRs / Bots / Renovate"], "a filter shows every match");
        l.inboxes[1].tags = vec!["bot".into()];
        l.inboxes.push(inbox("local", "in-other", "Other", None, 0, 9));
        let open = rows(&l, &filter).into_iter().find_map(|r| match r {
            PanelRow::Folder { name, open, .. } if name == "Work" => open,
            _ => None,
        });
        assert_eq!(open, Some(true), "the folder draws open while the filter shows its matches");
    }

    #[test]
    fn the_daemons_list_carries_a_folders_collapsed_flag() {
        let reply: Value = serde_json::from_str(r#"{"machines": [], "inboxes": [], "folders": [{"id": "fo-1", "machine": "local", "name": "One", "position": 0, "collapsed": true}, {"id": "fo-2", "machine": "local", "name": "Two", "position": 1}]}"#).unwrap();
        let l = Listing::from_reply(&reply);
        assert_eq!((l.folders[0].collapsed, l.folders[1].collapsed), (true, false));
    }

    #[gpui::test]
    fn left_folds_an_open_folder_right_opens_it_and_right_again_enters(cx: &mut gpui::TestAppContext) {
        use gpui::Focusable as _;
        cx.update(ktrlr_shell::init);
        let (panel, visual) = cx.add_window_view(|_, cx| InboxPanel::new(cx));
        panel.update(visual, |p, cx| p.apply(Ok(listing()), cx));
        visual.update(|window, cx| {
            panel.read(cx).focus_handle(cx).focus(window, cx);
            window.draw(cx).clear(cx);
        });
        // Rows: machine local, Mine, folder Pull requests, Team, Review me, folder Later, ...
        let state = |visual: &mut gpui::VisualTestContext| panel.read_with(visual, |p, _| (p.cursor, p.rows().len(), p.folds_sent.clone()));
        visual.simulate_keystrokes("down down");
        assert_eq!(state(visual).0, Some(2));
        visual.simulate_keystrokes("left");
        assert_eq!(state(visual), (Some(2), 7, vec![("local/fo-prs".to_owned(), true)]), "Left folds the open folder and the cursor stays");
        visual.simulate_keystrokes("right");
        assert_eq!(state(visual), (Some(2), 9, vec![("local/fo-prs".to_owned(), true), ("local/fo-prs".to_owned(), false)]), "Right opens it");
        visual.simulate_keystrokes("right");
        assert_eq!(state(visual).0, Some(3), "Right again enters it");
    }

    #[gpui::test]
    fn a_click_on_a_folder_row_folds_and_opens_it(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (panel, visual) = cx.add_window_view(|_, cx| InboxPanel::new(cx));
        panel.update(visual, |p, cx| p.apply(Ok(listing()), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let folder = visual.debug_bounds("inbox-panel-folder-local/fo-prs").unwrap();
        visual.simulate_click(folder.center(), gpui::Modifiers::none());
        assert_eq!(panel.read_with(visual, |p, _| (p.rows().len(), p.folds_sent.clone())), (7, vec![("local/fo-prs".to_owned(), true)]));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-panel-row-local/in-team").is_none(), "the folded folder's inboxes are gone");
        let folder = visual.debug_bounds("inbox-panel-folder-local/fo-prs").unwrap();
        visual.simulate_click(folder.center(), gpui::Modifiers::none());
        assert_eq!(panel.read_with(visual, |p, _| p.rows().len()), 9);
        let empty = visual.debug_bounds("inbox-panel-folder-local/fo-empty").unwrap();
        visual.simulate_click(empty.center(), gpui::Modifiers::none());
        assert_eq!(panel.read_with(visual, |p, _| p.folds_sent.len()), 2, "a folder with nothing inside does not fold");
    }

    #[gpui::test]
    fn a_failed_read_says_so_and_keeps_the_last_list(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (panel, visual) = cx.add_window_view(|_, cx| InboxPanel::new(cx));
        let mut healthy = listing();
        healthy.machines.pop();
        panel.update(visual, |p, cx| p.apply(Ok(healthy), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-panel-row-local/in-mine").is_some());
        assert!(visual.debug_bounds("inbox-panel-row-box/in-mine").is_some());
        assert!(visual.debug_bounds("inbox-panel-error").is_none());
        panel.update(visual, |p, cx| p.apply(Err("connection refused".into()), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("inbox-panel-error").is_some(), "the message shows");
        assert!(visual.debug_bounds("inbox-panel-row-local/in-mine").is_some(), "the last list stays");
        panel.update(visual, |p, _| assert!(p.read_again(), "a failed read tries again on the next news"));
        panel.read_with(visual, |p, _| {
            assert_eq!(p.strip_lines(), ["Couldn't connect to Inbox: connection refused"]);
            assert_eq!(p.default_inbox().as_deref(), Some("local/in-mine"), "the first inbox in the panel's order");
        });
    }

    /// t-4j1svdup: the list takes the keyboard on an inbox-only page, so it moves by the tree keys and Enter opens.
    #[gpui::test]
    fn the_list_moves_by_the_tree_keys_and_enter_opens_the_inbox(cx: &mut gpui::TestAppContext) {
        use gpui::Focusable as _;
        cx.update(ktrlr_shell::init);
        let (panel, visual) = cx.add_window_view(|_, cx| InboxPanel::new(cx));
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let seen = opened.clone();
        let _sub = visual.update(|_, cx| {
            cx.subscribe(&panel, move |_, event: &super::PanelEvent, _| {
                if let super::PanelEvent::Open { inbox } = event {
                    seen.borrow_mut().push(inbox.clone());
                }
            })
        });
        panel.update(visual, |p, cx| p.apply(Ok(listing()), cx));
        visual.update(|window, cx| {
            panel.read(cx).focus_handle(cx).focus(window, cx);
            window.draw(cx).clear(cx);
        });
        // Rows: machine local, Mine, folder Pull requests, Team, Review me, folder Later, machine box, box Mine, machine gone.
        let cursor = |visual: &mut gpui::VisualTestContext| panel.read_with(visual, |p, _| p.cursor);
        visual.simulate_keystrokes("down");
        assert_eq!(cursor(visual), Some(1), "the first key lands on the first row the cursor may take, past the machine label");
        visual.simulate_keystrokes("down down");
        assert_eq!(cursor(visual), Some(3));
        visual.simulate_keystrokes("enter");
        assert_eq!(*opened.borrow(), ["local/in-team"]);
        assert_eq!(panel.read_with(visual, |p, _| p.selected.clone()).as_deref(), Some("local/in-team"));
        visual.simulate_keystrokes("left");
        assert_eq!(cursor(visual), Some(2), "Left goes to the folder");
        visual.simulate_keystrokes("end");
        assert_eq!(cursor(visual), Some(7), "End skips the last machine label");
        visual.simulate_keystrokes("down");
        assert_eq!(cursor(visual), Some(7), "the cursor stops at the end");
    }

    /// local: Work (a, b, c, Inner), Later, and the loose `top`; box: its own inbox and folder.
    fn sortable() -> Listing {
        Listing {
            machines: vec![machine("local", "connected", None), machine("box", "connected", None)],
            inboxes: vec![
                inbox("local", "in-top", "Top", None, 0, 0),
                inbox("local", "in-a", "A", Some("fo-work"), 0, 0),
                inbox("local", "in-b", "B", Some("fo-work"), 0, 1),
                inbox("local", "in-c", "C", Some("fo-work"), 0, 2),
                inbox("box", "in-box", "Box", None, 0, 0),
            ],
            folders: vec![
                folder("local", "fo-work", "Work", 0),
                inside(folder("local", "fo-inner", "Inner", 0), "fo-work"),
                folder("local", "fo-later", "Later", 1),
                folder("box", "fo-box", "Boxed", 0),
            ],
        }
    }

    #[test]
    fn the_inboxes_to_pick_from_name_their_folders_and_their_machine() {
        let mut listing = sortable();
        listing.folders[0].collapsed = true;
        let names = |l: &Listing| super::inbox_choices(l).into_iter().map(|(name, _)| name).collect::<Vec<_>>();
        let local = crate::new_session::machine_label("local");
        let on = |name: &str| format!("{name} ({local})");
        assert_eq!(names(&listing), [on("Work / A"), on("Work / B"), on("Work / C"), on("Top"), "Box (box)".to_owned()]);
        listing.inboxes.retain(|i| i.machine == "local");
        assert_eq!(names(&listing)[0], "Work / A", "one machine with inboxes needs no name");
    }

    fn held(kind: DragKind, machine: &str, id: &str) -> InboxDrag {
        InboxDrag { kind, id: format!("{machine}/{id}"), machine: machine.into(), label: id.to_owned().into(), width: None }
    }

    fn plan(dragged: &InboxDrag, target: DragKind, id: &str, zone: Zone) -> Option<(&'static str, Value)> {
        drop_plan(&sortable(), dragged, target, &format!("local/{id}"), zone).map(|m| m.call())
    }

    fn json_of(raw: &str) -> Value {
        serde_json::from_str(raw).unwrap()
    }

    #[test]
    fn an_inbox_lands_before_or_after_an_inbox_in_that_inboxes_folder() {
        let c = held(DragKind::Inbox, "local", "in-c");
        assert_eq!(plan(&c, DragKind::Inbox, "in-a", Zone::Before), Some(("inbox.update", json_of(r#"{"inbox": "local/in-c", "folder": "local/fo-work", "before": "local/in-a"}"#))));
        assert_eq!(
            plan(&c, DragKind::Inbox, "in-a", Zone::After),
            Some(("inbox.update", json_of(r#"{"inbox": "local/in-c", "folder": "local/fo-work", "before": "local/in-b"}"#))),
            "after names the next sibling"
        );
        let a = held(DragKind::Inbox, "local", "in-a");
        assert_eq!(
            plan(&a, DragKind::Inbox, "in-c", Zone::After),
            Some(("inbox.update", json_of(r#"{"inbox": "local/in-a", "folder": "local/fo-work", "before": ""}"#))),
            "after the last sibling is an empty before"
        );
        assert_eq!(plan(&a, DragKind::Inbox, "in-b", Zone::After).map(|p| p.1["before"].clone()), Some(json_of(r#""local/in-c""#)));
        let top = held(DragKind::Inbox, "local", "in-top");
        assert_eq!(
            plan(&top, DragKind::Inbox, "in-b", Zone::Before),
            Some(("inbox.update", json_of(r#"{"inbox": "local/in-top", "folder": "local/fo-work", "before": "local/in-b"}"#))),
            "the folder changes with it"
        );
        assert_eq!(
            plan(&c, DragKind::Inbox, "in-top", Zone::After),
            Some(("inbox.update", json_of(r#"{"inbox": "local/in-c", "folder": "", "before": ""}"#))),
            "beside a loose inbox it leaves its folder"
        );
    }

    #[test]
    fn an_inbox_dropped_on_a_folder_goes_last_inside_it_from_any_zone() {
        let top = held(DragKind::Inbox, "local", "in-top");
        for zone in [Zone::Before, Zone::Into, Zone::After] {
            assert_eq!(plan(&top, DragKind::Folder, "fo-later", zone), Some(("inbox.update", json_of(r#"{"inbox": "local/in-top", "folder": "local/fo-later", "before": ""}"#))), "{zone:?}");
        }
        let a = held(DragKind::Inbox, "local", "in-a");
        assert!(plan(&a, DragKind::Folder, "fo-work", Zone::Into).is_some(), "not last yet, so the order changes");
        assert_eq!(plan(&held(DragKind::Inbox, "local", "in-c"), DragKind::Folder, "fo-work", Zone::Into), None, "already last in it");
    }

    #[test]
    fn a_folder_lands_beside_a_folder_or_inside_one() {
        let later = held(DragKind::Folder, "local", "fo-later");
        assert_eq!(plan(&later, DragKind::Folder, "fo-work", Zone::Before), Some(("inbox_folder.update", json_of(r#"{"folder": "local/fo-later", "parent": "", "before": "local/fo-work"}"#))));
        assert_eq!(
            plan(&later, DragKind::Folder, "fo-inner", Zone::After),
            Some(("inbox_folder.update", json_of(r#"{"folder": "local/fo-later", "parent": "local/fo-work", "before": ""}"#))),
            "beside a nested folder it takes that parent"
        );
        assert_eq!(plan(&later, DragKind::Folder, "fo-work", Zone::Into), Some(("inbox_folder.update", json_of(r#"{"folder": "local/fo-later", "parent": "local/fo-work", "before": ""}"#))));
        let inner = held(DragKind::Folder, "local", "fo-inner");
        assert_eq!(
            plan(&inner, DragKind::Folder, "fo-work", Zone::After),
            Some(("inbox_folder.update", json_of(r#"{"folder": "local/fo-inner", "parent": "", "before": "local/fo-later"}"#))),
            "after Work, before its next sibling"
        );
        assert_eq!(plan(&inner, DragKind::Folder, "fo-later", Zone::After), Some(("inbox_folder.update", json_of(r#"{"folder": "local/fo-inner", "parent": "", "before": ""}"#))));
    }

    #[test]
    fn a_drop_that_loops_crosses_machines_or_changes_nothing_has_no_plan() {
        let work = held(DragKind::Folder, "local", "fo-work");
        assert_eq!(plan(&work, DragKind::Folder, "fo-work", Zone::Into), None, "into itself");
        assert_eq!(plan(&work, DragKind::Folder, "fo-inner", Zone::Into), None, "into a folder inside it");
        assert_eq!(plan(&work, DragKind::Folder, "fo-inner", Zone::Before), None, "beside a folder inside it, which is still inside it");
        assert_eq!(plan(&work, DragKind::Inbox, "in-top", Zone::Before), None, "a folder never lands on an inbox");
        let a = held(DragKind::Inbox, "local", "in-a");
        assert_eq!(plan(&a, DragKind::Inbox, "in-a", Zone::Before), None, "on itself");
        assert_eq!(plan(&a, DragKind::Inbox, "in-b", Zone::Before), None, "already just before B");
        assert_eq!(plan(&a, DragKind::Inbox, "in-c", Zone::Before).map(|p| p.1["before"].clone()), Some(json_of(r#""local/in-c""#)));
        assert_eq!(plan(&held(DragKind::Inbox, "local", "in-b"), DragKind::Inbox, "in-a", Zone::After), None, "already just after A");
        let later = held(DragKind::Folder, "local", "fo-later");
        assert_eq!(plan(&later, DragKind::Folder, "fo-work", Zone::After), None, "already just after Work");
        let boxed = held(DragKind::Inbox, "box", "in-box");
        assert_eq!(plan(&boxed, DragKind::Folder, "fo-later", Zone::Into), None, "another machine's folder");
        assert_eq!(plan(&boxed, DragKind::Inbox, "in-top", Zone::Before), None, "another machine's inbox");
        assert_eq!(plan(&held(DragKind::Folder, "box", "fo-box"), DragKind::Folder, "fo-later", Zone::Before), None);
    }

    #[test]
    fn a_folder_takes_the_middle_for_into_and_an_inbox_splits_in_two() {
        let at = |kind, y| zone_at(kind, 100.0, 24.0, y);
        assert_eq!([at(DragKind::Folder, 101.0), at(DragKind::Folder, 112.0), at(DragKind::Folder, 123.0)], [Zone::Before, Zone::Into, Zone::After]);
        assert_eq!([at(DragKind::Inbox, 105.0), at(DragKind::Inbox, 115.0)], [Zone::Before, Zone::After]);
    }

    #[test]
    fn a_move_shows_at_once_with_the_siblings_numbered_in_order() {
        let mut listing = sortable();
        let c = held(DragKind::Inbox, "local", "in-c");
        let mv = drop_plan(&listing, &c, DragKind::Inbox, "local/in-a", Zone::Before).unwrap();
        listing.apply(&mv);
        let order: Vec<String> = rows(&listing, &Filter::default())
            .into_iter()
            .filter_map(|r| match r {
                PanelRow::Inbox { id, depth: 1, .. } => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(order, ["local/in-c", "local/in-a", "local/in-b"]);
        let later = held(DragKind::Folder, "local", "fo-later");
        let into = drop_plan(&listing, &later, DragKind::Folder, "local/fo-work", Zone::Into).unwrap();
        listing.apply(&into);
        let folder = listing.folders.iter().find(|f| f.id == "local/fo-later").unwrap();
        assert_eq!((folder.parent.as_deref(), folder.position), (Some("local/fo-work"), 1), "last among Work's folders");
        assert_eq!(drop_plan(&listing, &later, DragKind::Folder, "local/fo-work", Zone::Into), None::<Move>, "the same drop again is nothing");
    }

    #[gpui::test]
    fn dragging_a_row_onto_another_draws_the_line_and_a_drop_sends_the_move(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton, point, px};
        cx.update(ktrlr_shell::init);
        let (panel, visual) = cx.add_window_view(|_, cx| InboxPanel::new(cx));
        panel.update(visual, |p, cx| p.apply(Ok(sortable()), cx));
        let draw = |visual: &mut gpui::VisualTestContext| {
            visual.update(|window, cx| window.draw(cx).clear(cx));
            visual.run_until_parked();
        };
        draw(visual);
        let from = visual.debug_bounds("inbox-panel-row-local/in-c").unwrap().center();
        let target = visual.debug_bounds("inbox-panel-row-local/in-a").unwrap();
        visual.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        visual.simulate_mouse_move(point(from.x, from.y - px(4.0)), MouseButton::Left, Modifiers::none());
        visual.simulate_mouse_move(point(target.center().x, target.origin.y + px(2.0)), MouseButton::Left, Modifiers::none());
        draw(visual);
        assert!(visual.debug_bounds("inbox-drag").is_some(), "the row in hand is lifted");
        assert_eq!(panel.read_with(visual, |p, _| p.hover.borrow().clone()), Some(("local/in-a".to_owned(), Zone::Before)));
        visual.simulate_mouse_up(point(target.center().x, target.origin.y + px(2.0)), MouseButton::Left, Modifiers::none());
        draw(visual);
        let sent = panel.read_with(visual, |p, _| p.moves_sent.clone());
        assert_eq!(sent, [("inbox.update".to_owned(), json_of(r#"{"inbox": "local/in-c", "folder": "local/fo-work", "before": "local/in-a"}"#))]);
        assert_eq!(panel.read_with(visual, |p, _| p.hover.borrow().clone()), None, "the line goes with the drop");
        let order = panel.read_with(visual, |p, _| {
            p.rows()
                .iter()
                .filter_map(|r| match r {
                    PanelRow::Inbox { id, depth: 1, .. } => Some(id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(order, ["local/in-c", "local/in-a", "local/in-b"], "the list shows the new order before the daemon answers");

        let folder = visual.debug_bounds("inbox-panel-folder-local/fo-later").unwrap();
        let from = visual.debug_bounds("inbox-panel-row-local/in-top").unwrap().center();
        visual.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        visual.simulate_mouse_move(point(from.x, from.y + px(4.0)), MouseButton::Left, Modifiers::none());
        visual.simulate_mouse_move(folder.center(), MouseButton::Left, Modifiers::none());
        visual.simulate_mouse_up(folder.center(), MouseButton::Left, Modifiers::none());
        draw(visual);
        assert_eq!(
            panel.read_with(visual, |p, _| p.moves_sent.last().cloned()),
            Some(("inbox.update".to_owned(), json_of(r#"{"inbox": "local/in-top", "folder": "local/fo-later", "before": ""}"#))),
            "the middle of a folder drops inside it"
        );
    }

    /// t-78xcqkd8: Personal > (scaffold > (Open PRs, Issues)), Solo > Only, and Empty.
    fn chains() -> Listing {
        Listing {
            machines: vec![machine("local", "connected", None)],
            inboxes: vec![
                inbox("local", "in-open", "Open PRs", Some("fo-scaffold"), 2, 0),
                inbox("local", "in-issues", "Issues", Some("fo-scaffold"), 3, 1),
                inbox("local", "in-only", "Only", Some("fo-solo"), 5, 0),
            ],
            folders: vec![
                folder("local", "fo-personal", "Personal", 0),
                inside(folder("local", "fo-scaffold", "scaffold", 0), "fo-personal"),
                folder("local", "fo-solo", "Solo", 1),
                folder("local", "fo-empty", "Empty", 2),
            ],
        }
    }

    #[test]
    fn a_folder_with_one_child_joins_its_row_and_an_empty_one_stays() {
        assert_eq!(shown(&chains(), &Filter::default()), ["0 folder Personal / scaffold", "1 local/in-open", "1 local/in-issues", "0 local/in-only as Solo / Only", "0 folder Empty"]);
        let joined = rows(&chains(), &Filter::default()).into_iter().find(|r| matches!(r, PanelRow::Folder { .. })).unwrap();
        assert!(matches!(&joined, PanelRow::Folder { id, name, .. } if id == "local/fo-scaffold" && name == "scaffold"), "the row stands for the folder at its end: {joined:?}");
        let mut l = chains();
        l.inboxes.push(inbox("local", "in-loose", "Loose", Some("fo-personal"), 0, 0));
        assert_eq!(shown(&l, &Filter::default())[..2], ["0 folder Personal", "1 local/in-loose"], "a second child undoes the join");
    }

    #[test]
    fn a_joined_row_folds_the_folder_at_its_end() {
        let mut l = chains();
        folded(&mut l, "local/fo-scaffold");
        assert_eq!(shown(&l, &Filter::default())[..2], ["0 folder Personal / scaffold", "0 local/in-only as Solo / Only"]);
        let mut l = chains();
        folded(&mut l, "local/fo-personal");
        assert_eq!(shown(&l, &Filter::default())[..3], ["0 folder Personal / scaffold", "1 local/in-open", "1 local/in-issues"], "the top folder's own fold does not show while it is joined");
    }

    #[test]
    fn a_folded_folder_counts_the_unread_items_under_it() {
        let mut l = chains();
        l.inboxes.push(inbox("local", "in-loose", "Loose", Some("fo-personal"), 1, 0));
        let unread_of = |l: &Listing, name: &str| {
            rows(l, &Filter::default()).into_iter().find_map(|r| match r {
                PanelRow::Folder { name: n, unread, .. } if n == name => Some(unread),
                _ => None,
            })
        };
        assert_eq!(unread_of(&l, "Personal"), Some(6), "its own inbox and the ones in the folder inside it");
        assert_eq!(unread_of(&l, "Empty"), Some(0));
    }

    #[test]
    fn one_machine_with_rows_takes_no_label() {
        let mut l = chains();
        l.machines.push(machine("box", "connected", None));
        assert!(rows(&l, &Filter::default()).iter().all(|r| !matches!(r, PanelRow::Machine { .. })), "box has no inbox");
        l.inboxes.push(inbox("box", "in-box", "Box", None, 0, 0));
        assert_eq!(rows(&l, &Filter::default()).iter().filter(|r| matches!(r, PanelRow::Machine { .. })).count(), 2);
    }

    #[test]
    fn a_joined_row_drags_its_top_folder_and_takes_a_drop_into_its_deepest() {
        let l = chains();
        let shown = rows(&l, &Filter::default());
        let solo = shown.iter().find(|r| matches!(r, PanelRow::Inbox { id, .. } if id == "local/in-only")).unwrap();
        assert_eq!(solo.held(), Some((DragKind::Inbox, "local/in-only".to_owned())), "an inbox row drags what a click opens");
        let target = solo.drop_target().unwrap();
        let issues = held(DragKind::Inbox, "local", "in-issues");
        let into = target.plan(&l, &issues, Zone::Into).map(|m| m.call());
        assert_eq!(into, Some(("inbox.update", json_of(r#"{"inbox": "local/in-issues", "folder": "local/fo-solo", "before": ""}"#))));
        let empty = held(DragKind::Folder, "local", "fo-empty");
        assert_eq!(
            target.plan(&l, &empty, Zone::Before).map(|m| m.call()),
            Some(("inbox_folder.update", json_of(r#"{"folder": "local/fo-empty", "parent": "", "before": "local/fo-solo"}"#))),
            "beside the row is beside its top folder"
        );
        let scaffold = shown.iter().find(|r| matches!(r, PanelRow::Folder { .. })).unwrap();
        assert_eq!(scaffold.held(), Some((DragKind::Folder, "local/fo-personal".to_owned())));
        assert_eq!(scaffold.drop_target().unwrap().plan(&l, &held(DragKind::Folder, "local", "fo-personal"), Zone::Into), None, "a chain never drops into itself");
    }

    #[test]
    fn an_inbox_dropped_on_a_joined_folder_row_goes_into_its_deepest_folder() {
        let l = chains();
        let shown = rows(&l, &Filter::default());
        let scaffold = shown.iter().find(|r| matches!(r, PanelRow::Folder { .. })).unwrap().drop_target().unwrap();
        let only = held(DragKind::Inbox, "local", "in-only");
        for zone in [Zone::Before, Zone::Into, Zone::After] {
            let plan = scaffold.plan(&l, &only, zone).map(|m| m.call());
            assert_eq!(plan.as_ref().map(|(_, args)| args["folder"].clone()), Some(serde_json::json!("local/fo-scaffold")), "{zone:?}: {plan:?}");
        }
        let solo = shown.iter().find(|r| matches!(r, PanelRow::Inbox { id, .. } if id == "local/in-only")).unwrap().drop_target().unwrap();
        let issues = held(DragKind::Inbox, "local", "in-issues");
        assert_eq!(
            solo.plan(&l, &issues, Zone::Before).map(|m| m.call()),
            Some(("inbox.update", json_of(r#"{"inbox": "local/in-issues", "folder": "local/fo-solo", "before": "local/in-only"}"#))),
            "beside a joined inbox is beside that inbox"
        );
    }

    #[test]
    fn a_joined_rows_menu_reaches_every_folder_it_joins() {
        let l = chains();
        let personal = &l.folders[0];
        let menu = super::named_folder_menu(personal, &l.folders);
        assert_eq!(
            commands(&menu),
            [("Edit Personal...", "inbox.edit"), ("New folder in Personal...", "inbox_folder.new"), ("Move Personal to folder...", "inbox_folder.move"), ("Delete Personal", "inbox_folder.delete")]
        );
        assert!(menu[0].4, "each folder's lines start under a rule");
    }

    #[test]
    fn a_joined_folder_row_shows_the_tags_of_its_folders() {
        let mut l = chains();
        l.folders[0].tags = vec!["home".into()];
        l.folders[1].tags = vec!["code".into(), "Home".into()];
        let tags = rows(&l, &Filter::default()).into_iter().find_map(|r| match r {
            PanelRow::Folder { tags, .. } => Some(tags),
            _ => None,
        });
        assert_eq!(tags, Some(vec!["code".to_owned(), "Home".to_owned()]), "each tag once");
    }

    #[test]
    fn a_folder_that_is_its_own_parent_counts_its_unread_once() {
        let mut l = chains();
        l.folders[2].parent = Some("local/fo-solo".into());
        let tree = super::Tree { folders: l.folders.iter().collect(), inboxes: l.inboxes.iter().collect(), filtering: false };
        assert_eq!(tree.unread_in("local/fo-solo", 0), 5);
    }
}
