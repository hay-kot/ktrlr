//! The Runs page (`{ "view": "runs" }`, owned by the runs feature), after
//! Hive Desktop's ActionRunsView: the run list on the left, newest first,
//! with a status and a kind filter, and the selected run on the right, drawn
//! by `run_view`. It reads the run state `daemon.rs` keeps from the `runs`
//! topic. That state holds only the runs the stream named (the active ones
//! and what changed since), so opening the page also asks `run.list` for the
//! finished ones.

use crate::ui::tokens;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::daemon;
use crate::run_view::{self, RunView, RunViewEvent, text};
use crate::settings::{self, color as c, z};
use crate::ui::list_nav::{self, Edge, Nav, NavKey, PAGE, nav_key, step};
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Icon, MenuAt, MenuEntry, time};

const LIST: Spec = Spec {
    key: "runs.list",
    side: Side::Left,
    default: Size::Px(ui::shell::SIDEBAR),
    min: 180.0,
    max_share: 0.6,
};

pub const VIEW: &str = "runs";

/// How many runs the page asks `run.list` for: the daemon keeps 200 finished ones.
const LISTED: usize = 200;
const ROW: &str = "runs-row";
const STATUS_ORDER: [&str; 5] = ["running", "queued", "failed", "succeeded", "cancelled"];

/// What the page asks the window to do: the window owns the daemon calls.
pub enum RunsEvent {
    /// `run.cancel` or `run.retry` on a run.
    Act(&'static str, String),
}

impl EventEmitter<RunsEvent> for RunsView {}

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    Status,
    Kind,
}

struct OpenMenu {
    filter: Filter,
    at: MenuAt,
    list: ui::MenuList,
}

pub struct RunsView {
    status: Option<String>,
    kind: Option<String>,
    /// Only the runs linked to this session (`links.session_id`).
    session: Option<String>,
    selected: Option<String>,
    detail: Option<(Entity<RunView>, Subscription)>,
    menu: Option<OpenMenu>,
    /// Takes the keys of an open menu, which has no focus of its own.
    focus: FocusHandle,
    anchors: ui::Anchors,
    scroll: ScrollHandle,
    list_width: SideWidth,
    /// Whether `run.list` has answered: until it has, an empty list is loading, not empty.
    listed: ui::Load<()>,
    _watch: Task<()>,
}

fn status_label(status: &str) -> &'static str {
    run_view::badge(status).0
}

/// The runs that pass the filters, in the order given.
/// A session's name for the filter chip; its id when the daemon has not sent it.
fn session_name(id: &str) -> String {
    daemon::with_sessions(|d| {
        d.items.get(id).and_then(|s| {
            s["name"]
                .as_str()
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
        })
    })
    .unwrap_or_else(|| id.to_owned())
}

fn visible<'a>(
    runs: &[&'a Value],
    status: Option<&str>,
    kind: Option<&str>,
    session: Option<&str>,
) -> Vec<&'a Value> {
    runs.iter()
        .copied()
        .filter(|r| status.is_none_or(|s| text(r, "status") == s))
        .filter(|r| kind.is_none_or(|k| text(r, "kind") == k))
        .filter(|r| session.is_none_or(|s| r["links"]["session_id"].as_str() == Some(s)))
        .collect()
}

/// The statuses and kinds the runs have, for the filter menus: no option names something that is not there.
fn options(runs: &[&Value]) -> (Vec<String>, Vec<String>) {
    let statuses = STATUS_ORDER
        .iter()
        .filter(|s| runs.iter().any(|r| text(r, "status") == **s))
        .map(|s| (*s).to_owned())
        .collect();
    let mut kinds: Vec<String> = runs
        .iter()
        .map(|r| text(r, "kind").to_owned())
        .filter(|k| !k.is_empty())
        .collect();
    kinds.sort();
    kinds.dedup();
    (statuses, kinds)
}

impl RunsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let watch = daemon::watch_view(cx, |this: &mut Self, cx| {
            if this.read_again() {
                this.refresh(cx);
            }
            cx.notify();
        });
        let view = RunsView {
            status: None,
            kind: None,
            session: None,
            selected: None,
            detail: None,
            menu: None,
            focus: cx.focus_handle(),
            anchors: ui::Anchors::default(),
            scroll: ScrollHandle::new(),
            list_width: SideWidth::load(LIST),
            listed: if cfg!(test) {
                ui::Load::Ready(())
            } else {
                ui::Load::Loading
            },
            _watch: watch,
        };
        view.refresh(cx);
        view
    }

    /// Asks the daemon for the newest runs, finished ones too, and merges them under what the stream said.
    pub fn refresh(&self, cx: &mut Context<Self>) {
        // A window test seeds the state it wants, and there is no daemon to ask.
        if cfg!(test) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let listed = cx
                .background_executor()
                .spawn(async { daemon::call("run.list", json!({ "limit": LISTED })) })
                .await;
            if let Ok(listed) = &listed {
                daemon::apply_listed_runs(listed);
            }
            this.update(cx, |view, cx| {
                view.listed = ui::Load::from_result(listed.map(drop));
                cx.notify();
            })
        })
        .detach();
    }

    /// A list restored with the window reads before the daemon answers: a failed read tries again on any news, which
    /// the daemon's answer to the app's connect is. The stream keeps a list that was read up to date.
    fn read_again(&self) -> bool {
        matches!(self.listed, ui::Load::Failed(_))
    }

    /// What `runs.open` asks for: a run to select (the filters give way so it shows), or a session to narrow to.
    pub fn show(&mut self, id: Option<String>, session: Option<String>, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(session) = session {
            self.session = Some(session);
            self.status = None;
            self.kind = None;
            self.deselect();
        }
        if let Some(id) = id {
            self.status = None;
            self.kind = None;
            if daemon::with_runs(|r| {
                r.run(&id).is_some_and(|run| {
                    self.session.is_some()
                        && run["links"]["session_id"].as_str() != self.session.as_deref()
                })
            }) {
                self.session = None;
            }
            self.select(id, cx);
        }
        self.refresh(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    #[cfg(test)]
    pub fn filters(&self) -> (Option<&str>, Option<&str>, Option<&str>) {
        (
            self.status.as_deref(),
            self.kind.as_deref(),
            self.session.as_deref(),
        )
    }

    /// The ids the list shows, top to bottom.
    pub fn listed(&self) -> Vec<String> {
        daemon::with_runs(|r| {
            visible(
                &r.newest_first(),
                self.status.as_deref(),
                self.kind.as_deref(),
                self.session.as_deref(),
            )
            .iter()
            .map(|r| text(r, "id").to_owned())
            .collect()
        })
    }

    /// Up, Down, Home, End and the Page keys move the selection itself, as in the Inbox: the list
    /// has a detail pane, so the row that is selected is the row that is open.
    fn list_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        let key = match nav_key(&keystroke.key) {
            Some(
                key @ (NavKey::Up
                | NavKey::Down
                | NavKey::Home
                | NavKey::End
                | NavKey::PageUp
                | NavKey::PageDown),
            ) => key,
            _ => return false,
        };
        let ids = self.listed();
        let at = self
            .selected
            .as_ref()
            .and_then(|id| ids.iter().position(|i| i == id));
        if let Nav::Move(to) = step(at, key, &list_nav::flat(ids.len()), PAGE, Edge::Clamp) {
            self.select(ids[to].clone(), cx);
            self.scroll.scroll_to_item(to);
        }
        true
    }

    fn deselect(&mut self) {
        self.selected = None;
        self.detail = None;
    }

    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(id.as_str()) {
            return;
        }
        let view = cx.new(|cx| RunView::new(id.clone(), cx));
        let subscription = cx.subscribe(&view, |_, view, event: &RunViewEvent, cx| {
            let id = view.read(cx).run_id().to_owned();
            let name = match event {
                RunViewEvent::Cancel => "run.cancel",
                RunViewEvent::Retry => "run.retry",
            };
            cx.emit(RunsEvent::Act(name, id));
        });
        self.selected = Some(id);
        self.detail = Some((view, subscription));
        cx.notify();
    }

    fn open_menu(
        &mut self,
        filter: Filter,
        anchor: &str,
        pointer: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self.anchors.below(anchor, pointer);
        self.menu = if self.menu.as_ref().is_some_and(|m| m.filter == filter) {
            None
        } else {
            Some(OpenMenu {
                filter,
                at,
                list: ui::MenuList::default(),
            })
        };
        if self.menu.is_some() {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    pub fn pick(&mut self, id: &str, cx: &mut Context<Self>) {
        let (field, value) = id.split_once(':').unwrap_or((id, ""));
        let value = Some(value.to_owned()).filter(|v| !v.is_empty());
        match field {
            "status" => self.status = value,
            "kind" => self.kind = value,
            _ => {}
        }
        self.menu = None;
        cx.notify();
    }

    fn filter_button(
        &self,
        id: &'static str,
        label: String,
        active: bool,
        filter: Filter,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let open = self.menu.as_ref().is_some_and(|m| m.filter == filter);
        ui::control(id, open)
            .relative()
            .child(self.anchors.track(id))
            .child(
                div()
                    .text_color(if active { c("foreground") } else { c("muted") })
                    .child(label),
            )
            .child(ui::icon(Icon::ChevronDown, 11.0, c("dim")))
            .debug_selector(move || id.into())
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.open_menu(filter, id, event.position(), window, cx)
            }))
    }

    fn menu_entries(&self, filter: Filter) -> Vec<MenuEntry> {
        let all: Vec<Value> =
            daemon::with_runs(|r| r.newest_first().into_iter().cloned().collect());
        let refs: Vec<&Value> = all.iter().collect();
        // Options come from the runs the session filter leaves: a status nobody there has is not offered.
        let (statuses, kinds) = options(&visible(&refs, None, None, self.session.as_deref()));
        let (all, field, values, current): (&str, &str, Vec<(String, String)>, Option<&String>) =
            match filter {
                Filter::Status => (
                    "All statuses",
                    "status",
                    statuses
                        .iter()
                        .map(|s| (s.clone(), status_label(s).to_owned()))
                        .collect(),
                    self.status.as_ref(),
                ),
                Filter::Kind => (
                    "All kinds",
                    "kind",
                    kinds.iter().map(|k| (k.clone(), k.clone())).collect(),
                    self.kind.as_ref(),
                ),
            };
        let mut entries = vec![MenuEntry::item(
            format!("{field}:"),
            all,
            None,
            current.is_none(),
        )];
        entries.extend(values.into_iter().map(|(value, label)| {
            let checked = current == Some(&value);
            MenuEntry::item(format!("{field}:{value}"), label, None, checked)
        }));
        entries
    }

    /// A key press while a filter menu is open. Answers whether the menu took it.
    fn menu_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(open) = &self.menu else { return false };
        let entries = self.menu_entries(open.filter);
        let Some(open) = &mut self.menu else {
            return false;
        };
        match open.list.handle_key(keystroke, &entries) {
            ui::MenuKey::Pick(id) => self.pick(&id, cx),
            ui::MenuKey::Dismiss => self.menu = None,
            ui::MenuKey::Handled => {}
            ui::MenuKey::Ignored => return false,
        }
        cx.notify();
        true
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.menu.as_ref()?;
        let dismiss = cx.listener(|this, _: &(), _, cx| {
            this.menu = None;
            cx.notify();
        });
        Some(
            ui::menu(
                "runs-filter-menu",
                open.at,
                &open.list,
                self.menu_entries(open.filter),
                cx.listener(|this, id: &SharedString, _, cx| this.pick(id, cx)),
                move |window, cx| dismiss(&(), window, cx),
            )
            .into_any_element(),
        )
    }

    fn row(&self, run: &Value, cx: &mut Context<Self>) -> AnyElement {
        let id = text(run, "id").to_owned();
        let status = text(run, "status");
        let selected = self.selected.as_deref() == Some(id.as_str());
        let age = time::ago(text(run, "created_at"));
        let took = run["started_at"]
            .as_str()
            .and_then(|s| time::elapsed(s, run["ended_at"].as_str()));
        let meta = [
            text(run, "kind").to_owned(),
            text(run, "machine").to_owned(),
            took.unwrap_or_default(),
        ]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
        let selector = format!("runs-row-{id}");
        let row = ui::list_row(
            SharedString::from(selector.clone()),
            ROW,
            tokens::size::LIST_ROW_TALL,
            selected,
        )
        .debug_selector(move || selector.clone());
        let offline = (run["stale"] == true).then(|| {
            format!(
                "{} is offline: this is the run as it was last seen",
                text(run, "machine")
            )
        });
        row.when_some(offline, |d, why| {
            d.opacity(tokens::fade::INACTIVE)
                .tooltip(move |_, cx| cx.new(|_| ui::Tip(why.clone().into())).into())
        })
        .on_click(cx.listener({
            let id = id.clone();
            move |this, _, _, cx| this.select(id.clone(), cx)
        }))
        .child(run_view::step_status_icon(status))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(z(2.0))
                .child(
                    div()
                        .truncate()
                        .text_size(z(tokens::text::FIELD))
                        .font_weight(FontWeight::MEDIUM)
                        .child(text(run, "title").to_owned()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(z(tokens::text::DETAIL))
                        .text_color(c("dim"))
                        .child(meta),
                ),
        )
        .child(
            div()
                .flex_none()
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("dim"))
                .child(age),
        )
        .into_any_element()
    }
}

impl Render for RunsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let all: Vec<Value> =
            daemon::with_runs(|r| r.newest_first().into_iter().cloned().collect());
        let refs: Vec<&Value> = all.iter().collect();
        let shown = visible(
            &refs,
            self.status.as_deref(),
            self.kind.as_deref(),
            self.session.as_deref(),
        );

        // A closed filter names its field, not "All statuses": the row has to fit the sidebar width on one line.
        let status_label_text = self
            .status
            .as_deref()
            .map_or_else(|| "Status".to_owned(), |s| status_label(s).to_owned());
        let kind_label = self.kind.clone().unwrap_or_else(|| "Kind".to_owned());
        let session_chip = self.session.clone().map(|session| {
            div()
                .id("runs-session-filter")
                .debug_selector(|| "runs-session-filter".into())
                .flex()
                .items_center()
                .gap(z(6.0))
                .h(z(28.0))
                .px(z(9.0))
                .rounded(z(tokens::radius::CONTROL))
                .border_1()
                .border_color(c("border"))
                .text_size(z(tokens::text::BODY))
                .cursor_pointer()
                .hover(|s| s.bg(c("hover")))
                .min_w_0()
                .tooltip({
                    let id = session.clone();
                    move |_, cx| cx.new(|_| ui::Tip(id.clone().into())).into()
                })
                .child(ui::icon(Icon::Terminal, 12.0, c("muted")))
                .child(div().min_w_0().truncate().child(session_name(&session)))
                .child(ui::icon(Icon::Close, 11.0, c("dim")))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.session = None;
                    cx.notify();
                }))
        });
        // Wraps in a narrow pane instead of running over its edge (hc-m6cqxgqf).
        let filters = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(z(8.0))
            .min_h(z(ui::shell::BAR))
            .py(z(6.0))
            .px(z(14.0))
            .border_b_1()
            .border_color(c("border"))
            .child(self.filter_button(
                "runs-status-filter",
                status_label_text,
                self.status.is_some(),
                Filter::Status,
                cx,
            ))
            .child(self.filter_button(
                "runs-kind-filter",
                kind_label,
                self.kind.is_some(),
                Filter::Kind,
                cx,
            ))
            .children(session_chip)
            .child(div().flex_1())
            .child(
                div()
                    .debug_selector(|| "runs-count".into())
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("dim"))
                    .child(format!("{} runs", shown.len())),
            );

        let empty = match (shown.is_empty(), all.is_empty()) {
            (false, _) => None,
            (true, true) => ui::load_note(
                "runs-list-note",
                &self.listed,
                |_| true,
                "No runs yet.",
                ui::Place::List,
            ),
            (true, false) => Some(ui::empty_hint("No runs match.").into_any_element()),
        };
        let rows: Vec<_> = shown.iter().map(|run| self.row(run, cx)).collect();
        let list = div()
            .id("runs-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(rows)
            .when_some(empty, |d, note| {
                d.child(
                    div()
                        .debug_selector(|| "runs-list-empty".into())
                        .child(note),
                )
            });

        let right = match &self.detail {
            Some((view, _)) => div().size_full().child(view.clone()).into_any_element(),
            // An empty bar on top, so the line under the list's filters runs on across the pane.
            None => div()
                .size_full()
                .flex()
                .flex_col()
                .child(ui::shell::bar())
                .child(
                    div()
                        .debug_selector(|| "runs-detail-empty".into())
                        .flex_1()
                        .min_h_0()
                        .child(ui::empty_state(
                            "No run selected",
                            Some("Pick one in the list to see its steps and log.".into()),
                        )),
                )
                .into_any_element(),
        };

        div()
            .id("runs-view")
            .track_focus(&self.focus)
            // A click puts focus here so the list's keys reach it; a focused child keeps it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx);
                    }
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if this.menu_key(&event.keystroke, cx)
                    || (this.menu.is_none() && this.list_key(&event.keystroke, cx))
                {
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .bg(c("surface"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .child(
                self.list_width
                    .panel("runs-list-edge", |v: &mut Self| &mut v.list_width, cx)
                    .flex()
                    .flex_col()
                    .child(filters)
                    .child(list),
            )
            .child(div().flex_1().min_w_0().h_full().child(right))
            .when(self.list_width.resizing(), |d| {
                d.child(SideWidth::drag_listener(
                    |v: &mut Self| &mut v.list_width,
                    cx,
                ))
            })
            .children(self.render_menu(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{options, visible};
    use serde_json::{Value, json};

    #[gpui::test]
    fn a_failed_list_read_tries_again_on_the_next_news(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        let view = cx.new(|cx| super::RunsView::new(cx));
        view.update(cx, |v, _| {
            assert!(!v.read_again(), "nothing failed");
            v.listed = crate::ui::Load::Failed("no ktrl daemon answers".into());
            assert!(v.read_again());
        });
    }

    /// hc-m6cqxgqf: in a narrow pane the filter row wraps instead of running past
    /// the pane's edge, and the session chip names the session, not its id.
    #[gpui::test]
    fn the_filter_row_stays_inside_a_narrow_pane_and_names_the_session(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{AppContext as _, ParentElement as _, Render, Styled as _, px, size};
        struct Pane(gpui::Entity<super::RunsView>);
        impl Render for Pane {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                gpui::div().size_full().flex().child(self.0.clone())
            }
        }
        cx.update(ktrlr_shell::init);
        crate::daemon::set_sessions_for_test(vec![
            json!({"id": "s-5cc5w7z3", "name": "fix the login race", "state": "active", "terminals": []}),
        ]);
        let _runs = crate::daemon::runs_test_lock();
        crate::daemon::set_runs_for_test(vec![run("r-1", "command", "failed", "s-5cc5w7z3")]);
        let window = cx.open_window(size(px(240.), px(400.)), |_, cx| {
            let runs = cx.new(|cx| {
                let mut view = super::RunsView::new(cx);
                view.show(None, Some("s-5cc5w7z3".into()), cx);
                view
            });
            Pane(runs)
        });
        cx.run_until_parked();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        for part in [
            "runs-status-filter",
            "runs-kind-filter",
            "runs-session-filter",
            "runs-count",
        ] {
            let bounds = visual
                .debug_bounds(part)
                .unwrap_or_else(|| panic!("{part} not drawn"));
            assert!(
                bounds.right() <= px(240.),
                "{part} runs past the pane: {bounds:?}"
            );
        }
        assert_eq!(super::session_name("s-5cc5w7z3"), "fix the login race");
        assert_eq!(
            super::session_name("s-gone"),
            "s-gone",
            "an unknown session keeps its id"
        );
    }

    #[gpui::test]
    fn the_filter_menu_takes_arrows_enter_and_escape(cx: &mut gpui::TestAppContext) {
        use gpui::Modifiers;
        cx.update(ktrlr_shell::init);
        let _runs = crate::daemon::runs_test_lock();
        crate::daemon::set_runs_for_test(vec![
            json!({"run": run("r-1", "command", "failed", "")}),
            json!({"run": run("r-2", "command", "succeeded", "")}),
        ]);
        let (view, cx) = cx.add_window_view(|_, cx| super::RunsView::new(cx));
        cx.run_until_parked();
        let open = |cx: &mut gpui::VisualTestContext| {
            let button = cx
                .debug_bounds("runs-status-filter")
                .expect("the status filter is drawn");
            cx.simulate_click(button.center(), Modifiers::none());
        };
        open(cx);
        assert!(
            cx.read(|cx| view.read(cx).menu.is_some()),
            "the click opens the menu"
        );
        cx.simulate_keystrokes("down down down enter");
        cx.read(|cx| {
            let v = view.read(cx);
            assert_eq!(
                v.status.as_deref(),
                Some("succeeded"),
                "All statuses, Failed, Succeeded: the third item"
            );
            assert!(v.menu.is_none(), "a pick closes the menu");
        });
        open(cx);
        cx.simulate_keystrokes("escape");
        cx.read(|cx| assert!(view.read(cx).menu.is_none(), "Esc closes the menu"));
    }

    #[gpui::test]
    fn the_list_keys_move_the_selection(cx: &mut gpui::TestAppContext) {
        use gpui::Modifiers;
        cx.update(ktrlr_shell::init);
        let _runs = crate::daemon::runs_test_lock();
        crate::daemon::set_runs_for_test(
            (1..=3)
                .map(|n| json!({"run": run(&format!("r-{n}"), "command", "failed", "")}))
                .collect(),
        );
        let (view, cx) = cx.add_window_view(|_, cx| super::RunsView::new(cx));
        cx.run_until_parked();
        let listed = cx.read(|cx| view.read(cx).listed());
        let first = cx
            .debug_bounds(Box::leak(
                format!("runs-row-{}", listed[0]).into_boxed_str(),
            ))
            .expect("the first row is drawn");
        cx.simulate_click(first.center(), Modifiers::none());
        cx.read(|cx| assert_eq!(view.read(cx).selected(), Some(listed[0].as_str())));
        cx.simulate_keystrokes("down");
        cx.read(|cx| assert_eq!(view.read(cx).selected(), Some(listed[1].as_str())));
        cx.simulate_keystrokes("end down");
        cx.read(|cx| {
            assert_eq!(
                view.read(cx).selected(),
                Some(listed[2].as_str()),
                "clamped at the last row"
            )
        });
        cx.simulate_keystrokes("home");
        cx.read(|cx| assert_eq!(view.read(cx).selected(), Some(listed[0].as_str())));
        view.update(cx, |v, _| v.deselect());
        cx.simulate_keystrokes("down");
        cx.read(|cx| {
            assert_eq!(
                view.read(cx).selected(),
                Some(listed[0].as_str()),
                "with nothing selected the first key picks the first row"
            )
        });
    }

    fn run(id: &str, kind: &str, status: &str, session: &str) -> Value {
        json!({"id": id, "kind": kind, "status": status, "links": {"session_id": session}})
    }

    #[test]
    fn filters_narrow_by_status_kind_and_session() {
        let all = [
            run("a", "command", "failed", "s-1"),
            run("b", "session.create", "failed", "s-2"),
            run("c", "command", "succeeded", "s-1"),
        ];
        let refs: Vec<&Value> = all.iter().collect();
        let ids = |status, kind, session| {
            visible(&refs, status, kind, session)
                .iter()
                .map(|r| r["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(None, None, None), ["a", "b", "c"]);
        assert_eq!(ids(Some("failed"), None, None), ["a", "b"]);
        assert_eq!(ids(Some("failed"), Some("command"), None), ["a"]);
        assert_eq!(ids(None, None, Some("s-1")), ["a", "c"]);
    }

    #[test]
    fn options_name_only_what_the_runs_have() {
        let all = [
            run("a", "command", "succeeded", ""),
            run("b", "session.create", "failed", ""),
            run("c", "command", "failed", ""),
        ];
        let refs: Vec<&Value> = all.iter().collect();
        let (statuses, kinds) = options(&refs);
        assert_eq!(
            statuses,
            ["failed", "succeeded"],
            "no running or cancelled run, so neither is offered"
        );
        assert_eq!(kinds, ["command", "session.create"]);
    }
}
