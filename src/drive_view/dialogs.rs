//! The dialogs a Drive row menu opens. Each is a `ui::Dialog` with one text field and the error band, as
//! `new_session.rs`. A dialog only collects the answer: the view calls the daemon, and a refusal comes back
//! through `fail` so the dialog stays open with the op's own text.

use crate::ui::list_nav::{self, Edge, Nav, NavKey};
use crate::ui::tokens;
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextareaState};

use super::actions::{self, AgentChoice, FolderChoice};
use crate::settings::{color as c, z};
use crate::status::AgentStatus;
use crate::ui::form::{error_band, text_field};
use crate::ui::{self, Button, ButtonKind, Dialog, Icon};

#[derive(Clone, Debug, PartialEq)]
pub enum DialogEvent {
    Submit(String),
    Cancel,
}

/// New folder and Rename: a name, a button and a hint.
pub struct NameDialog {
    title: SharedString,
    icon: Icon,
    button: SharedString,
    hint: Option<SharedString>,
    input: Entity<InputState>,
    error: Option<SharedString>,
    /// A call is out: Enter and the button do nothing until it answers.
    busy: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DialogEvent> for NameDialog {}

impl NameDialog {
    /// `place` is where the folder goes: `Inside plans` or `At the top of <project>`.
    pub fn new_folder(place: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = "New folder";
        Self::build(
            "New folder",
            Icon::Folder,
            "Create",
            Some(place),
            name,
            0..name.len(),
            window,
            cx,
        )
    }

    /// `name` is the item's file name. A document opens with its stem selected, so typing keeps the extension.
    pub fn rename(name: &str, folder: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let selected = if folder {
            0..name.len()
        } else {
            0..stem_len(name)
        };
        let hint = (!folder)
            .then(|| "A document keeps its kind: leave out the extension or repeat it.".to_owned());
        Self::build(
            "Rename",
            if folder { Icon::Folder } else { Icon::Document },
            "Rename",
            hint,
            name,
            selected,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        title: &str,
        icon: Icon,
        button: &str,
        hint: Option<String>,
        value: &str,
        selected: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value.to_owned()));
        input.update(cx, |input, cx| {
            input.set_selected_range(selected, cx);
            input.focus(window, cx);
        });
        let weak = cx.entity().downgrade();
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    this.error = None;
                    cx.notify();
                }
            }),
            // The input binds Enter and Esc as actions, which would win over the view's own keys.
            cx.intercept_keystrokes(move |event, window, cx| {
                let k = &event.keystroke;
                if k.modifiers.modified() {
                    return;
                }
                let handled = weak
                    .update(cx, |this, cx| {
                        if !this.focus.contains_focused(window, cx) {
                            return false;
                        }
                        match k.key.as_str() {
                            "enter" => this.submit(cx),
                            "escape" => cx.emit(DialogEvent::Cancel),
                            _ => return false,
                        }
                        true
                    })
                    .unwrap_or(false);
                if handled {
                    cx.stop_propagation();
                }
            }),
        ];
        NameDialog {
            title: title.to_owned().into(),
            icon,
            button: button.to_owned().into(),
            hint: hint.map(Into::into),
            input,
            error: None,
            busy: false,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub fn value(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_owned()
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let value = self.value(cx);
        if self.busy || value.is_empty() {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.emit(DialogEvent::Submit(value));
        cx.notify();
    }

    /// The op refused: its text shows in the band and the dialog stays for another try.
    pub fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.error = Some(message.into());
        cx.notify();
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    pub fn set_value_for_test(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
    }

    #[cfg(test)]
    pub fn submit_for_test(&mut self, cx: &mut Context<Self>) {
        self.submit(cx);
    }

    #[cfg(test)]
    pub fn selected_for_test(&self, cx: &App) -> Range<usize> {
        self.input.read(cx).selected_range()
    }
}

/// Move to: the project's folders in a list, where the item goes into the one picked. The answer is the
/// folder's path, empty for the project folder.
pub struct MoveDialog {
    title: SharedString,
    icon: Icon,
    choices: Rc<Vec<FolderChoice>>,
    /// Never a `current` row: the item is in that folder already.
    highlighted: Option<usize>,
    error: Option<SharedString>,
    busy: bool,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DialogEvent> for MoveDialog {}

const MOVE_ROW_HEIGHT: f32 = 28.0;
const MOVE_ROWS_SHOWN: f32 = 9.0;

impl MoveDialog {
    pub fn new(
        name: &str,
        folder: bool,
        choices: Vec<FolderChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let weak = cx.entity().downgrade();
        let highlighted = choices.iter().position(|c| !c.current);
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let k = &event.keystroke;
            if k.modifiers.modified() {
                return;
            }
            let handled = weak
                .update(cx, |this, cx| {
                    if !this.focus.contains_focused(window, cx) {
                        return false;
                    }
                    match k.key.as_str() {
                        "enter" => this.submit(cx),
                        "escape" => cx.emit(DialogEvent::Cancel),
                        "up" => this.step(-1, cx),
                        "down" => this.step(1, cx),
                        _ => return false,
                    }
                    true
                })
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        MoveDialog {
            title: format!("Move {name}").into(),
            icon: if folder { Icon::Folder } else { Icon::Document },
            choices: Rc::new(choices),
            highlighted,
            error: None,
            busy: false,
            scroll: UniformListScrollHandle::new(),
            focus,
            _subscriptions: vec![keys],
        }
    }

    /// The highlight moves over the rows that can be picked and stops at the ends.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let current: Vec<bool> = self.choices.iter().map(|c| c.current).collect();
        let cursor = self
            .highlighted
            .filter(|&h| !current.get(h).copied().unwrap_or(true));
        if let Nav::Move(row) = list_nav::step(
            cursor,
            if by < 0 { NavKey::Up } else { NavKey::Down },
            &current,
            list_nav::PAGE,
            Edge::Clamp,
        ) {
            self.highlighted = Some(row);
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn pick(&mut self, row: usize, cx: &mut Context<Self>) {
        if self.choices.get(row).is_some_and(|c| !c.current) {
            self.highlighted = Some(row);
            self.error = None;
            cx.notify();
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(choice) = self.highlighted.and_then(|h| self.choices.get(h)) else {
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.emit(DialogEvent::Submit(choice.path.clone()));
        cx.notify();
    }

    /// The op refused: its text shows in the band and the dialog stays for another pick.
    pub fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.error = Some(message.into());
        cx.notify();
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    pub fn highlighted_path_for_test(&self) -> Option<&str> {
        self.highlighted
            .and_then(|h| self.choices.get(h))
            .map(|c| c.path.as_str())
    }

    #[cfg(test)]
    pub fn pick_for_test(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(row) = self.choices.iter().position(|c| c.path == path) {
            self.pick(row, cx);
        }
    }

    #[cfg(test)]
    pub fn submit_for_test(&mut self, cx: &mut Context<Self>) {
        self.submit(cx);
    }
}

fn choice_row(
    dialog: &Entity<MoveDialog>,
    index: usize,
    choice: &FolderChoice,
    highlighted: bool,
) -> Stateful<Div> {
    let row = div()
        .id(SharedString::from(format!("drive-move-row-{index}")))
        .debug_selector(|| format!("drive-move-row-{}", choice.path))
        .flex()
        .items_center()
        .w_full()
        .gap(z(8.0))
        .h(z(MOVE_ROW_HEIGHT))
        .pl(z(10.0 + 14.0 * choice.depth as f32))
        .pr(z(10.0))
        .rounded(z(tokens::radius::MD))
        .text_size(z(tokens::text::FIELD))
        .child(ui::icon(
            Icon::Folder,
            14.0,
            c(if choice.current { "dim" } else { "muted" }),
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(choice.label.clone()),
        )
        .when(choice.current, |d| {
            d.opacity(tokens::fade::DISABLED).child(
                div()
                    .flex_none()
                    .text_size(z(tokens::text::CAPTION))
                    .text_color(c("dim"))
                    .child("current"),
            )
        });
    if choice.current {
        return row.text_color(c("muted"));
    }
    let dialog = dialog.clone();
    let row = if highlighted {
        ui::quiet_selection(row)
    } else {
        row.text_color(c("foreground"))
            .hover(|s| s.bg(c("row_step")))
    };
    row.cursor_pointer().on_click(move |event, _, cx| {
        dialog.update(cx, |this, cx| {
            this.pick(index, cx);
            if event.click_count() >= 2 {
                this.submit(cx);
            }
        });
    })
}

impl Render for MoveDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        let weak = cx.entity().downgrade();
        let dialog = cx.entity();
        let choices = self.choices.clone();
        let highlighted = self.highlighted;
        let count = choices.len();
        let list = uniform_list("drive-move-rows", count, move |range, _, _| {
            range
                .map(|i| choice_row(&dialog, i, &choices[i], highlighted == Some(i)))
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll)
        .w_full()
        .h(z(MOVE_ROW_HEIGHT) * (count as f32).min(MOVE_ROWS_SHOWN));
        dialog_root(&self.focus).child(
            Dialog::new("drive-move-dialog", self.title.clone(), self.icon)
                .child(
                    div()
                        .p(z(4.0))
                        .rounded(z(tokens::radius::LG))
                        .border_1()
                        .border_color(c("border"))
                        .child(list),
                )
                .error(self.error.clone().map(|e| error_band(e, None)))
                .actions(
                    Button::new("drive-dialog-cancel", "Cancel", ButtonKind::Secondary)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Cancel))),
                    Button::new("drive-dialog-submit", "Move", ButtonKind::Primary)
                        .kbd("\u{21b5}")
                        .disabled(self.busy || self.highlighted.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                )
                .on_dismiss(move |_, cx| {
                    weak.update(cx, |_, cx| cx.emit(DialogEvent::Cancel)).ok();
                }),
        )
    }
}

/// Send to agent: the running sessions and chats, where the document's path goes to the one picked. The answer
/// is the session's id.
pub struct SendToAgentDialog {
    title: SharedString,
    /// The grey line under the rows: what the pick sends.
    about: SharedString,
    /// A comment on the whole document, sent first. Only the comments dialog has one.
    note: Option<Entity<TextareaState>>,
    choices: Rc<Vec<AgentChoice>>,
    /// Never a faded row.
    highlighted: Option<usize>,
    error: Option<SharedString>,
    busy: bool,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DialogEvent> for SendToAgentDialog {}

/// The list's rows share `ui::tree::LIST`'s height and insets; the machine and status sit in fixed columns at its
/// right edge, so a short chip or a long machine name never moves the column beside it.
const MACHINE_COLUMN: f32 = 104.0;
const STATUS_COLUMN: f32 = 72.0;
/// A group's label ("Code", "Chats") over its rows, with more room above it when a group ends above.
const HEADER_HEIGHT: f32 = 26.0;
const SECTION_GAP: f32 = 10.0;
/// Above the first row and below the last, inside the list's border.
const LIST_PAD: f32 = 4.0;
#[cfg(test)]
pub const LIST_PAD_FOR_TEST: f32 = LIST_PAD;
const AGENT_ROWS_SHOWN: f32 = 9.0;

impl SendToAgentDialog {
    /// Sends the path of the document called `name`.
    pub fn new(
        name: &str,
        choices: Vec<AgentChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            "Send to agent".into(),
            format!("Sends the path of {name}").into(),
            false,
            choices,
            window,
            cx,
        )
    }

    /// A picker for another view's send: `title` heads it and `about` says what the pick sends.
    pub fn sends(
        title: &str,
        about: &str,
        choices: Vec<AgentChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            title.to_owned().into(),
            about.to_owned().into(),
            false,
            choices,
            window,
            cx,
        )
    }

    /// Sends the draft comments on the document called `name`, which carry their quotes.
    pub fn for_comments(
        name: &str,
        count: usize,
        choices: Vec<AgentChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let about = format!(
            "Sends {count} {} with their quotes",
            if count == 1 { "comment" } else { "comments" }
        );
        Self::build(
            format!("Send comments on {name}").into(),
            about.into(),
            true,
            choices,
            window,
            cx,
        )
    }

    fn build(
        title: SharedString,
        about: SharedString,
        with_note: bool,
        choices: Vec<AgentChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let weak = cx.entity().downgrade();
        let highlighted = choices.iter().position(|c| c.disabled.is_none());
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let k = &event.keystroke;
            let send = k.key == "enter"
                && (if cfg!(target_os = "macos") {
                    k.modifiers.platform
                } else {
                    k.modifiers.control
                });
            if k.modifiers.modified() && !send {
                return;
            }
            let handled = weak
                .update(cx, |this, cx| {
                    if !this.focus.contains_focused(window, cx) {
                        return false;
                    }
                    // Typing a note: Enter, the arrows and the rest are the text area's. Cmd+Enter reaches it as an
                    // event of its own, which sends.
                    if this
                        .note
                        .as_ref()
                        .is_some_and(|n| n.read(cx).focus_handle(cx).is_focused(window))
                        && k.key != "escape"
                    {
                        return false;
                    }
                    if send {
                        this.submit(cx);
                        return true;
                    }
                    match k.key.as_str() {
                        "enter" => this.submit(cx),
                        "escape" => cx.emit(DialogEvent::Cancel),
                        "up" => this.step(-1, cx),
                        "down" => this.step(1, cx),
                        _ => return false,
                    }
                    true
                })
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let note = with_note.then(|| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("Added first, as a comment on the whole document")
                    .auto_grow(2, 6)
            })
        });
        let mut subscriptions = vec![keys];
        if let Some(note) = &note {
            subscriptions.push(cx.subscribe(note, |this, _, event: &InputEvent, cx| {
                if let InputEvent::PressEnter {
                    secondary: true, ..
                } = event
                {
                    this.submit(cx);
                }
            }));
        }
        SendToAgentDialog {
            title,
            about,
            note,
            choices: Rc::new(choices),
            highlighted,
            error: None,
            busy: false,
            scroll: ScrollHandle::new(),
            focus,
            _subscriptions: subscriptions,
        }
    }

    /// The highlight moves over the rows that can be picked and stops at the ends.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let disabled: Vec<bool> = self.choices.iter().map(|c| c.disabled.is_some()).collect();
        let cursor = self
            .highlighted
            .filter(|&h| !disabled.get(h).copied().unwrap_or(true));
        if let Nav::Move(row) = list_nav::step(
            cursor,
            if by < 0 { NavKey::Up } else { NavKey::Down },
            &disabled,
            list_nav::PAGE,
            Edge::Clamp,
        ) {
            self.highlighted = Some(row);
            self.scroll.scroll_to_item(self.child_index(row));
            cx.notify();
        }
    }

    /// The row's place among the list's children, which also holds a header before each group.
    fn child_index(&self, row: usize) -> usize {
        let headers = (0..=row).filter(|&i| self.starts_group(i)).count();
        row + headers
    }

    fn starts_group(&self, row: usize) -> bool {
        row == 0 || self.choices[row].chat != self.choices[row - 1].chat
    }

    /// The list's height when it shows `AGENT_ROWS_SHOWN` rows and the labels among them: it ends on a whole row,
    /// never half of one.
    fn list_height(&self) -> f32 {
        let mut height = LIST_PAD * 2.0;
        for (shown, row) in (0..self.choices.len()).enumerate() {
            if shown as f32 >= AGENT_ROWS_SHOWN {
                break;
            }
            if self.starts_group(row) {
                height += HEADER_HEIGHT + if row > 0 { SECTION_GAP } else { 0.0 };
            }
            height += ui::tree::ROW_HEIGHT;
        }
        height
    }

    fn pick(&mut self, row: usize, cx: &mut Context<Self>) {
        if self.choices.get(row).is_some_and(|c| c.disabled.is_none()) {
            self.highlighted = Some(row);
            self.error = None;
            cx.notify();
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(choice) = self.highlighted.and_then(|h| self.choices.get(h)) else {
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.emit(DialogEvent::Submit(choice.id.clone()));
        cx.notify();
    }

    /// The note typed so far, without the newline Cmd+Enter typed on its way to sending; None when blank.
    pub fn note(&self, cx: &App) -> Option<String> {
        let field = self.note.as_ref()?.read(cx);
        let text = crate::tasks_view::without_newline_before(&field.value(), field.cursor());
        Some(text.trim().to_owned()).filter(|t| !t.is_empty())
    }

    #[cfg(test)]
    pub fn has_note_field(&self) -> bool {
        self.note.is_some()
    }

    #[cfg(test)]
    pub fn type_note_for_test(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(note) = &self.note {
            note.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx));
        }
    }

    /// The daemon refused: its text shows in the band and the dialog stays for another pick.
    pub fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.error = Some(message.into());
        cx.notify();
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    pub fn title_for_test(&self) -> &str {
        &self.title
    }

    #[cfg(test)]
    pub fn choices_for_test(&self) -> &[AgentChoice] {
        &self.choices
    }

    #[cfg(test)]
    pub fn highlighted_id_for_test(&self) -> Option<&str> {
        self.highlighted
            .and_then(|h| self.choices.get(h))
            .map(|c| c.id.as_str())
    }
}

fn status_chip(status: &str) -> Div {
    let status = AgentStatus::parse(status).unwrap_or(AgentStatus::Done);
    ui::chip(status.label(), None, status.tone())
}

fn agent_row(
    dialog: &Entity<SendToAgentDialog>,
    index: usize,
    choice: &AgentChoice,
    highlighted: bool,
    machines: bool,
) -> Stateful<Div> {
    let faded = choice.disabled.is_some();
    let lead = ui::icon(
        if choice.chat { Icon::Chat } else { Icon::Code },
        14.0,
        c(if faded { "dim" } else { "muted" }),
    );
    let detail = |text: SharedString| {
        div()
            .min_w_0()
            .truncate()
            .text_size(z(tokens::text::CAPTION))
            .text_color(c("dim"))
            .child(text)
    };
    let row = ui::tree::LIST
        .row(0, None, lead, choice.name.clone())
        .id(SharedString::from(format!("drive-send-row-{index}")))
        .debug_selector(|| format!("drive-send-row-{}", choice.id))
        .w_full()
        .when_some(choice.disabled.clone(), |d, why| {
            d.child(
                div()
                    .flex_none()
                    .max_w(z(200.0))
                    .flex()
                    .child(detail(why.into())),
            )
        })
        .when(machines, |d| {
            let machine = div()
                .debug_selector(|| format!("drive-send-machine-{}", choice.id))
                .flex_none()
                .w(z(MACHINE_COLUMN))
                .flex()
                .justify_end();
            d.child(machine.when_some(choice.machine.clone(), |m, label| {
                m.child(detail(label.into()))
            }))
        })
        .child(
            div()
                .debug_selector(|| format!("drive-send-status-{}", choice.id))
                .flex_none()
                .w(z(STATUS_COLUMN))
                .flex()
                .justify_end()
                .when_some(choice.status, |d, status| d.child(status_chip(status))),
        );
    if faded {
        return row.opacity(tokens::fade::DISABLED).text_color(c("muted"));
    }
    let dialog = dialog.clone();
    let row = if highlighted {
        ui::quiet_selection(row)
    } else {
        row.hover(|s| s.bg(c("row_step")))
    };
    row.cursor_pointer().on_click(move |event, _, cx| {
        dialog.update(cx, |this, cx| {
            this.pick(index, cx);
            if event.click_count() >= 2 {
                this.submit(cx);
            }
        });
    })
}

fn group_header(label: &'static str, first: bool) -> Div {
    div()
        .w_full()
        .flex_none()
        .h(z(HEADER_HEIGHT))
        .when(!first, |d| d.mt(z(SECTION_GAP)))
        .pl(z(ui::tree::LIST.indent(0)))
        .pb(z(4.0))
        .flex()
        .items_end()
        .child(ui::section_label(label))
}

impl Render for SendToAgentDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        let weak = cx.entity().downgrade();
        let dialog = cx.entity();
        let mut rows = Vec::new();
        let machines = self.choices.iter().any(|c| c.machine.is_some());
        for (i, choice) in self.choices.iter().enumerate() {
            if self.starts_group(i) {
                rows.push(
                    group_header(if choice.chat { "Chats" } else { "Code" }, i == 0)
                        .into_any_element(),
                );
            }
            rows.push(
                agent_row(&dialog, i, choice, self.highlighted == Some(i), machines)
                    .into_any_element(),
            );
        }
        let list = if self.choices.is_empty() {
            div()
                .w_full()
                .h(z(ui::tree::ROW_HEIGHT))
                .pl(z(ui::tree::LIST.indent(0)))
                .flex()
                .items_center()
                .text_size(z(tokens::text::BODY))
                .text_color(c("muted"))
                .child(actions::NO_AGENTS)
                .into_any_element()
        } else {
            div()
                .id("drive-send-rows")
                .debug_selector(|| "drive-send-rows".into())
                .flex()
                .flex_col()
                .w_full()
                .py(z(LIST_PAD))
                .max_h(z(self.list_height()))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .children(rows)
                .into_any_element()
        };
        let working = self
            .highlighted
            .and_then(|h| self.choices.get(h))
            .is_some_and(AgentChoice::working);
        dialog_root(&self.focus).child(
            Dialog::new("drive-send-dialog", self.title.clone(), Icon::Chat)
                .child(
                    div()
                        .id("drive-send-list")
                        .debug_selector(|| "drive-send-list".into())
                        .flex()
                        .flex_col()
                        .rounded(z(tokens::radius::LG))
                        .border_1()
                        .border_color(c("border"))
                        .overflow_hidden()
                        .child(list)
                        // One fixed line under the rows: what the pick sends, or that the picked agent is working and
                        // when it reads the message. A line that held only the working note left an empty row while
                        // it was faded out.
                        .child(
                            div()
                                .debug_selector(|| "drive-send-about".into())
                                .flex_none()
                                .h(z(30.0))
                                .px(z(ui::tree::LIST.indent(0)))
                                .flex()
                                .items_center()
                                .border_t_1()
                                .border_color(c("border"))
                                .text_size(z(tokens::text::DETAIL))
                                .text_color(c("dim"))
                                .child(div().min_w_0().truncate().child(if working {
                                    SharedString::from(actions::WORKING_NOTE)
                                } else {
                                    self.about.clone()
                                })),
                        ),
                )
                .when_some(self.note.clone(), |d, note| {
                    note.update(cx, |s, _| s.set_editor_style(ui::input_style()));
                    let hint = format!(
                        "{} to send",
                        if cfg!(target_os = "macos") {
                            "Cmd+Enter"
                        } else {
                            "Ctrl+Enter"
                        }
                    );
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(z(8.0))
                            .child(ui::section_label("Note (optional)"))
                            .child(ui::text_area(&note, hint)),
                    )
                })
                .error(self.error.clone().map(|e| error_band(e, None)))
                .actions(
                    Button::new("drive-dialog-cancel", "Cancel", ButtonKind::Secondary)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Cancel))),
                    Button::new("drive-dialog-submit", "Send", ButtonKind::Primary)
                        .kbd("\u{21b5}")
                        .disabled(self.busy || self.highlighted.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                )
                .on_dismiss(move |_, cx| {
                    weak.update(cx, |_, cx| cx.emit(DialogEvent::Cancel)).ok();
                }),
        )
    }
}

/// The length of `name` before its extension; a leading dot is no extension.
fn stem_len(name: &str) -> usize {
    match name.rfind('.') {
        Some(at) if at > 0 => at,
        _ => name.len(),
    }
}

impl Render for NameDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.input.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.input
            .update(cx, |s, _| s.set_editor_style(ui::input_style()));
        let focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let weak = cx.entity().downgrade();
        let empty = self.input.read(cx).value().trim().is_empty();
        let field = div()
            .flex()
            .flex_col()
            .gap(z(8.0))
            .child(text_field("Name", false, &self.input, focused))
            .when_some(self.hint.clone(), |d, hint| {
                d.child(
                    div()
                        .text_size(z(tokens::text::DETAIL))
                        .text_color(c("dim"))
                        .child(hint),
                )
            });
        dialog_root(&self.focus).child(
            Dialog::new("drive-name-dialog", self.title.clone(), self.icon)
                .child(field)
                .error(self.error.clone().map(|e| error_band(e, None)))
                .actions(
                    Button::new("drive-dialog-cancel", "Cancel", ButtonKind::Secondary)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Cancel))),
                    Button::new(
                        "drive-dialog-submit",
                        self.button.clone(),
                        ButtonKind::Primary,
                    )
                    .kbd("\u{21b5}")
                    .disabled(self.busy || empty)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                )
                .on_dismiss(move |_, cx| {
                    weak.update(cx, |_, cx| cx.emit(DialogEvent::Cancel)).ok();
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::stem_len;

    #[test]
    fn the_stem_stops_at_the_last_dot_and_a_leading_dot_is_no_extension() {
        assert_eq!(stem_len("plan.md"), 4);
        assert_eq!(stem_len("a.test.md"), 6);
        assert_eq!(stem_len("README"), 6);
        assert_eq!(stem_len(".env"), 4);
    }
}

/// The dialog's full-window layer. It sits at the window root, outside the Drive view, so it stops the global F2
/// (`tab.rename`) itself: F2 in the name field must not start renaming the tab behind the dialog.
fn dialog_root(focus: &FocusHandle) -> Stateful<Div> {
    div()
        .id("drive-dialog")
        .debug_selector(|| "drive-dialog".into())
        .absolute()
        .inset_0()
        .track_focus(focus)
        .on_action(|action: &ktrlr_shell::action::ShellAction, _, cx| {
            if action.id() != "tab.rename" {
                cx.propagate();
            }
        })
}
