//! The coding-sessions tree in the sidebar (`{ "view": "sessions" }` blocks;
//! `{ "view": "chats" }` draws the Chats section's workspace tree the same way,
//! `{ "view": "pinned" }` the pinned chats, sessions and terminals),
//! drawn after Hive Desktop's session list: a band per repo, sessions under
//! it, and their terminals on connector lines with status on the right.
//! Rows and rules come from `crate::sessions`; this draws them and turns
//! clicks and keys into the window's own commands.

use super::row_window;
use super::section_size;
use super::{AppWindow, Kind, Span, c};
use crate::daemon::{PinEntry, PinKind};
use crate::layout::RAIL;
use crate::sessions::tree::{Action, GroupSlot, LooseTerminal, NodeId, Row, dropped_order, group_slots, is_label, spaced_groups};
use crate::sessions::{DaemonSessions, Offline, Session, SessionSource, SessionTerminal, TerminalFacts, Workspace};
use crate::settings::{self, z};
use crate::status::AgentStatus;
use crate::ui::list_nav::{NavKey, nav_key};
use crate::ui::section::RowFill;
use crate::ui::section::{self, Drawn, drawn};
use crate::ui::section_meter::SectionPart;
use crate::ui::tokens;
use crate::ui::tree;
use crate::ui::{self, Button, ButtonKind, Icon, Tip, icon, sidebar_icons};
use crate::workspace_view::strings;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The Code sidebar's Tasks section (`{ "view": "tasks-panel" }`), behind the Tasks feature.
pub(super) const TASKS_SECTION_VIEW: &str = "tasks-panel";
/// The Code sidebar's Schedules section (`{ "view": "schedules-panel" }`), behind the Chats feature.
pub(super) const SCHEDULES_SECTION_VIEW: &str = "schedules-panel";
/// The Code sidebar's Runs section (`{ "view": "runs-panel" }`), behind the Runs feature.
pub(super) const RUNS_SECTION_VIEW: &str = "runs-panel";
/// The Code sidebar's Drive section (`{ "view": "drive-panel" }`), behind the Drive feature.
pub(super) const DRIVE_SECTION_VIEW: &str = "drive-panel";
/// The sidebar column whose titled children are its sections (sidebar's sections.js).
pub(super) const SECTIONS: &str = "sidebar-lists";
const BAND: &str = "sessions-band";
const SESSION_SQUARE: f32 = 8.0;

#[cfg(test)]
thread_local! {
    pub(super) static SESSION_LISTS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum SessionsIn {
    Tree,
    Chats,
    Pinned,
}

/// One of the window's session lists as a view of its own. A terminal's output draws the window again without the window having
/// changed: the list then stays as it was painted, instead of being built, laid out and painted again for each line of output.
pub(super) struct SessionListView {
    window: WeakEntity<AppWindow>,
    block: String,
    shows: SessionsIn,
    /// Where the list was scrolled, and how tall its viewport was, when it was built.
    built_at: Option<(Point<Pixels>, Size<Pixels>)>,
    _window_changed: Subscription,
}

impl Render for SessionListView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shows = self.shows;
        self.built_at = self.window.read_with(cx, |window, _| window.list_scroll(shows)).ok();
        let list = self.window.update(cx, |window, cx| match shows {
            SessionsIn::Tree => window.render_session_tree(&self.block, false, cx),
            SessionsIn::Chats => window.render_session_tree(&self.block, true, cx),
            SessionsIn::Pinned => window.render_pinned(&self.block, cx),
        });
        list.unwrap_or_else(|_| div().into_any_element())
    }
}

/// The session list the readers of one frame share (`AppWindow::share_session_list`).
#[derive(Default)]
pub(super) struct SessionList {
    readers: usize,
    list: Option<Rc<Vec<Session>>>,
    /// The filter's dropdown values were set from this list.
    fields_set: bool,
}

pub(super) struct SharedSessionList(Rc<RefCell<SessionList>>);

impl Drop for SharedSessionList {
    fn drop(&mut self) {
        let mut shared = self.0.borrow_mut();
        shared.readers -= 1;
        if shared.readers == 0 {
            *shared = SessionList::default();
        }
    }
}

/// A popup of commands the sidebar menu draws from `items` (label, icon, command, args, a rule above it), so the words stay on this side.
pub(super) fn items_menu(items: &[(String, &str, &str, Value, bool)]) -> Value {
    let rows: Vec<Value> = items.iter().map(|(label, icon, command, args, separated)| json!({ "label": label, "icon": icon, "command": command, "args": args, "separated": separated })).collect();
    json!({ "mod": "sidebar", "kind": "popup", "width": 216, "props": { "menu": "items", "items": rows } })
}
/// What Pinned says while nothing is pinned, so the feature can be found.
const PINNED_EMPTY: &str = "Pin sessions and terminals here.";
/// A session or terminal row: its X shows while it is hovered.
const ROW: &str = "sessions-row";

const TAG: &[u8] = include_bytes!("../../assets/sessions/tag.svg");
const SHUT: &[u8] = include_bytes!("../../assets/sessions/chevron-right.svg");

/// A terminal row in hand: dropping it on another row of its session moves
/// its tab there (`tab.move`), so the tree and the tab bar keep one order.
/// It is drawn as the row itself, lifted (`ui::lifted_row`).
#[derive(Clone)]
pub(super) struct TreeDrag {
    session: String,
    tab: String,
    /// The tab's place among its space's tabs when the drag began.
    from: usize,
    row: Row,
    width: Option<Pixels>,
}

impl Render for TreeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let label = div().flex_1().min_w_0().truncate().font_family(settings::get().font_family.clone()).child(self.row.label.clone());
        let row = terminal_row_body(div().debug_selector(|| "sessions-drag".into()).flex().items_center(), &self.row, label.into_any_element(), false);
        ui::lifted_row(row.when_some(self.width, |d, w| d.w(w)).text_color(c("foreground")).text_size(z(tokens::text::BODY)))
    }
}

/// A top-level pinned row in hand: dropping it on another pinned row sends `pin.move`.
/// A type of its own, so no pane, tab or session drop target takes it.
#[derive(Clone)]
pub(super) struct PinDrag {
    /// The pin's `kind:target` key, as `pin.move`'s `before` names pins.
    key: String,
    /// The pin's place among the pins when the drag began.
    from: usize,
    row: Row,
    width: Option<Pixels>,
}

impl Render for PinDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let label = div().flex_1().min_w_0().truncate().font_family(settings::get().font_family.clone()).child(self.row.label.clone());
        let held = div().debug_selector(|| "sessions-drag".into()).flex().items_center();
        let held = match self.row.id {
            NodeId::Terminal { .. } => terminal_row_body(held, &self.row, label.into_any_element(), false),
            _ => held.h(z(tree::ROW_HEIGHT)).pl(z(tree::SESSIONS.indent(self.row.level))).pr(z(tree::SESSIONS.right())).child(label),
        };
        ui::lifted_row(held.when_some(self.width, |d, w| d.w(w)).text_color(c("foreground")).text_size(z(tokens::text::BODY)))
    }
}

/// A session or chat row in hand: dropping it on another row of its repo or workspace group stores the group's new order
/// (`kv` under `daemon::SESSION_ORDER_NS`, on the group's machine). A type of its own, so pane and pin targets ignore it.
#[derive(Clone)]
pub(super) struct SessionDrag {
    slot: GroupSlot,
    row: Row,
    width: Option<Pixels>,
}

impl Render for SessionDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let label = div().flex_1().min_w_0().truncate().font_family(settings::get().font_family.clone()).child(self.row.label.clone());
        let held = div().debug_selector(|| "sessions-drag".into()).flex().items_center().h(z(tree::ROW_HEIGHT)).pl(z(tree::SESSIONS.indent(self.row.level))).pr(z(tree::SESSIONS.right())).child(label);
        ui::lifted_row(held.when_some(self.width, |d, w| d.w(w)).text_color(c("foreground")).text_size(z(tokens::text::BODY)))
    }
}

/// Whether a session dropped from `a` may land on `b`: the same group, and both running or both stopped.
fn same_group(a: &GroupSlot, b: &GroupSlot) -> bool {
    a.machine == b.machine && a.key == b.key && a.stopped == b.stopped
}

/// Where a pinned row's pin sits: its place and every pin's key in the order shown.
#[derive(Clone)]
struct PinSlot {
    at: usize,
    keys: std::rc::Rc<Vec<String>>,
}

/// A row being renamed in place: a double-click makes its label editable
/// (`ui::inline_edit`). Enter or a click elsewhere saves, Esc keeps the old name.
pub(super) struct TreeRename {
    node: NodeId,
    place: Place,
    pub(super) input: Entity<InputState>,
    _events: Subscription,
}

/// An agent's row asking "Stop the agent?" in place of its label before its x ends it, while the agent is mid-turn, because ending
/// it mid-turn loses the turn (t-ispv3uah). Keep or Esc leaves it running; Stop or Enter ends it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct StopAsk {
    node: NodeId,
    place: Place,
}

/// Which list a tree row is drawn in. The same session can show in Pinned and in the Sessions tree, so element ids, anchors and a rename in progress belong to one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Tree,
    Chats,
    Pinned,
}

impl Place {
    /// Keeps a row's element ids apart from the same node's row in the other list.
    fn key(self, node: &NodeId) -> String {
        match self {
            Place::Tree => node.key(),
            Place::Chats => format!("chats\0{}", node.key()),
            Place::Pinned => format!("pinned\0{}", node.key()),
        }
    }
}

/// The three lists the sidebar draws with the tree's rows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Sessions,
    Chats,
    Pinned,
    Inbox,
    Workflows,
    Tasks,
    Schedules,
    Runs,
    Drive,
}

/// A session's tags by the key the sessions cache uses (bare here, `<machine>/<id>` elsewhere): a run counts its session's.
/// It takes the sessions already held: the daemon state's lock is not reentrant, so a lookup inside `with_runs` would deadlock.
fn session_tags(sessions: &crate::daemon::Sessions) -> impl Fn(&str) -> Vec<String> + '_ {
    |key| sessions.items.get(key).map(|s| crate::session_tags::tags_of(&s["tags"])).unwrap_or_default()
}

impl Section {
    /// The prefix of the debug selectors of a `sidebar_list` section's rows, buttons and strip.
    fn listed_prefix(self) -> &'static str {
        match self {
            Section::Schedules => "schedules-section",
            Section::Runs => "runs-section",
            Section::Drive => "drive-section",
            _ => "tasks-section",
        }
    }

    /// The debug selector of the strip under a `sidebar_list` section for the machines that do not answer.
    fn listed_strip(self) -> &'static str {
        match self {
            Section::Schedules => "schedules-section-error",
            Section::Runs => "runs-section-error",
            Section::Drive => "drive-section-error",
            _ => "tasks-section-error",
        }
    }
}

pub(super) fn is_chat(session: &str) -> bool {
    crate::daemon::with_sessions(|d| d.items.get(session).is_some_and(|s| s["kind"] == "chat"))
}

impl AppWindow {
    /// The agent each conversation-view pane shows, by pane id, once its conversation has loaded.
    pub(super) fn conversation_agents(&self) -> HashMap<String, crate::sessions::PaneAgent> {
        let panes = self.model.spaces.iter().flat_map(|s| &s.tabs).flat_map(|t| t.root.panes());
        panes
            .filter_map(|n| match n.content() {
                Some(crate::layout::Content::View { view, props }) if view == crate::conversation_view::VIEW => {
                    Some((n.id.clone(), props["session"].as_str()?.to_owned(), crate::sessions::agents::of_pane(props)?.to_owned()))
                }
                _ => None,
            })
            .filter_map(|(pane, session, agent)| {
                let record = crate::sessions::agents::item(&session).and_then(|item| crate::sessions::agents::named(&item, &agent)?["status"].as_str().map(str::to_owned));
                let agent = crate::daemon::with_conversation(&session, &agent, |c| {
                    c.and_then(|c| crate::sessions::PaneAgent::of(&agent, c.view["agent"].as_str(), crate::sessions::PaneAgent::status_of(record.as_deref(), c.view["status"].as_str())))
                })?;
                Some((pane, agent))
            })
            .collect()
    }

    /// Every session as the sidebar lists it. Built anew on each call, except under `share_session_list`.
    pub(super) fn sessions(&self) -> Rc<Vec<Session>> {
        if let Some(list) = &self.session_list.borrow().list {
            return list.clone();
        }
        let list = Rc::new(self.build_sessions());
        let mut shared = self.session_list.borrow_mut();
        if shared.readers > 0 {
            shared.list = Some(list.clone());
        }
        list
    }

    /// Until the guard drops, every reader gets one session list: building it takes the daemon state's lock and grows with
    /// sessions and terminals, and a frame's sections each ask for it. Nothing may change the model meanwhile.
    pub(super) fn share_session_list(&self) -> SharedSessionList {
        self.session_list.borrow_mut().readers += 1;
        SharedSessionList(self.session_list.clone())
    }

    fn build_sessions(&self) -> Vec<Session> {
        #[cfg(test)]
        SESSION_LISTS_BUILT.set(SESSION_LISTS_BUILT.get() + 1);
        let m = &self.model;
        let mut facts = HashMap::new();
        for tab in m.spaces.iter().flat_map(|s| &s.tabs) {
            for node in tab.root.terminals() {
                let Some(addr) = node.terminal() else { continue };
                let program = self.live.contains_key(addr).then(|| self.program(addr));
                facts.insert(addr.to_owned(), TerminalFacts { program });
            }
        }
        let focused = m.focused_pane();
        // Read before the sessions: both sit behind the daemon state's one lock.
        let agents = self.conversation_agents();
        // Only the daemon's sessions: terminals of any other space are listed under Terminals.
        let mut sessions = crate::daemon::with_sessions_and_runs(|d, runs| {
            let mut sessions = DaemonSessions { items: &d.items, model: m, facts: &facts, focused_pane: focused.as_deref() }.sessions();
            crate::sessions::add_view_panes(&mut sessions, m, &crate::features::views(), &agents, focused.as_deref());
            crate::sessions::add_unshown_conversations(&mut sessions, &d.items, m);
            crate::sessions::run_notes(&mut sessions, &d.items, runs);
            crate::sessions::pending::apply(sessions, &self.pending, &self.failures, |id| d.items.get(id).and_then(|s| s["run_id"].as_str()).map(str::to_owned))
        });
        if let Some(shown) = self.shown_empty_session() {
            for s in &mut sessions {
                s.active = s.id == shown;
                // The space behind it keeps its focused pane, which is not on screen.
                s.terminals.iter_mut().for_each(|t| t.focused = false);
            }
        }
        sessions
    }

    pub(super) fn render_view(&self, block: &str, view: &str, cx: &mut Context<Self>) -> AnyElement {
        match view {
            "sessions" => self.session_list_view(block, SessionsIn::Tree, cx),
            "chats" => self.session_list_view(block, SessionsIn::Chats, cx),
            "pinned" => self.session_list_view(block, SessionsIn::Pinned, cx),
            crate::inbox_view::PANEL_VIEW => self.render_inbox_panel(block, cx),
            crate::flow_view::PANEL_VIEW => self.render_workflows_panel(block, cx),
            TASKS_SECTION_VIEW => self.render_tasks_section(block, cx),
            SCHEDULES_SECTION_VIEW => self.render_schedules_section(block, cx),
            RUNS_SECTION_VIEW => self.render_runs_section(block, cx),
            crate::sharing::tree::HOSTING_VIEW => self.render_share_side(block, crate::sharing::tree::Side::Hosting, cx),
            crate::sharing::tree::JOINED_VIEW => self.render_share_side(block, crate::sharing::tree::Side::Joined, cx),
            DRIVE_SECTION_VIEW => self.render_drive_section(block, cx),
            crate::inbox_view::VIEW => match self.inbox_views.get(block) {
                Some((inbox, _)) => inbox.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::flow_view::VIEW => match self.flow_views.get(block) {
                Some(flow) => flow.clone().into_any_element(),
                None => div().into_any_element(),
            },
            "filter" => self.render_filter_bar(block, cx),
            crate::tasks_view::VIEW => self.pane_views.get(block).cloned().unwrap_or_else(|| self.shown_tasks_view()).into_any_element(),
            crate::runs_view::VIEW => self.runs_view.clone().into_any_element(),
            crate::drive_view::VIEW => match self.drive_views.get(block).or(self.drive_page.as_ref()) {
                Some((drive, _)) => drive.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::workspace_view::VIEW => match self.workspace_views.get(block) {
                Some((editor, _)) => editor.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::markdown::mermaid::view::VIEW => match self.diagram_views.get(block) {
                Some((diagram, _)) => diagram.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::diff_view::VIEW => match self.diff_views.get(block) {
                Some((diff, _)) => diff.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::conversation_image::VIEW => match self.conversation_images.get(block) {
                Some((image, _)) => image.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::conversation_view::VIEW => match self.conversation_views.get(block) {
                Some((conversation, _)) => crate::window::cached(conversation),
                None => div().into_any_element(),
            },
            crate::sharing::guest_view::VIEW => match self.guest_views.get(block) {
                Some((guest, _)) => guest.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::sharing::people::VIEW => match self.people_views.get(block) {
                Some((people, _)) => people.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::sharing::diff::VIEW => match self.share_diff_views.get(block) {
                Some((diff, _, _)) => diff.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::sharing::documents::VIEW => match self.document_views.get(block) {
                Some(documents) => documents.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::sharing::tasks::VIEW => match self.shared_tasks_views.get(block) {
                Some(tasks) => tasks.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::sharing::chat_view::VIEW => match self.chat_views.get(block) {
                Some((chat, _)) => chat.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::run_view::VIEW => match self.run_views.get(block) {
                Some((run, _)) => run.clone().into_any_element(),
                None => div().into_any_element(),
            },
            other => div().size_full().p(z(8.0)).text_color(c("dim")).child(format!("no view {other:?}")).into_any_element(),
        }
    }

    /// The sessions the shown page tab's filter lets through, for the Sessions tree: the code sessions.
    pub(super) fn tree_sessions(&self) -> Vec<Session> {
        let filter = self.code_filter();
        self.sessions().iter().filter(|s| s.in_sessions_tree() && filter.matches(s)).cloned().collect()
    }

    /// The Chats library's chats the shown page tab's filter lets through, and its rows: every machine's workspaces that hold one.
    pub(super) fn chats_tree_rows(&self) -> (Vec<Session>, Vec<Row>) {
        let filter = self.code_filter();
        let workspaces = crate::daemon::with_workspaces(|w| Workspace::from_items(w.items.values()));
        let inherited = |s: &Session| workspaces.iter().find(|w| Some(&w.id) == s.workspace.as_ref()).map(|w| w.tags.clone()).unwrap_or_default();
        let chats: Vec<Session> = self.sessions().iter().filter(|s| s.chat && filter.matches_with(s, &inherited(s))).cloned().collect();
        let rows = self.chats_tree.workspace_rows(&chats, &workspaces);
        (chats, rows)
    }

    pub(super) fn shows_view(&self, name: &str) -> bool {
        self.shown_chrome().visible_blocks().iter().any(|n| matches!(n.content(), Some(crate::layout::Content::View { view, .. }) if view == name))
    }

    /// The focus handle of the shown layout's main tree: the Sessions tree, else the Chats library on a layout that has only that.
    pub(super) fn tree_focus(&self) -> &FocusHandle {
        if self.shows_view("sessions") || !self.shows_view("chats") { &self.session_tree_focus } else { &self.chats_focus }
    }

    /// The tags of every plain terminal, filtered or not: the Filter dropdown counts them.
    pub(super) fn plain_terminal_tags(&self) -> Vec<Vec<String>> {
        let daemon_sessions: Option<HashSet<String>> = crate::daemon::with_sessions(|d| d.loaded.then(|| d.items.keys().cloned().collect()));
        crate::daemon::with_terminal_tags(|tags| {
            self.model
                .spaces
                .iter()
                .filter(|p| !p.is_window_space() && !crate::sessions::is_session(&p.id, p.holds_plain_terminals(), daemon_sessions.as_ref()))
                .flat_map(|p| p.tabs.iter().flat_map(|t| t.root.terminals()))
                .map(|pane| pane.terminal().map(|addr| tags.of(addr).to_vec()).unwrap_or_default())
                .collect()
        })
    }

    /// The Code filter's dropdown values: what sessions, chats, terminals and inboxes have, filtered or not.
    fn sync_code_filter_fields(&self, cx: &mut Context<Self>) {
        {
            let mut shared = self.session_list.borrow_mut();
            if shared.readers > 0 && std::mem::replace(&mut shared.fields_set, true) {
                return;
            }
        }
        let terminals = self.plain_terminal_tags();
        let terminals: Vec<&[String]> = terminals.iter().map(Vec::as_slice).collect();
        let inboxes = self.inbox_panel.as_ref().map(|(p, _)| p.read(cx).facts()).unwrap_or_default();
        let workflows = self.workflows_panel.as_ref().map(|(p, _)| p.read(cx).facts()).unwrap_or_default();
        let tasks = if crate::features::enabled("tasks") { crate::daemon::with_tasks(|t| crate::sidebar_list::task_facts(t.items.values())) } else { Vec::new() };
        let (workspaces, schedules) = if crate::features::enabled("chats") { crate::daemon::with_workspaces(|w| crate::sidebar_list::workspace_facts(w.items.values())) } else { Default::default() };
        let runs = if crate::features::enabled("runs") { crate::daemon::with_sessions_and_runs(|s, r| crate::sidebar_list::run_facts(r.newest_first(), &session_tags(s))) } else { Vec::new() };
        let drive = if crate::features::enabled("drive") { crate::daemon::with_drive_tags(|d| crate::sidebar_list::drive_facts(d.items.values())) } else { Vec::new() };
        let others: [(&str, &[crate::sessions::filter::InboxFacts]); 7] =
            [("inbox", &inboxes), ("workflow", &workflows), ("task", &tasks), ("schedule", &schedules), ("run", &runs), ("drive", &drive), ("", &workspaces)];
        let fields = crate::sessions::filter::fields(&self.sessions(), &terminals, &others, &self.code_filter.read(cx).text(cx));
        self.code_filter.update(cx, |q, cx| q.set_fields(fields, Default::default(), cx));
    }

    /// The list of `block`, built again only when the window itself changed.
    fn session_list_view(&self, block: &str, shows: SessionsIn, cx: &mut Context<Self>) -> AnyElement {
        let mut views = self.session_list_views.borrow_mut();
        let view = views.entry((block.to_owned(), shows)).or_insert_with(|| {
            let window = cx.entity();
            cx.new(|cx| SessionListView { _window_changed: cx.observe(&window, |_, _, cx| cx.notify()), window: window.downgrade(), block: block.to_owned(), shows, built_at: None })
        });
        // A list only has the rows near its viewport, and painting it can still move its scroll: at the end, after rows went.
        if view.read(cx).built_at != Some(self.list_scroll(shows)) {
            return view.clone().into_any_element();
        }
        crate::window::cached(view)
    }

    fn list_scroll(&self, shows: SessionsIn) -> (Point<Pixels>, Size<Pixels>) {
        let scroll = match shows {
            SessionsIn::Tree => &self.sessions_scroll,
            SessionsIn::Chats => &self.chats_scroll,
            SessionsIn::Pinned => return Default::default(),
        };
        (scroll.offset(), scroll.bounds().size)
    }

    fn render_session_tree(&self, block: &str, chats: bool, cx: &mut Context<Self>) -> AnyElement {
        let _part = crate::bench::part("window: session tree");
        let (sessions, rows, tree) = if chats {
            let (sessions, rows) = self.chats_tree_rows();
            (sessions, rows, &self.chats_tree)
        } else {
            self.sync_code_filter_fields(cx);
            let sessions = self.tree_sessions();
            let rows = self.session_tree.rows(&sessions);
            (sessions, rows, &self.session_tree)
        };
        let (place, focus, keys, scroll) =
            if chats { (Place::Chats, &self.chats_focus, self.chats_keys, &self.chats_scroll) } else { (Place::Tree, &self.session_tree_focus, self.session_tree_keys, &self.sessions_scroll) };
        let cursor = (keys && self.session_tree_by_keyboard.shows()).then(|| tree.cursor_at(&rows)).flatten();
        let narrow = self.block_width(block).is_some_and(|w| w < RAIL);
        let meter = self.section_meter(block, cx);
        let body = if narrow {
            meter.few_rows(section::flat_rows(sessions.iter().map(|_| false)), cx);
            div().pt(z(6.0)).flex().flex_col().items_center().gap(z(6.0)).children(sessions.iter().map(|s| self.session_mark(s, cx)))
        } else {
            let spaced = spaced_groups(&rows);
            let span = self.rows_in_view(&rows, &spaced, scroll);
            let groups = group_slots(&rows);
            meter.few_rows(row_window::sizes(&rows, &spaced), cx);
            div()
                .flex()
                .flex_col()
                .child(div().flex_none().h(px(span.above)))
                .children(rows[span.rows.clone()].iter().zip(span.rows.clone()).map(|(row, i)| self.tree_row(row, cursor == Some(i), place, None, groups.get(&i).cloned(), spaced[i], cx)))
                .child(div().flex_none().h(px(span.below)))
        };
        let focus_on_click = focus.clone();
        div()
            .id(if chats { "chats-tree" } else { "sessions-tree" })
            .track_focus(focus)
            .key_context("SessionTree")
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .text_size(z(tokens::text::FIELD))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| if chats { this.chats_key(ev, window, cx) } else { this.session_tree_key(ev, window, cx) }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.session_tree_by_keyboard.pointer();
                    focus_on_click.focus(window, cx);
                    cx.notify();
                }),
            )
            .child(meter.measure(
                SectionPart::Head,
                div().flex().flex_col().when(!narrow, |d| d.child(self.tree_heading(block, sessions.len(), if chats { Section::Chats } else { Section::Sessions }, cx))).when(!narrow, |d| {
                    let empty = match (chats, self.code_filter().is_empty()) {
                        (true, true) => crate::sessions::CHATS_EMPTY,
                        (true, false) => "No chat matches the filter.",
                        (false, true) => "No sessions yet.",
                        (false, false) => "No session matches the filter.",
                    };
                    let load = if rows.is_empty() && !crate::daemon::with_sessions(|d| d.loaded) { ui::Load::Loading } else { ui::Load::Ready(rows.len()) };
                    d.children(ui::load_note("sessions-tree-note", &load, |n| *n == 0, empty, ui::Place::List))
                }),
            ))
            .child(
                div()
                    .id(if chats { "chats-tree-rows" } else { "sessions-tree-rows" })
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .pb(z(section_size::rows_end(!rows.is_empty())))
                    .child(meter.measure(SectionPart::Rows, body)),
            )
            .child(meter.measure(
                SectionPart::Foot,
                div().when(!narrow, |d| {
                    d.children(ui::connection_strip::strip(if chats { "chats-tree-strip" } else { "sessions-tree-strip" }, crate::machine_scope::unreachable_line().into_iter().collect()))
                }),
            ))
            .into_any_element()
    }

    /// The rows of a scrolled tree to build now, from where the last frame left its scroll.
    fn rows_in_view(&self, rows: &[Row], spaced: &[bool], scroll: &ScrollHandle) -> ui::row_window::InView {
        let zoom = settings::zoom();
        let heights: Vec<f32> = rows.iter().zip(spaced).map(|(r, spaced)| row_window::row_height(r, *spaced) * zoom).collect();
        let viewport = f32::from(scroll.bounds().size.height);
        let viewport = if viewport > 0.0 { viewport } else { ui::row_window::FIRST_VIEWPORT * zoom };
        ui::row_window::in_view(&heights, -f32::from(scroll.offset().y), viewport)
    }

    /// The pins, every session and the Pinned rows. None until the daemon has sent its pins and its sessions: a pin is not "missing" while its target is still loading.
    pub(super) fn pinned_snapshot(&self) -> Option<(Vec<PinEntry>, Rc<Vec<Session>>, Vec<Row>)> {
        let (mut pins, seq) = crate::daemon::with_pins(|p| p.loaded.then(|| (p.ordered().to_vec(), p.seq)))?;
        if let Some((_, order)) = self.pending_pin_order.as_ref().filter(|(at, _)| *at == seq) {
            pins.sort_by_key(|p| order.iter().position(|k| *k == p.key()));
        }
        if !crate::daemon::with_sessions(|d| d.loaded) {
            return None;
        }
        let filter = self.code_filter();
        pins.retain(|p| filter.shows_machine(Some(p.machine.as_str())));
        let sessions = self.sessions();
        let loose = self.loose_terminals(&pins, &sessions);
        // A pin whose item is gone or still loading stays, so its row can say so; a terminal of a session answers to its session's pin.
        let tags = crate::daemon::with_terminal_tags(|t| t.clone());
        pins.retain(|p| match p.kind {
            PinKind::Session => sessions.iter().find(|s| s.id == p.app_id()).is_none_or(|s| filter.matches(s)),
            PinKind::Terminal => match sessions.iter().find(|s| s.terminals.iter().any(|t| t.address == p.app_id())) {
                Some(s) => filter.matches(s),
                None => loose.iter().find(|l| l.terminal.address == p.app_id()).is_none_or(|l| filter.matches_terminal(Some(p.machine.as_str()), tags.of(&l.terminal.address), &l.terminal.label)),
            },
        });
        let rows = self.pinned_tree.pinned_rows(&pins, &sessions, &loose);
        Some((pins, sessions, rows))
    }

    /// The pinned terminals that no daemon session holds (a plain terminal), as the window names them (`terminal_name`).
    fn loose_terminals(&self, pins: &[PinEntry], sessions: &[Session]) -> Vec<LooseTerminal> {
        let m = &self.model;
        let focused = m.focused_pane();
        pins.iter()
            .filter(|p| p.kind == PinKind::Terminal)
            .filter_map(|p| {
                let address = p.app_id();
                if sessions.iter().any(|s| s.terminals.iter().any(|t| t.address == address)) {
                    return None;
                }
                let pane = m.pane_of(&address)?;
                let tab = m.tab_of(&pane)?;
                let program = self.live.contains_key(&address).then(|| self.program(&address));
                // `terminal_name`'s rule, the same one the Terminals section shows.
                let renamed = tab.root.find(&pane)?.title.clone().or_else(|| (tab.root.terminals().len() == 1).then(|| tab.name.clone()));
                let program_name = program.as_ref().filter(|p| !p.get("shell").and_then(Value::as_bool).unwrap_or(false)).and_then(|p| p.get("name")).and_then(Value::as_str);
                let home = crate::mods::home().to_string_lossy().into_owned();
                let label =
                    crate::terminal_name::display_name(&crate::terminal_name::Facts { renamed: renamed.as_deref(), program: program_name, cwd: self.cwds.get(&address).map(String::as_str) }, &home);
                let agent = program.as_ref().and_then(|p| p.get("agent")).and_then(Value::as_bool).unwrap_or(false);
                let tint = program.as_ref().and_then(|p| p.get("tint")).and_then(Value::as_bool).unwrap_or(true);
                let icon = program.as_ref().and_then(|p| p.get("icon")).and_then(Value::as_str).filter(|_| agent).map(|i| (i.to_owned(), tint));
                let terminal = SessionTerminal { focused: focused.as_deref() == Some(pane.as_str()), status: m.status(&address), address, pane, label, agent, icon };
                Some(LooseTerminal { terminal })
            })
            .collect()
    }

    /// The Pinned section: chats, sessions and terminals in the order they were pinned, whatever machine they are on.
    fn render_pinned(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        let snapshot = self.pinned_snapshot();
        let load = match &snapshot {
            Some((pins, ..)) => ui::Load::Ready(pins.len()),
            None => ui::Load::Loading,
        };
        let (pins, sessions, rows) = snapshot.unwrap_or_default();
        let cursor = (self.pinned_keys && self.session_tree_by_keyboard.shows()).then(|| self.pinned_tree.cursor_at(&rows)).flatten();
        let narrow = self.block_width(block).is_some_and(|w| w < RAIL);
        let meter = self.section_meter(block, cx);
        let body = if narrow {
            meter.few_rows(section::flat_rows(pins.iter().map(|_| false)), cx);
            let marks = pins.iter().filter(|p| p.kind == PinKind::Session).filter_map(|p| sessions.iter().find(|s| s.id == p.app_id()));
            div().pt(z(6.0)).flex().flex_col().items_center().gap(z(6.0)).children(marks.map(|s| self.session_mark(s, cx)))
        } else {
            meter.few_rows(row_window::sizes(&rows, &spaced_groups(&rows)), cx);
            // Each pin makes exactly one depth-0 row; a session's terminals below it are deeper.
            let keys = std::rc::Rc::new(pins.iter().map(PinEntry::key).collect::<Vec<_>>());
            let mut heads = 0;
            let items = rows.iter().enumerate().map(|(i, row)| {
                let slot = (row.depth == 0).then(|| {
                    heads += 1;
                    PinSlot { at: heads - 1, keys: keys.clone() }
                });
                self.tree_row(row, cursor == Some(i), Place::Pinned, slot, None, false, cx)
            });
            div().flex().flex_col().children(items.collect::<Vec<_>>())
        };
        div()
            .id("pinned-tree")
            .track_focus(&self.pinned_focus)
            .key_context("SessionTree")
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .text_size(z(tokens::text::FIELD))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| this.pinned_key(ev, window, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.session_tree_by_keyboard.pointer();
                    this.pinned_focus.focus(window, cx);
                    cx.notify();
                }),
            )
            .child(
                meter.measure(
                    SectionPart::Head,
                    div()
                        .flex()
                        .flex_col()
                        .when(!narrow, |d| d.child(self.tree_heading(block, pins.len(), Section::Pinned, cx)))
                        .when(!narrow, |d| d.children(ui::load_note("pinned-note", &load, |n| *n == 0, PINNED_EMPTY, ui::Place::List))),
                ),
            )
            .child(div().id("pinned-tree-rows").flex_1().min_h_0().overflow_y_scroll().pb(z(section_size::rows_end(!pins.is_empty()))).child(meter.measure(SectionPart::Rows, body)))
            .into_any_element()
    }

    /// The Inbox section: the heading every section has, then the panel's rows.
    fn render_inbox_panel(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some((panel, _)) = &self.inbox_panel else { return div().into_any_element() };
        // The Sessions section may be hidden, and then nothing else keeps the dropdown's values current.
        self.sync_code_filter_fields(cx);
        let filter = self.code_filter();
        panel.update(cx, |p, cx| p.set_filter(filter, cx));
        let unread = panel.read(cx).total_unread() as usize;
        let meter = self.section_meter(block, cx);
        panel.update(cx, |p, _| p.set_meter(meter.clone()));
        let heading = meter.measure(SectionPart::Head, self.tree_heading(block, unread, Section::Inbox, cx));
        div().size_full().flex().flex_col().min_h_0().child(heading).child(div().flex_1().min_h_0().child(panel.clone())).into_any_element()
    }

    /// The Workflows section: the heading every section has, then the panel's rows.
    fn render_workflows_panel(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some((panel, _)) = &self.workflows_panel else { return div().into_any_element() };
        self.sync_code_filter_fields(cx);
        let filter = self.code_filter();
        panel.update(cx, |p, cx| p.set_filter(filter, cx));
        let count = panel.read(cx).count();
        let meter = self.section_meter(block, cx);
        panel.update(cx, |p, _| p.set_meter(meter.clone()));
        let heading = meter.measure(SectionPart::Head, self.tree_heading(block, count, Section::Workflows, cx));
        div().size_full().flex().flex_col().min_h_0().child(heading).child(div().flex_1().min_h_0().child(panel.clone())).into_any_element()
    }

    /// The Tasks section: the tasks still to do that the tab's filter lets through, under their machines.
    /// A click opens the task on the Tasks page; the menu has Open and Edit.
    fn render_tasks_section(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        self.sync_code_filter_fields(cx);
        let filter = self.code_filter();
        let (loaded, any, entries) = crate::daemon::with_tasks(|t| (t.loaded, !t.items.is_empty(), crate::sidebar_list::tasks(&t.items, &filter)));
        let empty = (loaded && entries.is_empty()).then_some(if any && !filter.is_empty() { "No task to do matches the filter." } else { "No tasks to do." });
        self.render_listed_section(block, Section::Tasks, entries, empty, cx)
    }

    /// The Schedules section: every workspace's schedules that the tab's filter lets through (a schedule by its own tags or its
    /// workspace's), under their machines. A click opens the workspace's editor; the menu has Edit... and Open workspace.
    fn render_schedules_section(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        self.sync_code_filter_fields(cx);
        let filter = self.code_filter();
        let (any, entries) =
            crate::daemon::with_workspaces(|w| (w.items.values().any(|r| r["schedules"].as_array().is_some_and(|s| !s.is_empty())), crate::sidebar_list::schedules(w.items.values(), &filter)));
        let empty = entries.is_empty().then_some(if any && !filter.is_empty() { "No schedule matches the filter." } else { "No schedules yet. Add one in a workspace's settings." });
        self.render_listed_section(block, Section::Schedules, entries, empty, cx)
    }

    /// The Runs section: the newest runs the tab's filter lets through (a run by its own tags or its session's), under their
    /// machines. A click opens the run on the Runs page; the menu has Open and Edit tags....
    fn render_runs_section(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        self.sync_code_filter_fields(cx);
        let filter = self.code_filter();
        let (loaded, any, entries) = crate::daemon::with_sessions_and_runs(|s, r| (r.loaded, !r.items.is_empty(), crate::sidebar_list::runs(r.newest_first(), &session_tags(s), &filter)));
        let empty = (loaded && entries.is_empty()).then_some(if any && !filter.is_empty() { "No run matches the filter." } else { "No runs yet." });
        self.render_listed_section(block, Section::Runs, entries, empty, cx)
    }

    /// The Drive section: the tagged Drive documents and folders the tab's filter lets through, under their machines. A click opens a
    /// document on the Drive page, or a folder's project; the menu has Open and Edit tags....
    fn render_drive_section(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        self.sync_code_filter_fields(cx);
        let filter = self.code_filter();
        let (any, entries) = crate::daemon::with_drive_tags(|d| (!d.items.is_empty(), crate::sidebar_list::drive(d.items.iter(), &filter)));
        let empty = entries.is_empty().then_some(if any && !filter.is_empty() { "No Drive item matches the filter." } else { "No tagged Drive items yet. Tag a document from its menu in Drive." });
        self.render_listed_section(block, Section::Drive, entries, empty, cx)
    }

    /// A section of `sidebar_list` entries: its heading, a label per machine and a row per entry, its empty line, and the strip
    /// for the machines that do not answer.
    fn render_listed_section(&self, block: &str, kind: Section, entries: Vec<crate::sidebar_list::Entry>, empty: Option<&'static str>, cx: &mut Context<Self>) -> AnyElement {
        use crate::sidebar_list::{Line, lines};
        let count = entries.len();
        let prefix = kind.listed_prefix();
        let meter = self.section_meter(block, cx);
        // Tasks of a machine that does not answer come from the hub's copy: the strip says so, under the list.
        let strip = crate::daemon::with_machines(|m| {
            let mut seen: Vec<&str> = entries.iter().map(|e| e.machine.as_str()).filter(|n| *n != crate::daemon::LOCAL_MACHINE).collect();
            // The scoped machine's strip shows even with no rows: an empty list is why it is needed most.
            let scoped = crate::machine_scope::get().0;
            seen.extend(scoped.as_deref().filter(|n| *n != crate::daemon::LOCAL_MACHINE));
            seen.sort_unstable();
            seen.dedup();
            seen.into_iter()
                .filter_map(|name| {
                    m.items
                        .get(name)
                        .filter(|r| r["link"] != "connected")
                        .map(|r| ui::connection_strip::line(crate::new_session::machine_label(name), r["error"].as_str().or(r["link"].as_str()).unwrap_or("offline")))
                })
                .collect::<Vec<_>>()
        });
        let lines = lines(entries);
        meter.few_rows(section::flat_rows(lines.iter().map(|line| matches!(line, Line::Machine(_)))), cx);
        let rows: Vec<AnyElement> = lines
            .into_iter()
            .enumerate()
            .map(|(at, line)| match line {
                // The machine is a label over its rows, not a level of them (t-dalo9ohv).
                Line::Machine(name) => section::label(section::Label::Machine, crate::new_session::machine_label(&name).to_owned(), at > 0).into_any_element(),
                Line::Entry(entry) => self.listed_row(kind, prefix, entry, cx),
            })
            .collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .child(meter.measure(
                SectionPart::Head,
                div().flex().flex_col().child(self.tree_heading(block, count, kind, cx)).when_some(empty, move |d, t| d.child(ui::empty_hint(t).debug_selector(move || format!("{prefix}-empty")))),
            ))
            .child(
                div()
                    .id(SharedString::from(format!("{prefix}-rows")))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(z(section_size::rows_end(empty.is_none())))
                    .children(rows)
                    .children(meter.rows_marks()),
            )
            .child(meter.measure(SectionPart::Foot, div().children(ui::connection_strip::strip(kind.listed_strip(), strip))))
            .into_any_element()
    }

    fn listed_row(&self, kind: Section, prefix: &'static str, entry: crate::sidebar_list::Entry, cx: &mut Context<Self>) -> AnyElement {
        const GROUP: &str = "listed-section-row";
        let selector = format!("{prefix}-row-{}", entry.id);
        let anchor = format!("{prefix}-more-{}", entry.id);
        let (open, menu, button) = (entry.id.clone(), entry.id.clone(), entry.id.clone());
        let rows = self.tree_rows.clone();
        let faded = |part: Div| part.when(entry.off, |d| d.opacity(tokens::fade::INACTIVE));
        ui::tree::SESSIONS
            .row(0, None, faded(div()).child(ui::icon(entry.icon, sidebar_icons::ROW_ICON, c(entry.tone))), faded(div()).truncate().child(entry.title.clone()))
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .group(GROUP)
            .cursor_pointer()
            .hover(|s| s.bg(c("row_step")))
            .when_some(entry.tip.clone(), |d, tip| d.tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.clone().into())).into()))
            .on_click(cx.listener(move |this, _, window, cx| match kind {
                Section::Schedules => {
                    let workspace = crate::sidebar_list::split_schedule(&open).map_or(open.as_str(), |(w, _)| w).to_owned();
                    this.run("workspace.open", json!({ "id": workspace }), window, cx);
                }
                Section::Runs => this.run("runs.open", json!({ "id": open }), window, cx),
                Section::Drive => this.run("drive.open", drive_open_args(&open), window, cx),
                _ => this.run("tasks.open", json!({ "id": open }), window, cx),
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_listed_menu(kind, &menu, None, window, cx);
                }),
            )
            .child(ui::hidden_on_hover(faded(section::marks(crate::inbox_view::panel::tag_mark(&entry.tags))), GROUP))
            .child(section::hover_buttons(
                GROUP,
                RowFill::Hover,
                sidebar_icons::row_button(SharedString::from(anchor.clone()), Icon::MoreVertical)
                    .child(self.tree_rows.track(anchor.clone()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_listed_menu(kind, &button, rows.bounds(&anchor), window, cx);
                    })),
            ))
            .into_any_element()
    }

    fn open_listed_menu(&mut self, kind: Section, id: &str, anchor: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(bounds) = anchor {
            ktrlr_shell::clicked::set(bounds);
        }
        let spec = match (kind, crate::sidebar_list::split_schedule(id)) {
            (Section::Schedules, Some((workspace, _))) => items_menu(&[
                ("Edit...".to_owned(), "square-pen", "schedule.edit", json!({ "id": id }), false),
                ("Open workspace".to_owned(), "file-text", "workspace.open", json!({ "id": workspace }), false),
            ]),
            (Section::Drive, _) => drive_item_menu(id),
            (Section::Runs, _) => items_menu(&[("Open".to_owned(), "file-text", "runs.open", json!({ "id": id }), false), ("Edit tags...".to_owned(), "tag", "run.edit", json!({ "id": id }), false)]),
            _ => items_menu(&[("Open".to_owned(), "file-text", "tasks.open", json!({ "id": id }), false), ("Edit...".to_owned(), "square-pen", "task.edit", json!({ "id": id }), false)]),
        };
        self.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
    }

    /// A pin whose target the app cannot find: dimmed and never hidden, so Unpin is always there.
    fn missing_pin_row(&self, el: Stateful<Div>, row: &Row, cx: &mut Context<Self>) -> Stateful<Div> {
        let NodeId::Pin(key) = &row.id else { return el };
        let (kind, id) = key.split_once(':').map(|(k, i)| (k.to_owned(), i.to_owned())).unwrap_or_default();
        let tip = format!("This {kind} is not loaded. Its machine may be offline, or it may have ended.");
        let unpin_id = format!("pinned-unpin-{key}");
        tree::SESSIONS
            .shape(el, 0)
            // The button's own padding, so its word ends where the other rows' marks do.
            .pr(z(section::EDGE - 6.0))
            .text_color(c("muted"))
            .opacity(tokens::fade::INACTIVE)
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone().into())).into())
            .child(drawn(div().min_w_0().truncate().child(row.label.clone()), Drawn::Lead(0)))
            .child(div().flex_1())
            .child(
                div()
                    .id(SharedString::from(unpin_id.clone()))
                    .debug_selector(move || unpin_id.clone())
                    .flex_none()
                    .px(z(6.0))
                    .h(z(20.0))
                    .flex()
                    .items_center()
                    .rounded(z(tokens::radius::CONTROL_SM))
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("dim"))
                    .cursor_pointer()
                    .hover(|s| s.bg(c("selected")).text_color(c("foreground")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.run("pin.remove", json!({ kind.as_str(): id }), window, cx);
                    }))
                    .child("Unpin"),
            )
    }

    /// Gives the filter bar's filter field the keyboard.
    pub(super) fn open_code_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.code_filter.update(cx, |q, cx| q.focus(window, cx));
        cx.notify();
    }

    /// Esc in the filter clears it first; on an empty one the keyboard goes back to the tree.
    pub(super) fn code_search_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.code_filter.read(cx).text(cx).is_empty() {
            window.focus(&self.session_tree_focus, cx);
            cx.notify();
        } else {
            self.run("page.filter", json!({ "filter": "" }), window, cx);
            self.code_filter.update(cx, |q, cx| q.focus(window, cx));
        }
    }

    /// The shown Code tab, when the window shows one: its filter and views live in the filter bar.
    pub(super) fn code_page(&self) -> Option<String> {
        let tabs = crate::pages::load(&crate::pages::kinds());
        tabs.active_tab().filter(|t| t.kind == self.layout_name && t.kind == "code").map(|t| t.id.clone())
    }

    /// The Code tab's view switcher: its menu lists the views and saves the tab's filter as one.
    /// A dot says the tab's filter differs from its view.
    fn views_button(&self, page: String, cx: &mut Context<Self>) -> impl IntoElement {
        let (_, edited) = crate::views::switch_label(&page, "Sessions");
        sidebar_icons::header_button("sessions-views", Icon::Bookmark)
            .tooltip(|_, cx| cx.new(|_| Tip("Views".into())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| this.run("saved_view.menu", json!({ "id": page }), window, cx)))
            .when(edited, |d| d.child(div().absolute().top(z(3.0)).right(z(3.0)).size(z(5.0)).rounded_full().bg(c("accent"))))
    }

    /// The sidebar's one Sections button: which sections show, as a section header's right-click offers.
    /// Hayden (t-vup1auor): one button, at the top, not a second one in the footer.
    fn sections_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        sidebar_icons::header_button("sidebar-sections", Icon::Layers)
            .debug_selector(|| "sidebar-sections".into())
            .tooltip(|_, cx| cx.new(|_| Tip("Sidebar sections".into())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| this.open_sections_menu(None, window, cx)))
    }

    /// The Code tab's filter bar, at the top of the sidebar: the filter that every section answers to and
    /// the tab's views. It is the page's filter, not one section's, so it sits above them all (t-rjx45255).
    /// The views button shows only on a Code tab, which has views; the field keeps its place either way.
    fn render_filter_bar(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        let _part = crate::bench::part("window: filter bar");
        let narrow = self.block_width(block).is_some_and(|w| w < RAIL);
        let page = self.code_page();
        div()
            .id("filter-bar")
            .size_full()
            .flex()
            .items_center()
            .gap(z(2.0))
            // The search icon lines up with the section titles below, the
            // buttons with their header buttons.
            .pl(z(16.0))
            .pr(z(12.0))
            .bg(c("section_header"))
            .border_b_1()
            .border_color(c("border"))
            .text_size(z(tokens::text::BODY))
            .when(!narrow, |d| {
                d.child(div().id("filter-field").flex_1().min_w_0().child(self.code_filter.clone())).when_some(page, |d, page| d.child(self.views_button(page, cx))).child(self.sections_button(cx))
            })
            .into_any_element()
    }

    /// The shape of every section header: the title, its count, then its buttons (sidebar's `heading`).
    fn tree_heading(&self, block: &str, count: usize, kind: Section, cx: &mut Context<Self>) -> impl IntoElement {
        let folded = self.shown_chrome().find(block).is_some_and(|n| n.collapsed);
        let section = block.to_owned();
        let menu_section = section.clone();
        let (chats, pinned, inbox, workflows) = (kind == Section::Chats, kind == Section::Pinned, kind == Section::Inbox, kind == Section::Workflows);
        let listed = matches!(kind, Section::Tasks | Section::Schedules | Section::Runs | Section::Drive);
        let heading_id = match kind {
            Section::Pinned => "pinned-heading",
            Section::Inbox => "inbox-heading",
            Section::Workflows => "workflows-heading",
            Section::Tasks => "tasks-heading",
            Section::Schedules => "schedules-heading",
            Section::Runs => "runs-heading",
            Section::Drive => "drive-heading",
            Section::Sessions | Section::Chats => "sessions-heading",
        };
        let label = match kind {
            Section::Sessions => "Sessions".to_owned(),
            Section::Chats => crate::sessions::CHATS_LABEL.to_owned(),
            Section::Pinned => "Pinned".to_owned(),
            Section::Inbox => "Inbox".to_owned(),
            Section::Workflows => "Workflows".to_owned(),
            Section::Tasks => "Tasks".to_owned(),
            Section::Schedules => "Schedules".to_owned(),
            Section::Runs => "Runs".to_owned(),
            Section::Drive => "Drive".to_owned(),
        };
        let mut actions = Vec::new();
        match kind {
            Section::Sessions => actions.push(self.sort_button(cx).into_any_element()),
            Section::Chats => actions.push(self.workspaces_button(cx).into_any_element()),
            Section::Inbox => {
                actions.push(
                    sidebar_icons::header_button("inbox-refresh-all", Icon::Retry)
                        .tooltip(|_, cx| cx.new(|_| Tip("Refresh".into())).into())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| this.run("inbox.refresh", json!({}), window, cx)))
                        .into_any_element(),
                );
                actions.push(
                    sidebar_icons::header_button("inbox-new-folder", Icon::Folder)
                        .tooltip(|_, cx| cx.new(|_| Tip("New folder".into())).into())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| this.run("inbox_folder.new", json!({}), window, cx)))
                        .into_any_element(),
                );
                actions.push(
                    sidebar_icons::header_button("inbox-new", Icon::Plus)
                        .tooltip(|_, cx| cx.new(|_| Tip("New inbox".into())).into())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| this.run("inbox.new", json!({}), window, cx)))
                        .into_any_element(),
                );
            }
            Section::Workflows => actions.push(
                sidebar_icons::header_button("workflows-new", Icon::Plus)
                    .tooltip(|_, cx| cx.new(|_| Tip("New workflow".into())).into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| this.run("workflow.new", json!({}), window, cx)))
                    .into_any_element(),
            ),
            Section::Pinned | Section::Tasks | Section::Schedules | Section::Runs | Section::Drive => {}
        }
        if !pinned && !inbox && !workflows && !listed {
            actions.push(
                sidebar_icons::header_button("sessions-new", Icon::Plus)
                    .debug_selector(|| "sessions-new".to_owned())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| this.run("session.new", if chats { json!({ "kind": "chat" }) } else { json!({}) }, window, cx)))
                    .into_any_element(),
            );
        }
        ui::section_header(heading_id, label, actions, Some(count), folded)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_sections_menu(Some(&menu_section), window, cx);
                }),
            )
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| this.run("layout.collapse", json!({ "id": section }), window, cx)))
    }

    /// The Chats heading's folder button: a menu that makes a workspace or registers an existing folder.
    fn workspaces_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (rows, anchor) = (self.tree_rows.clone(), "workspaces-menu".to_owned());
        sidebar_icons::header_button("sessions-workspaces", Icon::Folder)
            .tooltip(|_, cx| cx.new(|_| Tip(crate::sessions::WORKSPACE_LABEL.into())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.tree_rows.track(anchor.clone()))
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(bounds) = rows.bounds(&anchor) {
                    ktrlr_shell::clicked::set(bounds);
                }
                let spec = items_menu(&[
                    (strings::new_item(), "folder-plus", "workspace.new", json!({}), false),
                    (strings::ADD_ITEM.to_owned(), "folder", "workspace.new", json!({ "existing": true }), false),
                ]);
                this.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
            }))
    }

    /// The heading's sort menu, the one the Agents section has (`sessions.sort`).
    fn sort_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::sessions::tree::Order;
        let order = self.session_tree.order;
        sidebar_icons::header_button("sessions-sort", if order == Order::Priority { Icon::List } else { Icon::Layers })
            .tooltip(move |_, cx| cx.new(|_| Tip(format!("Sort sessions: {}", order.label()).into())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| this.run("sessions.sort", json!({}), window, cx)))
    }

    /// The sidebar's section picker, the same popup the sidebar headers open.
    /// `section`: the header it opened from, which the menu can also move.
    pub(super) fn open_sections_menu(&mut self, section: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        // No height: a popup is as tall as its rows, up to the window's room.
        let spec = json!({ "mod": "sidebar", "kind": "popup", "width": 220, "props": { "menu": "sections", "section": section } });
        self.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
    }

    fn tree_row(&self, row: &Row, cursor: bool, place: Place, pin: Option<PinSlot>, group: Option<GroupSlot>, spaced: bool, cx: &mut Context<Self>) -> AnyElement {
        let clicked = row.clone();
        let key = place.key(&row.id);
        let el = div()
            .id(SharedString::from(format!("sessions-row-{key}")))
            .debug_selector(move || format!("sessions-row-{key}"))
            .w_full()
            .flex()
            .items_center()
            .when(!is_label(&row.id), |d| drawn(d, Drawn::Row(row.level)))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener({
                    let id = row.id.clone();
                    // Another row keeps the keyboard where it is, so the field never blurs: save it here.
                    move |this, _, window, cx| {
                        if let Some(rename) = this.tree_rename.take_if(|r| r.node != id || r.place != place) {
                            this.save_tree_rename(&rename, window, cx);
                            cx.notify();
                        }
                    }
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                // The second click of a rename's double-click would open the row and take the keyboard.
                if this.tree_rename.is_some() {
                    return;
                }
                let action = match place {
                    Place::Tree => this.session_tree.click(&clicked),
                    Place::Chats => this.chats_tree.click(&clicked),
                    Place::Pinned => this.pinned_tree.click(&clicked),
                };
                this.session_tree_open(action, window, cx);
                cx.notify();
            }));
        let el = match &row.id {
            NodeId::Machine(_) | NodeId::Repo { .. } | NodeId::Workspace(_) | NodeId::Group(_) => self.group_row(el, row, spaced, cx),
            NodeId::Session(session) => {
                let el = self.session_row(el, row, place, cx);
                let el = match group {
                    Some(slot) => self.session_reorder(el, slot, row, cx),
                    None => el,
                };
                let el = self.session_file_drop(el, session.clone(), cx);
                self.row_actions(el, row, place, cx)
            }
            NodeId::Terminal { .. } if self.asks_to_stop(&row.id, place) => self.stop_ask_row(el, row, place, cx),
            NodeId::Terminal { session, pane } => {
                let el = self.terminal_row(el, row, place, cx);
                let el = if place == Place::Pinned { el } else { self.row_reorder(el, session, pane, row, cx) };
                self.row_actions(el, row, place, cx)
            }
            NodeId::Pin(_) => self.missing_pin_row(el, row, cx),
        };
        let el = match pin {
            Some(slot) => self.pin_reorder(el, slot, row, cx),
            None => el,
        };
        el.when(cursor && !row.active, ui::keyboard_focus).into_any_element()
    }

    /// What a session or terminal row shares with its tab (ui-design skill,
    /// "Inline rename and row actions"): a double-click renames it in place, and an
    /// X on hover closes it.
    fn row_actions(&self, el: Stateful<Div>, row: &Row, place: Place, cx: &mut Context<Self>) -> Stateful<Div> {
        let renamed = row.clone();
        let menu = row.id.clone();
        let renaming = self.renaming(&row.id, place);
        let key = place.key(&row.id);
        let state = match &row.id {
            NodeId::Session(id) => self.session_state(id),
            _ => None,
        };
        let making = matches!(state.as_deref(), Some("creating" | "failed"));
        // A terminal no tab shows has nothing to press, and a bare backing would only cut its title.
        let has_buttons = matches!(row.id, NodeId::Session(_)) || self.has_menu(&row.id) || self.tree_close_command(&row.id).is_some();
        let failed_create_run = row.note.as_ref().filter(|_| state.as_deref() == Some("failed")).and_then(|n| n.run_id.clone());
        let button = |name: &str, glyph: Icon| {
            let id = format!("sessions-{name}-{key}");
            sidebar_icons::row_button(SharedString::from(id.clone()), glyph).debug_selector(move || id.clone()).on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        let actions = div()
            .flex()
            .gap(z(2.0))
            .when(row.stopped && matches!(row.id, NodeId::Session(_)), |d| d.child(self.start_button(&row.id, row.offline.as_ref().map(Offline::reason), cx)))
            // Hive's session row: + adds a terminal or agent to it.
            .when(matches!(row.id, NodeId::Session(_)) && !making, |d| {
                let NodeId::Session(space) = &row.id else { return d };
                let space = space.clone();
                if let Some(why) = row.offline.as_ref().map(Offline::reason) {
                    return d.child(button("add", Icon::Plus).opacity(tokens::fade::DISABLED).tooltip(move |_, cx| cx.new(|_| Tip(why.clone().into())).into()));
                }
                d.child(button("add", Icon::Plus).on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let spec = json!({ "mod": "new-menu", "kind": "popup", "width": 250, "height": 420, "props": { "space": space, "session": true } });
                    this.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
                })))
            })
            // A failed create starts over from its row.
            .when_some(failed_create_run.clone(), |d, run| {
                d.child(button("retry", Icon::Retry).tooltip(|_, cx| cx.new(|_| Tip("Retry".into())).into()).on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.run("run.retry", json!({ "id": run }), window, cx);
                })))
            })
            // The right-click menu, hung from the button.
            .when(self.has_menu(&row.id), |d| {
                let (rows, anchor, id) = (self.tree_rows.clone(), format!("more-{key}"), row.id.clone());
                d.child(button("more", Icon::MoreVertical).child(self.tree_rows.track(anchor.clone())).on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    if let Some(bounds) = rows.bounds(&anchor) {
                        ktrlr_shell::clicked::set(bounds);
                    }
                    this.open_row_menu(&id, window, cx);
                })))
            })
            // A session's Recycle lives in its menu; a terminal row closes from its X, as its tab does. An agent's row ends only
            // that agent, and asks first while it is mid-turn.
            .when(matches!(row.id, NodeId::Terminal { .. }) && self.tree_close_command(&row.id).is_some(), |d| {
                let (id, busy) = (row.id.clone(), agent_busy(row));
                d.child(button("close", Icon::Close).on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_tree_row(&id, place, busy, window, cx);
                })))
            });
        el.group(ROW)
            .relative()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    if ev.click_count == 2 && this.tree_rename.is_none() {
                        // Before the tree's own mouse-down, which would take the keyboard from the field.
                        cx.stop_propagation();
                        this.start_tree_rename(&renamed, place, window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_row_menu(&menu, window, cx);
                }),
            )
            .when(!renaming && has_buttons, |el| el.child(section::hover_buttons(ROW, RowFill::of(row.active, false), actions)))
    }

    fn renaming(&self, node: &NodeId, place: Place) -> bool {
        self.tree_rename.as_ref().is_some_and(|r| &r.node == node && r.place == place)
    }

    /// The daemon's word for a session's state.
    pub(super) fn session_state(&self, id: &str) -> Option<String> {
        crate::daemon::with_sessions(|d| d.items.get(id).and_then(|s| s["state"].as_str().map(str::to_owned)))
    }

    /// Whether a row has a menu. Every drawn row asks, so it does not build one.
    pub(super) fn has_menu(&self, node: &NodeId) -> bool {
        match node {
            NodeId::Session(_) | NodeId::Workspace(_) => true,
            NodeId::Terminal { pane, .. } => crate::sessions::unshown_conversation(pane).is_some() || self.model.tab_of(pane).is_some(),
            // A repository with no remote is grouped by its folder's path and has nothing to clone.
            NodeId::Repo { repo: Some(repo), .. } => !std::path::Path::new(repo).is_absolute(),
            _ => false,
        }
    }

    /// The menu a row's right-click and its ⋮ open: one definition for both.
    pub(super) fn row_menu(&self, node: &NodeId) -> Option<Value> {
        if !self.has_menu(node) {
            return None;
        }
        match node {
            NodeId::Session(id) => {
                let pinned = crate::daemon::with_pins(|p| p.is_pinned(crate::daemon::PinKind::Session, id));
                let notify = self.session_notify_mode(id).name();
                let (state, run, offline, chat, refuses, item) = crate::daemon::with_sessions(|d| {
                    let item = d.items.get(id);
                    (
                        item.and_then(|s| s["state"].as_str().map(str::to_owned)),
                        item.and_then(|s| s["run_id"].as_str().map(str::to_owned)),
                        item.and_then(Offline::of).map(|o| o.reason()),
                        item.is_some_and(|s| s["kind"] == "chat"),
                        item.map_or_else(|| json!([]), |s| s["refuses"].clone()),
                        item.cloned(),
                    )
                });
                let setup_failed = item.as_ref().is_some_and(|item| crate::daemon::with_runs(|runs| crate::sessions::unseen_setup_failure(item, runs)).is_some());
                Some(
                    json!({ "mod": "sidebar", "kind": "popup", "width": 216, "props": { "menu": "space", "space": id, "state": state, "run": run, "offline": offline, "chat": chat, "pinned": pinned, "notify": notify, "refuses": refuses, "setupFailed": setup_failed, "agent": item.as_ref().and_then(crate::sessions::agents::last_active), "agents": self.session_agent_actions(id) } }),
                )
            }
            // An agent in the conversation view that no pane shows has no tab or pane to menu: its own actions still apply.
            NodeId::Terminal { session, pane } if let Some((_, agent)) = crate::sessions::unshown_conversation(pane) => {
                Some(json!({ "mod": "sidebar", "kind": "popup", "width": 216, "props": { "menu": "agent", "session": session, "agent": agent, "actions": self.agent_actions(session, &agent, None) } }))
            }
            NodeId::Terminal { pane, .. } => Some(json!({ "mod": "menu", "kind": "popup", "width": 200, "props": self.terminal_menu(pane)? })),
            NodeId::Workspace(id) => {
                // An external workspace or one of an installed plugin is not in a folder of the person's collection, so it has
                // nothing to move or copy.
                let movable = crate::daemon::with_workspaces(|w| w.items.get(id).is_some_and(|r| r["external"] != true && r["run_path"].is_null()));
                let mut items =
                    vec![("Edit...".to_owned(), "square-pen", "workspace.edit", json!({ "id": id }), false), ("Open settings".to_owned(), "settings", "workspace.open", json!({ "id": id }), false)];
                if movable {
                    items.push(("Move to plugin...".to_owned(), "folder", "workspace.to_plugin", json!({ "id": id }), true));
                    items.push(("Copy to plugin...".to_owned(), "files", "workspace.to_plugin", json!({ "id": id, "copy": true }), false));
                }
                items.push((strings::delete_item(), "x", "workspace.delete", json!({ "id": id }), true));
                Some(items_menu(&items))
            }
            NodeId::Repo { repo: Some(repo), machine } => {
                let mut input = json!({ "repo": repo });
                if let Some(machine) = machine {
                    input["machine"] = json!(machine);
                }
                Some(items_menu(&[("Checkout settings...".to_owned(), "settings", "repo.checkout_settings", input, false)]))
            }
            _ => None,
        }
    }

    /// The menu of an inbox (`kind` "inbox") or a folder heading ("folder"), from its ⋮ button (`anchor`, which the menu hangs
    /// from) or a right-click.
    pub(super) fn open_inbox_menu(&mut self, kind: &str, id: &str, anchor: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((panel, _)) = &self.inbox_panel else { return };
        let panel = panel.read(cx);
        if let Some(mut rows) = panel.row_menu(kind, id) {
            if kind == "inbox"
                && let Some(row) = self.beside_row(id)
            {
                rows.insert(1, row);
            }
            self.open_row_menu_of(&rows, anchor, window, cx);
        }
    }

    /// The menu row that opens an inbox beside the shown session's focused pane. None where that cannot be: no session shows, or
    /// its tab has the inbox already.
    pub(super) fn beside_row(&self, inbox: &str) -> Option<crate::inbox_view::panel::MenuRow> {
        use super::{Content, Node};
        use crate::inbox_view::VIEW;
        let space = self.model.active_space().filter(|_| self.shows_tab())?.id.clone();
        self.view_content(&space, VIEW, json!({ "inbox": inbox })).ok()?;
        let shown = |n: &Node| matches!(n.content(), Some(Content::View { view, props }) if view == VIEW && props["inbox"] == inbox);
        if self.model.active_tab()?.root.panes().into_iter().any(shown) {
            return None;
        }
        let pane = self.model.focused_pane()?;
        let label = if is_chat(&space) { "Open beside this chat" } else { "Open beside this session" };
        Some((label.to_owned(), "panel-right", "pane.split", json!({ "direction": "right", "pane": pane, "view": VIEW, "props": { "inbox": inbox } }), false))
    }

    /// A popup of `rows`, hung from `anchor` when the click came from a button.
    pub(super) fn open_row_menu_of(&mut self, rows: &[crate::inbox_view::panel::MenuRow], anchor: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(bounds) = anchor {
            ktrlr_shell::clicked::set(bounds);
        }
        let borrowed: Vec<(String, &str, &str, Value, bool)> = rows.iter().map(|(label, icon, command, args, separated)| (label.clone(), *icon, *command, args.clone(), *separated)).collect();
        self.open_overlay(crate::mods::new_overlay_id(), items_menu(&borrowed), window, cx);
    }

    /// The menu of a workflow row, from its ⋮ button (`anchor`, which the menu hangs from) or a right-click.
    pub(super) fn open_workflow_menu(&mut self, workflow: &str, anchor: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(bounds) = anchor {
            ktrlr_shell::clicked::set(bounds);
        }
        let run_nodes = self.workflows_panel.as_ref().map(|(panel, _)| panel.read(cx).run_nodes_of(workflow)).unwrap_or_default();
        let mut rows = vec![
            ("Edit...".to_owned(), "square-pen", "workflow.edit", json!({ "workflow": workflow }), false),
            ("Open in editor".to_owned(), "file-text", "file.edit", json!({ "workflow": workflow }), false),
            ("Refresh".to_owned(), "rotate-ccw", "inbox.refresh", json!({ "workflow": workflow }), false),
        ];
        let single = run_nodes.len() == 1;
        rows.extend(run_nodes.into_iter().map(|node| {
            let label = if single { "Run now".to_owned() } else { format!("Run {node} now") };
            (label, "play", "workflow.run", json!({ "workflow": workflow, "node": node }), false)
        }));
        rows.extend([
            ("Move to plugin...".to_owned(), "folder", "workflow.to_plugin", json!({ "workflow": workflow }), true),
            ("Copy to plugin...".to_owned(), "files", "workflow.to_plugin", json!({ "workflow": workflow, "copy": true }), false),
            ("Delete workflow".to_owned(), "x", "workflow.delete", json!({ "workflow": workflow }), true),
        ]);
        let spec = items_menu(&rows);
        self.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
    }

    fn open_row_menu(&mut self, node: &NodeId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(spec) = self.row_menu(node) {
            self.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
        }
    }

    /// The row's label, or the field that renames it.
    fn row_label(&self, row: &Row, mono: bool, place: Place, cx: &mut Context<Self>) -> AnyElement {
        let key = place.key(&row.id);
        if let Some(r) = self.tree_rename.as_ref().filter(|r| r.node == row.id && r.place == place) {
            return ui::inline_edit(&r.input, cx)
                .debug_selector(move || format!("sessions-label-{key}"))
                .when(mono, |d| d.flex_1().font_family(settings::get().font_family.clone()).text_size(z(tokens::text::BODY)))
                // Ahead of the input, which takes Esc and Enter as its own actions.
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    let save = match ev.keystroke.key.as_str() {
                        "enter" => true,
                        "escape" => false,
                        _ => return,
                    };
                    cx.stop_propagation();
                    this.finish_tree_rename(save, window, cx);
                }))
                .into_any_element();
        }
        let what = if matches!(row.id, NodeId::Terminal { .. }) { Drawn::Text(row.level) } else { Drawn::Lead(row.level) };
        drawn(div(), what)
            .debug_selector(move || format!("sessions-label-{key}"))
            .min_w_0()
            .truncate()
            .when(mono, |d| d.flex_1().font_family(settings::get().font_family.clone()).text_size(z(tokens::text::BODY)))
            .child(row.label.clone())
            .into_any_element()
    }

    pub(super) fn start_tree_rename(&mut self, row: &Row, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        if self.tree_rename_command(&row.id, String::new()).is_none() {
            return;
        }
        let label = row.label.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(label));
        input.update(cx, |input, cx| {
            input.select_all(window, cx);
            input.focus(window, cx);
        });
        let events = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            // A click elsewhere saves, as in Hive; the keyboard already went where the person clicked.
            InputEvent::Blur => {
                if let Some(rename) = this.tree_rename.take() {
                    this.save_tree_rename(&rename, window, cx);
                }
                cx.notify();
            }
            // The field is as wide as its text.
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        self.tree_rename = Some(TreeRename { node: row.id.clone(), place, input, _events: events });
        cx.notify();
    }

    /// Enter saves and Esc cancels; either gives the keyboard back to the pane.
    pub(super) fn finish_tree_rename(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.tree_rename.take() else { return };
        if save {
            self.save_tree_rename(&rename, window, cx);
        }
        self.leave_session_tree(window, cx);
    }

    fn save_tree_rename(&mut self, rename: &TreeRename, window: &mut Window, cx: &mut Context<Self>) {
        let name = rename.input.read(cx).value().trim().to_owned();
        if let Some((command, args)) = self.tree_rename_command(&rename.node, name) {
            self.run(command, args, window, cx);
        }
    }

    /// A session renames its space (the daemon's session for a daemon one). A
    /// terminal alone in its tab renames the tab, so its tab and its row show
    /// one name; a terminal sharing a tab names its pane.
    fn tree_rename_command(&self, node: &NodeId, name: String) -> Option<(&'static str, Value)> {
        match node {
            NodeId::Session(id) => Some(("space.rename", json!({ "id": id, "name": name }))),
            NodeId::Terminal { pane, .. } => {
                let tab = self.model.tab_of(pane)?;
                Some(if tab.root.panes().len() == 1 { ("tab.rename", json!({ "id": tab.id, "name": name })) } else { ("pane.rename", json!({ "pane": pane, "name": name })) })
            }
            _ => None,
        }
    }

    /// A terminal closes as its tab would. The x of an agent's row ends only that agent: its pane closes (its terminal ends, or its
    /// conversation process through `conversation.close`), or, for a conversation no pane shows, `conversation.close` itself. The
    /// agent's other panes and the session's other agents stay (t-rcuruobn: the x of an extra agent in a chat stopped the chat). A chat
    /// stops when its last agent ends; the daemon does that. A daemon session's X is its lifecycle's Recycle, which asks first when the
    /// checkout has work at risk.
    pub(super) fn tree_close_command(&self, node: &NodeId) -> Option<(&'static str, Value)> {
        match node {
            NodeId::Terminal { session, pane } if let Some((_, agent)) = crate::sessions::unshown_conversation(pane) => Some(("conversation.close", json!({ "session": session, "agent": agent }))),
            NodeId::Terminal { pane, .. } => self.model.tab_of(pane).map(|_| ("pane.close", json!({ "pane": pane }))),
            // A failed create has nothing to recycle: its X deletes it. A creating one has no X until its run ends.
            NodeId::Session(id) => match crate::daemon::with_sessions(|d| d.items.get(id).map(|s| s["state"].as_str().unwrap_or_default().to_owned()))?.as_str() {
                "creating" => None,
                "failed" => Some(("session.delete", json!({ "id": id }))),
                _ if Self::kind_refusal(id, "session.recycle").is_some() => Some(("session.stop", json!({ "id": id }))),
                _ => Some(("session.recycle", json!({ "id": id }))),
            },
            _ => None,
        }
    }

    /// The agent a terminal row of a running session shows, by session and name: its terminal, its conversation pane, or the row of a
    /// conversation no pane shows. None for a shell, a view pane and a stopped session.
    pub(super) fn agent_of_row(&self, node: &NodeId) -> Option<crate::daemon::ConversationKey> {
        let NodeId::Terminal { session, pane } = node else { return None };
        let agent = match crate::sessions::unshown_conversation(pane) {
            Some((shown, agent)) => (shown == *session).then_some(agent)?,
            None => match self.model.tabs().find_map(|t| t.root.find(pane)).and_then(|n| n.content()) {
                Some(crate::layout::Content::View { view, props }) if view == crate::conversation_view::VIEW => crate::sessions::agents::of_pane(props)?.to_owned(),
                _ => crate::sessions::agents::at_terminal(session, &self.model.address_of(pane)?)?,
            },
        };
        let running =
            crate::sessions::agents::item(session).is_some_and(|item| item["state"] == "active" && crate::sessions::agents::named(&item, &agent).is_some_and(crate::sessions::agents::is_running));
        running.then(|| (session.clone(), agent))
    }

    /// A row's x, as `tree_close_command` says, except that an agent's row asks first while it is busy.
    pub(super) fn close_tree_row(&mut self, node: &NodeId, place: Place, busy: bool, window: &mut Window, cx: &mut Context<Self>) {
        if busy && self.agent_of_row(node).is_some() {
            self.tree_stop_ask = Some(StopAsk { node: node.clone(), place });
            // The question takes Enter and Esc through the tree's keys.
            self.place_focus(place).focus(window, cx);
            cx.notify();
            return;
        }
        if let Some((name, args)) = self.tree_close_command(node) {
            self.run(name, args, window, cx);
        }
    }

    fn answer_stop_ask(&mut self, stop: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ask) = self.tree_stop_ask.take() else { return };
        if stop && let Some((name, args)) = self.tree_close_command(&ask.node) {
            self.run(name, args, window, cx);
        }
        cx.notify();
    }

    fn asks_to_stop(&self, node: &NodeId, place: Place) -> bool {
        self.tree_stop_ask.as_ref().is_some_and(|a| a.node == *node && a.place == place) && self.agent_of_row(node).is_some()
    }

    fn place_focus(&self, place: Place) -> &FocusHandle {
        match place {
            Place::Tree => &self.session_tree_focus,
            Place::Chats => &self.chats_focus,
            Place::Pinned => &self.pinned_focus,
        }
    }

    /// An agent's row while it asks: the question where its label was, Keep and Stop at its end.
    fn stop_ask_row(&self, el: Stateful<Div>, row: &Row, place: Place, cx: &mut Context<Self>) -> Stateful<Div> {
        let key = place.key(&row.id);
        let quiet = Row { status: None, ..row.clone() };
        let question = div().flex_1().min_w_0().truncate().child("Stop the agent?").into_any_element();
        let answer = |name: &str, label: &'static str, kind: ButtonKind, stop: bool| {
            Button::new(SharedString::from(format!("sessions-{name}-{key}")), label, kind).in_row().on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.answer_stop_ask(stop, window, cx);
            }))
        };
        let (keep, stop) = (answer("stop-keep", "Keep", ButtonKind::Secondary, false), answer("stop", "Stop", ButtonKind::Primary, true));
        terminal_row_body(el, &quiet, question, false).text_color(c("muted")).child(div().flex().flex_none().gap(z(2.0)).child(keep).child(stop))
    }

    /// Where a terminal's tab sits among its space's tabs.
    fn tab_place(&self, pane: &str) -> Option<(String, usize)> {
        let tab = self.model.tab_of(pane)?;
        let at = self.model.space_of(&tab.id)?.tabs.iter().position(|t| t.id == tab.id)?;
        Some((tab.id.clone(), at))
    }

    /// Dragging a terminal row reorders its session's tabs. Rows of the
    /// same session draw a drop line, in the drag color, on the side the
    /// dragged one lands; a terminal never moves to another session here.
    fn row_reorder(&self, el: Stateful<Div>, session: &str, pane: &str, row: &Row, cx: &mut Context<Self>) -> Stateful<Div> {
        let Some((tab, at)) = self.tab_place(pane) else { return el };
        let drag = TreeDrag { session: session.to_owned(), tab: tab.clone(), from: at, row: row.clone(), width: None };
        let (over, dropped) = (session.to_owned(), session.to_owned());
        let (rows, key) = (self.tree_rows.clone(), row.id.key());
        el.child(self.tree_rows.track(key.clone()))
            .on_drag(drag, move |drag, _, _, cx| {
                let width = rows.bounds(&key).map(|b| b.size.width);
                cx.new(|_| TreeDrag { width, ..drag.clone() })
            })
            .drag_over::<TreeDrag>(move |style, drag, _, _| {
                let line = c(settings::DRAG);
                match (drag.session == over).then(|| drag.from.cmp(&at)) {
                    Some(std::cmp::Ordering::Greater) => style.border_t_2().border_color(line),
                    Some(std::cmp::Ordering::Less) => style.border_b_2().border_color(line),
                    _ => style,
                }
            })
            .on_drop(cx.listener(move |this, drag: &TreeDrag, window, cx| {
                if drag.session == dropped && drag.tab != tab {
                    this.run("tab.move", json!({ "id": drag.tab, "index": at + 1 }), window, cx);
                }
            }))
    }

    /// Files dropped from the file manager on a session or chat row go to that session: the row tints while they hover.
    fn session_file_drop(&self, el: Stateful<Div>, session: String, cx: &mut Context<Self>) -> Stateful<Div> {
        el.drag_over::<ExternalPaths>(|style, _, _, _| style.bg(c("hover")))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| this.drop_on_session(&session, paths.paths().to_vec(), window, cx)))
    }

    /// Dragging a session or chat row reorders its repo or workspace group. Rows of the same group, running or stopped as the
    /// dragged one is (stopped ones always sort last), draw the drop line, in the drag color, on the side it lands.
    fn session_reorder(&self, el: Stateful<Div>, slot: GroupSlot, row: &Row, cx: &mut Context<Self>) -> Stateful<Div> {
        let drag = SessionDrag { slot: slot.clone(), row: row.clone(), width: None };
        let (rows, key) = (self.tree_rows.clone(), row.id.key());
        let over = slot.clone();
        el.child(self.tree_rows.track(key.clone()))
            .on_drag(drag, move |drag, _, _, cx| {
                let width = rows.bounds(&key).map(|b| b.size.width);
                cx.new(|_| SessionDrag { width, ..drag.clone() })
            })
            .drag_over::<SessionDrag>(move |style, drag, _, _| {
                let line = c(settings::DRAG);
                match same_group(&drag.slot, &over).then(|| drag.slot.at.cmp(&over.at)) {
                    Some(std::cmp::Ordering::Greater) => style.border_t_2().border_color(line),
                    Some(std::cmp::Ordering::Less) => style.border_b_2().border_color(line),
                    _ => style,
                }
            })
            .on_drop(cx.listener(move |this, drag: &SessionDrag, window, cx| this.move_session(&drag.slot, &slot, window, cx)))
    }

    /// Stores the group's order with the dragged session in `target`'s place, and shows it before the daemon's `kv.changed`.
    fn move_session(&mut self, dragged: &GroupSlot, target: &GroupSlot, window: &mut Window, cx: &mut Context<Self>) {
        if !same_group(dragged, target) || dragged.at == target.at {
            return;
        }
        let stored = crate::daemon::with_session_orders(|o| o.get(target.machine.as_deref(), &target.key).map(<[String]>::to_vec)).unwrap_or_default();
        let order = dropped_order(&target.ids, dragged.at, target.at, &stored);
        crate::daemon::note_session_order(target.machine.as_deref(), &target.key, &order);
        let machine = target.machine.as_deref().unwrap_or(crate::daemon::LOCAL_MACHINE);
        let params = json!({ "ns": crate::daemon::SESSION_ORDER_NS, "key": target.key, "machine": machine, "value": order });
        let calls = self.session_calls.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Err(e) = cx.background_executor().spawn(async move { calls.lifecycle("kv.set", params) }).await else { return };
            let error = format!("{e:#}");
            let _ = this.update_in(cx, |this, window, cx| this.command_error("kv.set", &error, window, cx));
        })
        .detach();
        cx.notify();
    }

    /// Dragging a top-level pinned row reorders the pins. Rows draw the drop line, in the drag
    /// color, on the side the dragged pin lands, and a drop sends `pin.move` with the pin it
    /// lands before (none: after the last).
    fn pin_reorder(&self, el: Stateful<Div>, slot: PinSlot, row: &Row, cx: &mut Context<Self>) -> Stateful<Div> {
        let Some(key) = slot.keys.get(slot.at).cloned() else { return el };
        let drag = PinDrag { key, from: slot.at, row: row.clone(), width: None };
        let (rows, anchor) = (self.tree_rows.clone(), Place::Pinned.key(&row.id));
        let at = slot.at;
        el.child(self.tree_rows.track(anchor.clone()))
            .on_drag(drag, move |drag, _, _, cx| {
                let width = rows.bounds(&anchor).map(|b| b.size.width);
                cx.new(|_| PinDrag { width, ..drag.clone() })
            })
            .drag_over::<PinDrag>(move |style, drag, _, _| {
                let line = c(settings::DRAG);
                match drag.from.cmp(&at) {
                    std::cmp::Ordering::Greater => style.border_t_2().border_color(line),
                    std::cmp::Ordering::Less => style.border_b_2().border_color(line),
                    std::cmp::Ordering::Equal => style,
                }
            })
            .on_drop(cx.listener(move |this, drag: &PinDrag, window, cx| this.move_pin(drag, &slot, window, cx)))
    }

    /// Sends `pin.move` for a pin dropped on `slot`'s row, and shows the new order until the daemon's `pins` event.
    fn move_pin(&mut self, drag: &PinDrag, slot: &PinSlot, window: &mut Window, cx: &mut Context<Self>) {
        let (from, at) = (drag.from, slot.at);
        let before = match from.cmp(&at) {
            std::cmp::Ordering::Equal => return,
            std::cmp::Ordering::Greater => slot.keys.get(at),
            std::cmp::Ordering::Less => slot.keys.get(at + 1),
        };
        let Some((kind, id)) = drag.key.split_once(':') else { return };
        let mut input = json!({ kind: id });
        if let Some(before) = before {
            input["before"] = json!(before);
        }
        let mut order = slot.keys.to_vec();
        let moved = order.remove(from);
        order.insert(at, moved);
        let seq = crate::daemon::with_pins(|p| p.seq);
        self.pending_pin_order = Some((seq, order));
        self.run("pin.move", input, window, cx);
        cx.notify();
    }

    /// The menu mod's props for a terminal row: its tab's menu when it is
    /// alone in the tab (what the session tabs open), else its pane's.
    /// The pane menu of a terminal or agent row, also when the pane is alone in its tab: that is where its agent's actions are (#8).
    fn terminal_menu(&self, pane: &str) -> Option<Value> {
        let tab = self.model.tab_of(pane)?;
        let space = self.model.space_of(&tab.id)?.id.clone();
        let mut target = json!({ "pane": pane, "tab": tab.id, "space": space });
        if let Some(terminal) = self.model.address_of(pane) {
            target["terminal"] = json!(terminal);
        }
        Some(json!({ "tab": "pane", "target": target }))
    }

    /// A machine or tag heading: a quiet label, with what needs the person and a chevron only while it
    /// is folded. It is a section's label (`ui::section::label_row`) with room above it (`spaced`) instead of a rule (Hayden:
    /// "I don't like the line dividers there"). A workspace's "N ended" is a row, not a label.
    fn group_row(&self, el: Stateful<Div>, row: &Row, spaced: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let marked = matches!(row.id, NodeId::Repo { .. } | NodeId::Workspace(_));
        let open = row.expanded == Some(true);
        let offline = row.offline.as_ref().map(Offline::reason);
        let new = match &row.id {
            NodeId::Repo { repo: Some(repo), machine } => {
                let mut input = json!({ "repo": repo });
                if let Some(machine) = machine {
                    input["machine"] = json!(machine);
                }
                Some((format!("sessions-band-new-{}-{repo}", machine.as_deref().unwrap_or_default()), "session.new", input))
            }
            // The workspace id names its machine, and the row already says where: no dialog.
            NodeId::Workspace(id) => Some((format!("sessions-band-new-{id}"), "chat.new", json!({ "workspace": id }))),
            _ => None,
        };
        let fold = row.id.is_ended_fold();
        let menu = (marked && self.has_menu(&row.id)).then(|| row.id.clone());
        let more = menu.as_ref().map(|node| (node.clone(), format!("more-{}", row.id.key())));
        let el = el.group(BAND);
        let el = if fold { tree::SESSIONS.shape(el, row.level) } else { section::label_row(el, spaced) };
        el.text_color(c("dim"))
            .text_size(z(tokens::text::DETAIL))
            .hover(|s| s.bg(c("row_step")))
            .when_some(offline.clone(), |d, why| d.opacity(tokens::fade::INACTIVE).tooltip(move |_, cx| cx.new(|_| Tip(why.clone().into())).into()))
            .when_some(menu, |d, node| {
                d.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_row_menu(&node, window, cx);
                    }),
                )
            })
            .child(self.group_label(row, cx))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(z(2.0))
                    .mr(z(section::BUTTONS_END - section::EDGE))
                    .when_some(new, |d, (key, command, input)| d.child(self.band_new(key, command, input, offline.clone(), cx)))
                    .when_some(more, |d, (node, anchor)| d.child(self.band_more(node, anchor, cx))),
            )
            .when(!open, |d| d.children(status_icon(row.status)).child(glyph(SHUT, sidebar_icons::CHEVRON, c("dim"))))
    }

    /// A group's name. A workspace's name opens its editor and the rest of the row folds it.
    fn group_label(&self, row: &Row, cx: &mut Context<Self>) -> impl IntoElement {
        let key = row.id.key();
        let label = match &row.id {
            id if id.is_ended_fold() => drawn(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(row.label.clone()), Drawn::Lead(row.level)),
            NodeId::Machine(_) => section::label_text(section::Label::Machine, row.label.clone()),
            _ => section::label_text(section::Label::Group, row.label.clone()),
        };
        let label = label.debug_selector(move || format!("sessions-group-label-{key}"));
        let NodeId::Workspace(id) = &row.id else { return label.into_any_element() };
        let node = row.id.clone();
        let key = format!("sessions-band-edit-{id}");
        label
            .id(SharedString::from(key.clone()))
            .debug_selector(move || key.clone())
            .cursor_pointer()
            .hover(|s| s.text_color(c("foreground")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.session_tree_open(Some(Action::Open(node.clone())), window, cx);
            }))
            .into_any_element()
    }

    /// A band's "+": `session.new` with `input` (the dialog, on the repo) or `chat.new` (a chat in the workspace at once), on the machine the band is grouped under.
    /// It shows on hover, like Hive's. `offline`: why that machine cannot take a session; the button stays, faded.
    fn band_new(&self, key: String, command: &'static str, input: Value, offline: Option<String>, cx: &mut Context<Self>) -> impl IntoElement {
        let tip = offline.clone();
        sidebar_icons::row_button(SharedString::from(key.clone()), Icon::Plus)
            .debug_selector(move || key.clone())
            .opacity(0.0)
            .group_hover(BAND, |s| s.opacity(1.0))
            .when(offline.is_none(), |d| d.cursor_pointer())
            .when_some(tip, |d, why| d.tooltip(move |_, cx| cx.new(|_| Tip(why.clone().into())).into()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if offline.is_none() {
                    this.run(command, input.clone(), window, cx);
                }
            }))
    }

    /// A band's ⋮: the row's menu, hung from the button. It shows on hover beside the +.
    fn band_more(&self, node: NodeId, anchor: String, cx: &mut Context<Self>) -> impl IntoElement {
        let (rows, key) = (self.tree_rows.clone(), anchor.clone());
        sidebar_icons::row_button(SharedString::from(format!("sessions-{anchor}")), Icon::MoreVertical)
            .debug_selector(move || format!("sessions-{key}"))
            .opacity(0.0)
            .group_hover(BAND, |s| s.opacity(1.0))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.tree_rows.track(anchor.clone()))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if let Some(bounds) = rows.bounds(&anchor) {
                    ktrlr_shell::clicked::set(bounds);
                }
                this.open_row_menu(&node, window, cx);
            }))
    }

    /// A session's name leads its row, set in from its group's label (`ui::section`), and its colour is a small square at the row's end,
    /// after the zzz of a stopped one (Hayden's D1, t-8bishrsw).
    fn session_row(&self, el: Stateful<Div>, row: &Row, place: Place, cx: &mut Context<Self>) -> Stateful<Div> {
        let open = row.expanded != Some(false);
        let closes = self.has_menu(&row.id);
        let busy = row.note.as_ref().is_some_and(|n| !n.failed);
        let offline = row.offline.as_ref().map(Offline::reason);
        let dim = row.stopped || busy || offline.is_some();
        tree::SESSIONS
            .shape(el, row.level)
            .text_color(if dim { c("muted") } else { c("foreground") })
            .map(|d| if row.active { ui::quiet_selection(d) } else { d.hover(|s| s.bg(c("row_step"))) })
            .when_some(offline.clone(), |d, why| d.tooltip(move |_, cx| cx.new(|_| Tip(why.clone().into())).into()))
            .child(self.row_label(row, false, place, cx))
            .when_some(row.machine.clone(), |d, machine| d.child(ui::hidden_on_hover(machine_label(machine), ROW)))
            .child(ui::hidden_on_hover(tag_slot(row), ROW))
            .child(ui::hidden_on_hover(review_dot(row), ROW))
            .when(row.scheduled, |d| {
                d.child(
                    ui::hidden_on_hover(div().id(SharedString::from(format!("sessions-schedule-{}", row.id.key()))), ROW)
                        .flex_none()
                        .tooltip(|_, cx| cx.new(|_| Tip("Started by a schedule".into())).into())
                        .child(icon(Icon::Clock, sidebar_icons::ROW_ICON, c("dim"))),
                )
            })
            .child(div().flex_1())
            .when_some(row.note.clone(), |d, note| {
                let tone = if note.failed { ui::danger() } else { c("dim") };
                let run = note.run_id.clone();
                let dismissable = note.dismissable;
                let retry = note.retry;
                let row_session = match &row.id {
                    NodeId::Session(id) => Some(id.clone()),
                    _ => None,
                };
                let el = div()
                    .id(SharedString::from(format!("sessions-note-{}", row.id.key())))
                    .flex_none()
                    .max_w(z(124.0))
                    .flex()
                    .items_center()
                    .gap(z(5.0))
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(tone)
                    .when(note.busy, |d| d.child(ui::status_mark::spinner(sidebar_icons::ROW_ICON, c("dim"))))
                    .child(div().min_w_0().truncate().child(note.text.clone()))
                    .when_some(note.tip.clone(), |d, tip| d.tooltip(move |_, cx| cx.new(|_| Tip(tip.clone().into())).into()))
                    // A call the machine did not answer: the note repeats it, with the same key.
                    .when_some(retry.zip(row_session.clone()), |d, (command, id)| {
                        let label = row.label.clone();
                        d.cursor_pointer().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.session_lifecycle(command, id.clone(), label.clone(), false, true, window, cx);
                        }))
                    })
                    // The note opens the run behind it: a failed create, a failed recycle.
                    .when_some(run, |d, run| {
                        let dismiss = row_session.clone().filter(|_| dismissable);
                        d.cursor_pointer().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            if let Some(id) = &dismiss {
                                this.run("session.dismiss_setup", json!({ "id": id }), window, cx);
                            }
                            this.run("run.open", json!({ "id": run }), window, cx);
                        }))
                    });
                d.child(if closes { ui::hidden_on_hover(el, ROW) } else { el })
            })
            .when_some(age_badge(row), |d, badge| d.child(if closes { ui::hidden_on_hover(badge, ROW) } else { badge }))
            .when(!open, |d| d.children(trailing_status(row.status, closes)))
            .when(row.stopped, |d| d.child(asleep_mark(row)))
            .when_some(row.color.clone(), |d, color| {
                let key = row.id.key();
                let square = drawn(div().debug_selector(move || format!("sessions-color-{key}")), Drawn::Mark)
                    .flex_none()
                    .size(z(SESSION_SQUARE))
                    .rounded(z(2.0))
                    .bg(c(&color))
                    .when(dim, |d| d.opacity(tokens::fade::INACTIVE));
                d.child(if closes { ui::hidden_on_hover(square, ROW) } else { square })
            })
    }

    /// A stopped session's Start, first among the row's hover actions, so it keeps their even 2 px spacing (Hayden,
    /// t-5wkczafk). `offline`: why the machine cannot do it now. The button stays, faded.
    fn start_button(&self, node: &NodeId, offline: Option<String>, cx: &mut Context<Self>) -> impl IntoElement {
        let NodeId::Session(id) = node else { return div().into_any_element() };
        let id = id.clone();
        let tip = offline.clone().unwrap_or_else(|| "Start".into());
        let key = format!("sessions-start-{id}");
        sidebar_icons::row_button(SharedString::from(key.clone()), Icon::Play)
            .debug_selector(move || key.clone())
            .when(offline.is_none(), |d| d.cursor_pointer())
            .when(offline.is_some(), |d| d.opacity(tokens::fade::INACTIVE))
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone().into())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if offline.is_none() {
                    this.run("session.start", json!({ "id": id }), window, cx);
                }
            }))
            .into_any_element()
    }

    /// A terminal under its session, on a connector line: an agent with its
    /// program's icon, a shell as `>_`, and the agent's status on the right.
    fn terminal_row(&self, el: Stateful<Div>, row: &Row, place: Place, cx: &mut Context<Self>) -> Stateful<Div> {
        let closes = self.has_menu(&row.id);
        terminal_row_body(el, row, self.row_label(row, true, place, cx), closes).text_color(c("muted")).map(|d| if row.active { ui::quiet_selection(d) } else { d.hover(|s| s.bg(c("row_step"))) })
    }

    /// A session on the rail: its first letter, ringed in its status color.
    fn session_mark(&self, s: &Session, cx: &mut Context<Self>) -> AnyElement {
        let id = s.id.clone();
        let letter = s.name.chars().next().map(|ch| ch.to_uppercase().to_string()).unwrap_or_else(|| "?".into());
        let ring = s.status().map_or(c("border"), c);
        div()
            .id(SharedString::from(format!("sessions-mark-{id}")))
            .size(z(28.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(z(tokens::radius::CONTROL))
            .border_2()
            .border_color(ring)
            .when(s.active, |d| d.bg(c("selected")))
            .when(s.stopped || s.offline.is_some() || s.note.as_ref().is_some_and(|n| !n.failed), |d| d.opacity(tokens::fade::INACTIVE))
            .text_color(s.color.as_deref().map_or(c("foreground"), c))
            .font_weight(FontWeight::BOLD)
            .hover(|st| st.bg(c("hover")))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.session_tree_open(Some(Action::Open(NodeId::Session(id.clone()))), window, cx);
            }))
            .child(letter)
            .into_any_element()
    }

    fn session_tree_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The search field sits inside the tree: its typing is not the tree's keys.
        if self.code_filter.read(cx).typing(window, cx) {
            return;
        }
        let k = &ev.keystroke;
        let search = (k.key == "/" && !k.modifiers.modified()) || (k.key == "f" && k.modifiers.secondary(cx) && !k.modifiers.alt && !k.modifiers.shift);
        if search {
            cx.stop_propagation();
            return self.open_code_search(window, cx);
        }
        let Some(key) = self.tree_nav_key(k, window, cx) else { return };
        let rows = self.session_tree.rows(&self.tree_sessions());
        let action = self.session_tree.key(key, &rows);
        self.session_tree_open(action, window, cx);
        cx.notify();
    }

    /// The cursor key in `k` for one of the trees, once Escape (hands the keyboard back) and modified presses (not the tree's) are out of the way.
    fn tree_nav_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> Option<NavKey> {
        if k.modifiers.modified() {
            return None;
        }
        if self.tree_stop_ask.is_some() && matches!(k.key.as_str(), "enter" | "escape") {
            cx.stop_propagation();
            self.answer_stop_ask(k.key == "enter", window, cx);
            return None;
        }
        if k.key == "escape" {
            cx.stop_propagation();
            self.leave_session_tree(window, cx);
            return None;
        }
        let key = nav_key(&k.key)?;
        cx.stop_propagation();
        self.session_tree_by_keyboard.key();
        Some(key)
    }

    fn chats_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let Some(key) = self.tree_nav_key(k, window, cx) else { return };
        let rows = self.chats_tree_rows().1;
        let action = self.chats_tree.key(key, &rows);
        self.session_tree_open(action, window, cx);
        cx.notify();
    }

    fn pinned_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let Some(key) = self.tree_nav_key(k, window, cx) else { return };
        let rows = self.pinned_snapshot().map(|(_, _, rows)| rows).unwrap_or_default();
        let action = self.pinned_tree.key(key, &rows);
        self.session_tree_open(action, window, cx);
        cx.notify();
    }

    pub(super) fn session_tree_open(&mut self, action: Option<Action>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Action::Open(id)) = action else { return };
        match id {
            // A session still being made, or that failed, has no terminals: its row shows the run.
            NodeId::Session(id) if matches!(self.session_state(&id).as_deref(), Some("creating" | "failed")) => {
                let run = crate::daemon::with_sessions(|d| d.items.get(&id).and_then(|s| s["run_id"].as_str().map(str::to_owned)));
                match run {
                    Some(run) => self.run("run.open", json!({ "id": run }), window, cx),
                    None => return,
                }
            }
            // A stopped chat or code session in the conversation view opens read-only (Hayden, #286): its conversation
            // shows, and only Send or a Start button starts it. A session with several agents opens the one that changed
            // last. A machine that is down leaves the empty view to say why.
            NodeId::Session(id) if self.model.space(&id).is_none() && self.stopped_session_reads_its_conversation(&id).is_some() => {
                let Some(agent) = self.stopped_session_reads_its_conversation(&id) else { return };
                return self.open_unshown_conversation(&id, &agent, window, cx);
            }
            // An agent that runs in the conversation view with no tab showing it opens there, not in a second agent.
            NodeId::Session(id) if self.model.space(&id).is_none() && self.runs_unshown_conversation(&id).is_some() => {
                let Some(agent) = self.runs_unshown_conversation(&id) else { return };
                return self.open_unshown_conversation(&id, &agent, window, cx);
            }
            NodeId::Terminal { pane, .. } if crate::sessions::unshown_conversation(&pane).is_some() => {
                let Some((session, agent)) = crate::sessions::unshown_conversation(&pane) else { return };
                return self.open_unshown_conversation(&session, &agent, window, cx);
            }
            // A session with no open tabs has no space to show: its pane area offers what to start.
            NodeId::Session(id) if self.model.space(&id).is_none() && crate::daemon::with_sessions(|d| d.items.get(&id).is_some_and(|s| matches!(s["state"].as_str(), Some("active" | "stopped")))) => {
                self.leave_session_tree(window, cx);
                return self.show_empty_session(id, window, cx);
            }
            NodeId::Session(id) => self.run("space.select", json!({ "id": id }), window, cx),
            NodeId::Workspace(id) => self.run("workspace.open", json!({ "id": id }), window, cx),
            // A daemon session's terminal the window has not placed yet goes by its address.
            NodeId::Terminal { pane, .. } if self.model.tab_of(&pane).is_none() => self.run("pane.focus", json!({ "terminal": pane }), window, cx),
            NodeId::Terminal { pane, .. } => self.run("pane.focus", json!({ "pane": pane }), window, cx),
            _ => return,
        }
        self.leave_session_tree(window, cx);
    }

    /// The agent of an active session that runs in the conversation view and changed last, as the daemon says.
    fn runs_unshown_conversation(&self, id: &str) -> Option<String> {
        crate::daemon::with_sessions(|d| d.items.get(id).filter(|s| s["state"] == "active").and_then(crate::sessions::agents::last_active_in_conversation))
    }

    pub(super) fn open_unshown_conversation(&mut self, session: &str, agent: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_session_tree(window, cx);
        match self.open_conversation_tab(session, agent, None, true) {
            Ok(_) => {
                self.sync_pane_views(window, cx);
                self.sync(window, cx);
            }
            Err(e) => self.command_error("session.open", &e, window, cx),
        }
        cx.notify();
    }

    /// The agent of a stopped session in the conversation view that changed last, whose conversation a click opens read-only.
    fn stopped_session_reads_its_conversation(&self, id: &str) -> Option<String> {
        crate::daemon::with_sessions(|d| d.items.get(id).filter(|s| s["state"] == "stopped" && Offline::of(s).is_none()).and_then(crate::sessions::agents::last_active_in_conversation))
    }

    /// Gives the keyboard back to the focused pane.
    fn leave_session_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.refocus_pane(window, cx);
        cx.notify();
    }

    /// `sessions.focus`: the keyboard goes to the tree, its cursor on the shown session.
    pub(super) fn focus_session_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let sessions = self.shows_view("sessions");
        if !sessions && !self.shows_view("chats") {
            return Err("this layout shows no sessions tree".into());
        }
        if sessions {
            self.session_tree.cursor = None;
        } else {
            self.chats_tree.cursor = None;
        }
        self.session_tree_by_keyboard.key();
        self.tree_focus().focus(window, cx);
        cx.notify();
        Ok(())
    }

    /// The width the layout gives a block: the nearest node on its way up
    /// that a row sizes in px (the sidebar column, for the shipped layouts).
    fn block_width(&self, block: &str) -> Option<f32> {
        let chrome = self.shown_chrome();
        let path = chrome.path_to(block)?;
        path.windows(2).rev().find_map(|pair| {
            let (parent, node) = (chrome.find(&pair[0])?, chrome.find(&pair[1])?);
            match (&parent.kind, &node.size) {
                (Kind::Row { .. }, Some(Span::Px { px })) => Some(*px),
                _ => None,
            }
        })
    }
}

/// A pinned row's machine, when it is not this computer.
/// `Nd` on a session at least settings.json `session_age_days` old (hc-x77sq70s). Quiet on purpose: a faded row already means offline or stopped.
fn age_badge(row: &Row) -> Option<Stateful<Div>> {
    let now = crate::ui::time::now();
    let days = crate::sessions::tree::age_days(row.created_at, now, settings::get().session_age_days)?;
    let tip = format!("Created {days} {} ago", if days == 1 { "day" } else { "days" });
    Some(
        div()
            .id(SharedString::from(format!("sessions-age-{}", row.id.key())))
            .flex_none()
            .px(z(4.0))
            .rounded(z(3.0))
            .border_1()
            .border_color(c("border"))
            .text_size(z(tokens::text::CAPTION))
            .text_color(c("dim"))
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone().into())).into())
            .child(format!("{days}d")),
    )
}

/// What an empty section says, where its first row would be: `session_row`'s gap, height and inset, quiet
/// text that wraps (so not a flex row: the padding around one 18 px line makes the row's 30 px). `emptyHint` in defaults/mods/sidebar/rows.js draws the mod sections' copy; keep the two in step.
fn machine_label(machine: String) -> Div {
    div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(machine)
}

/// The tag glyph's slot. It keeps its width when the session has no tags, so a row does not shift when the first tag is added.
fn tag_slot(row: &Row) -> Stateful<Div> {
    let mark = crate::session_tags::tag_mark(&row.tags);
    div()
        .id(SharedString::from(format!("sessions-tags-{}", row.id.key())))
        .flex_none()
        .size(z(sidebar_icons::ROW_ICON))
        .opacity(if mark.shown { 1.0 } else { 0.0 })
        .when_some(mark.tooltip, |d, text| d.tooltip(move |_, cx| cx.new(|_| Tip(text.clone().into())).into()))
        .child(glyph(TAG, sidebar_icons::ROW_ICON, c("dim")))
}

/// The "new review" dot. Its slot keeps its width while nothing is unseen, so a review that arrives shifts nothing.
fn review_dot(row: &Row) -> Stateful<Div> {
    let unseen = match &row.id {
        NodeId::Session(id) => crate::daemon::review_summary(id).unseen,
        _ => false,
    };
    div()
        .id(SharedString::from(format!("sessions-review-{}", row.id.key())))
        .flex_none()
        .size(z(8.0))
        .rounded_full()
        // Not `accent`: Hive Light's amber dot fades into the yellow of a selected row.
        .when(unseen, |d| d.bg(c("accent_text")).tooltip(|_, cx| cx.new(|_| Tip("New review".into())).into()))
}

fn glyph(data: &'static [u8], size: f32, color: Hsla) -> Svg {
    svg().data(data).size(z(size)).flex_none().text_color(color)
}

/// A terminal row's mark in a `TERMINAL_MARK_BOX` box, so an agent's icon and a shell's `>_` start their labels at one x.
fn terminal_mark(icon: Option<&(String, bool)>) -> AnyElement {
    let mark = match icon {
        Some((path, tint)) => ui::program_mark(path, *tint, sidebar_icons::ROW_ICON, c("foreground")),
        None => div().font_family(settings::get().font_family.clone()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(">_").into_any_element(),
    };
    div().w(z(tokens::size::TERMINAL_MARK_BOX)).flex_none().flex().items_center().justify_center().debug_selector(|| "terminal-mark-box".to_owned()).child(mark).into_any_element()
}

/// Working spins; blocked asks; done and idle are a check (brighter while unseen).
/// A terminal row's connector, icon, label and status, shared by the row and its
/// drag preview so the row in hand looks like the row.
fn terminal_row_body<E: ParentElement + Styled>(el: E, row: &Row, label: AnyElement, closes: bool) -> E {
    let mark = terminal_mark(row.icon.as_ref());
    // A pinned terminal stands alone: it has no session row to hang its connector from, so it is a row like a session's.
    let el = if row.level > 0 {
        let key = row.id.key();
        tree::SESSIONS.leaf(el, row.level).child(tree::SESSIONS.stem(row.last).debug_selector(move || format!("sessions-stem-{key}")))
    } else {
        tree::SESSIONS.shape(el, 0)
    };
    el.child(drawn(div().flex_none().child(mark), Drawn::Lead(row.level)))
        .child(label)
        .children(row.machine.clone().map(|m| if closes { ui::hidden_on_hover(machine_label(m), ROW) } else { machine_label(m) }))
        .children(trailing_status(row.status, closes))
}

/// An agent mid-turn: working, or waiting on the person inside its turn. Stopping it loses the turn.
fn agent_busy(row: &Row) -> bool {
    row.status.and_then(AgentStatus::parse).is_some_and(|s| matches!(s, AgentStatus::Working | AgentStatus::Blocked))
}

/// A stopped session's or chat's zzz in the status column, dim like its row, with "Stopped" on hover.
/// It sits at the row's end, after Start's kept slot, and fades while the row is hovered, when Start and
/// the row buttons show (Hayden, t-bcij0t47).
fn asleep_mark(row: &Row) -> AnyElement {
    let mark = div()
        .id(SharedString::from(format!("sessions-asleep-{}", row.id.key())))
        .debug_selector({
            let key = row.id.key();
            move || format!("sessions-asleep-{key}")
        })
        .flex_none()
        .flex()
        .items_center()
        .tooltip(|_, cx| cx.new(|_| Tip("Stopped".into())).into())
        .opacity(tokens::fade::INACTIVE)
        .child(icon(Icon::Sleeping, sidebar_icons::ROW_ICON, c("dim")));
    ui::hidden_on_hover(mark, ROW).into_any_element()
}

/// The status at a row's end. Where the row has a hover X, the X takes its
/// place while hovered instead of drawing over it.
fn trailing_status(status: Option<&'static str>, closes: bool) -> Option<AnyElement> {
    let icon = status_icon(status)?;
    Some(drawn(div().flex_none().flex().items_center(), Drawn::Mark).when(closes, |d| ui::hidden_on_hover(d, ROW)).child(icon).into_any_element())
}

fn status_icon(status: Option<&'static str>) -> Option<AnyElement> {
    Some(ui::status_mark(AgentStatus::parse(status?)?, sidebar_icons::ROW_ICON))
}

/// `drive.open`'s arguments for a tagged Drive item's id (`box/drive/<project>/<path>`): a document opens in its project, and a folder
/// or the project folder opens the project.
fn drive_open_args(id: &str) -> serde_json::Value {
    if let Some(args) = crate::daemon::with_drive_tags(|tags| tags.items.get(id).map(|item| drive_target_args(&item.project, &item.path))) {
        return args;
    }
    let Some((machine, full)) = id.split_once("/drive/") else { return json!({}) };
    let (project, path) = split_drive_project(full);
    drive_target_args(&format!("{machine}/drive/{project}"), path)
}

fn drive_target_args(project: &str, path: &str) -> serde_json::Value {
    if crate::sidebar_list::is_drive_document(path) { json!({ "project": project, "path": path }) } else { json!({ "project": project }) }
}

/// A tagged Drive item's menu. Copy path gives the absolute path on the item's machine, the form an agent there reads,
/// so a document can go to an agent as context (#13).
fn drive_item_menu(id: &str) -> serde_json::Value {
    let mut copy = drive_open_args(id);
    if let Some((_, full)) = id.split_once("/drive/") {
        copy["path"] = json!(split_drive_project(full).1);
    }
    items_menu(&[
        ("Open".to_owned(), "file-text", "drive.open", drive_open_args(id), false),
        ("Copy path".to_owned(), "files", "drive.copy_path", copy, false),
        ("Edit tags...".to_owned(), "tag", "drive.edit", json!({ "id": id }), false),
    ])
}

/// `<project>/<path>` at its project: `shared` and `personal` are one segment, `workspaces/<name>` and `<owner>/<repo>` two.
fn split_drive_project(full: &str) -> (&str, &str) {
    crate::markdown::doc_links::split_project(full)
}

#[cfg(test)]
mod tests {
    use super::{drive_item_menu, drive_open_args, terminal_mark};
    use gpui::{IntoElement, Render, TestAppContext, Window, div, prelude::*};
    use serde_json::json;

    struct Marks;

    impl Render for Marks {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let agent = ("icons/claude.svg".to_owned(), false);
            div()
                .flex()
                .flex_col()
                .items_start()
                .child(div().debug_selector(|| "agent".to_owned()).child(terminal_mark(Some(&agent))))
                .child(div().debug_selector(|| "shell".to_owned()).child(terminal_mark(None)))
        }
    }

    #[gpui::test]
    fn an_agent_mark_and_a_shell_mark_sit_in_one_box_width(cx: &mut TestAppContext) {
        let (_marks, cx) = cx.add_window_view(|_, _| Marks);
        cx.run_until_parked();
        let width = crate::settings::z(crate::ui::tokens::size::TERMINAL_MARK_BOX);
        let agent = cx.debug_bounds("agent").expect("agent row drawn");
        let shell = cx.debug_bounds("shell").expect("shell row drawn");
        assert_eq!(agent.size.width, width);
        assert_eq!(shell.size.width, width);
    }

    #[test]
    fn a_tagged_drive_document_opens_in_its_project_and_a_folder_opens_the_project() {
        assert_eq!(drive_open_args("box/drive/hay-kot/ktrlr/plans/a.md"), json!({ "project": "box/drive/hay-kot/ktrlr", "path": "plans/a.md" }));
        assert_eq!(drive_open_args("local/drive/shared/notes.md"), json!({ "project": "local/drive/shared", "path": "notes.md" }));
        assert_eq!(drive_open_args("local/drive/workspaces/home/plans"), json!({ "project": "local/drive/workspaces/home" }));
        assert_eq!(drive_open_args("local/drive/shared"), json!({ "project": "local/drive/shared" }));
    }

    #[test]
    fn a_tagged_drive_items_menu_copies_its_path_documents_and_folders_alike() {
        let picks = |id: &str| -> Vec<(String, String, serde_json::Value)> {
            let menu = drive_item_menu(id);
            menu["props"]["items"].as_array().unwrap().iter().map(|i| (i["label"].as_str().unwrap().to_owned(), i["command"].as_str().unwrap().to_owned(), i["args"].clone())).collect()
        };
        let doc = picks("box/drive/hay-kot/ktrlr/plans/a.md");
        assert_eq!(doc.iter().map(|(label, _, _)| label.as_str()).collect::<Vec<_>>(), ["Open", "Copy path", "Edit tags..."]);
        assert_eq!(doc[1].1, "drive.copy_path");
        assert_eq!(doc[1].2, json!({ "project": "box/drive/hay-kot/ktrlr", "path": "plans/a.md" }));
        assert_eq!(picks("local/drive/workspaces/home/plans")[1].2, json!({ "project": "local/drive/workspaces/home", "path": "plans" }), "a folder copies its own path");
        assert_eq!(picks("local/drive/shared")[1].2, json!({ "project": "local/drive/shared", "path": "" }), "a project copies its folder");
    }
}
