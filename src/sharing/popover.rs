//! The Share button's popover in the page bar (design H8): every share this app hosts on any machine, the shares it joined, and the
//! ways to start or join one. It lists and links. Allow, Deny, Approve and the rest stay where their context is (the chip, the cards).
//! The shares come from the daemon (`daemon::with_shares`, `daemon::with_joined`); the popover holds no sharing logic and asks the
//! window to do each thing through its events.

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use crate::conversation_view::space;
use crate::daemon;
use crate::settings::{color as c, z};
use crate::sharing::joined::JoinedState;
use crate::sharing::state::{GuestState, Invite, Share, ShareState, Shares};
use crate::sharing::{Joined, JoinedView};
use crate::ui::guest_avatar::guest_avatar;
use crate::ui::list_nav::{self, Edge, Nav, NavItem, NavKey};
use crate::ui::{self, Button, ButtonKind, Icon, MenuAt, connection_strip, popover, sidebar_icons, tokens};

/// Tiles a hosted row draws before the rest become "+n".
const TILES: usize = 3;
const TILES_ROOM: f32 = TILES as f32 * tokens::size::GUEST_TILE + (TILES - 1) as f32 * space::TIGHT;
/// The slot of a row's count: it stays when there is none, so the row's words never move.
const COUNT_SLOT: f32 = 22.0;
/// A hosted or joined row has two lines of this height, drawn or not.
const ROW_LINES: f32 = 2.0;
const LINE: f32 = tokens::text::DETAIL * 1.4;

pub const NOT_A_CONVERSATION: &str = "Focus a conversation to share it";
pub const NOTHING_SHARED: &str = "Nothing is shared";
const SHARE_PANE: &str = "Share this pane...";
const JOIN: &str = "Join with an invite link...";
const STOP_ALL: &str = "Stop all";

#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub id: u8,
    pub initials: String,
    pub name: String,
}

/// A share this app hosts, as a row.
#[derive(Clone, Debug, PartialEq)]
pub struct HostedRow {
    pub id: String,
    pub session: String,
    pub agent: String,
    /// "This computer" or the machine's name.
    pub machine: String,
    pub session_name: String,
    pub guests: Vec<Tile>,
    /// A link or a code is out and nobody has come in by it.
    pub invite_out: bool,
    pub waiting: usize,
}

/// A joined share, as a row.
#[derive(Clone, Debug, PartialEq)]
pub struct JoinedRow {
    pub id: String,
    pub host: String,
    pub agent: String,
    pub path: Option<String>,
    pub reconnecting: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    pub hosted: Vec<HostedRow>,
    pub joined: Vec<JoinedRow>,
    /// The page bar's count: what waits for the host.
    pub waiting: usize,
    /// The strip's lines (`connection_strip::line`), one per machine that did not answer.
    pub problems: Vec<String>,
}

impl Model {
    /// `session_name` gives a conversation's session its name, or none while the app does not know it.
    pub fn build(shares: &Shares, joined: &Joined, session_name: impl Fn(&str) -> Option<String>) -> Model {
        let hosted = shares.hosted().into_iter().map(|share| hosted_row(share, &session_name)).collect();
        let joined_rows = joined.open_ids().iter().filter_map(|id| joined.get(id)).map(joined_row).collect();
        let problems = shares.unreachable().iter().map(|u| connection_strip::line(&u.machine, &u.error)).collect();
        Model { hosted, joined: joined_rows, waiting: shares.waiting_for_host(), problems }
    }
}

fn hosted_row(share: &Share, session_name: &impl Fn(&str) -> Option<String>) -> HostedRow {
    let machine = if share.machine.is_empty() { "local" } else { share.machine.as_str() };
    HostedRow {
        id: share.qualified_id(),
        session: share.session.clone(),
        agent: share.agent.clone(),
        machine: crate::new_session::machine_label(machine).to_owned(),
        session_name: session_name(&share.session).unwrap_or_else(|| share.session.rsplit('/').next().unwrap_or(&share.session).to_owned()),
        guests: share.guests.iter().filter(|g| g.state == GuestState::Allowed).map(|g| Tile { id: g.id, initials: g.initials(), name: g.shown_name() }).collect(),
        invite_out: share.state == ShareState::Pending && (share.code.is_some() || share.invite.as_ref().is_some_and(Invite::is_live)),
        waiting: share.waiting_total(),
    }
}

fn joined_row(view: &JoinedView) -> JoinedRow {
    JoinedRow { id: view.qualified_id(), host: view.host_name(), agent: view.agent_name(), path: view.path_words(), reconnecting: view.state == JoinedState::Offline }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SharePopoverEvent {
    Dismiss,
    /// The Stop of a hosted row. The window asks first.
    Stop {
        share: String,
    },
    Leave {
        joined: String,
    },
    /// Stop all. The window asks first.
    StopAll,
    ShareThisPane {
        session: String,
        agent: String,
    },
    Join,
    ShowShare {
        session: String,
        agent: String,
    },
    ShowJoined {
        joined: String,
    },
}

impl EventEmitter<SharePopoverEvent> for SharePopover {}

/// One row the keyboard cursor can stand on: hosted rows, joined rows, then the three actions, in the order they draw.
#[derive(Clone, Debug, PartialEq)]
struct NavRow {
    key: RowKey,
    label: String,
    /// What Enter does, or why the row is faded and cannot act.
    event: Result<SharePopoverEvent, &'static str>,
}

/// What a row is, so a cursor follows its row when others are added or removed above it.
#[derive(Clone, Debug, PartialEq)]
enum RowKey {
    Hosted(String),
    Joined(String),
    SharePane,
    Join,
    StopAll,
}

impl NavItem for NavRow {
    fn skip(&self) -> bool {
        self.event.is_err()
    }
}

fn nav_rows(model: &Model, focused: &Option<(String, String)>) -> Vec<NavRow> {
    let hosted = model.hosted.iter().map(|row| NavRow {
        key: RowKey::Hosted(row.id.clone()),
        label: row.agent.clone(),
        event: Ok(SharePopoverEvent::ShowShare { session: row.session.clone(), agent: row.agent.clone() }),
    });
    let joined = model.joined.iter().map(|row| NavRow { key: RowKey::Joined(row.id.clone()), label: row.host.clone(), event: Ok(SharePopoverEvent::ShowJoined { joined: row.id.clone() }) });
    let share_pane =
        NavRow { key: RowKey::SharePane, label: SHARE_PANE.to_owned(), event: focused.clone().map(|(session, agent)| SharePopoverEvent::ShareThisPane { session, agent }).ok_or(NOT_A_CONVERSATION) };
    let join = NavRow { key: RowKey::Join, label: JOIN.to_owned(), event: Ok(SharePopoverEvent::Join) };
    let stop_all = NavRow { key: RowKey::StopAll, label: STOP_ALL.to_owned(), event: if model.hosted.is_empty() { Err(NOTHING_SHARED) } else { Ok(SharePopoverEvent::StopAll) } };
    hosted.chain(joined).chain([share_pane, join, stop_all]).collect()
}

/// The index of the cursor's row. A row that went, or that cannot act any more, leaves no cursor.
fn resolve(cursor: &Option<RowKey>, rows: &[NavRow]) -> Option<usize> {
    let key = cursor.as_ref()?;
    rows.iter().position(|row| &row.key == key && !row.skip())
}

fn key_at(at: Option<usize>, rows: &[NavRow]) -> Option<RowKey> {
    at.map(|at| rows[at].key.clone())
}

fn moved(cursor: Option<usize>, key: NavKey, rows: &[NavRow]) -> Option<usize> {
    // With no cursor yet `step` places it on the first row for any key, so End looks the last one up itself.
    if cursor.is_none() && key == NavKey::End {
        return rows.iter().rposition(|row| !row.skip());
    }
    match list_nav::step(cursor, key, rows, list_nav::PAGE, Edge::Wrap) {
        Nav::Move(to) => Some(to),
        _ => cursor,
    }
}

fn letter_of(keystroke: &Keystroke) -> Option<char> {
    let mut chars = keystroke.key_char.as_deref()?.chars();
    let letter = chars.next().filter(|ch| ch.is_alphanumeric())?;
    chars.next().is_none().then_some(letter)
}

/// The next row after the cursor, wrapping, whose label starts with `letter`, as a menu's letter jump does.
fn next_starting_with(cursor: Option<usize>, letter: char, rows: &[NavRow]) -> Option<usize> {
    let after = cursor.map_or(0, |at| at + 1).min(rows.len());
    let starts = |row: &NavRow| !row.skip() && row.label.chars().next().is_some_and(|first| first.to_lowercase().eq(letter.to_lowercase()));
    (after..rows.len()).chain(0..after).find(|&i| starts(&rows[i]))
}

pub struct SharePopover {
    at: MenuAt,
    /// The conversation the focused pane shows, as its session and agent; none when the focused pane is something else.
    focused: Option<(String, String)>,
    focus: FocusHandle,
    /// The row a key moved to. A row's identity, not its index, so the highlight stays on it when rows come and go. None until a key moves it, so pointer users see no cursor.
    cursor: Option<RowKey>,
}

impl SharePopover {
    pub fn new(at: MenuAt, focused: Option<(String, String)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        SharePopover { at, focused, focus, cursor: None }
    }

    #[cfg(test)]
    pub fn cursor(&self) -> Option<usize> {
        resolve(&self.cursor, &nav_rows(&self.model(), &self.focused))
    }

    fn key_down(&mut self, keystroke: &Keystroke, window: &Window, cx: &mut Context<Self>) {
        let modifiers = keystroke.modifiers;
        if keystroke.key == "escape" && !modifiers.modified() {
            cx.emit(SharePopoverEvent::Dismiss);
            cx.stop_propagation();
            return;
        }
        if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
            return;
        }
        let rows = nav_rows(&self.model(), &self.focused);
        let at = resolve(&self.cursor, &rows);
        if let Some(letter) = letter_of(keystroke) {
            self.cursor = key_at(next_starting_with(at, letter, &rows).or(at), &rows);
        } else if modifiers.shift {
            return;
        } else {
            match list_nav::nav_key(&keystroke.key) {
                None | Some(NavKey::Left | NavKey::Right) => return,
                // A focused Stop or Leave button takes its own Enter and Space.
                Some(NavKey::Enter) if !self.focus.is_focused(window) => return,
                Some(NavKey::Enter) => {
                    if let Some(Ok(event)) = at.map(|at| &rows[at].event) {
                        cx.emit(event.clone());
                    }
                }
                Some(key) => self.cursor = key_at(moved(at, key, &rows), &rows),
            }
        }
        cx.notify();
        cx.stop_propagation();
    }

    pub fn model(&self) -> Model {
        let sessions: Vec<String> = daemon::with_shares(|shares| shares.hosted().iter().map(|share| share.session.clone()).collect());
        let names: std::collections::HashMap<String, String> =
            daemon::with_sessions(|d| sessions.iter().filter_map(|session| Some((session.clone(), d.items.get(session)?["name"].as_str()?.to_owned()))).collect());
        daemon::with_sharing(|shares, joined| Model::build(shares, joined, |session| names.get(session).cloned()))
    }

    fn heading(text: &'static str) -> Div {
        ui::section_label(text).px(z(space::ROW)).pt(z(space::STACK)).pb(z(space::HAIR))
    }

    fn quiet_row(text: &'static str) -> Div {
        div().min_h(z(tokens::size::MENU_ROW)).px(z(space::ROW)).flex().items_center().text_size(z(tokens::text::BODY)).text_color(c("muted")).child(text)
    }

    fn hosted_row(&self, n: usize, row: &HostedRow, selected: bool, cx: &mut Context<Self>) -> AnyElement {
        let (session, agent) = (row.session.clone(), row.agent.clone());
        let share = row.id.clone();
        let shown: Vec<AnyElement> =
            row.guests.iter().take(TILES).map(|g| guest_avatar(g.initials.clone(), Some(g.id), ("share-popover-tile", n * 10 + usize::from(g.id))).into_any_element()).collect();
        let more = row.guests.len().saturating_sub(TILES);
        let who = div()
            .id(("share-popover-host", n))
            .debug_selector(move || format!("share-popover-host-{n}"))
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(z(space::ROW))
            .h(z(ROW_LINES * LINE))
            .cursor_pointer()
            .rounded(z(tokens::radius::CONTROL_SM))
            .when(selected, |d| d.bg(c("selected")))
            .hover(|s| s.bg(c("row_step")))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(SharePopoverEvent::ShowShare { session: session.clone(), agent: agent.clone() })))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_color(c("foreground")).child(row.agent.clone()))
                    .child(div().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(format!("{} / {}", row.machine, row.session_name))),
            )
            .child(
                div()
                    .flex_none()
                    .w(z(COUNT_SLOT))
                    .children((row.waiting > 0).then(|| ui::count_badge(row.waiting).id(("share-popover-count", n)).debug_selector(move || format!("share-popover-count-{n}")))),
            );
        div()
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .px(z(space::ROW))
            .child(who)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_end()
                    .gap(z(space::TIGHT))
                    .w(z(TILES_ROOM))
                    .text_size(z(tokens::text::CAPTION))
                    .text_color(c("dim"))
                    .children(shown)
                    .when(more > 0, |d| d.child(format!("+{more}")))
                    .when(row.guests.is_empty(), |d| {
                        d.child(div().id(("share-popover-code", n)).debug_selector(move || format!("share-popover-code-{n}")).child(if row.invite_out { "invite out" } else { "no guests" }))
                    }),
            )
            .child(
                Button::new(("share-popover-stop", n), "Stop", ButtonKind::Secondary)
                    .compact()
                    .danger_ink()
                    .tab_stop()
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(SharePopoverEvent::Stop { share: share.clone() }))),
            )
            .into_any_element()
    }

    fn joined_row(&self, n: usize, row: &JoinedRow, selected: bool, cx: &mut Context<Self>) -> AnyElement {
        let joined = row.id.clone();
        let leave = row.id.clone();
        let second = [Some(row.agent.clone()), row.path.clone().or_else(|| row.reconnecting.then(|| "reconnecting".to_owned()))].into_iter().flatten().collect::<Vec<_>>().join(" / ");
        div()
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .px(z(space::ROW))
            .child(
                div()
                    .id(("share-popover-joined", n))
                    .debug_selector(move || format!("share-popover-joined-{n}"))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .justify_center()
                    .h(z(ROW_LINES * LINE))
                    .cursor_pointer()
                    .rounded(z(tokens::radius::CONTROL_SM))
                    .when(selected, |d| d.bg(c("selected")))
                    .hover(|s| s.bg(c("row_step")))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(SharePopoverEvent::ShowJoined { joined: joined.clone() })))
                    .child(div().truncate().text_color(c("foreground")).child(row.host.clone()))
                    .child(div().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(second)),
            )
            .child(
                Button::new(("share-popover-leave", n), "Leave", ButtonKind::Secondary)
                    .compact()
                    .tab_stop()
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(SharePopoverEvent::Leave { joined: leave.clone() }))),
            )
            .into_any_element()
    }

    /// A menu row that fades in place, with its reason as the tooltip, when it cannot act.
    fn action(id: &'static str, glyph: Icon, danger: bool, row: &NavRow, selected: bool, cx: &mut Context<Self>) -> AnyElement {
        let ink = if danger { ui::danger() } else { c("foreground") };
        let line = div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .items_center()
            .gap(z(space::ROW))
            .h(z(tokens::size::MENU_ROW))
            .px(z(space::ROW))
            .rounded(z(tokens::radius::CONTROL_SM))
            .text_size(z(tokens::text::BODY))
            .text_color(ink)
            .child(ui::icon(glyph, sidebar_icons::ROW_ICON, ink))
            .child(row.label.clone());
        match &row.event {
            Err(why) => line.opacity(tokens::fade::DISABLED).tooltip(ui::tip(*why)).into_any_element(),
            Ok(event) => {
                let event = event.clone();
                line.cursor_pointer().when(selected, |d| d.bg(c("selected"))).hover(|s| s.bg(c("row_step"))).on_click(cx.listener(move |_, _, _, cx| cx.emit(event.clone()))).into_any_element()
            }
        }
    }
}

impl Focusable for SharePopover {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SharePopover {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model();
        let this = cx.entity().downgrade();
        let rows = nav_rows(&model, &self.focused);
        let cursor = resolve(&self.cursor, &rows);
        self.cursor = key_at(cursor, &rows);
        let joined_at = model.hosted.len();
        let actions_at = joined_at + model.joined.len();
        let hosted: Vec<AnyElement> = model.hosted.iter().enumerate().map(|(n, row)| self.hosted_row(n, row, cursor == Some(n), cx)).collect();
        let joined: Vec<AnyElement> = model.joined.iter().enumerate().map(|(n, row)| self.joined_row(n, row, cursor == Some(joined_at + n), cx)).collect();
        let [share_pane, join, stop_all] = [0, 1, 2].map(|k| (&rows[actions_at + k], cursor == Some(actions_at + k)));
        let strip = connection_strip::strip("share-popover-strip", model.problems.clone());
        let body = div()
            .id("share-popover")
            .debug_selector(|| "share-popover".into())
            .track_focus(&self.focus)
            .occlude()
            .flex()
            .flex_col()
            .w(z(tokens::size::SHARE_POPOVER))
            .pt(z(space::TIGHT))
            .rounded(z(tokens::radius::LG))
            .overflow_hidden()
            .border_1()
            .border_color(c("border"))
            .bg(c("popover"))
            .shadow_lg()
            .text_size(z(tokens::text::BODY))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| this.key_down(&event.keystroke, window, cx)))
            .on_mouse_down_out(move |_, _, cx| {
                let _ = this.update(cx, |_, cx| cx.emit(SharePopoverEvent::Dismiss));
            })
            .child(Self::heading("Sharing from this app"))
            .children(hosted)
            .when(model.hosted.is_empty(), |d| d.child(Self::quiet_row(NOTHING_SHARED)))
            .child(Self::heading("Joined"))
            .children(joined)
            .when(model.joined.is_empty(), |d| d.child(Self::quiet_row("Not joined to anything")))
            .child(
                div()
                    .mt(z(space::TIGHT))
                    .p(z(space::TIGHT))
                    .border_t_1()
                    .border_color(c("border"))
                    .flex()
                    .flex_col()
                    .child(Self::action("share-popover-share-pane", Icon::Share, false, share_pane.0, share_pane.1, cx))
                    .child(Self::action("share-popover-join", Icon::Plus, false, join.0, join.1, cx))
                    .child(Self::action("share-popover-stop-all", Icon::Stop, true, stop_all.0, stop_all.1, cx)),
            )
            .children(strip);
        deferred(popover::place(self.at).child(body)).with_priority(2)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Joined, Model, NavKey, NavRow, RowKey, SharePopoverEvent, Shares, Tile, moved, next_starting_with, resolve};

    fn share(id: &str, machine: &str, session: &str, extra: &str) -> Value {
        let mut raw = json!({ "id": id, "machine": machine, "session": session, "agent": "claude", "state": "live", "created_at": 5, "guests": [] });
        raw.as_object_mut().unwrap().extend(serde_json::from_str::<Value>(extra).unwrap().as_object().unwrap().clone());
        raw
    }

    fn listed() -> Value {
        let on_this_computer =
            r#"{ "guests": [{ "id": 1, "name": "Alex Kim", "state": "allowed" }, { "id": 2, "name": "Sam", "state": "requesting" }], "proposals": [{ "id": "p1", "guest": 1, "state": "waiting" }] }"#;
        let shares = vec![
            share("sh-1", "local", "s-1", on_this_computer),
            share("sh-2", "box", "box/s-9", r#"{ "state": "pending", "code": "7-amber-kelp-lemon" }"#),
            share("sh-3", "box", "box/s-8", r#"{ "state": "ended" }"#),
        ];
        let machines: Value = serde_json::from_str(r#"[{ "name": "box", "state": "connected" }, { "name": "lab", "state": "offline", "error": "ssh: timed out" }]"#).unwrap();
        json!({ "shares": shares, "machines": machines })
    }

    fn joined_shares() -> Joined {
        let mut joined = Joined::default();
        for raw in [
            r#"{ "id": "sj-1", "machine": "local", "state": "live", "host": "Priya", "agent": "codex", "path": { "direct": false, "rtt_ms": 80 } }"#,
            r#"{ "id": "sj-2", "machine": "box", "state": "offline", "host": "Jo", "agent": "claude" }"#,
            r#"{ "id": "sj-3", "machine": "local", "state": "ended", "host": "Old" }"#,
        ] {
            let view: Value = serde_json::from_str(raw).unwrap();
            joined.apply(view["machine"].as_str().unwrap(), &view);
        }
        joined
    }

    #[test]
    fn the_model_lists_every_machines_shares_with_labels_tiles_and_counts_and_names_the_machines_that_did_not_answer() {
        let mut shares = Shares::default();
        shares.replace_now(&listed());
        let model = Model::build(&shares, &joined_shares(), |session| (session == "s-1").then(|| "the refactor".to_owned()));

        assert_eq!(model.waiting, 2, "an ask and a message; the ended share counts nothing");
        let rows: Vec<(&str, &str, &str, usize, bool)> = model.hosted.iter().map(|r| (r.id.as_str(), r.machine.as_str(), r.session_name.as_str(), r.waiting, r.invite_out)).collect();
        assert_eq!(rows, [("box/sh-2", "box", "s-9", 0, true), ("local/sh-1", "This computer", "the refactor", 2, false)], "machines in name order, the session by its name or its bare id");
        assert_eq!(model.hosted[1].guests, [Tile { id: 1, initials: "AK".into(), name: "Alex Kim".into() }], "only guests who are in get a tile");
        let joined_rows: Vec<(&str, &str, &str, Option<&str>, bool)> = model.joined.iter().map(|r| (r.id.as_str(), r.host.as_str(), r.agent.as_str(), r.path.as_deref(), r.reconnecting)).collect();
        assert_eq!(joined_rows, [("box/sj-2", "Jo", "claude", None, true), ("local/sj-1", "Priya", "codex", Some("relayed"), false)], "open joined shares only");
        assert_eq!(model.problems, ["Couldn't connect to lab: ssh: timed out"], "the machine that did not answer, with its error for the hover");
    }

    #[test]
    fn an_invite_is_out_while_a_pending_shares_link_works() {
        let link =
            |id: &str, off: &str| share(id, "local", id, &format!(r#"{{ "state": "pending", "invite": {{ "role": "viewer", "uses": 1, "used": 0, "expires_in_ms": 60000, "denials": 0{off} }} }}"#));
        let mut shares = Shares::default();
        shares.replace_now(&json!({ "shares": [link("sh-1", ""), link("sh-2", r#", "off": "off""#)], "machines": [] }));
        let model = Model::build(&shares, &Joined::default(), |_| None);
        let mut rows: Vec<(&str, bool)> = model.hosted.iter().map(|r| (r.id.as_str(), r.invite_out)).collect();
        rows.sort();
        assert_eq!(rows, [("local/sh-1", true), ("local/sh-2", false)]);
    }

    /// 0 and 1 hosted, 2 joined, 3 a faded action, 4 and 5 actions.
    fn rows(len: usize) -> Vec<NavRow> {
        let row = |label: &str, off: bool| NavRow { key: RowKey::Hosted(label.to_owned()), label: label.to_owned(), event: if off { Err("why") } else { Ok(SharePopoverEvent::Join) } };
        [row("claude", false), row("codex", false), row("Priya", false), row("Share this pane...", true), row("Join with an invite link...", false), row("Stop all", false)]
            .into_iter()
            .take(len)
            .collect()
    }

    #[test]
    fn the_cursor_steps_over_a_faded_row_wraps_and_starts_at_either_end() {
        let rows = rows(6);
        assert_eq!(moved(None, NavKey::Down, &rows), Some(0), "the first key places the cursor on the first row");
        assert_eq!(moved(None, NavKey::End, &rows), Some(5));
        assert_eq!(moved(Some(2), NavKey::Down, &rows), Some(4), "the faded action is skipped going down");
        assert_eq!(moved(Some(4), NavKey::Up, &rows), Some(2), "and going up");
        assert_eq!(moved(Some(5), NavKey::Down, &rows), Some(0), "Down on the last row wraps");
        assert_eq!(moved(Some(0), NavKey::Up, &rows), Some(5), "Up on the first row wraps");
        assert_eq!(moved(Some(4), NavKey::Home, &rows), Some(0));
    }

    #[test]
    fn a_letter_jumps_to_the_next_enabled_row_that_starts_with_it() {
        let rows = rows(6);
        assert_eq!(next_starting_with(None, 'j', &rows), Some(4));
        assert_eq!(next_starting_with(Some(4), 'J', &rows), Some(4), "the only match is the cursor's own row");
        assert_eq!(next_starting_with(Some(0), 'c', &rows), Some(1), "after the cursor");
        assert_eq!(next_starting_with(Some(1), 'c', &rows), Some(0), "then round");
        assert_eq!(next_starting_with(None, 's', &rows), Some(5), "the faded Share this pane is no target");
    }

    fn named(key: RowKey, label: &str) -> NavRow {
        NavRow { key, label: label.to_owned(), event: Ok(SharePopoverEvent::Join) }
    }

    fn live_rows(hosted: &[&str]) -> Vec<NavRow> {
        let mut rows: Vec<NavRow> = hosted.iter().map(|id| named(RowKey::Hosted((*id).to_owned()), id)).collect();
        rows.push(named(RowKey::Joined("j1".to_owned()), "Priya"));
        rows.push(NavRow { key: RowKey::SharePane, label: "Share this pane...".to_owned(), event: Err("why") });
        rows.push(named(RowKey::Join, "Join with an invite link..."));
        rows.push(named(RowKey::StopAll, "Stop all"));
        rows
    }

    #[test]
    fn a_cursor_resolves_to_its_row_and_clears_on_a_row_that_cannot_act() {
        assert_eq!(resolve(&None, &rows(6)), None);
        assert_eq!(resolve(&Some(RowKey::Hosted("nope".to_owned())), &rows(6)), None, "no such row");
        assert_eq!(resolve(&Some(RowKey::Hosted("Priya".to_owned())), &rows(6)), Some(2));
        assert_eq!(resolve(&Some(RowKey::Hosted("Share this pane...".to_owned())), &rows(6)), None, "a row that became faded loses it");
        assert_eq!(resolve(&Some(RowKey::Join), &[]), None, "no rows, no cursor");
    }

    #[test]
    fn the_cursor_stays_on_its_row_when_a_row_above_it_goes() {
        let cursor = Some(RowKey::Join);
        assert_eq!(resolve(&cursor, &live_rows(&["a", "b"])), Some(4));
        assert_eq!(resolve(&cursor, &live_rows(&["b"])), Some(3), "still Join, not Stop all");
    }

    #[test]
    fn the_cursor_clears_when_its_own_row_goes() {
        let cursor = Some(RowKey::Hosted("a".to_owned()));
        assert_eq!(resolve(&cursor, &live_rows(&["a", "b"])), Some(0));
        assert_eq!(resolve(&cursor, &live_rows(&["b"])), None);
    }
}
