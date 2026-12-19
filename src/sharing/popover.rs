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
use crate::sharing::state::{GuestState, Share, ShareState, Shares};
use crate::sharing::{Joined, JoinedView};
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
    /// A code is out and no guest has used it.
    pub code_waiting: bool,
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
        code_waiting: share.state == ShareState::Pending && share.code.is_some(),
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

pub struct SharePopover {
    at: MenuAt,
    /// The conversation the focused pane shows, as its session and agent; none when the focused pane is something else.
    focused: Option<(String, String)>,
    focus: FocusHandle,
}

impl SharePopover {
    pub fn new(at: MenuAt, focused: Option<(String, String)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        SharePopover { at, focused, focus }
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

    fn hosted_row(&self, n: usize, row: &HostedRow, cx: &mut Context<Self>) -> AnyElement {
        let (session, agent) = (row.session.clone(), row.agent.clone());
        let share = row.id.clone();
        let shown: Vec<AnyElement> = row.guests.iter().take(TILES).map(|g| tile(&g.initials, ("share-popover-tile", n * 10 + usize::from(g.id))).into_any_element()).collect();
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
                        d.child(div().id(("share-popover-code", n)).debug_selector(move || format!("share-popover-code-{n}")).child(if row.code_waiting { "code waiting" } else { "no guests" }))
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

    fn joined_row(&self, n: usize, row: &JoinedRow, cx: &mut Context<Self>) -> AnyElement {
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
    fn action(
        id: &'static str,
        glyph: Icon,
        label: &'static str,
        off: Option<&'static str>,
        danger: bool,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ink = if danger { ui::danger() } else { c("foreground") };
        let row = div()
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
            .child(label);
        match off {
            Some(why) => row.opacity(tokens::fade::DISABLED).tooltip(ui::tip(why)).into_any_element(),
            None => row.cursor_pointer().hover(|s| s.bg(c("row_step"))).on_click(cx.listener(move |this, _, _, cx| on_click(this, cx))).into_any_element(),
        }
    }
}

impl Focusable for SharePopover {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn tile(initials: &str, id: (&'static str, usize)) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(z(tokens::size::GUEST_TILE))
        .rounded_full()
        .bg(tokens::tint(c("foreground"), tokens::Tint::Fill))
        .text_size(z(tokens::text::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c("foreground"))
        .child(initials.to_owned())
}

impl Render for SharePopover {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model();
        let this = cx.entity().downgrade();
        let hosted: Vec<AnyElement> = model.hosted.iter().enumerate().map(|(n, row)| self.hosted_row(n, row, cx)).collect();
        let joined: Vec<AnyElement> = model.joined.iter().enumerate().map(|(n, row)| self.joined_row(n, row, cx)).collect();
        let share_pane = self.focused.clone();
        let share_off = share_pane.is_none().then_some(NOT_A_CONVERSATION);
        let stop_off = model.hosted.is_empty().then_some(NOTHING_SHARED);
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
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    cx.emit(SharePopoverEvent::Dismiss);
                    cx.stop_propagation();
                }
            }))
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
                    .child(Self::action(
                        "share-popover-share-pane",
                        Icon::Share,
                        "Share this pane...",
                        share_off,
                        false,
                        move |_, cx| {
                            if let Some((session, agent)) = share_pane.clone() {
                                cx.emit(SharePopoverEvent::ShareThisPane { session, agent });
                            }
                        },
                        cx,
                    ))
                    .child(Self::action("share-popover-join", Icon::Plus, "Join with a code...", None, false, |_, cx| cx.emit(SharePopoverEvent::Join), cx))
                    .child(Self::action("share-popover-stop-all", Icon::Stop, "Stop all", stop_off, true, |_, cx| cx.emit(SharePopoverEvent::StopAll), cx)),
            )
            .children(strip);
        deferred(popover::place(self.at).child(body)).with_priority(2)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Joined, Model, Shares, Tile};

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
        shares.replace(&listed());
        let model = Model::build(&shares, &joined_shares(), |session| (session == "s-1").then(|| "the refactor".to_owned()));

        assert_eq!(model.waiting, 2, "an ask and a message; the ended share counts nothing");
        let rows: Vec<(&str, &str, &str, usize, bool)> = model.hosted.iter().map(|r| (r.id.as_str(), r.machine.as_str(), r.session_name.as_str(), r.waiting, r.code_waiting)).collect();
        assert_eq!(rows, [("box/sh-2", "box", "s-9", 0, true), ("local/sh-1", "This computer", "the refactor", 2, false)], "machines in name order, the session by its name or its bare id");
        assert_eq!(model.hosted[1].guests, [Tile { id: 1, initials: "AK".into(), name: "Alex Kim".into() }], "only guests who are in get a tile");
        let joined_rows: Vec<(&str, &str, &str, Option<&str>, bool)> = model.joined.iter().map(|r| (r.id.as_str(), r.host.as_str(), r.agent.as_str(), r.path.as_deref(), r.reconnecting)).collect();
        assert_eq!(joined_rows, [("box/sj-2", "Jo", "claude", None, true), ("local/sj-1", "Priya", "codex", Some("relayed"), false)], "open joined shares only");
        assert_eq!(model.problems, ["Couldn't connect to lab: ssh: timed out"], "the machine that did not answer, with its error for the hover");
    }
}
