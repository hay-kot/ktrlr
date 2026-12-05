//! The coding-sessions tree in the sidebar (`{ "view": "sessions" }` blocks),
//! drawn after Hive Desktop's session list: a band per repo, sessions under
//! it, and their terminals on connector lines with status on the right.
//! Rows and rules come from `crate::sessions`; this draws them and turns
//! clicks and keys into the window's own commands.

use super::{AppWindow, Kind, Span, c, home};
use crate::sessions::tree::{Action, Key, NodeId, Row};
use crate::sessions::{DaemonSessions, ModelSessions, Session, SessionSource, TerminalFacts};
use crate::settings::{self, z};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

/// Below this the sidebar is a rail: sessions as marks, no tree.
const RAIL: f32 = 160.0;
const INDENT: f32 = 16.0;
/// The sidebar column whose titled children are its sections (sheet-side's sections.js).
const SECTIONS: &str = "sidebar-lists";
/// The column a terminal's connector line is drawn in.
const STEM: f32 = 18.0;
const BAND: &str = "sessions-band";

const TAG: &[u8] = include_bytes!("../../assets/sessions/tag.svg");
const CHECK: &[u8] = include_bytes!("../../assets/sessions/check.svg");
const SPINNER: &[u8] = include_bytes!("../../assets/sessions/spinner.svg");
const ALERT: &[u8] = include_bytes!("../../assets/sessions/alert.svg");
const OPEN: &[u8] = include_bytes!("../../assets/sessions/chevron-down.svg");
const SHUT: &[u8] = include_bytes!("../../assets/sessions/chevron-right.svg");

impl AppWindow {
    pub(super) fn sessions(&self, cx: &App) -> Vec<Session> {
        let m = &self.model;
        let mut facts = HashMap::new();
        for tab in m.spaces.iter().flat_map(|s| &s.tabs) {
            for node in tab.root.terminals() {
                let Some(addr) = node.terminal() else { continue };
                let title = self.terms.get(&node.id).map(|t| t.view.read(cx).title.clone())
                    .or_else(|| self.live.get(addr).and_then(|r| r.get("title")).and_then(Value::as_str).map(str::to_owned));
                let program = self.live.contains_key(addr).then(|| self.program(addr));
                facts.insert(addr.to_owned(), TerminalFacts { title, program });
            }
        }
        let home = home();
        let focused = m.focused_pane();
        let mut sessions = crate::daemon::with_sessions(|d| DaemonSessions { items: &d.items, model: m, facts: &facts, focused_pane: focused.as_deref() }.sessions());
        // A daemon session's space is the session; any other space still shows as one.
        let spaces = ModelSessions { model: m, home: &home, facts: &facts, focused_pane: focused.as_deref() }.sessions();
        let daemon_ids: std::collections::HashSet<String> = sessions.iter().map(|s| s.id.clone()).collect();
        sessions.extend(spaces.into_iter().filter(|space| !daemon_ids.contains(&space.id)));
        // A plain space keeps its color in shared state, as spaces always did.
        let colors = crate::mods::shared(crate::sessions::SPACE_COLORS).unwrap_or_default();
        for s in &mut sessions {
            if s.color.is_none() {
                s.color = colors[&s.id].as_str().map(str::to_owned);
            }
        }
        sessions
    }

    pub(super) fn render_view(&self, block: &str, view: &str, cx: &mut Context<Self>) -> AnyElement {
        match view {
            "sessions" => self.render_session_tree(block, cx),
            crate::tasks_view::VIEW => self.shown_tasks_view().into_any_element(),
            other => div().size_full().p(z(8.0)).text_color(c("dim")).child(format!("no view {other:?}")).into_any_element(),
        }
    }

    fn render_session_tree(&self, block: &str, cx: &mut Context<Self>) -> AnyElement {
        let sessions = self.sessions(cx);
        let rows = self.session_tree.rows(&sessions);
        let cursor = self.session_tree_keys.then(|| self.session_tree.cursor_at(&rows)).flatten();
        let narrow = self.block_width(block).is_some_and(|w| w < RAIL);
        let body = if narrow {
            div().pt(z(6.0)).flex().flex_col().items_center().gap(z(6.0)).children(sessions.iter().map(|s| self.session_mark(s, cx)))
        } else {
            div().flex().flex_col().children(rows.iter().enumerate().map(|(i, row)| self.tree_row(row, cursor == Some(i), cx)))
        };
        div()
            .id("sessions-tree")
            .track_focus(&self.session_tree_focus)
            .key_context("SessionTree")
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .text_size(z(13.0))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| this.session_tree_key(ev, window, cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                this.session_tree_focus.focus(window, cx);
                cx.notify();
            }))
            .when(!narrow, |d| d.child(self.tree_heading(cx)))
            .when(sessions.is_empty() && !narrow, |d| {
                d.child(div().px(z(16.0)).text_size(z(12.0)).text_color(c("dim")).whitespace_normal()
                    .child("Sessions show up here: a checkout, its terminals and its agents."))
            })
            .child(div().id("sessions-tree-rows").flex_1().min_h_0().overflow_y_scroll().pb(z(8.0)).child(body))
            .into_any_element()
    }

    fn tree_heading(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("sessions-heading")
            .h(z(30.0))
            .flex_none()
            .px(z(12.0))
            .flex()
            .items_center()
            .justify_between()
            .text_size(z(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c("dim"))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.open_sections_menu(window, cx);
            }))
            .child("Sessions")
            .child(
                div()
                    .id("sessions-new")
                    .size(z(22.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(z(6.0))
                    .text_size(z(15.0))
                    .hover(|s| s.bg(c("hover")).text_color(c("foreground")))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| this.run("session.new", json!({}), window, cx)))
                    .child("+"),
            )
    }

    /// The sidebar's section picker, the same popup the sheet-side headers open.
    fn open_sections_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sections = self.shown_chrome().find(SECTIONS).map_or(0, |n| n.children().iter().filter(|c| c.title.is_some()).count());
        let height = 10.0 + 31.0 * sections.max(1) as f32;
        let spec = json!({ "mod": "sheet-side", "kind": "popup", "width": 220, "height": height, "props": { "menu": "sections" } });
        self.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
    }

    fn tree_row(&self, row: &Row, cursor: bool, cx: &mut Context<Self>) -> AnyElement {
        let clicked = row.clone();
        let el = div()
            .id(SharedString::from(format!("sessions-row-{}", row.id.key())))
            .w_full()
            .flex()
            .items_center()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                let action = this.session_tree.click(&clicked);
                this.session_tree_open(action, window, cx);
                cx.notify();
            }));
        let el = match &row.id {
            NodeId::Machine(_) | NodeId::Repo { .. } => self.group_row(el, row, cx),
            NodeId::Session(id) => {
                let id = id.clone();
                self.session_row(el, row).on_mouse_down(MouseButton::Right, cx.listener(move |this, _, window, cx| {
                    let spec = json!({ "mod": "sheet-side", "kind": "popup", "width": 216, "height": 260, "props": { "menu": "space", "space": id } });
                    this.open_overlay(crate::mods::new_overlay_id(), spec, window, cx);
                }))
            }
            NodeId::Terminal { .. } => self.terminal_row(el, row),
        };
        el.when(cursor, |d| d.border_1().border_color(c("accent"))).into_any_element()
    }

    /// A repo (or machine) band across the whole sidebar: name, session count, chevron.
    fn group_row(&self, el: Stateful<Div>, row: &Row, cx: &mut Context<Self>) -> Stateful<Div> {
        let machine = matches!(row.id, NodeId::Machine(_));
        let open = row.expanded == Some(true);
        let repo = match &row.id {
            NodeId::Repo { repo: Some(repo), .. } => Some(repo.clone()),
            _ => None,
        };
        el.group(BAND)
            .h(z(if machine { 30.0 } else { 36.0 }))
            .flex_none()
            .pl(z(12.0 + INDENT * row.depth as f32))
            .pr(z(10.0))
            .gap(z(8.0))
            .bg(c("chrome"))
            .border_y_1()
            .border_color(c("border"))
            .text_color(if machine { c("dim") } else { c("foreground") })
            .text_size(z(if machine { 11.5 } else { 13.0 }))
            .font_weight(FontWeight::MEDIUM)
            .hover(|s| s.bg(c("hover")))
            .child(div().flex_1().min_w_0().truncate().child(row.label.clone()))
            .when_some(repo, |d, repo| d.child(self.band_new(repo, cx)))
            // Shut, a group still says what needs the person inside it.
            .when(!open, |d| d.children(status_icon(row.status)))
            .child(div().flex_none().text_size(z(12.0)).text_color(c("dim")).child(row.count.to_string()))
            .child(glyph(if open { OPEN } else { SHUT }, 14.0, c("dim")))
    }

    /// A repo band's "+": a new session on that repo. It shows on hover, like Hive's.
    fn band_new(&self, repo: String, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id(SharedString::from(format!("sessions-band-new-{repo}")))
            .flex_none()
            .size(z(20.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(z(5.0))
            .text_size(z(14.0))
            .text_color(c("dim"))
            .opacity(0.0)
            .group_hover(BAND, |s| s.opacity(1.0))
            .hover(|s| s.bg(c("selected")).text_color(c("foreground")))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.run("session.new", json!({ "repo": repo }), window, cx);
            }))
            .child("+")
    }

    fn session_row(&self, el: Stateful<Div>, row: &Row) -> Stateful<Div> {
        let open = row.expanded != Some(false);
        el.h(z(30.0))
            .mt(z(4.0))
            .pl(z(14.0 + INDENT * row.depth.saturating_sub(1) as f32))
            .pr(z(12.0))
            .gap(z(8.0))
            .text_color(c("foreground"))
            .hover(|s| s.bg(c("hover")))
            .when(row.active, quiet_selection)
            .when_some(row.color.clone(), |d, color| d.child(div().size(z(8.0)).flex_none().rounded(z(2.0)).bg(c(&color))))
            .child(div().min_w_0().truncate().child(row.label.clone()))
            .child(glyph(TAG, 13.0, c("dim")))
            .child(div().flex_1())
            .when_some(row.detail.clone(), |d, branch| d.child(div().flex_none().max_w(z(90.0)).truncate().text_size(z(11.5)).text_color(c("dim")).child(branch)))
            .when(!open, |d| d.children(status_icon(row.status)))
    }

    /// A terminal under its session, on a connector line: an agent with its
    /// program's icon, a shell as `>_`, and the agent's status on the right.
    fn terminal_row(&self, el: Stateful<Div>, row: &Row) -> Stateful<Div> {
        let mono = settings::get().font_family.clone();
        let line = c("border");
        let stem = div()
            .relative()
            .w(z(STEM))
            .h_full()
            .flex_none()
            .child(div().absolute().left(z(4.0)).top_0().w(px(1.0)).when(row.last, |d| d.h(relative(0.5))).when(!row.last, |d| d.h_full()).bg(line))
            .child(div().absolute().left(z(4.0)).top(relative(0.5)).w(z(8.0)).h(px(1.0)).bg(line));
        let mark = match &row.icon {
            Some((path, true)) => svg().path(SharedString::from(path.clone())).size(z(14.0)).flex_none().text_color(c("foreground")).into_any_element(),
            Some((path, false)) => img(SharedString::from(path.clone())).size(z(14.0)).flex_none().into_any_element(),
            None => div().w(z(16.0)).flex_none().font_family(mono.clone()).text_size(z(11.5)).text_color(c("dim")).child(">_").into_any_element(),
        };
        el.h(z(28.0))
            .pl(z(18.0 + INDENT * row.depth.saturating_sub(2) as f32))
            .pr(z(12.0))
            .gap(z(6.0))
            .text_color(if row.active { c("foreground") } else { c("muted") })
            .hover(|s| s.bg(c("hover")))
            .when(row.active, quiet_selection)
            .child(stem)
            .child(mark)
            .child(div().flex_1().min_w_0().truncate().font_family(mono).text_size(z(12.5)).child(row.label.clone()))
            .children(status_icon(row.status))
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
            .rounded(z(7.0))
            .border_2()
            .border_color(ring)
            .when(s.active, |d| d.bg(c("selected")))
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
        let k = &ev.keystroke;
        if k.modifiers.modified() {
            return;
        }
        let key = match k.key.as_str() {
            "up" => Key::Up,
            "down" => Key::Down,
            "left" => Key::Left,
            "right" => Key::Right,
            "home" => Key::Home,
            "end" => Key::End,
            "enter" | "space" => Key::Enter,
            "escape" => {
                cx.stop_propagation();
                self.leave_session_tree(window, cx);
                return;
            }
            _ => return,
        };
        cx.stop_propagation();
        let rows = self.session_tree.rows(&self.sessions(cx));
        let action = self.session_tree.key(key, &rows);
        self.session_tree_open(action, window, cx);
        cx.notify();
    }

    fn session_tree_open(&mut self, action: Option<Action>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Action::Open(id)) = action else { return };
        match id {
            NodeId::Session(id) => self.run("space.select", json!({ "id": id }), window, cx),
            // A daemon session's terminal the window has not placed yet goes by its address.
            NodeId::Terminal { pane, .. } if self.model.address_of(&pane).is_none() => self.run("pane.focus", json!({ "terminal": pane }), window, cx),
            NodeId::Terminal { pane, .. } => self.run("pane.focus", json!({ "pane": pane }), window, cx),
            _ => return,
        }
        self.leave_session_tree(window, cx);
    }

    /// Gives the keyboard back to the focused pane.
    fn leave_session_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.refocus_pane(window, cx);
        cx.notify();
    }

    /// `sessions.focus`: the keyboard goes to the tree, its cursor on the shown session.
    pub(super) fn focus_session_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let shown = self.shown_chrome().visible_blocks().iter().any(|n| matches!(n.content(), Some(crate::layout::Content::View { view }) if view == "sessions"));
        if !shown {
            return Err("this layout shows no sessions tree".into());
        }
        self.session_tree.cursor = None;
        self.session_tree_focus.focus(window, cx);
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

fn glyph(data: &'static [u8], size: f32, color: Hsla) -> Svg {
    svg().data(data).size(z(size)).flex_none().text_color(color)
}

/// Working spins; blocked asks; done and idle are a check (brighter while unseen).
fn status_icon(status: Option<&'static str>) -> Option<AnyElement> {
    Some(match status? {
        // Moved in the scene each frame without re-rendering the window.
        "working" => glyph(SPINNER, 15.0, c("working"))
            .with_timed_transformation(TimedTransformation::rotation(Duration::from_millis(900), Transformation::default()).with_max_fps(30.0))
            .into_any_element(),
        "blocked" => glyph(ALERT, 15.0, c("blocked")).into_any_element(),
        "done" => glyph(CHECK, 15.0, c("accent")).into_any_element(),
        _ => glyph(CHECK, 15.0, c("dim")).into_any_element(),
    })
}

/// The selected row of a tree (Hayden: Hive's look): a bar on its left edge
/// and at most a faint tint, so the tree's guide lines stay visible under it.
fn quiet_selection(row: Stateful<Div>) -> Stateful<Div> {
    row.relative()
        .bg(c("accent").opacity(0.08))
        .child(div().absolute().left_0().top_0().bottom_0().w(px(2.0)).bg(c("accent")))
}
