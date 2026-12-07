//! A Drive project's Memories page: the Memories row at the top of the tree opens it in the
//! reader's place, with the memories of the project's scope in a list on the left and the one
//! selected on the right, its body rendered as Markdown. It only reads (`memory.list`,
//! `memory.show`); people write memories through `ktrl memory` and agents until the page grows
//! into phase 6's curation. A `memory.*` event from any machine reads the list again.

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::data::User;
use super::memory_data::{MemoryDetail, MemoryList, MemoryQuery, MemoryRow};
use super::{DriveView, Load, ROW, ROW_HEIGHT, TOP_BAR_HEIGHT, retry_button};
use crate::markdown;
use crate::settings::{color as c, z};
use crate::ui::list_nav::{self, Edge, Nav, NavKey, PAGE, nav_key, step};
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Icon, sidebar_icons, tokens};

const LIST: Spec = Spec {
    key: "drive.memories.list",
    side: Side::Left,
    default: Size::Px(ui::shell::SIDEBAR),
    min: 180.0,
    max_share: 0.6,
};
const LIST_ROW_GROUP: &str = "drive-memory-row";

pub(super) struct Memories {
    /// The page is shown in the reader's place.
    pub(super) open: bool,
    /// The scope the list was read for, and the list: None until the project's record is known.
    list: Option<(MemoryQuery, Load<MemoryList>)>,
    selected: Option<String>,
    detail: Option<Load<MemoryDetail>>,
    pub(super) width: SideWidth,
    scroll: ScrollHandle,
    /// The user who owns the person's own list (`user.show`), read with that list only.
    user: Option<User>,
    /// `daemon::memory_changes()`, `daemon::connects()` and `daemon::daemon_config_changes()` at the last read.
    seen: (u64, u64, u64),
}

impl Memories {
    pub(super) fn new() -> Self {
        Memories {
            open: false,
            list: None,
            selected: None,
            detail: None,
            width: SideWidth::load(LIST),
            scroll: ScrollHandle::new(),
            user: None,
            seen: (0, 0, 0),
        }
    }

    /// No list read yet: the project's record was not known when it opened.
    pub(super) fn list_unread(&self) -> bool {
        self.list.is_none()
    }

    fn rows(&self) -> &[MemoryRow] {
        match &self.list {
            Some((_, Load::Ready(list))) => &list.rows,
            _ => &[],
        }
    }
}

impl DriveView {
    /// The query for the shown project, once its record has come with the project list.
    fn memory_query(&self) -> Option<MemoryQuery> {
        self.project_record(self.project.as_deref()?)
            .map(MemoryQuery::of)
    }

    /// Reads the shown project's memories again, or for the first time. Nothing to read before the project's record is known.
    pub(super) fn load_memories(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(query) = self.memory_query() else {
            self.memories.list = None;
            return;
        };
        self.memories.seen = seen();
        if query.mine {
            self.load(
                window,
                cx,
                |b| b.user(),
                |this, user, _, cx| {
                    this.memories.user = user.ok();
                    cx.notify();
                },
            );
        } else {
            self.memories.user = None;
        }
        match &mut self.memories.list {
            Some((asked, load)) if *asked == query => {
                if !matches!(load, Load::Ready(_)) {
                    *load = Load::Loading;
                }
            }
            // Another project's list drops its selection. A first list keeps it: `drive.open {memory}` can select
            // before the project list has said what scope the project has.
            Some(_) => {
                self.memories.list = Some((query.clone(), Load::Loading));
                self.memories.selected = None;
                self.memories.detail = None;
            }
            None => self.memories.list = Some((query.clone(), Load::Loading)),
        }
        let asked = query.clone();
        self.load(
            window,
            cx,
            move |b| b.memories(&query),
            move |this, result, window, cx| {
                let Some((query, load)) = &mut this.memories.list else {
                    return;
                };
                if *query != asked {
                    return;
                }
                *load = Load::from_result(result.map_err(SharedString::from));
                let ready = matches!(load, Load::Ready(_));
                // A memory that left the list (deleted, retired, moved to another scope) is not shown on.
                let selected = this.memories.selected.clone();
                match selected {
                    Some(id) if ready && !this.memories.rows().iter().any(|r| r.id == id) => {
                        this.memories.selected = None;
                        this.memories.detail = None;
                    }
                    Some(id) => this.read_memory(id, window, cx),
                    None => {}
                }
                cx.notify();
            },
        );
    }

    /// A memory event, a reconnect, a failed read or a machine back since the list was read: read the list again.
    pub(super) fn memories_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, load)) = &self.memories.list else {
            if self.project.is_some() && self.memory_query().is_some() {
                self.load_memories(window, cx);
            }
            return;
        };
        let came_back = matches!(load, Load::Ready(list) if list.unreachable.iter().any(|(m, _)| crate::daemon::machine_connected(m)));
        if matches!(load, Load::Failed(_)) || came_back || self.memories.seen != seen() {
            self.load_memories(window, cx);
        }
    }

    /// Shows the page in the reader's place, with `memory` selected when given.
    pub fn open_memories(
        &mut self,
        memory: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.memories.open = true;
        if self.memories.list.is_none() {
            self.load_memories(window, cx);
        }
        if let Some(id) = memory {
            self.select_memory(crate::daemon::own_id(&id), window, cx);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn memories_open(&self) -> bool {
        self.memories.open
    }

    #[cfg(test)]
    pub fn selected_memory(&self) -> Option<&str> {
        self.memories.selected.as_deref()
    }

    /// The ids the list shows, top to bottom.
    pub fn listed_memories(&self) -> Vec<String> {
        self.memories.rows().iter().map(|r| r.id.clone()).collect()
    }

    fn select_memory(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.memories.selected.as_deref() == Some(id.as_str())
            && matches!(self.memories.detail, Some(Load::Ready(_)))
        {
            return;
        }
        self.memories.selected = Some(id.clone());
        self.memories.detail = Some(Load::Loading);
        self.read_memory(id, window, cx);
        cx.notify();
    }

    fn read_memory(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let asked = id.clone();
        self.load(
            window,
            cx,
            move |b| b.memory(&id),
            move |this, result, _, cx| {
                if this.memories.selected.as_deref() != Some(asked.as_str()) {
                    return;
                }
                // A read again that fails keeps the memory that was shown: the list marks its machine as unreachable.
                if result.is_ok() || !matches!(this.memories.detail, Some(Load::Ready(_))) {
                    this.memories.detail =
                        Some(Load::from_result(result.map_err(SharedString::from)));
                }
                cx.notify();
            },
        );
    }

    /// Up, Down, Home, End and the Page keys move the selection itself while the page has the keyboard: the
    /// list has a detail pane, so the row that is selected is the row that is open (as in Runs and the Inbox).
    pub(super) fn memories_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.memories.open
            || keystroke.modifiers.modified()
            || self.tree_focus.contains_focused(window, cx)
        {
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
        let ids = self.listed_memories();
        let at = self
            .memories
            .selected
            .as_ref()
            .and_then(|id| ids.iter().position(|i| i == id));
        if let Nav::Move(to) = step(at, key, &list_nav::flat(ids.len()), PAGE, Edge::Clamp) {
            self.select_memory(ids[to].clone(), window, cx);
            self.memories.scroll.scroll_to_item(to);
        }
        true
    }

    /// The Memories row at the top of the tree: it opens the page, and shows how many memories the project has.
    pub(super) fn memories_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = match &self.memories.list {
            Some((_, Load::Ready(list))) => list.rows.len().to_string(),
            _ => String::new(),
        };
        let row = div()
            .id("drive-memories")
            .group(ROW)
            .debug_selector(|| "drive-memories".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(ROW_HEIGHT))
            .pl(z(16.0))
            .pr(z(12.0))
            .text_size(z(tokens::text::BODY))
            .text_color(c("foreground"))
            .cursor_pointer()
            .when(!self.memories.open, |d| d.hover(|s| s.bg(c("row_step"))))
            .child(ui::icon(Icon::Bookmark, sidebar_icons::ROW_ICON, c("dim")))
            .child(div().flex_1().min_w_0().truncate().child("Memories"))
            // The count keeps its place while the list loads, so the label never moves.
            .child(
                div()
                    .flex_none()
                    .min_w(z(sidebar_icons::ROW_BUTTON))
                    .flex()
                    .justify_end()
                    .text_size(z(tokens::text::CAPTION))
                    .text_color(c("dim"))
                    .child(count),
            )
            .on_click(cx.listener(|this, _, window, cx| this.open_memories(None, window, cx)));
        if self.memories.open {
            ui::quiet_selection(row)
        } else {
            row
        }
        .into_any_element()
    }

    /// Under the personal project's Memories row while this machine's daemon.json names no user: its memories are
    /// filed under the OS login name, which two people sharing machines may both have. A click opens the welcome,
    /// whose first step sets the name.
    pub(super) fn name_hint(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let user = self.memories.user.as_ref().filter(|u| !u.configured)?;
        let why = format!(
            "Your memories are filed as {}, this computer's login name, until you set a name",
            user.name
        );
        Some(
            div()
                .id("drive-personal-name")
                .debug_selector(|| "drive-personal-name".into())
                .flex_none()
                .h(z(ROW_HEIGHT))
                .flex()
                .items_center()
                .pl(z(16.0))
                .pr(z(12.0))
                .text_size(z(tokens::text::DETAIL))
                .text_color(c("dim"))
                .cursor_pointer()
                .hover(|s| s.text_color(c("foreground")))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child("Set your name to own these memories"),
                )
                .tooltip(move |_, cx| cx.new(|_| ui::Tip(why.clone().into())).into())
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(super::DriveEvent::Run {
                        name: "app.welcome",
                        args: serde_json::json!({}),
                    })
                }))
                .into_any_element(),
        )
    }

    /// The page's top bar, in the reader's: the tree toggle, "Memories" and the scope.
    pub(super) fn memories_top_bar(&self, toggle: Option<Stateful<Div>>) -> Div {
        let scope = self
            .memories
            .list
            .as_ref()
            .map(|(q, _)| q.label())
            .unwrap_or_default();
        let mono = crate::settings::get().font_family.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(TOP_BAR_HEIGHT))
            .pl(z(10.0))
            .pr(z(20.0))
            .border_b_1()
            .border_color(c("border"))
            .children(toggle)
            .child(
                div()
                    .flex_none()
                    .text_size(z(tokens::text::FIELD))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Memories"),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(mono)
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("dim"))
                    .child(scope),
            )
            .child(div().flex_1())
    }

    /// The page: the list on the left, resizable from its edge, and the selected memory on the right.
    pub(super) fn render_memories(&self, cx: &mut Context<Self>) -> AnyElement {
        let empty_text = match &self.memories.list {
            Some((query, _)) if query.mine => "None of your memories yet. Agents keep one about you with `ktrl memory add --scope user`.".to_owned(),
            Some((query, _)) => format!("No memories in {} yet.", query.scope),
            None => "No memories yet.".to_owned(),
        };
        let note = match &self.memories.list {
            None => Some(ui::empty_hint(ui::load::LOADING).into_any_element()),
            Some((_, Load::Failed(e))) => Some(ui::failed_note(
                "drive-memories-failed",
                e.clone(),
                ui::Place::List,
                Some(retry_button("drive-memories-retry", cx)),
            )),
            Some((_, load)) => ui::load_note(
                "drive-memories-note",
                load,
                |list| list.rows.is_empty(),
                &empty_text,
                ui::Place::List,
            ),
        };
        let rows: Vec<AnyElement> = self
            .memories
            .rows()
            .iter()
            .map(|row| self.memory_row(row, cx))
            .collect();
        let strip_lines = match &self.memories.list {
            Some((_, Load::Ready(list))) => list
                .unreachable
                .iter()
                .map(|(m, e)| ui::connection_strip::line(m, e))
                .collect(),
            _ => Vec::new(),
        };
        let list = div()
            .id("drive-memories-list")
            .debug_selector(|| "drive-memories-list".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.memories.scroll)
            .children(rows)
            .children(note);
        let left = self
            .memories
            .width
            .panel(
                "drive-memories-edge",
                |v: &mut Self| &mut v.memories.width,
                cx,
            )
            .flex()
            .flex_col()
            .child(list)
            .children(ui::connection_strip::strip(
                "drive-memories-machine-errors",
                strip_lines,
            ));
        let right = match &self.memories.detail {
            None => ui::empty_state(
                "No memory selected",
                Some("Pick one in the list to read it here.".into()),
            )
            .into_any_element(),
            Some(Load::Loading) => ui::empty_state(ui::load::LOADING, None).into_any_element(),
            Some(Load::Failed(e)) => {
                ui::failed_note("drive-memory-failed", e.clone(), ui::Place::Pane, None)
            }
            Some(Load::Ready(memory)) => memory_detail(memory),
        };
        div()
            .debug_selector(|| "drive-memories-page".into())
            .flex()
            .size_full()
            .child(left)
            .child(
                div()
                    .debug_selector(|| "drive-memory-detail".into())
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(right),
            )
            .into_any_element()
    }

    fn memory_row(&self, row: &MemoryRow, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.memories.selected.as_deref() == Some(row.id.as_str());
        let selector = format!("drive-memory-{}", row.id);
        let meta = [row.scope.clone(), row.author.clone(), score(row.score)]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" \u{b7} ");
        let offline = row.stale.then(|| {
            format!(
                "{} is offline: this is the memory as it was last seen",
                row.machine
            )
        });
        let id = row.id.clone();
        ui::list_row(
            SharedString::from(selector.clone()),
            LIST_ROW_GROUP,
            tokens::size::LIST_ROW_TALL,
            selected,
        )
        .debug_selector(move || selector.clone())
        .when_some(offline, |d, why| {
            d.opacity(tokens::fade::INACTIVE)
                .tooltip(move |_, cx| cx.new(|_| ui::Tip(why.clone().into())).into())
        })
        .on_click(
            cx.listener(move |this, _, window, cx| this.select_memory(id.clone(), window, cx)),
        )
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
                        .child(row.title.clone()),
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
                .child(ui::time::ago(&row.updated_at)),
        )
        .into_any_element()
    }
}

fn score(score: i64) -> String {
    format!("score {score}")
}

/// The selected memory: its title, who wrote it and where it applies, its tags and paths, then its body.
fn memory_detail(memory: &MemoryDetail) -> AnyElement {
    let facts = [
        memory.kind.clone(),
        memory.author.clone(),
        score(memory.score),
        format!("updated {}", ui::time::ago(&memory.updated_at)),
        memory.machine.clone(),
    ]
    .into_iter()
    .filter(|p| !p.is_empty())
    .collect::<Vec<_>>()
    .join(" \u{b7} ");
    let mono = crate::settings::get().font_family.clone();
    let quiet = |text: String| {
        div()
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .child(text)
    };
    let tags = (!memory.tags.is_empty()).then(|| {
        div().flex().flex_wrap().gap(z(6.0)).children(
            memory
                .tags
                .iter()
                .map(|t| ui::chip(t.clone(), Some(Icon::Tag), ui::Tone::Neutral)),
        )
    });
    let paths = (!memory.paths.is_empty()).then(|| {
        div()
            .font_family(mono.clone())
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .child(memory.paths.join("  "))
    });
    let retired = (memory.status != "active")
        .then(|| ui::chip(memory.status.clone(), None, ui::Tone::Neutral));
    div()
        .id("drive-memory-scroll")
        .size_full()
        .overflow_y_scroll()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(z(10.0))
                .px(z(32.0))
                .py(z(24.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(z(8.0))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(z(tokens::text::HEADING))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(memory.title.clone()),
                        )
                        .children(retired),
                )
                .child(
                    div()
                        .font_family(mono)
                        .text_size(z(tokens::text::DETAIL))
                        .text_color(c("dim"))
                        .child(memory.scope.clone()),
                )
                .child(quiet(facts))
                .children(tags)
                .children(paths)
                .child(
                    div()
                        .pt(z(6.0))
                        .border_t_1()
                        .border_color(c("border"))
                        .child(
                            markdown::Body::new(
                                SharedString::from(format!("drive-memory-body-{}", memory.id)),
                                memory.body.clone(),
                            )
                            .long_form(markdown::reader::settings_for(
                                markdown::reader::Surface::Memories,
                            )),
                        ),
                ),
        )
        .into_any_element()
}

fn seen() -> (u64, u64, u64) {
    (
        crate::daemon::memory_changes(),
        crate::daemon::connects(),
        crate::daemon::daemon_config_changes(),
    )
}
