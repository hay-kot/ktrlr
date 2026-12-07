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
use crate::sessions::tree::{Action, LooseTerminal, NodeId, Row};
use crate::sessions::{
    DaemonSessions, Offline, Session, SessionSource, SessionTerminal, TerminalFacts, Workspace,
};
use crate::settings::{self, z};
use crate::status::AgentStatus;
use crate::ui::list_nav::{NavKey, nav_key};
use crate::ui::tokens;
use crate::ui::tree;
use crate::ui::{self, Icon, Tip, hover_only, icon, sidebar_icons};
use crate::workspace_view::strings;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// The Code sidebar's Tasks section (`{ "view": "tasks-panel" }`), behind the Tasks feature.
pub(super) const TASKS_SECTION_VIEW: &str = "tasks-panel";
/// The Code sidebar's Schedules section (`{ "view": "schedules-panel" }`), behind the Chats feature.
pub(super) const SCHEDULES_SECTION_VIEW: &str = "schedules-panel";
/// The Code sidebar's Runs section (`{ "view": "runs-panel" }`), behind the Runs feature.
pub(super) const RUNS_SECTION_VIEW: &str = "runs-panel";
/// The Code sidebar's Drive section (`{ "view": "drive-panel" }`), behind the Drive feature.
pub(super) const DRIVE_SECTION_VIEW: &str = "drive-panel";
/// Below this the sidebar is a rail: sessions as marks, no tree.
const RAIL: f32 = 160.0;
/// The sidebar column whose titled children are its sections (sheet-side's sections.js).
pub(super) const SECTIONS: &str = "sidebar-lists";
const BAND: &str = "sessions-band";
/// The gaps between the parts of a group row and of a terminal row; a session row takes the tree's.
const GROUP_GAP: f32 = 7.0;
const TERMINAL_GAP: f32 = 6.0;

/// A popup of commands the sheet-side menu draws from `items` (label, icon, command, args, a rule above it), so the words stay on this side.
pub(super) fn items_menu(items: &[(String, &str, &str, Value, bool)]) -> Value {
    let rows: Vec<Value> = items.iter().map(|(label, icon, command, args, separated)| json!({ "label": label, "icon": icon, "command": command, "args": args, "separated": separated })).collect();
    json!({ "mod": "sheet-side", "kind": "popup", "width": 216, "props": { "menu": "items", "items": rows } })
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
        let label = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .font_family(settings::get().font_family.clone())
            .child(self.row.label.clone());
        let row = terminal_row_body(
            div()
                .debug_selector(|| "sessions-drag".into())
                .flex()
                .items_center(),
            &self.row,
            label.into_any_element(),
            false,
        );
        ui::lifted_row(
            row.when_some(self.width, |d, w| d.w(w))
                .text_color(c("foreground"))
                .text_size(z(tokens::text::BODY)),
        )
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
        let label = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .font_family(settings::get().font_family.clone())
            .child(self.row.label.clone());
        let held = div()
            .debug_selector(|| "sessions-drag".into())
            .flex()
            .items_center();
        let held = match self.row.id {
            NodeId::Terminal { .. } => {
                terminal_row_body(held, &self.row, label.into_any_element(), false)
            }
            _ => held
                .h(z(tree::ROW_HEIGHT))
                .px(z(tree::SESSIONS.indent(0)))
                .child(label),
        };
        ui::lifted_row(
            held.when_some(self.width, |d, w| d.w(w))
                .text_color(c("foreground"))
                .text_size(z(tokens::text::BODY)),
        )
    }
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
    |key| {
        sessions
            .items
            .get(key)
            .map(|s| crate::session_tags::tags_of(&s["tags"]))
            .unwrap_or_default()
    }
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

impl AppWindow {
    pub(super) fn sessions(&self) -> Vec<Session> {
        let m = &self.model;
        let mut facts = HashMap::new();
        for tab in m.spaces.iter().flat_map(|s| &s.tabs) {
            for node in tab.root.terminals() {
                let Some(addr) = node.terminal() else {
                    continue;
                };
                let program = self.live.contains_key(addr).then(|| self.program(addr));
                facts.insert(addr.to_owned(), TerminalFacts { program });
            }
        }
        let focused = m.focused_pane();
        // Only the daemon's sessions: terminals of any other space are listed under Terminals.
        let mut sessions = crate::daemon::with_sessions_and_runs(|d, runs| {
            let mut sessions = DaemonSessions {
                items: &d.items,
                model: m,
                facts: &facts,
                focused_pane: focused.as_deref(),
            }
            .sessions();
            crate::sessions::add_view_panes(
                &mut sessions,
                m,
                &crate::features::views(),
                focused.as_deref(),
            );
            crate::sessions::run_notes(&mut sessions, &d.items, runs);
            crate::sessions::pending::apply(sessions, &self.pending, &self.failures, |id| {
                d.items
                    .get(id)
                    .and_then(|s| s["run_id"].as_str())
                    .map(str::to_owned)
            })
        });
        if let Some(shown) = self.shown_empty_session() {
            for s in &mut sessions {
                s.active = s.id == shown;
            }
        }
        sessions
    }

    pub(super) fn render_view(
        &self,
        block: &str,
        view: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match view {
            "sessions" => self.render_session_tree(block, false, cx),
            "chats" => self.render_session_tree(block, true, cx),
            "pinned" => self.render_pinned(block, cx),
            crate::inbox_view::PANEL_VIEW => self.render_inbox_panel(block, cx),
            crate::flow_view::PANEL_VIEW => self.render_workflows_panel(block, cx),
            TASKS_SECTION_VIEW => self.render_tasks_section(block, cx),
            SCHEDULES_SECTION_VIEW => self.render_schedules_section(block, cx),
            RUNS_SECTION_VIEW => self.render_runs_section(block, cx),
            DRIVE_SECTION_VIEW => self.render_drive_section(block, cx),
            crate::inbox_view::VIEW => match self.inbox_views.get(block) {
                Some((inbox, _)) => inbox.clone().into_any_element(),
                None => div().into_any_element(),
            },
            crate::flow_view::VIEW => match self.flow_views.get(block) {
                Some(flow) => flow.clone().into_any_element(),
                None => div().into_any_element(),
            },
            "scope" => self.render_scope_bar(block, cx),
            crate::tasks_view::VIEW => self
                .pane_views
                .get(block)
                .cloned()
                .unwrap_or_else(|| self.shown_tasks_view())
                .into_any_element(),
            crate::runs_view::VIEW => self.runs_view.clone().into_any_element(),
            crate::drive_view::VIEW => {
                match self.drive_views.get(block).or(self.drive_page.as_ref()) {
                    Some((drive, _)) => drive.clone().into_any_element(),
                    None => div().into_any_element(),
                }
            }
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
            crate::conversation_view::VIEW => match self.conversation_views.get(block) {
                Some((conversation, _)) => crate::window::cached(conversation),
                None => div().into_any_element(),
            },
            crate::run_view::VIEW => match self.run_views.get(block) {
                Some((run, _)) => run.clone().into_any_element(),
                None => div().into_any_element(),
            },
            other => div()
                .size_full()
                .p(z(8.0))
                .text_color(c("dim"))
                .child(format!("no view {other:?}"))
                .into_any_element(),
        }
    }

    /// The sessions the shown page tab's filter lets through, for the Sessions tree: the code sessions.
    pub(super) fn tree_sessions(&self) -> Vec<Session> {
        let filter = self.code_filter();
        self.sessions()
            .into_iter()
            .filter(|s| s.in_sessions_tree() && filter.matches(s))
            .collect()
    }

    /// The Chats library's chats the shown page tab's filter lets through, and its rows: every machine's workspaces that hold one.
    pub(super) fn chats_tree_rows(&self) -> (Vec<Session>, Vec<Row>) {
        let filter = self.code_filter();
        let workspaces =
            crate::daemon::with_workspaces(|w| Workspace::from_items(w.items.values()));
        let inherited = |s: &Session| {
            workspaces
                .iter()
                .find(|w| Some(&w.id) == s.workspace.as_ref())
                .map(|w| w.tags.clone())
                .unwrap_or_default()
        };
        let chats: Vec<Session> = self
            .sessions()
            .into_iter()
            .filter(|s| s.chat && filter.matches_with(s, &inherited(s)))
            .collect();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let rows = self.chats_tree.workspace_rows(&chats, &workspaces, now);
        (chats, rows)
    }

    fn shows_view(&self, name: &str) -> bool {
        self.shown_chrome().visible_blocks().iter().any(|n| matches!(n.content(), Some(crate::layout::Content::View { view, .. }) if view == name))
    }

    /// The focus handle of the shown layout's main tree: the Sessions tree, else the Chats library on a layout that has only that.
    pub(super) fn tree_focus(&self) -> &FocusHandle {
        if self.shows_view("sessions") || !self.shows_view("chats") {
            &self.session_tree_focus
        } else {
            &self.chats_focus
        }
    }

    /// The tags of every plain terminal, filtered or not: the Filter dropdown counts them.
    pub(super) fn plain_terminal_tags(&self) -> Vec<Vec<String>> {
        let daemon_sessions: Option<HashSet<String>> =
            crate::daemon::with_sessions(|d| d.loaded.then(|| d.items.keys().cloned().collect()));
        crate::daemon::with_terminal_tags(|tags| {
            self.model
                .spaces
                .iter()
                .filter(|p| {
                    !p.is_window_space()
                        && !crate::sessions::is_session(
                            &p.id,
                            p.holds_plain_terminals(),
                            daemon_sessions.as_ref(),
                        )
                })
                .flat_map(|p| p.tabs.iter().flat_map(|t| t.root.terminals()))
                .map(|pane| {
                    pane.terminal()
                        .map(|addr| tags.of(addr).to_vec())
                        .unwrap_or_default()
                })
                .collect()
        })
    }

    /// The Code filter's dropdown values: what sessions, chats, terminals and inboxes have, filtered or not.
    fn sync_code_filter_fields(&self, cx: &mut Context<Self>) {
        let terminals = self.plain_terminal_tags();
        let terminals: Vec<&[String]> = terminals.iter().map(Vec::as_slice).collect();
        let inboxes = self
            .inbox_panel
            .as_ref()
            .map(|(p, _)| p.read(cx).facts())
            .unwrap_or_default();
        let workflows = self
            .workflows_panel
            .as_ref()
            .map(|(p, _)| p.read(cx).facts())
            .unwrap_or_default();
        let tasks = if crate::features::enabled("tasks") {
            crate::daemon::with_tasks(|t| crate::sidebar_list::task_facts(t.items.values()))
        } else {
            Vec::new()
        };
        let (workspaces, schedules) = if crate::features::enabled("chats") {
            crate::daemon::with_workspaces(|w| {
                crate::sidebar_list::workspace_facts(w.items.values())
            })
        } else {
            Default::default()
        };
        let runs = if crate::features::enabled("runs") {
            crate::daemon::with_sessions_and_runs(|s, r| {
                crate::sidebar_list::run_facts(r.newest_first(), &session_tags(s))
            })
        } else {
            Vec::new()
        };
        let drive = if crate::features::enabled("drive") {
            crate::daemon::with_drive_tags(|d| crate::sidebar_list::drive_facts(d.items.values()))
        } else {
            Vec::new()
        };
        let others: [(&str, &[crate::sessions::filter::InboxFacts]); 7] = [
            ("inbox", &inboxes),
            ("workflow", &workflows),
            ("task", &tasks),
            ("schedule", &schedules),
            ("run", &runs),
            ("drive", &drive),
            ("", &workspaces),
        ];
        let fields = crate::sessions::filter::fields(
            &self.sessions(),
            &terminals,
            &others,
            &self.code_filter.read(cx).text(cx),
        );
        self.code_filter
            .update(cx, |q, cx| q.set_fields(fields, Default::default(), cx));
    }

    fn render_session_tree(&self, block: &str, chats: bool, cx: &mut Context<Self>) -> AnyElement {
        let (sessions, rows, tree) = if chats {
            let (sessions, rows) = self.chats_tree_rows();
            (sessions, rows, &self.chats_tree)
        } else {
            self.sync_code_filter_fields(cx);
            let sessions = self.tree_sessions();
            let rows = self.session_tree.rows(&sessions);
            (sessions, rows, &self.session_tree)
        };
        let (place, focus, keys, scroll) = if chats {
            (
                Place::Chats,
                &self.chats_focus,
                self.chats_keys,
                &self.chats_scroll,
            )
        } else {
            (
                Place::Tree,
                &self.session_tree_focus,
                self.session_tree_keys,
                &self.sessions_scroll,
            )
        };
        let cursor = (keys && self.session_tree_by_keyboard.shows())
            .then(|| tree.cursor_at(&rows))
            .flatten();
        let narrow = self.block_width(block).is_some_and(|w| w < RAIL);
        let body = if narrow {
            div()
                .pt(z(6.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(z(6.0))
                .children(sessions.iter().map(|s| self.session_mark(s, cx)))
        } else {
            let span = self.rows_in_view(&rows, scroll);
            div()
                .flex()
                .flex_col()
                .child(div().flex_none().h(px(span.above)))
                .children(
                    rows[span.rows.clone()]
                        .iter()
                        .zip(span.rows.clone())
                        .map(|(row, i)| self.tree_row(row, cursor == Some(i), place, None, cx)),
                )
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
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if chats {
                    this.chats_key(ev, window, cx)
                } else {
                    this.session_tree_key(ev, window, cx)
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.session_tree_by_keyboard.pointer();
                    focus_on_click.focus(window, cx);
                    cx.notify();
                }),
            )
            .child(
                self.measured(
                    format!("{block}#head"),
                    div()
                        .flex()
                        .flex_col()
                        .when(!narrow, |d| {
                            d.child(self.tree_heading(
                                block,
                                sessions.len(),
                                if chats {
                                    Section::Chats
                                } else {
                                    Section::Sessions
                                },
                                cx,
                            ))
                        })
                        .when(!narrow, |d| {
                            let empty = match (chats, self.code_filter().is_empty()) {
                                (true, true) => crate::sessions::CHATS_EMPTY,
                                (true, false) => "No chat matches the filter.",
                                (false, true) => "No sessions yet.",
                                (false, false) => "No session matches the filter.",
                            };
                            let load =
                                if rows.is_empty() && !crate::daemon::with_sessions(|d| d.loaded) {
                                    ui::Load::Loading
                                } else {
                                    ui::Load::Ready(rows.len())
                                };
                            d.children(ui::load_note(
                                "sessions-tree-note",
                                &load,
                                |n| *n == 0,
                                empty,
                                ui::Place::List,
                            ))
                        }),
                    cx,
                ),
            )
            .child(
                div()
                    .id(if chats {
                        "chats-tree-rows"
                    } else {
                        "sessions-tree-rows"
                    })
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .pb(z(section_size::rows_end(!rows.is_empty())))
                    .child(self.measured(format!("{block}#rows"), body, cx)),
            )
            .into_any_element()
    }

    /// The rows of a scrolled tree to build now, from where the last frame left its scroll.
    fn rows_in_view(&self, rows: &[Row], scroll: &ScrollHandle) -> row_window::InView {
        let zoom = settings::zoom();
        let heights: Vec<f32> = rows
            .iter()
            .map(|r| row_window::row_height(r) * zoom)
            .collect();
        let viewport = f32::from(scroll.bounds().size.height);
        let viewport = if viewport > 0.0 {
            viewport
        } else {
            row_window::FIRST_VIEWPORT * zoom
        };
        row_window::in_view(&heights, -f32::from(scroll.offset().y), viewport)
    }

    /// The pins, every session and the Pinned rows. None until the daemon has sent its pins and its sessions: a pin is not "missing" while its target is still loading.
    pub(super) fn pinned_snapshot(&self) -> Option<(Vec<PinEntry>, Vec<Session>, Vec<Row>)> {
        let (mut pins, seq) =
            crate::daemon::with_pins(|p| p.loaded.then(|| (p.ordered().to_vec(), p.seq)))?;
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
            PinKind::Session => sessions
                .iter()
                .find(|s| s.id == p.app_id())
                .is_none_or(|s| filter.matches(s)),
            PinKind::Terminal => match sessions
                .iter()
                .find(|s| s.terminals.iter().any(|t| t.address == p.app_id()))
            {
                Some(s) => filter.matches(s),
                None => loose
                    .iter()
                    .find(|l| l.terminal.address == p.app_id())
                    .is_none_or(|l| {
                        filter.matches_terminal(
                            Some(p.machine.as_str()),
                            tags.of(&l.terminal.address),
                            &l.terminal.label,
                        )
                    }),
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
                if sessions
                    .iter()
                    .any(|s| s.terminals.iter().any(|t| t.address == address))
                {
                    return None;
                }
                let pane = m.pane_of(&address)?;
                let tab = m.tab_of(&pane)?;
                let program = self
                    .live
                    .contains_key(&address)
                    .then(|| self.program(&address));
                // `terminal_name`'s rule, the same one the Terminals section shows.
                let renamed = tab
                    .root
                    .find(&pane)?
                    .title
                    .clone()
                    .or_else(|| (tab.root.terminals().len() == 1).then(|| tab.name.clone()));
                let program_name = program
                    .as_ref()
                    .filter(|p| !p.get("shell").and_then(Value::as_bool).unwrap_or(false))
                    .and_then(|p| p.get("name"))
                    .and_then(Value::as_str);
                let home = crate::mods::home().to_string_lossy().into_owned();
                let label = crate::terminal_name::display_name(
                    &crate::terminal_name::Facts {
                        renamed: renamed.as_deref(),
                        program: program_name,
                        cwd: self.cwds.get(&address).map(String::as_str),
                    },
                    &home,
                );
                let agent = program
                    .as_ref()
                    .and_then(|p| p.get("agent"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let tint = program
                    .as_ref()
                    .and_then(|p| p.get("tint"))
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let icon = program
                    .as_ref()
                    .and_then(|p| p.get("icon"))
                    .and_then(Value::as_str)
                    .filter(|_| agent)
                    .map(|i| (i.to_owned(), tint));
                let terminal = SessionTerminal {
                    focused: focused.as_deref() == Some(pane.as_str()),
                    status: m.status(&address),
                    address,
                    pane,
                    label,
                    agent,
                    icon,
                };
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
        let cursor = (self.pinned_keys && self.session_tree_by_keyboard.shows())
            .then(|| self.pinned_tree.cursor_at(&rows))
            .flatten();
        let narrow = self.block_width(block).is_some_and(|w| w < RAIL);
        let body = if narrow {
            let marks = pins
                .iter()
                .filter(|p| p.kind == PinKind::Session)
                .filter_map(|p| sessions.iter().find(|s| s.id == p.app_id()));
            div()
                .pt(z(6.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(z(6.0))
                .children(marks.map(|s| self.session_mark(s, cx)))
        } else {
            // Each pin makes exactly one depth-0 row; a session's terminals below it are deeper.
            let keys = std::rc::Rc::new(pins.iter().map(PinEntry::key).collect::<Vec<_>>());
            let mut heads = 0;
            let items = rows.iter().enumerate().map(|(i, row)| {
                let slot = (row.depth == 0).then(|| {
                    heads += 1;
                    PinSlot {
                        at: heads - 1,
                        keys: keys.clone(),
                    }
                });
                self.tree_row(row, cursor == Some(i), Place::Pinned, slot, cx)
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
            .on_key_down(
                cx.listener(|this, ev: &KeyDownEvent, window, cx| this.pinned_key(ev, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.session_tree_by_keyboard.pointer();
                    this.pinned_focus.focus(window, cx);
                    cx.notify();
                }),
            )
            .child(
                self.measured(
                    format!("{block}#head"),
                    div()
                        .flex()
                        .flex_col()
                        .when(!narrow, |d| {
                            d.child(self.tree_heading(block, pins.len(), Section::Pinned, cx))
                        })
                        .when(!narrow, |d| {
                            d.children(ui::load_note(
                                "pinned-note",
                                &load,
                                |n| *n == 0,
                                PINNED_EMPTY,
                                ui::Place::List,
                            ))
                        }),
                    cx,
                ),
            )
            .child(
                div()
                    .id("pinned-tree-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(z(section_size::rows_end(!pins.is_empty())))
                    .child(self.measured(format!("{block}#rows"), body, cx)),
            )
            .into_any_element()
    }

    /// The Inbox section: the heading every section has, then the panel's rows.
    fn render_inbox_panel(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some((panel, _)) = &self.inbox_panel else {
            return div().into_any_element();
        };
        // The Sessions section may be hidden, and then nothing else keeps the dropdown's values current.
        self.sync_code_filter_fields(cx);
        let filter = self.code_filter();
        panel.update(cx, |p, cx| p.set_filter(filter, cx));
        let unread = panel.read(cx).total_unread() as usize;
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .child(self.tree_heading(block, unread, Section::Inbox, cx))
            .child(div().flex_1().min_h_0().child(panel.clone()))
            .into_any_element()
    }

    /// The Workflows section: the heading every section has, then the panel's rows.
    fn render_workflows_panel(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some((panel, _)) = &self.workflows_panel else {
            return div().into_any_element();
        };
        self.sync_code_filter_fields(cx);
        let filter = self.code_filter();
        panel.update(cx, |p, cx| p.set_filter(filter, cx));
        let count = panel.read(cx).count();
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .child(self.tree_heading(block, count, Section::Workflows, cx))
            .child(div().flex_1().min_h_0().child(panel.clone()))
            .into_any_element()
    }

    /// The Tasks section: the tasks still to do that the tab's filter lets through, under their machines.
    /// A click opens the task on the Tasks page; the menu has Open and Edit.
    fn render_tasks_section(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        self.sync_code_filter_fields(cx);
        let filter = self.code_filter();
        let (loaded, any, entries) = crate::daemon::with_tasks(|t| {
            (
                t.loaded,
                !t.items.is_empty(),
                crate::sidebar_list::tasks(&t.items, &filter),
            )
        });
        let empty = (loaded && entries.is_empty()).then_some(if any && !filter.is_empty() {
            "No task to do matches the filter."
        } else {
            "No tasks to do."
        });
        self.render_listed_section(block, Section::Tasks, entries, empty, cx)
    }

    /// The Schedules section: every workspace's schedules that the tab's filter lets through (a schedule by its own tags or its
    /// workspace's), under their machines. A click opens the workspace's editor; the menu has Edit... and Open workspace.
    fn render_schedules_section(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        self.sync_code_filter_fields(cx);
        let filter = self.code_filter();
        let (any, entries) = crate::daemon::with_workspaces(|w| {
            (
                w.items
                    .values()
                    .any(|r| r["schedules"].as_array().is_some_and(|s| !s.is_empty())),
                crate::sidebar_list::schedules(w.items.values(), &filter),
            )
        });
        let empty = entries.is_empty().then_some(if any && !filter.is_empty() {
            "No schedule matches the filter."
        } else {
            "No schedules yet. Add one in a workspace's settings."
        });
        self.render_listed_section(block, Section::Schedules, entries, empty, cx)
    }

    /// The Runs section: the newest runs the tab's filter lets through (a run by its own tags or its session's), under their
    /// machines. A click opens the run on the Runs page; the menu has Open and Edit tags....
    fn render_runs_section(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        self.sync_code_filter_fields(cx);
        let filter = self.code_filter();
        let (loaded, any, entries) = crate::daemon::with_sessions_and_runs(|s, r| {
            (
                r.loaded,
                !r.items.is_empty(),
                crate::sidebar_list::runs(r.newest_first(), &session_tags(s), &filter),
            )
        });
        let empty = (loaded && entries.is_empty()).then_some(if any && !filter.is_empty() {
            "No run matches the filter."
        } else {
            "No runs yet."
        });
        self.render_listed_section(block, Section::Runs, entries, empty, cx)
    }

    /// The Drive section: the tagged Drive documents and folders the tab's filter lets through, under their machines. A click opens a
    /// document on the Drive page, or a folder's project; the menu has Open and Edit tags....
    fn render_drive_section(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        self.sync_code_filter_fields(cx);
        let filter = self.code_filter();
        let (any, entries) = crate::daemon::with_drive_tags(|d| {
            (
                !d.items.is_empty(),
                crate::sidebar_list::drive(d.items.iter(), &filter),
            )
        });
        let empty = entries.is_empty().then_some(if any && !filter.is_empty() {
            "No Drive item matches the filter."
        } else {
            "No tagged Drive items yet. Tag a document from its menu in Drive."
        });
        self.render_listed_section(block, Section::Drive, entries, empty, cx)
    }

    /// A section of `sidebar_list` entries: its heading, a label per machine and a row per entry, its empty line, and the strip
    /// for the machines that do not answer.
    fn render_listed_section(
        &self,
        block: &str,
        kind: Section,
        entries: Vec<crate::sidebar_list::Entry>,
        empty: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::sidebar_list::{Line, lines};
        let count = entries.len();
        let prefix = kind.listed_prefix();
        // Tasks of a machine that does not answer come from the hub's copy: the strip says so, under the list.
        let strip = crate::daemon::with_machines(|m| {
            let mut seen: Vec<&str> = entries
                .iter()
                .map(|e| e.machine.as_str())
                .filter(|n| *n != crate::daemon::LOCAL_MACHINE)
                .collect();
            seen.sort_unstable();
            seen.dedup();
            seen.into_iter()
                .filter_map(|name| {
                    m.items
                        .get(name)
                        .filter(|r| r["link"] != "connected")
                        .map(|r| {
                            ui::connection_strip::line(
                                crate::new_session::machine_label(name),
                                r["error"]
                                    .as_str()
                                    .or(r["link"].as_str())
                                    .unwrap_or("offline"),
                            )
                        })
                })
                .collect::<Vec<_>>()
        });
        let rows: Vec<AnyElement> = lines(entries)
            .into_iter()
            .map(|line| match line {
                // The machine is a label over its rows, not a level of them (t-dalo9ohv).
                Line::Machine(name) => div()
                    .flex_none()
                    .px(z(16.0))
                    .pt(z(10.0))
                    .pb(z(4.0))
                    .child(ui::section_label(
                        crate::new_session::machine_label(&name).to_owned(),
                    ))
                    .into_any_element(),
                Line::Entry(entry) => self.listed_row(kind, prefix, entry, cx),
            })
            .collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .child(self.tree_heading(block, count, kind, cx))
            .child(
                div()
                    .id(SharedString::from(format!("{prefix}-rows")))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(z(section_size::rows_end(empty.is_none())))
                    .children(rows)
                    .when_some(empty, move |d, t| {
                        d.child(ui::empty_hint(t).debug_selector(move || format!("{prefix}-empty")))
                    }),
            )
            .children(ui::connection_strip::strip(kind.listed_strip(), strip))
            .into_any_element()
    }

    fn listed_row(
        &self,
        kind: Section,
        prefix: &'static str,
        entry: crate::sidebar_list::Entry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const GROUP: &str = "listed-section-row";
        let selector = format!("{prefix}-row-{}", entry.id);
        let anchor = format!("{prefix}-more-{}", entry.id);
        let (open, menu, button) = (entry.id.clone(), entry.id.clone(), entry.id.clone());
        let rows = self.tree_rows.clone();
        ui::tree::SESSIONS
            .row(
                0,
                None,
                ui::icon(entry.icon, sidebar_icons::ROW_ICON, c(entry.tone)),
                entry.title.clone(),
            )
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .group(GROUP)
            .cursor_pointer()
            .hover(|s| s.bg(c("hover")))
            .on_click(cx.listener(move |this, _, window, cx| match kind {
                Section::Schedules => {
                    let workspace = crate::sidebar_list::split_schedule(&open)
                        .map_or(open.as_str(), |(w, _)| w)
                        .to_owned();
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
            .child(hidden_on_hover_slot(
                crate::inbox_view::panel::tag_slot(&entry.tags),
                GROUP,
            ))
            .child(hover_only(
                div()
                    .absolute()
                    .right(z(8.0))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .child(
                        sidebar_icons::row_button(
                            SharedString::from(anchor.clone()),
                            Icon::MoreVertical,
                        )
                        .child(self.tree_rows.track(anchor.clone()))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_listed_menu(
                                    kind,
                                    &button,
                                    rows.bounds(&anchor),
                                    window,
                                    cx,
                                );
                            },
                        )),
                    ),
                GROUP,
            ))
            .into_any_element()
    }

    fn open_listed_menu(
        &mut self,
        kind: Section,
        id: &str,
        anchor: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(bounds) = anchor {
            ktrlr_shell::clicked::set(bounds);
        }
        let spec = match (kind, crate::sidebar_list::split_schedule(id)) {
            (Section::Schedules, Some((workspace, _))) => items_menu(&[
                (
                    "Edit...".to_owned(),
                    "square-pen",
                    "schedule.edit",
                    json!({ "id": id }),
                    false,
                ),
                (
                    "Open workspace".to_owned(),
                    "file-text",
                    "workspace.open",
                    json!({ "id": workspace }),
                    false,
                ),
            ]),
            (Section::Drive, _) => items_menu(&[
                (
                    "Open".to_owned(),
                    "file-text",
                    "drive.open",
                    drive_open_args(id),
                    false,
                ),
                (
                    "Edit tags...".to_owned(),
                    "tag",
                    "drive.edit",
                    json!({ "id": id }),
                    false,
                ),
            ]),
            (Section::Runs, _) => items_menu(&[
                (
                    "Open".to_owned(),
                    "file-text",
                    "runs.open",
                    json!({ "id": id }),
                    false,
                ),
                (
                    "Edit tags...".to_owned(),
                    "tag",
                    "run.edit",
                    json!({ "id": id }),
                    false,
                ),
            ]),
            _ => items_menu(&[
                (
                    "Open".to_owned(),
                    "file-text",
                    "tasks.open",
                    json!({ "id": id }),
                    false,
                ),
                (
                    "Edit...".to_owned(),
                    "square-pen",
                    "task.edit",
                    json!({ "id": id }),
                    false,
                ),
            ]),
        };
        self.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
    }

    /// A pin whose target the app cannot find: dimmed and never hidden, so Unpin is always there.
    fn missing_pin_row(
        &self,
        el: Stateful<Div>,
        row: &Row,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let NodeId::Pin(key) = &row.id else { return el };
        let (kind, id) = key
            .split_once(':')
            .map(|(k, i)| (k.to_owned(), i.to_owned()))
            .unwrap_or_default();
        let tip =
            format!("This {kind} is not loaded. Its machine may be offline, or it may have ended.");
        let unpin_id = format!("pinned-unpin-{key}");
        tree_shape(el, 0)
            .pr(z(8.0))
            .text_color(c("muted"))
            .opacity(tokens::fade::INACTIVE)
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone().into())).into())
            .child(div().min_w_0().truncate().child(row.label.clone()))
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

    /// Gives the scope bar's filter field the keyboard.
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

    /// The shown Code tab, when the window shows one: its filter and views live in the scope bar.
    pub(super) fn code_page(&self) -> Option<String> {
        let tabs = crate::pages::load(&crate::pages::kinds());
        tabs.active_tab()
            .filter(|t| t.kind == self.layout_name && t.kind == "code")
            .map(|t| t.id.clone())
    }

    /// The Code tab's view switcher: its menu lists the views and saves the tab's filter as one.
    /// A dot says the tab's filter differs from its view.
    fn views_button(&self, page: String, cx: &mut Context<Self>) -> impl IntoElement {
        let (_, edited) = crate::views::switch_label(&page, "Sessions");
        sidebar_icons::header_button("sessions-views", Icon::Bookmark)
            .tooltip(|_, cx| cx.new(|_| Tip("Views".into())).into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.run("view.menu", json!({ "id": page }), window, cx)
            }))
            .when(edited, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(z(3.0))
                        .right(z(3.0))
                        .size(z(5.0))
                        .rounded_full()
                        .bg(c("accent")),
                )
            })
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

    /// The Code tab's scope bar, at the top of the sidebar: the filter that every section answers to and
    /// the tab's views. It is the page's filter, not one section's, so it sits above them all (t-rjx45255).
    /// The views button shows only on a Code tab, which has views; the field keeps its place either way.
    fn render_scope_bar(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        let narrow = self.block_width(block).is_some_and(|w| w < RAIL);
        let page = self.code_page();
        div()
            .id("scope-bar")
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
                d.child(
                    div()
                        .id("scope-filter")
                        .flex_1()
                        .min_w_0()
                        .child(self.code_filter.clone()),
                )
                .when_some(page, |d, page| d.child(self.views_button(page, cx)))
                .child(self.sections_button(cx))
            })
            .into_any_element()
    }

    /// The shape of every section header: the title, its count, then its buttons (sheet-side's `heading`).
    fn tree_heading(
        &self,
        block: &str,
        count: usize,
        kind: Section,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let folded = self.shown_chrome().find(block).is_some_and(|n| n.collapsed);
        let section = block.to_owned();
        let menu_section = section.clone();
        let (chats, pinned, inbox, workflows) = (
            kind == Section::Chats,
            kind == Section::Pinned,
            kind == Section::Inbox,
            kind == Section::Workflows,
        );
        let listed = matches!(
            kind,
            Section::Tasks | Section::Schedules | Section::Runs | Section::Drive
        );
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
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.run("inbox.refresh", json!({}), window, cx)
                        }))
                        .into_any_element(),
                );
                actions.push(
                    sidebar_icons::header_button("inbox-new-folder", Icon::Folder)
                        .tooltip(|_, cx| cx.new(|_| Tip("New folder".into())).into())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.run("inbox_folder.new", json!({}), window, cx)
                        }))
                        .into_any_element(),
                );
                actions.push(
                    sidebar_icons::header_button("inbox-new", Icon::Plus)
                        .tooltip(|_, cx| cx.new(|_| Tip("New inbox".into())).into())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.run("inbox.new", json!({}), window, cx)
                        }))
                        .into_any_element(),
                );
            }
            Section::Workflows => actions.push(
                sidebar_icons::header_button("workflows-new", Icon::Plus)
                    .tooltip(|_, cx| cx.new(|_| Tip("New workflow".into())).into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run("workflow.new", json!({}), window, cx)
                    }))
                    .into_any_element(),
            ),
            Section::Pinned
            | Section::Tasks
            | Section::Schedules
            | Section::Runs
            | Section::Drive => {}
        }
        if !pinned && !inbox && !workflows && !listed {
            actions.push(
                sidebar_icons::header_button("sessions-new", Icon::Plus)
                    .debug_selector(|| "sessions-new".to_owned())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run(
                            "session.new",
                            if chats {
                                json!({ "kind": "chat" })
                            } else {
                                json!({})
                            },
                            window,
                            cx,
                        )
                    }))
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
            .on_click(cx.listener(move |this, _, window, cx| {
                this.run("layout.collapse", json!({ "id": section }), window, cx)
            }))
    }

    /// The Chats heading's folder button: a menu that makes a workspace or registers an existing folder.
    fn workspaces_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (rows, anchor) = (self.tree_rows.clone(), "workspaces-menu".to_owned());
        sidebar_icons::header_button("sessions-workspaces", Icon::Folder)
            .tooltip(|_, cx| {
                cx.new(|_| Tip(crate::sessions::WORKSPACE_LABEL.into()))
                    .into()
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.tree_rows.track(anchor.clone()))
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(bounds) = rows.bounds(&anchor) {
                    ktrlr_shell::clicked::set(bounds);
                }
                let spec = items_menu(&[
                    (
                        strings::new_item(),
                        "folder-plus",
                        "workspace.new",
                        json!({}),
                        false,
                    ),
                    (
                        strings::ADD_ITEM.to_owned(),
                        "folder",
                        "workspace.new",
                        json!({ "existing": true }),
                        false,
                    ),
                ]);
                this.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
            }))
    }

    /// The heading's sort menu, the one the Agents section has (`sessions.sort`).
    fn sort_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::sessions::tree::Order;
        let order = self.session_tree.order;
        sidebar_icons::header_button(
            "sessions-sort",
            if order == Order::Priority {
                Icon::List
            } else {
                Icon::Layers
            },
        )
        .tooltip(move |_, cx| {
            cx.new(|_| Tip(format!("Sort sessions: {}", order.label()).into()))
                .into()
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(
            cx.listener(|this, _, window, cx| this.run("sessions.sort", json!({}), window, cx)),
        )
    }

    /// The sidebar's section picker, the same popup the sheet-side headers open.
    /// `section`: the header it opened from, which the menu can also move.
    fn open_sections_menu(
        &mut self,
        section: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sections = self.shown_chrome().find(SECTIONS).map_or(0, |n| {
            n.children().iter().filter(|c| c.title.is_some()).count()
        });
        // Room for Auto height, Move up and Move down; a popup is as tall as its content, so a spare row costs nothing.
        let height =
            10.0 + 31.0 * (sections.max(1) + if section.is_some() { 3 } else { 0 }) as f32 + 9.0;
        let spec = json!({ "mod": "sheet-side", "kind": "popup", "width": 220, "height": height, "props": { "menu": "sections", "section": section } });
        self.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
    }

    fn tree_row(
        &self,
        row: &Row,
        cursor: bool,
        place: Place,
        pin: Option<PinSlot>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let clicked = row.clone();
        let key = place.key(&row.id);
        let el = div()
            .id(SharedString::from(format!("sessions-row-{key}")))
            .debug_selector(move || format!("sessions-row-{key}"))
            .w_full()
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener({
                    let id = row.id.clone();
                    // Another row keeps the keyboard where it is, so the field never blurs: save it here.
                    move |this, _, window, cx| {
                        if let Some(rename) = this
                            .tree_rename
                            .take_if(|r| r.node != id || r.place != place)
                        {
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
            NodeId::Machine(_) | NodeId::Repo { .. } | NodeId::Workspace(_) | NodeId::Group(_) => {
                self.group_row(el, row, cx)
            }
            NodeId::Session(_) => {
                let el = self.session_row(el, row, place, cx);
                self.row_actions(el, row, place, cx)
            }
            NodeId::Terminal { session, pane } => {
                let el = self.terminal_row(el, row, place, cx);
                let el = if place == Place::Tree {
                    self.row_reorder(el, session, pane, row, cx)
                } else {
                    el
                };
                self.row_actions(el, row, place, cx)
            }
            NodeId::Pin(_) => self.missing_pin_row(el, row, cx),
        };
        let el = match pin {
            Some(slot) => self.pin_reorder(el, slot, row, cx),
            None => el,
        };
        el.when(cursor, ui::keyboard_focus).into_any_element()
    }

    /// What a session or terminal row shares with its tab (ui-design skill,
    /// "Inline rename and row actions"): a double-click renames it in place, and an
    /// X on hover closes it.
    fn row_actions(
        &self,
        el: Stateful<Div>,
        row: &Row,
        place: Place,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let renamed = row.clone();
        let menu = row.id.clone();
        let renaming = self.renaming(&row.id, place);
        let key = place.key(&row.id);
        let state = match &row.id {
            NodeId::Session(id) => self.session_state(id),
            _ => None,
        };
        let making = matches!(state.as_deref(), Some("creating" | "failed"));
        let failed_create_run = row
            .note
            .as_ref()
            .filter(|_| state.as_deref() == Some("failed"))
            .and_then(|n| n.run_id.clone());
        let button = |name: &str, glyph: Icon| {
            let id = format!("sessions-{name}-{key}");
            sidebar_icons::row_button(SharedString::from(id.clone()), glyph)
                .debug_selector(move || id.clone())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        let actions = div()
            .absolute()
            .right(z(8.0))
            .top_0()
            .bottom_0()
            .my_auto()
            .h(z(sidebar_icons::ROW_BUTTON))
            .flex()
            .gap(z(2.0))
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
            .when(self.row_menu(&row.id).is_some(), |d| {
                let (rows, anchor, id) = (self.tree_rows.clone(), format!("more-{key}"), row.id.clone());
                d.child(button("more", Icon::MoreVertical).child(self.tree_rows.track(anchor.clone())).on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    if let Some(bounds) = rows.bounds(&anchor) {
                        ktrlr_shell::clicked::set(bounds);
                    }
                    this.open_row_menu(&id, window, cx);
                })))
            })
            // A session's Recycle lives in its menu; a terminal row closes from its X, as its tab does.
            .when(matches!(row.id, NodeId::Terminal { .. }) && self.tree_close_command(&row.id).is_some(), |d| {
                let id = row.id.clone();
                d.child(button("close", Icon::Close).on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    if let Some((name, args)) = this.tree_close_command(&id) {
                        this.run(name, args, window, cx);
                    }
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
            .when(!renaming, |el| el.child(hover_only(actions, ROW)))
    }

    fn renaming(&self, node: &NodeId, place: Place) -> bool {
        self.tree_rename
            .as_ref()
            .is_some_and(|r| &r.node == node && r.place == place)
    }

    /// The daemon's word for a session's state.
    pub(super) fn session_state(&self, id: &str) -> Option<String> {
        crate::daemon::with_sessions(|d| {
            d.items
                .get(id)
                .and_then(|s| s["state"].as_str().map(str::to_owned))
        })
    }

    /// The menu a row's right-click and its ⋮ open: one definition for both.
    pub(super) fn row_menu(&self, node: &NodeId) -> Option<Value> {
        match node {
            NodeId::Session(id) => {
                let pinned =
                    crate::daemon::with_pins(|p| p.is_pinned(crate::daemon::PinKind::Session, id));
                let notify = self.session_notify_mode(id).name();
                let (state, run, offline, chat, refuses, item) =
                    crate::daemon::with_sessions(|d| {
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
                let setup_failed = item.is_some_and(|item| {
                    crate::daemon::with_runs(|runs| {
                        crate::sessions::unseen_setup_failure(&item, runs)
                    })
                    .is_some()
                });
                Some(
                    json!({ "mod": "sheet-side", "kind": "popup", "width": 216, "props": { "menu": "space", "space": id, "state": state, "run": run, "offline": offline, "chat": chat, "pinned": pinned, "notify": notify, "refuses": refuses, "setupFailed": setup_failed } }),
                )
            }
            NodeId::Terminal { pane, .. } => Some(
                json!({ "mod": "menu", "kind": "popup", "width": 200, "props": self.terminal_menu(pane)? }),
            ),
            NodeId::Workspace(id) => Some(items_menu(&[
                (
                    "Edit...".to_owned(),
                    "square-pen",
                    "workspace.edit",
                    json!({ "id": id }),
                    false,
                ),
                (
                    "Open settings".to_owned(),
                    "settings",
                    "workspace.open",
                    json!({ "id": id }),
                    false,
                ),
                (
                    strings::delete_item(),
                    "x",
                    "workspace.delete",
                    json!({ "id": id }),
                    true,
                ),
            ])),
            _ => None,
        }
    }

    /// The menu of an inbox (`kind` "inbox") or a folder heading ("folder"), from its ⋮ button (`anchor`, which the menu hangs
    /// from) or a right-click.
    pub(super) fn open_inbox_menu(
        &mut self,
        kind: &str,
        id: &str,
        anchor: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((panel, _)) = &self.inbox_panel else {
            return;
        };
        let panel = panel.read(cx);
        let rows = match kind {
            "folder" => panel
                .folder(id)
                .map(|folder| crate::inbox_view::panel::folder_menu(&folder)),
            _ => panel.inbox(id).map(|inbox| {
                crate::inbox_view::panel::inbox_menu(&inbox, &panel.folders_on(&inbox.machine))
            }),
        };
        if let Some(rows) = rows {
            self.open_row_menu_of(&rows, anchor, window, cx);
        }
    }

    /// A popup of `rows`, hung from `anchor` when the click came from a button.
    pub(super) fn open_row_menu_of(
        &mut self,
        rows: &[crate::inbox_view::panel::MenuRow],
        anchor: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(bounds) = anchor {
            ktrlr_shell::clicked::set(bounds);
        }
        let borrowed: Vec<(String, &str, &str, Value, bool)> = rows
            .iter()
            .map(|(label, icon, command, args, separated)| {
                (label.clone(), *icon, *command, args.clone(), *separated)
            })
            .collect();
        self.open_overlay(
            crate::mods::new_overlay_id(),
            items_menu(&borrowed),
            window,
            cx,
        );
    }

    /// The menu of a workflow row, from its ⋮ button (`anchor`, which the menu hangs from) or a right-click.
    pub(super) fn open_workflow_menu(
        &mut self,
        workflow: &str,
        anchor: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(bounds) = anchor {
            ktrlr_shell::clicked::set(bounds);
        }
        let spec = items_menu(&[
            (
                "Edit...".to_owned(),
                "square-pen",
                "workflow.edit",
                json!({ "workflow": workflow }),
                false,
            ),
            (
                "Open in editor".to_owned(),
                "file-text",
                "file.edit",
                json!({ "workflow": workflow }),
                false,
            ),
            (
                "Refresh".to_owned(),
                "rotate-ccw",
                "inbox.refresh",
                json!({ "workflow": workflow }),
                false,
            ),
            (
                "Delete workflow".to_owned(),
                "x",
                "workflow.delete",
                json!({ "workflow": workflow }),
                true,
            ),
        ]);
        self.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
    }

    fn open_row_menu(&mut self, node: &NodeId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(spec) = self.row_menu(node) {
            self.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
        }
    }

    /// Whether a row has hover actions: its trailing status and branch give them their place.
    fn has_actions(&self, node: &NodeId) -> bool {
        self.row_menu(node).is_some()
    }

    /// The row's label, or the field that renames it.
    fn row_label(&self, row: &Row, mono: bool, place: Place, cx: &mut Context<Self>) -> AnyElement {
        let key = place.key(&row.id);
        if let Some(r) = self
            .tree_rename
            .as_ref()
            .filter(|r| r.node == row.id && r.place == place)
        {
            return ui::inline_edit(&r.input, cx)
                .debug_selector(move || format!("sessions-label-{key}"))
                .when(mono, |d| {
                    d.flex_1()
                        .font_family(settings::get().font_family.clone())
                        .text_size(z(tokens::text::BODY))
                })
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
        div()
            .debug_selector(move || format!("sessions-label-{key}"))
            .min_w_0()
            .truncate()
            .when(mono, |d| {
                d.flex_1()
                    .font_family(settings::get().font_family.clone())
                    .text_size(z(tokens::text::BODY))
            })
            .child(row.label.clone())
            .into_any_element()
    }

    pub(super) fn start_tree_rename(
        &mut self,
        row: &Row,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tree_rename_command(&row.id, String::new()).is_none() {
            return;
        }
        let label = row.label.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(label));
        input.update(cx, |input, cx| {
            input.select_all(window, cx);
            input.focus(window, cx);
        });
        let events =
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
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
                },
            );
        self.tree_rename = Some(TreeRename {
            node: row.id.clone(),
            place,
            input,
            _events: events,
        });
        cx.notify();
    }

    /// Enter saves and Esc cancels; either gives the keyboard back to the pane.
    pub(super) fn finish_tree_rename(
        &mut self,
        save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rename) = self.tree_rename.take() else {
            return;
        };
        if save {
            self.save_tree_rename(&rename, window, cx);
        }
        self.leave_session_tree(window, cx);
    }

    fn save_tree_rename(
        &mut self,
        rename: &TreeRename,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                Some(if tab.root.panes().len() == 1 {
                    ("tab.rename", json!({ "id": tab.id, "name": name }))
                } else {
                    ("pane.rename", json!({ "pane": pane, "name": name }))
                })
            }
            _ => None,
        }
    }

    /// A terminal closes as its tab would: the last one asks before it ends
    /// its space. A daemon session's X is its lifecycle's Recycle, which asks
    /// first when the checkout has work at risk.
    pub(super) fn tree_close_command(&self, node: &NodeId) -> Option<(&'static str, Value)> {
        match node {
            NodeId::Terminal { pane, .. } => self
                .model
                .tab_of(pane)
                .map(|_| ("pane.close", json!({ "pane": pane }))),
            // A failed create has nothing to recycle: its X deletes it. A creating one has no X until its run ends.
            NodeId::Session(id) => match crate::daemon::with_sessions(|d| {
                d.items
                    .get(id)
                    .map(|s| s["state"].as_str().unwrap_or_default().to_owned())
            })?
            .as_str()
            {
                "creating" => None,
                "failed" => Some(("session.delete", json!({ "id": id }))),
                _ if Self::kind_refusal(id, "session.recycle").is_some() => {
                    Some(("session.stop", json!({ "id": id })))
                }
                _ => Some(("session.recycle", json!({ "id": id }))),
            },
            _ => None,
        }
    }

    /// Where a terminal's tab sits among its space's tabs.
    fn tab_place(&self, pane: &str) -> Option<(String, usize)> {
        let tab = self.model.tab_of(pane)?;
        let at = self
            .model
            .space_of(&tab.id)?
            .tabs
            .iter()
            .position(|t| t.id == tab.id)?;
        Some((tab.id.clone(), at))
    }

    /// Dragging a terminal row reorders its session's tabs. Rows of the
    /// same session draw a drop line, in the drag color, on the side the
    /// dragged one lands; a terminal never moves to another session here.
    fn row_reorder(
        &self,
        el: Stateful<Div>,
        session: &str,
        pane: &str,
        row: &Row,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let Some((tab, at)) = self.tab_place(pane) else {
            return el;
        };
        let drag = TreeDrag {
            session: session.to_owned(),
            tab: tab.clone(),
            from: at,
            row: row.clone(),
            width: None,
        };
        let (over, dropped) = (session.to_owned(), session.to_owned());
        let (rows, key) = (self.tree_rows.clone(), row.id.key());
        el.child(self.tree_rows.track(key.clone()))
            .on_drag(drag, move |drag, _, _, cx| {
                let width = rows.bounds(&key).map(|b| b.size.width);
                cx.new(|_| TreeDrag {
                    width,
                    ..drag.clone()
                })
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
                    this.run(
                        "tab.move",
                        json!({ "id": drag.tab, "index": at + 1 }),
                        window,
                        cx,
                    );
                }
            }))
    }

    /// Dragging a top-level pinned row reorders the pins. Rows draw the drop line, in the drag
    /// color, on the side the dragged pin lands, and a drop sends `pin.move` with the pin it
    /// lands before (none: after the last).
    fn pin_reorder(
        &self,
        el: Stateful<Div>,
        slot: PinSlot,
        row: &Row,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let Some(key) = slot.keys.get(slot.at).cloned() else {
            return el;
        };
        let drag = PinDrag {
            key,
            from: slot.at,
            row: row.clone(),
            width: None,
        };
        let (rows, anchor) = (self.tree_rows.clone(), Place::Pinned.key(&row.id));
        let at = slot.at;
        el.child(self.tree_rows.track(anchor.clone()))
            .on_drag(drag, move |drag, _, _, cx| {
                let width = rows.bounds(&anchor).map(|b| b.size.width);
                cx.new(|_| PinDrag {
                    width,
                    ..drag.clone()
                })
            })
            .drag_over::<PinDrag>(move |style, drag, _, _| {
                let line = c(settings::DRAG);
                match drag.from.cmp(&at) {
                    std::cmp::Ordering::Greater => style.border_t_2().border_color(line),
                    std::cmp::Ordering::Less => style.border_b_2().border_color(line),
                    std::cmp::Ordering::Equal => style,
                }
            })
            .on_drop(cx.listener(move |this, drag: &PinDrag, window, cx| {
                this.move_pin(drag, &slot, window, cx)
            }))
    }

    /// Sends `pin.move` for a pin dropped on `slot`'s row, and shows the new order until the daemon's `pins` event.
    fn move_pin(
        &mut self,
        drag: &PinDrag,
        slot: &PinSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (from, at) = (drag.from, slot.at);
        let before = match from.cmp(&at) {
            std::cmp::Ordering::Equal => return,
            std::cmp::Ordering::Greater => slot.keys.get(at),
            std::cmp::Ordering::Less => slot.keys.get(at + 1),
        };
        let Some((kind, id)) = drag.key.split_once(':') else {
            return;
        };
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
    fn terminal_menu(&self, pane: &str) -> Option<Value> {
        let tab = self.model.tab_of(pane)?;
        let space = self.model.space_of(&tab.id)?.id.clone();
        Some(if tab.root.panes().len() == 1 {
            json!({ "tab": "tab", "target": { "id": tab.id, "space": space } })
        } else {
            json!({ "tab": "pane", "target": { "pane": pane, "tab": tab.id, "space": space } })
        })
    }

    /// A repo (or machine) heading, drawn as the Agents panel's "Grouped by
    /// space" subheading (sheet-side/agents.js) so both lists look the same: a
    /// quiet label, and the count, what needs the person and a chevron only
    /// while it is folded. Keep the two in step. Its box is a row's (`session_row`,
    /// sheet-side/rows.js): square, full bleed, the same height and inset.
    fn group_row(&self, el: Stateful<Div>, row: &Row, cx: &mut Context<Self>) -> Stateful<Div> {
        let open = row.expanded == Some(true);
        let offline = row.offline.as_ref().map(Offline::reason);
        let new = match &row.id {
            NodeId::Repo {
                repo: Some(repo),
                machine,
            } => {
                let mut input = json!({ "repo": repo });
                if let Some(machine) = machine {
                    input["machine"] = json!(machine);
                }
                Some((
                    format!(
                        "sessions-band-new-{}-{repo}",
                        machine.as_deref().unwrap_or_default()
                    ),
                    "session.new",
                    input,
                ))
            }
            // The workspace id names its machine, and the row already says where: no dialog.
            NodeId::Workspace(id) => Some((
                format!("sessions-band-new-{id}"),
                "chat.new",
                json!({ "workspace": id }),
            )),
            _ => None,
        };
        let fold = row.id.is_older_fold();
        let menu = matches!(row.id, NodeId::Workspace(_)).then(|| row.id.clone());
        let more = menu
            .as_ref()
            .map(|node| (node.clone(), format!("more-{}", row.id.key())));
        tree_shape(el.group(BAND), row.depth)
            .gap(z(GROUP_GAP))
            .flex_none()
            .text_color(c("dim"))
            .text_size(z(tokens::text::DETAIL))
            .hover(|s| s.bg(c("row_step")))
            .when_some(offline.clone(), |d, why| {
                d.opacity(tokens::fade::INACTIVE)
                    .tooltip(move |_, cx| cx.new(|_| Tip(why.clone().into())).into())
            })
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
            .when(!open && !fold, |d| {
                d.child(div().flex_none().child(row.count.to_string()))
            })
            .child(div().flex_1())
            .when_some(new, |d, (key, command, input)| {
                d.child(self.band_new(key, command, input, offline.clone(), cx))
            })
            .when_some(more, |d, (node, anchor)| {
                d.child(self.band_more(node, anchor, cx))
            })
            .when(!open, |d| {
                d.children(status_icon(row.status)).child(glyph(
                    SHUT,
                    sidebar_icons::CHEVRON,
                    c("dim"),
                ))
            })
    }

    /// A group's name. A workspace's name opens its editor and the rest of the row folds it.
    fn group_label(&self, row: &Row, cx: &mut Context<Self>) -> impl IntoElement {
        let label = div()
            .min_w_0()
            .truncate()
            .font_weight(FontWeight::MEDIUM)
            .child(row.label.clone());
        let NodeId::Workspace(id) = &row.id else {
            return label.into_any_element();
        };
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
    fn band_new(
        &self,
        key: String,
        command: &'static str,
        input: Value,
        offline: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tip = offline.clone();
        sidebar_icons::row_button(SharedString::from(key.clone()), Icon::Plus)
            .debug_selector(move || key.clone())
            .opacity(0.0)
            .group_hover(BAND, |s| s.opacity(1.0))
            .when(offline.is_none(), |d| d.cursor_pointer())
            .when_some(tip, |d, why| {
                d.tooltip(move |_, cx| cx.new(|_| Tip(why.clone().into())).into())
            })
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
        sidebar_icons::row_button(
            SharedString::from(format!("sessions-{anchor}")),
            Icon::MoreVertical,
        )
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

    fn session_row(
        &self,
        el: Stateful<Div>,
        row: &Row,
        place: Place,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let open = row.expanded != Some(false);
        let closes = self.has_actions(&row.id);
        let busy = row.note.as_ref().is_some_and(|n| !n.failed);
        let offline = row.offline.as_ref().map(Offline::reason);
        let dim = row.stopped || busy || offline.is_some();
        tree_shape(el, row.depth.saturating_sub(1))
            .text_color(if dim { c("muted") } else { c("foreground") })
            .hover(|s| s.bg(c("row_step")))
            .when(row.active, ui::quiet_selection)
            .when_some(offline.clone(), |d, why| {
                d.tooltip(move |_, cx| cx.new(|_| Tip(why.clone().into())).into())
            })
            .when_some(row.color.clone(), |d, color| {
                d.child(
                    div()
                        .size(z(8.0))
                        .flex_none()
                        .rounded(z(2.0))
                        .bg(c(&color))
                        .when(dim, |d| d.opacity(tokens::fade::INACTIVE)),
                )
            })
            .child(self.row_label(row, false, place, cx))
            .when_some(row.machine.clone(), |d, machine| {
                d.child(machine_label(machine))
            })
            .child(tag_slot(row))
            .child(review_dot(row))
            .when(row.scheduled, |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!(
                            "sessions-schedule-{}",
                            row.id.key()
                        )))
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
                    .id(SharedString::from(format!(
                        "sessions-note-{}",
                        row.id.key()
                    )))
                    .flex_none()
                    .max_w(z(124.0))
                    .flex()
                    .items_center()
                    .gap(z(5.0))
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(tone)
                    .when(note.busy, |d| {
                        d.child(ui::status_mark::spinner(sidebar_icons::ROW_ICON, c("dim")))
                    })
                    .child(div().min_w_0().truncate().child(note.text.clone()))
                    .when_some(note.tip.clone(), |d, tip| {
                        d.tooltip(move |_, cx| cx.new(|_| Tip(tip.clone().into())).into())
                    })
                    // A call the machine did not answer: the note repeats it, with the same key.
                    .when_some(retry.zip(row_session.clone()), |d, (command, id)| {
                        let label = row.label.clone();
                        d.cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.session_lifecycle(
                                    command,
                                    id.clone(),
                                    label.clone(),
                                    false,
                                    true,
                                    window,
                                    cx,
                                );
                            }))
                    })
                    // The note opens the run behind it: a failed create, a failed recycle.
                    .when_some(run, |d, run| {
                        let dismiss = row_session.clone().filter(|_| dismissable);
                        d.cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                if let Some(id) = &dismiss {
                                    this.run(
                                        "session.dismiss_setup",
                                        json!({ "id": id }),
                                        window,
                                        cx,
                                    );
                                }
                                this.run("run.open", json!({ "id": run }), window, cx);
                            }))
                    });
                d.child(if closes {
                    ui::hidden_on_hover(el, ROW)
                } else {
                    el
                })
            })
            .when_some(age_badge(row), |d, badge| {
                d.child(if closes {
                    ui::hidden_on_hover(badge, ROW)
                } else {
                    badge
                })
            })
            .when(!open, |d| d.children(trailing_status(row.status, closes)))
            .when(row.stopped, |d| {
                d.child(ui::hover_only(
                    div()
                        .flex_none()
                        .child(self.start_button(&row.id, offline, cx)),
                    ROW,
                ))
            })
    }

    /// A stopped session's Start, in the row's trailing slot. It sits left of
    /// the hover X (18 px at 8 px from the edge) so both stay reachable.
    /// `offline`: why the machine cannot do it now. The button stays, faded.
    fn start_button(
        &self,
        node: &NodeId,
        offline: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let NodeId::Session(id) = node else {
            return div().into_any_element();
        };
        let id = id.clone();
        let tip = offline.clone().unwrap_or_else(|| "Start".into());
        // Clear of the hover + and ⋮: two row buttons 2 px apart, 8 px from the
        // row's edge, and 2 px more; the row's own 12 px right padding is already there.
        let clear = 8.0 + 2.0 * sidebar_icons::ROW_BUTTON + 2.0 * 2.0 - 12.0;
        sidebar_icons::row_button(
            SharedString::from(format!("sessions-start-{id}")),
            Icon::Play,
        )
        .mr(z(clear))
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
    fn terminal_row(
        &self,
        el: Stateful<Div>,
        row: &Row,
        place: Place,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let closes = self.has_actions(&row.id);
        terminal_row_body(el, row, self.row_label(row, true, place, cx), closes)
            .text_color(if row.active {
                c("foreground")
            } else {
                c("muted")
            })
            .hover(|s| s.bg(c("row_step")))
            .when(row.active, ui::quiet_selection)
    }

    /// A session on the rail: its first letter, ringed in its status color.
    fn session_mark(&self, s: &Session, cx: &mut Context<Self>) -> AnyElement {
        let id = s.id.clone();
        let letter = s
            .name
            .chars()
            .next()
            .map(|ch| ch.to_uppercase().to_string())
            .unwrap_or_else(|| "?".into());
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
            .when(
                s.stopped || s.offline.is_some() || s.note.as_ref().is_some_and(|n| !n.failed),
                |d| d.opacity(tokens::fade::INACTIVE),
            )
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
        let search = (k.key == "/" && !k.modifiers.modified())
            || (k.key == "f"
                && k.modifiers.secondary(cx)
                && !k.modifiers.alt
                && !k.modifiers.shift);
        if search {
            cx.stop_propagation();
            return self.open_code_search(window, cx);
        }
        let Some(key) = self.tree_nav_key(k, window, cx) else {
            return;
        };
        let rows = self.session_tree.rows(&self.tree_sessions());
        let action = self.session_tree.key(key, &rows);
        self.session_tree_open(action, window, cx);
        cx.notify();
    }

    /// The cursor key in `k` for one of the trees, once Escape (hands the keyboard back) and modified presses (not the tree's) are out of the way.
    fn tree_nav_key(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<NavKey> {
        if k.modifiers.modified() {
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
        let Some(key) = self.tree_nav_key(k, window, cx) else {
            return;
        };
        let rows = self.chats_tree_rows().1;
        let action = self.chats_tree.key(key, &rows);
        self.session_tree_open(action, window, cx);
        cx.notify();
    }

    fn pinned_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let Some(key) = self.tree_nav_key(k, window, cx) else {
            return;
        };
        let rows = self
            .pinned_snapshot()
            .map(|(_, _, rows)| rows)
            .unwrap_or_default();
        let action = self.pinned_tree.key(key, &rows);
        self.session_tree_open(action, window, cx);
        cx.notify();
    }

    pub(super) fn session_tree_open(
        &mut self,
        action: Option<Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Action::Open(id)) = action else {
            return;
        };
        match id {
            // A session still being made, or that failed, has no terminals: its row shows the run.
            NodeId::Session(id)
                if matches!(
                    self.session_state(&id).as_deref(),
                    Some("creating" | "failed")
                ) =>
            {
                let run = crate::daemon::with_sessions(|d| {
                    d.items
                        .get(&id)
                        .and_then(|s| s["run_id"].as_str().map(str::to_owned))
                });
                match run {
                    Some(run) => self.run("run.open", json!({ "id": run }), window, cx),
                    None => return,
                }
            }
            // A stopped chat resumes on a click, as its Start button does; a machine that is down leaves the empty view to say why.
            NodeId::Session(id) if self.stopped_chat_can_start(&id) => {
                self.run("session.start", json!({ "id": id }), window, cx)
            }
            // A session with no open tabs has no space to show: its pane area offers what to start.
            NodeId::Session(id)
                if self.model.space(&id).is_none()
                    && crate::daemon::with_sessions(|d| {
                        d.items.get(&id).is_some_and(|s| {
                            matches!(s["state"].as_str(), Some("active" | "stopped"))
                        })
                    }) =>
            {
                self.leave_session_tree(window, cx);
                return self.show_empty_session(id, window, cx);
            }
            NodeId::Session(id) => self.run("space.select", json!({ "id": id }), window, cx),
            NodeId::Workspace(id) => self.run("workspace.open", json!({ "id": id }), window, cx),
            // A daemon session's terminal the window has not placed yet goes by its address.
            NodeId::Terminal { pane, .. } if self.model.tab_of(&pane).is_none() => {
                self.run("pane.focus", json!({ "terminal": pane }), window, cx)
            }
            NodeId::Terminal { pane, .. } => {
                self.run("pane.focus", json!({ "pane": pane }), window, cx)
            }
            _ => return,
        }
        self.leave_session_tree(window, cx);
    }

    fn stopped_chat_can_start(&self, id: &str) -> bool {
        crate::daemon::with_sessions(|d| {
            d.items.get(id).is_some_and(|s| {
                s["kind"] == "chat" && s["state"] == "stopped" && Offline::of(s).is_none()
            })
        })
    }

    /// Gives the keyboard back to the focused pane.
    fn leave_session_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.refocus_pane(window, cx);
        cx.notify();
    }

    /// `sessions.focus`: the keyboard goes to the tree, its cursor on the shown session.
    pub(super) fn focus_session_tree(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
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
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let days =
        crate::sessions::tree::age_days(row.created_at, now, settings::get().session_age_days)?;
    let tip = format!(
        "Created {days} {} ago",
        if days == 1 { "day" } else { "days" }
    );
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
/// text that wraps (so not a flex row: the padding around one 18 px line makes the row's 30 px). `emptyHint` in defaults/mods/sheet-side/rows.js draws the mod sections' copy; keep the two in step.
fn machine_label(machine: String) -> Div {
    div()
        .flex_none()
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("dim"))
        .child(machine)
}

/// The tag glyph's slot. It keeps its width when the session has no tags, so a row does not shift when the first tag is added.
fn tag_slot(row: &Row) -> Stateful<Div> {
    let mark = crate::session_tags::tag_mark(&row.tags);
    div()
        .id(SharedString::from(format!(
            "sessions-tags-{}",
            row.id.key()
        )))
        .flex_none()
        .size(z(sidebar_icons::ROW_ICON))
        .opacity(if mark.shown { 1.0 } else { 0.0 })
        .when_some(mark.tooltip, |d, text| {
            d.tooltip(move |_, cx| cx.new(|_| Tip(text.clone().into())).into())
        })
        .child(glyph(TAG, sidebar_icons::ROW_ICON, c("dim")))
}

/// The "new review" dot. Its slot keeps its width while nothing is unseen, so a review that arrives shifts nothing.
fn review_dot(row: &Row) -> Stateful<Div> {
    let unseen = match &row.id {
        NodeId::Session(id) => crate::daemon::review_summary(id).unseen,
        _ => false,
    };
    div()
        .id(SharedString::from(format!(
            "sessions-review-{}",
            row.id.key()
        )))
        .flex_none()
        .size(z(8.0))
        .rounded_full()
        .when(unseen, |d| {
            d.bg(c("accent"))
                .tooltip(|_, cx| cx.new(|_| Tip("New review".into())).into())
        })
}

fn glyph(data: &'static [u8], size: f32, color: Hsla) -> Svg {
    svg().data(data).size(z(size)).flex_none().text_color(color)
}

/// Working spins; blocked asks; done and idle are a check (brighter while unseen).
/// A terminal row's connector, icon, label and status, shared by the row and its
/// drag preview so the row in hand looks like the row.
fn terminal_row_body<E: ParentElement + Styled>(
    el: E,
    row: &Row,
    label: AnyElement,
    closes: bool,
) -> E {
    let mono = settings::get().font_family.clone();
    let mark = match &row.icon {
        Some((path, tint)) => {
            ui::program_mark(path, *tint, sidebar_icons::ROW_ICON, c("foreground"))
        }
        None => div()
            .w(z(16.0))
            .flex_none()
            .font_family(mono)
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .child(">_")
            .into_any_element(),
    };
    // A pinned terminal stands alone: it has no session row to hang its connector from.
    let el = if row.depth > 0 {
        el.child(tree::SESSIONS.stem(row.last))
    } else {
        el
    };
    el.relative()
        .h(z(tree::SESSIONS.leaf_height()))
        .pl(z(tree::SESSIONS.indent(row.depth.saturating_sub(2))))
        .pr(z(tree::SESSIONS.right()))
        .gap(z(TERMINAL_GAP))
        .child(mark)
        .child(label)
        .children(row.machine.clone().map(machine_label))
        .children(trailing_status(row.status, closes))
}

/// The box a group, session or missing-pin row shares (`tree::SESSIONS`): `tree::ROW_HEIGHT` tall with the
/// tree's gap above it, indented `depth` levels. It is built here rather than with `Tree::row` because the
/// callers' rows are already a `Stateful` with their own parts.
fn tree_shape<E: ParentElement + Styled>(el: E, depth: usize) -> E {
    el.relative()
        .mt(z(tree::SESSIONS.gap_above()))
        .h(z(tree::ROW_HEIGHT))
        .pl(z(tree::SESSIONS.indent(depth)))
        .pr(z(tree::SESSIONS.right()))
        .gap(z(tree::SESSIONS.part_gap()))
}

/// The status at a row's end. Where the row has a hover X, the X takes its
/// place while hovered instead of drawing over it.
fn trailing_status(status: Option<&'static str>, closes: bool) -> Option<AnyElement> {
    let icon = status_icon(status)?;
    Some(
        div()
            .flex_none()
            .flex()
            .items_center()
            .when(closes, |d| ui::hidden_on_hover(d, ROW))
            .child(icon)
            .into_any_element(),
    )
}

fn status_icon(status: Option<&'static str>) -> Option<AnyElement> {
    Some(ui::status_mark(
        AgentStatus::parse(status?)?,
        sidebar_icons::ROW_ICON,
    ))
}

/// A row's trailing marks, which give their place to the menu button while the row is hovered.
/// `drive.open`'s arguments for a tagged Drive item's id (`box/drive/<project>/<path>`): a document opens in its project, and a folder
/// or the project folder opens the project.
fn drive_open_args(id: &str) -> serde_json::Value {
    let Some((machine, full)) = id.split_once("/drive/") else {
        return json!({});
    };
    let (project, path) = split_drive_project(full);
    let project = format!("{machine}/drive/{project}");
    if crate::sidebar_list::is_drive_document(path) {
        json!({ "project": project, "path": path })
    } else {
        json!({ "project": project })
    }
}

/// `<project>/<path>` at its project: `shared` and `personal` are one segment, `workspaces/<name>` and `<owner>/<repo>` two.
fn split_drive_project(full: &str) -> (&str, &str) {
    let take = if matches!(full.split('/').next(), Some("shared" | "personal")) {
        1
    } else {
        2
    };
    match full.match_indices('/').nth(take - 1) {
        Some((at, _)) => (&full[..at], &full[at + 1..]),
        None => (full, ""),
    }
}

fn hidden_on_hover_slot(slot: impl IntoElement, group: &'static str) -> Div {
    ui::hidden_on_hover(div().flex_none().flex().items_center().child(slot), group)
}

#[cfg(test)]
mod tests {
    use super::drive_open_args;
    use serde_json::json;

    #[test]
    fn a_tagged_drive_document_opens_in_its_project_and_a_folder_opens_the_project() {
        assert_eq!(
            drive_open_args("box/drive/hay-kot/ktrlr/plans/a.md"),
            json!({ "project": "box/drive/hay-kot/ktrlr", "path": "plans/a.md" })
        );
        assert_eq!(
            drive_open_args("local/drive/shared/notes.md"),
            json!({ "project": "local/drive/shared", "path": "notes.md" })
        );
        assert_eq!(
            drive_open_args("local/drive/workspaces/home/plans"),
            json!({ "project": "local/drive/workspaces/home" })
        );
        assert_eq!(
            drive_open_args("local/drive/shared"),
            json!({ "project": "local/drive/shared" })
        );
    }
}
