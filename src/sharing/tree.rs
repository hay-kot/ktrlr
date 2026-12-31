//! The Share page's sidebar: the shares this app hosts (`Side::Hosting`) and the ones it joined (`Side::Joined`), each a row with what is in it
//! under it. The shares come from the daemon (`daemon::with_sharing`); the tree holds no sharing logic and asks the window to do each thing
//! through its events.

use std::collections::BTreeSet;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::json;

use crate::daemon;
use crate::new_session::machine_label;
use crate::sessions::PaneAgent;
use crate::sessions::filter::Filter;
use crate::settings::{color as c, z};
use crate::sharing::chat::{Seen, unread_in};
use crate::sharing::joined::JoinedState;
use crate::sharing::state::Share;
use crate::sharing::{Joined, JoinedView, Shares};
use crate::ui::list_nav::{self, ByKeyboard, Edge, Nav, NavItem};
use crate::ui::section_meter::{SectionMeter, SectionPart};
use crate::ui::{self, Icon, connection_strip, sidebar_icons, tokens, tree};
use crate::window::{GROUP_ROW, GROUP_SPACE, SESSION_LEAD};

/// The view names of the two sections in the page's layout.
pub const HOSTING_VIEW: &str = "shares-hosting";
pub const JOINED_VIEW: &str = "shares-joined";

/// shared.json: the shares whose rows are folded, by id.
const FOLDED: &str = "share.folded";

const ROW: &str = "share-tree-row";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Hosting,
    Joined,
}

/// A thing in a share that has a row and opens as a pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Agent,
    Chat,
    People,
    Documents,
    Diff,
    Tasks,
}

impl Part {
    /// In the order the tree lists them.
    pub const ALL: [Part; 6] = [Part::Agent, Part::Chat, Part::People, Part::Documents, Part::Diff, Part::Tasks];

    pub fn word(self) -> &'static str {
        match self {
            Part::Agent => "agent",
            Part::Chat => "chat",
            Part::People => "people",
            Part::Documents => "documents",
            Part::Diff => "diff",
            Part::Tasks => "tasks",
        }
    }

    pub fn from_word(word: &str) -> Option<Part> {
        Part::ALL.into_iter().find(|part| part.word() == word)
    }

    /// What its row and its tab read, given the share's agent.
    pub fn label(self, agent: &str) -> String {
        match self {
            Part::Agent => agent.to_owned(),
            Part::Chat => "Chat".to_owned(),
            Part::People => "People".to_owned(),
            Part::Documents => "Documents".to_owned(),
            Part::Diff => "Diff".to_owned(),
            Part::Tasks => "Tasks".to_owned(),
        }
    }
}

/// One share, as the tree draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// With its machine: `local/sh-1`, `box/sj-2`.
    pub id: String,
    pub machine: String,
    pub name: String,
    pub group: String,
    pub agent: String,
    /// The agent's program mark and whether it takes the text's colour.
    pub icon: Option<(String, bool)>,
    /// Messages of guests that wait for the person.
    pub waiting: usize,
    /// Guests who ask to get in.
    pub asking: usize,
    /// What the share holds, in the order of `Part::ALL`.
    pub parts: Vec<Part>,
    /// Chat lines the person has not seen.
    pub unread: usize,
    /// Over, or its link is down.
    pub faded: bool,
}

impl Entry {
    fn waits_in(&self, part: Part) -> usize {
        match part {
            Part::Agent => self.waiting,
            Part::Chat => self.unread,
            Part::People => self.asking,
            Part::Documents | Part::Diff | Part::Tasks => 0,
        }
    }
}

/// What a session is called and the group its row sits in.
pub struct SessionFacts {
    pub name: String,
    pub group: String,
}

fn grouped(name: String, machine: &str) -> String {
    if machine.is_empty() || machine == daemon::LOCAL_MACHINE { name } else { format!("{name} on {}", machine_label(machine)) }
}

fn machine_of(machine: &str) -> String {
    if machine.is_empty() { daemon::LOCAL_MACHINE.to_owned() } else { machine.to_owned() }
}

fn hosted_entry(share: &Share, facts: impl Fn(&str) -> Option<SessionFacts>) -> Entry {
    let facts = facts(&share.session);
    Entry {
        id: share.qualified_id(),
        machine: machine_of(&share.machine),
        name: facts.as_ref().map_or_else(|| share.session.rsplit('/').next().unwrap_or(&share.session).to_owned(), |f| f.name.clone()),
        group: grouped(facts.map_or_else(|| "Conversations".to_owned(), |f| f.group), &share.machine),
        agent: share.agent.clone(),
        icon: PaneAgent::of(&share.agent, Some(&share.agent), None).and_then(|a| a.icon()),
        waiting: share.waiting_messages(),
        asking: share.asking(),
        parts: Part::ALL
            .into_iter()
            .filter(|part| match part {
                Part::Documents => share.documents == Some(true),
                Part::Diff => share.diff == Some(true),
                Part::Tasks => share.tasks == Some(true),
                Part::Agent | Part::Chat | Part::People => true,
            })
            .collect(),
        unread: 0,
        faded: false,
    }
}

fn joined_entry(view: &JoinedView) -> Entry {
    let agent = view.agent_name();
    Entry {
        id: view.qualified_id(),
        machine: machine_of(&view.machine),
        name: view.session_title(),
        group: grouped(view.host_name(), &view.machine),
        icon: PaneAgent::of(&agent, Some(&agent), None).and_then(|a| a.icon()),
        agent,
        waiting: 0,
        asking: 0,
        parts: Part::ALL.into_iter().filter(|part| view.has_part(part.word())).collect(),
        unread: 0,
        faded: view.state != JoinedState::Live,
    }
}

/// The shares of one side, those of one group together. Groups keep the order their first share has.
pub fn entries(side: Side, shares: &Shares, joined: &Joined, facts: impl Fn(&str) -> Option<SessionFacts>) -> Vec<Entry> {
    let listed: Vec<Entry> = match side {
        Side::Hosting => shares.hosted().into_iter().map(|share| hosted_entry(share, &facts)).collect(),
        Side::Joined => joined.shown().map(joined_entry).collect(),
    };
    let mut groups: Vec<String> = Vec::new();
    for entry in &listed {
        if !groups.contains(&entry.group) {
            groups.push(entry.group.clone());
        }
    }
    let mut listed = listed;
    listed.sort_by_key(|entry| groups.iter().position(|group| *group == entry.group));
    listed
}

/// The strip's lines: the machines whose shares could not be read, or the hosts a joined share lost.
pub fn problems(side: Side, shares: &Shares, joined: &Joined) -> Vec<String> {
    match side {
        Side::Hosting => shares.unreachable().iter().map(|u| connection_strip::line(machine_label(&u.machine), &u.error)).collect(),
        Side::Joined => joined
            .shown()
            .filter(|view| view.state == JoinedState::Offline)
            .map(|view| connection_strip::line(&view.host_name(), view.error.as_deref().filter(|e| !e.trim().is_empty()).unwrap_or("the link dropped")))
            .collect(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Group(String),
    Share { entry: Entry, open: bool },
    Part { entry: Entry, part: Part, last: bool },
}

impl NavItem for Row {
    fn depth(&self) -> usize {
        usize::from(matches!(self, Row::Part { .. }))
    }

    fn expanded(&self) -> Option<bool> {
        match self {
            Row::Share { open, .. } => Some(*open),
            _ => None,
        }
    }

    fn skip(&self) -> bool {
        matches!(self, Row::Group(_))
    }
}

pub fn rows(entries: &[Entry], filter: &Filter, folded: &BTreeSet<String>) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut group: Option<&str> = None;
    for entry in entries.iter().filter(|e| filter.matches_inbox(&e.machine, &[], &format!("{} {}", e.name, e.group))) {
        if group != Some(entry.group.as_str()) {
            group = Some(entry.group.as_str());
            rows.push(Row::Group(entry.group.clone()));
        }
        let open = !folded.contains(&entry.id);
        rows.push(Row::Share { entry: entry.clone(), open });
        if open {
            rows.extend(entry.parts.iter().enumerate().map(|(i, part)| Row::Part { entry: entry.clone(), part: *part, last: i + 1 == entry.parts.len() }));
        }
    }
    rows
}

fn folded() -> BTreeSet<String> {
    crate::mods::shared(FOLDED).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// Folds or opens a share's rows, and forgets the shares that are gone.
fn set_folded(id: &str, fold: bool) {
    let mut all = folded();
    daemon::with_sharing(|shares, joined| all.retain(|id| !super::is_gone(shares, joined, id)));
    if fold {
        all.insert(id.to_owned())
    } else {
        all.remove(id)
    };
    crate::mods::set_shared(FOLDED.to_owned(), json!(all));
}

#[derive(Clone, Debug, PartialEq)]
pub enum TreeEvent {
    /// The share with the panes it was left with.
    Show {
        share: String,
    },
    Open {
        share: String,
        part: Part,
    },
    /// The row's menu, under its button or at the pointer.
    Menu {
        share: String,
        part: Option<Part>,
        anchor: Option<Bounds<Pixels>>,
    },
}

impl EventEmitter<TreeEvent> for ShareTree {}

pub struct ShareTree {
    side: Side,
    filter: Filter,
    /// The share the page shows, and the part its focused pane shows.
    selected: Option<(String, Option<Part>)>,
    anchors: ui::Anchors,
    focus: FocusHandle,
    cursor: Option<usize>,
    by_keyboard: ByKeyboard,
    scroll: ScrollHandle,
    meter: SectionMeter,
    _watch: Task<()>,
}

impl Focusable for ShareTree {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn session_facts(session: &str) -> Option<SessionFacts> {
    daemon::with_sessions(|d| {
        let item = d.items.get(session)?;
        let name = item["name"].as_str().filter(|n| !n.is_empty())?.to_owned();
        let group = item["repo"].as_str().filter(|n| !n.is_empty()).unwrap_or(crate::sessions::CHATS_LABEL).to_owned();
        Some(SessionFacts { name, group })
    })
}

impl ShareTree {
    /// The section the window draws this in, which takes the heights it reports.
    pub fn set_meter(&mut self, meter: SectionMeter) {
        self.meter = meter;
    }

    pub fn new(side: Side, cx: &mut Context<Self>) -> Self {
        ShareTree {
            side,
            filter: Filter::default(),
            selected: None,
            anchors: ui::Anchors::default(),
            focus: cx.focus_handle(),
            cursor: None,
            by_keyboard: ByKeyboard::default(),
            scroll: ScrollHandle::new(),
            meter: SectionMeter::default(),
            _watch: daemon::watch_view(cx, |_: &mut Self, cx| cx.notify()),
        }
    }

    /// Every share of this side, whatever the filter hides.
    pub fn entries(&self) -> Vec<Entry> {
        // The sessions are read first: the daemon state's lock is not reentrant.
        let sessions: Vec<String> = daemon::with_shares(|shares| shares.hosted().iter().map(|s| s.session.clone()).collect());
        let facts: std::collections::HashMap<String, SessionFacts> = sessions.into_iter().filter_map(|id| session_facts(&id).map(|f| (id, f))).collect();
        let of = |id: &str| facts.get(id).map(|f| SessionFacts { name: f.name.clone(), group: f.group.clone() });
        let seen = Seen::load();
        daemon::with_sharing(|shares, joined| {
            let mut listed = entries(self.side, shares, joined, of);
            for entry in &mut listed {
                entry.unread = unread_in(&seen, shares, joined, &entry.id);
            }
            listed
        })
    }

    fn rows(&self) -> Vec<Row> {
        rows(&self.entries(), &self.filter, &folded())
    }

    /// The first share the filter lets through.
    pub fn first(&self) -> Option<String> {
        self.rows().into_iter().find_map(|row| match row {
            Row::Share { entry, .. } => Some(entry.id),
            _ => None,
        })
    }

    pub fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            cx.notify();
        }
    }

    pub fn select(&mut self, selected: Option<(String, Option<Part>)>, cx: &mut Context<Self>) {
        if self.selected != selected {
            self.selected = selected;
            cx.notify();
        }
    }

    /// A click or Enter on a share shows it. On the share that is shown already it folds its rows.
    fn press_share(&mut self, id: &str, open: bool, cx: &mut Context<Self>) {
        if self.selected.as_ref().is_some_and(|(shown, _)| shown == id) {
            set_folded(id, open);
        } else {
            cx.emit(TreeEvent::Show { share: id.to_owned() });
        }
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.function || m.shift {
            return;
        }
        let Some(key) = list_nav::nav_key(event.keystroke.key.as_str()) else { return };
        cx.stop_propagation();
        let rows = self.rows();
        let selected = self.selected.as_ref().and_then(|(id, _)| rows.iter().position(|r| matches!(r, Row::Share { entry, .. } if entry.id == *id)));
        let cursor = self.cursor.filter(|&at| at < rows.len()).or(selected);
        self.by_keyboard.key();
        match list_nav::step(cursor, key, &rows, list_nav::PAGE, Edge::Clamp) {
            Nav::Move(at) => {
                self.cursor = Some(at);
                self.scroll.scroll_to_item(at);
            }
            Nav::Activate(at) => {
                self.cursor = Some(at);
                match &rows[at] {
                    Row::Share { entry, open } => self.press_share(&entry.id, *open, cx),
                    Row::Part { entry, part, .. } => cx.emit(TreeEvent::Open { share: entry.id.clone(), part: *part }),
                    Row::Group(_) => {}
                }
            }
            Nav::Fold(at, open) => {
                self.cursor = Some(at);
                if let Row::Share { entry, .. } = &rows[at] {
                    set_folded(&entry.id, !open);
                }
            }
            Nav::Stay => self.cursor = cursor,
        }
        cx.notify();
    }

    fn more_button(&self, share: &str, part: Option<Part>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let anchor = format!("share-tree-more-{share}-{}", part.map_or("share", Part::word));
        let (anchors, share) = (self.anchors.clone(), share.to_owned());
        ui::hover_only(
            div().absolute().right(z(8.0)).top_0().bottom_0().flex().items_center().child(
                sidebar_icons::row_button(SharedString::from(anchor.clone()), Icon::MoreVertical)
                    .child(self.anchors.track(anchor.clone()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(TreeEvent::Menu { share: share.clone(), part, anchor: anchors.bounds(&anchor) });
                    })),
            ),
            ROW,
        )
    }

    fn look(el: Stateful<Div>, selected: bool, cursor: bool) -> Stateful<Div> {
        if selected {
            ui::quiet_selection(el)
        } else if cursor {
            ui::keyboard_focus(el)
        } else {
            el.hover(|s| s.bg(c("row_step")))
        }
    }

    fn row(&self, at: usize, row: &Row, cursor: bool, cx: &mut Context<Self>) -> AnyElement {
        let sessions = tree::SESSIONS;
        match row {
            Row::Group(name) => div()
                .flex()
                .flex_none()
                .items_center()
                .h(z(GROUP_ROW))
                .mt(z(if at == 0 { sessions.gap_above() } else { GROUP_SPACE }))
                .pl(z(sessions.indent(0)))
                .pr(z(sessions.right()))
                .text_size(z(tokens::text::DETAIL))
                .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(c("muted")).child(name.clone()))
                .into_any_element(),
            Row::Share { entry, open } => {
                let selector = format!("share-tree-{}", entry.id);
                let (id, menu, open) = (entry.id.clone(), entry.id.clone(), *open);
                let selected = self.selected.as_ref().is_some_and(|(shown, part)| *shown == entry.id && (part.is_none() || !open));
                let el = div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .group(ROW)
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(z(tree::ROW_HEIGHT))
                    .mt(z(sessions.gap_above()))
                    .pl(z(sessions.indent(0) + SESSION_LEAD))
                    .pr(z(sessions.right()))
                    .gap(z(sessions.part_gap()))
                    .text_size(z(tokens::text::BODY))
                    .text_color(c("foreground"))
                    .cursor_pointer();
                let waits: usize = Part::ALL.into_iter().map(|part| entry.waits_in(part)).sum();
                let count = (!open && waits > 0).then(|| ui::hidden_on_hover(ui::count_badge(waits), ROW));
                Self::look(el, selected, cursor)
                    .when(entry.faded, |d| d.opacity(tokens::fade::INACTIVE))
                    .on_click(cx.listener(move |this, _, _, cx| this.press_share(&id, open, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(TreeEvent::Menu { share: menu.clone(), part: None, anchor: None });
                        }),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(entry.name.clone()))
                    .children(count)
                    .child(self.more_button(&entry.id, None, cx))
                    .into_any_element()
            }
            Row::Part { entry, part, last } => {
                let part = *part;
                let selector = format!("share-tree-{}-{}", entry.id, part.word());
                let (id, menu) = (entry.id.clone(), entry.id.clone());
                let selected = self.selected.as_ref().is_some_and(|(shown, shown_part)| *shown == entry.id && *shown_part == Some(part));
                let mark = match &entry.icon {
                    _ if part == Part::Chat => ui::icon(Icon::Message, sidebar_icons::ROW_ICON, c("dim")).into_any_element(),
                    _ if part == Part::People => ui::icon(Icon::User, sidebar_icons::ROW_ICON, c("dim")).into_any_element(),
                    _ if part == Part::Documents => ui::icon(Icon::Folder, sidebar_icons::ROW_ICON, c("dim")).into_any_element(),
                    _ if part == Part::Diff => ui::icon(Icon::GitBranch, sidebar_icons::ROW_ICON, c("dim")).into_any_element(),
                    _ if part == Part::Tasks => ui::icon(Icon::IssueClosed, sidebar_icons::ROW_ICON, c("dim")).into_any_element(),
                    Some((path, tint)) => ui::program_mark(path, *tint, sidebar_icons::ROW_ICON, c("foreground")),
                    None => ui::icon(Icon::Chat, sidebar_icons::ROW_ICON, c("dim")).into_any_element(),
                };
                let badge = format!("{selector}-count");
                let waits = entry.waits_in(part);
                let count = (waits > 0).then(|| ui::hidden_on_hover(ui::count_badge(waits).debug_selector(move || badge.clone()), ROW));
                let el = div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .group(ROW)
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(z(sessions.leaf_height()))
                    .pl(z(sessions.indent(0) + SESSION_LEAD))
                    .pr(z(sessions.right()))
                    .gap(z(sessions.part_gap()))
                    .text_size(z(tokens::text::BODY))
                    .text_color(c("foreground"))
                    .cursor_pointer();
                Self::look(el, selected, cursor)
                    .when(entry.faded, |d| d.opacity(tokens::fade::INACTIVE))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(TreeEvent::Open { share: id.clone(), part })))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(TreeEvent::Menu { share: menu.clone(), part: Some(part), anchor: None });
                        }),
                    )
                    .child(sessions.stem(*last))
                    .child(div().w(z(tokens::size::TERMINAL_MARK_BOX)).flex_none().flex().items_center().justify_center().child(mark))
                    .child(div().flex_1().min_w_0().truncate().child(part.label(&entry.agent)))
                    .children(count)
                    .child(self.more_button(&entry.id, Some(part), cx))
                    .into_any_element()
            }
        }
    }

    /// The section's one quiet line while it has no rows.
    fn hint(&self, all: &[Entry]) -> &'static str {
        match self.side {
            _ if !all.is_empty() => "No share matches the filter.",
            Side::Hosting if daemon::with_shares(|shares| shares.is_off(daemon::LOCAL_MACHINE)) => "Sharing is off on this computer.",
            Side::Hosting => "Conversations you share show here.",
            Side::Joined => "Conversations you join show here.",
        }
    }
}

impl Render for ShareTree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let all = self.entries();
        let rows = rows(&all, &self.filter, &folded());
        let hint = rows.is_empty().then(|| self.hint(&all));
        let lines = daemon::with_sharing(|shares, joined| problems(self.side, shares, joined));
        let cursor = self.cursor.filter(|_| self.by_keyboard.shows() && self.focus.contains_focused(window, cx));
        let drawn: Vec<AnyElement> = rows.iter().enumerate().map(|(i, r)| self.row(i, r, cursor == Some(i), cx)).collect();
        let (id, strip) = match self.side {
            Side::Hosting => ("shares-hosting-rows", "shares-hosting-strip"),
            Side::Joined => ("shares-joined-rows", "shares-joined-strip"),
        };
        div()
            .track_focus(&self.focus)
            .key_context("ShareTree")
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
            .child(self.meter.measure(SectionPart::Note, div().children(hint.map(ui::empty_hint))))
            .child(
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .track_scroll(&self.scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(z(if hint.is_some() { tokens::size::SECTION_HINT_END } else { tokens::size::SECTION_ROWS_END }))
                    .children(drawn)
                    .children(self.meter.rows_marks()),
            )
            .child(self.meter.measure(SectionPart::Foot, div().children(connection_strip::strip(strip, lines))))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's `test` would shadow the plain one.
    use std::collections::BTreeSet;

    use serde_json::json;

    use super::{Filter, Joined, Part, Row, SessionFacts, Shares, Side, entries, problems, rows};

    fn shares() -> Shares {
        let mut shares = Shares::default();
        let share = |id: &str, machine: &str, session: &str, at: u64| json!({ "id": id, "machine": machine, "session": session, "agent": "claude", "state": "live", "created_at": at });
        shares.replace_now(&json!({
            "shares": [share("sh-1", "local", "s-1", 3), share("sh-2", "local", "s-2", 2), share("sh-3", "local", "s-3", 1), share("sh-4", "box", "box/s-9", 4)],
            "machines": [{ "name": "box", "state": "connected" }, { "name": "lab", "state": "offline", "error": "ssh: timed out" }],
        }));
        shares
    }

    fn joined() -> Joined {
        let mut joined = Joined::default();
        for (id, state, host) in [("sj-1", "live", "Sam"), ("sj-2", "offline", "Jo"), ("sj-3", "ended", "Sam"), ("sj-4", "waiting", "Alex")] {
            joined.apply("local", &json!({ "id": id, "machine": "local", "state": state, "host": host, "agent": "claude", "name": "Me", "revision": 1, "created_at": 1 }));
        }
        joined
    }

    fn facts(session: &str) -> Option<SessionFacts> {
        let (name, group) = match session {
            "s-1" => ("address-form", "acme/web"),
            "s-2" => ("search-index", "acme/search"),
            "s-3" => ("cart-totals", "acme/web"),
            _ => return None,
        };
        Some(SessionFacts { name: name.into(), group: group.into() })
    }

    fn words(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                Row::Group(name) => format!("# {name}"),
                Row::Share { entry, .. } => entry.name.clone(),
                Row::Part { entry, part, .. } => format!("- {}", part.label(&entry.agent)),
            })
            .collect()
    }

    #[test]
    fn documents_and_tasks_have_a_row_only_in_a_share_that_shows_them() {
        let with = |entries: &[super::Entry], part: Part| entries.iter().filter(|entry| entry.parts.contains(&part)).map(|entry| entry.id.clone()).collect::<Vec<_>>();
        let mut shares = Shares::default();
        let share = |id: &str, documents: serde_json::Value, tasks: serde_json::Value| json!({ "id": id, "machine": "local", "session": "s-1", "agent": "claude", "state": "live", "created_at": 1, "documents": documents, "tasks": tasks });
        let hosted = [share("sh-1", json!(true), json!(false)), share("sh-2", json!(false), json!(true)), share("sh-3", json!(null), json!(null))];
        shares.replace_now(&json!({ "shares": hosted, "machines": [] }));
        let hosted = entries(Side::Hosting, &shares, &Joined::default(), facts);
        assert_eq!(with(&hosted, Part::Documents), ["local/sh-1"], "not when they are off, and not from a daemon that knows no documents");
        assert_eq!(with(&hosted, Part::Tasks), ["local/sh-2"]);

        let mut joined = Joined::default();
        for (id, parts) in [("sj-1", json!(["agent", "chat", "people", "documents"])), ("sj-2", json!(["agent", "tasks"])), ("sj-3", json!([]))] {
            joined.apply("local", &json!({ "id": id, "machine": "local", "state": "live", "host": "Sam", "agent": "claude", "created_at": 1, "parts": parts }));
        }
        let guest = entries(Side::Joined, &Shares::default(), &joined, facts);
        assert_eq!(with(&guest, Part::Documents), ["local/sj-1"], "an older host names no parts and shares no documents");
        assert_eq!(with(&guest, Part::Tasks), ["local/sj-2"]);
    }

    #[test]
    fn hosted_shares_sit_under_their_repo_once_and_name_another_machine() {
        let entries = entries(Side::Hosting, &shares(), &joined(), facts);
        let rows = rows(&entries, &Filter::default(), &BTreeSet::new());
        assert_eq!(
            words(&rows),
            [
                "# Conversations on box",
                "s-9",
                "- claude",
                "- Chat",
                "- People",
                "# acme/web",
                "address-form",
                "- claude",
                "- Chat",
                "- People",
                "cart-totals",
                "- claude",
                "- Chat",
                "- People",
                "# acme/search",
                "search-index",
                "- claude",
                "- Chat",
                "- People"
            ]
        );
    }

    #[test]
    fn joined_shares_sit_under_their_host_and_only_live_ones_are_not_faded() {
        let entries = entries(Side::Joined, &shares(), &joined(), facts);
        let seen: Vec<(&str, &str, bool)> = entries.iter().map(|e| (e.group.as_str(), e.id.as_str(), e.faded)).collect();
        assert_eq!(seen, [("Sam", "local/sj-1", false), ("Sam", "local/sj-3", true), ("Jo", "local/sj-2", true)], "a share that still waits for the host has no row");
    }

    #[test]
    fn a_joined_share_has_the_hosts_name_for_the_session_and_only_the_parts_it_holds() {
        let mut joined = Joined::default();
        let view = |id: &str, extra: serde_json::Value| {
            let mut view = json!({ "id": id, "machine": "local", "state": "live", "host": "Sam", "agent": "claude", "name": "Me", "revision": 1, "created_at": 1 });
            view.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            view
        };
        joined.apply("local", &view("sj-1", json!({ "session_name": "address-form", "parts": ["agent", "chat", "whiteboard"] })));
        joined.apply("local", &view("sj-2", json!({})));
        let entries = entries(Side::Joined, &Shares::default(), &joined, facts);
        assert_eq!(
            words(&rows(&entries, &Filter::default(), &BTreeSet::new())),
            ["# Sam", "address-form", "- claude", "- Chat", "Shared conversation", "- claude", "- Chat", "- People"],
            "an older host sends neither: its share has the plain name and every part"
        );
    }

    #[test]
    fn a_folded_share_keeps_its_row_and_the_filter_matches_name_and_group() {
        let entries = entries(Side::Hosting, &shares(), &joined(), facts);
        let folded = BTreeSet::from(["local/sh-1".to_owned()]);
        assert_eq!(words(&rows(&entries, &Filter::parse("address"), &folded)), ["# acme/web", "address-form"]);
        assert_eq!(words(&rows(&entries, &Filter::parse("search"), &folded)), ["# acme/search", "search-index", "- claude", "- Chat", "- People"]);
    }

    #[test]
    fn a_guest_who_asks_counts_on_people_and_a_message_that_waits_on_the_agent() {
        let mut shares = Shares::default();
        shares.replace_now(&json!({ "shares": [{ "id": "sh-1", "machine": "local", "session": "s-1", "agent": "claude", "state": "live", "created_at": 1,
            "guests": [{ "id": 1, "name": "Mia", "state": "allowed", "words": ["a", "b"] }, { "id": 2, "name": "Jo", "state": "requesting", "words": ["c", "d"] }],
            "proposals": [{ "id": "p1", "guest": 1, "state": "waiting" }, { "id": "p2", "guest": 1, "state": "waiting" }, { "id": "p3", "guest": 1, "state": "approved" }] }] }));
        let entries = entries(Side::Hosting, &shares, &Joined::default(), facts);
        assert_eq!((entries[0].waits_in(Part::Agent), entries[0].waits_in(Part::People)), (2, 1));
    }

    #[test]
    fn a_machine_or_a_host_that_does_not_answer_is_a_line_for_the_strip() {
        assert_eq!(problems(Side::Hosting, &shares(), &joined()), ["Couldn't connect to lab: ssh: timed out"]);
        assert_eq!(problems(Side::Joined, &shares(), &joined()), ["Couldn't connect to Jo: the link dropped"]);
    }
}
