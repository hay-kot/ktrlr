//! The Memories page's forms, drawn in the detail pane in place of the memory: New and Edit (where it applies,
//! title, kind, tags, paths and the Markdown body) and Retire (why it no longer holds). Feedback sits under the
//! memory: a verdict with an optional note. They hold what the person types and say when they are
//! done; the page makes the daemon writes.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextareaState};

use super::memory_data::{MemoryDetail, MemoryDraft, ScopeChoice};
use crate::settings::{color as c, z};
use crate::ui::form::{error_band, form_field, text_area_field, text_field};
use crate::ui::{Button, ButtonKind, Icon, Select, SelectEvent, SelectItem, Switch, TagInput, TagInputEvent, tag_input, tokens};

const SAVE_KEYS: &str = if cfg!(target_os = "macos") { "\u{2318}\u{21b5}" } else { "Ctrl\u{21b5}" };

#[derive(Clone, Debug, PartialEq)]
pub enum MemoryFormEvent {
    Cancel,
    Save(MemoryDraft),
}

/// A new memory's place: the picker, the places it offers, the one picked, and whether it is private.
struct Place {
    select: Entity<Select>,
    choices: Vec<ScopeChoice>,
    chosen: ScopeChoice,
    private: bool,
}

pub struct MemoryForm {
    title: Entity<InputState>,
    kind: Entity<InputState>,
    tags: Entity<TagInput>,
    paths: Entity<InputState>,
    /// One `PATH:QUOTE` a line: the lines it rests on, which mark it stale when they leave their file.
    cites: Entity<TextareaState>,
    /// An edited memory's: its scope stays. A new one's follows the place picked.
    takes_paths: bool,
    /// Only a new memory picks where it goes.
    place: Option<Place>,
    body: Entity<TextareaState>,
    error: Option<String>,
    /// A save is with the daemon: the buttons wait.
    saving: bool,
    focused_once: bool,
    /// The whole form, so Esc and Cmd+Enter work after a click on its buttons too.
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<MemoryFormEvent> for MemoryForm {}

fn line(value: &str, placeholder: &str, window: &mut Window, cx: &mut Context<InputState>) -> InputState {
    let mut state = InputState::new(window, cx).placeholder(placeholder.to_owned());
    state.set_value(value.to_owned(), window, cx);
    state
}

fn place_item(choice: &ScopeChoice, machines: usize) -> SelectItem {
    let item = SelectItem::new(choice.key(), choice.label.clone()).detail(choice.scope.clone());
    if machines > 1 { item.hint(choice.machine.clone()) } else { item }
}

impl MemoryForm {
    /// Edits `memory`: its scope stays.
    pub fn new(memory: &MemoryDetail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(MemoryDraft::of(memory), memory.takes_paths(), None, window, cx)
    }

    /// A new memory, in `chosen` until the person picks another of `choices`.
    pub fn create(choices: Vec<ScopeChoice>, chosen: ScopeChoice, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut machines: Vec<&str> = choices.iter().map(|c| c.machine.as_str()).collect();
        machines.sort_unstable();
        machines.dedup();
        let items: Vec<SelectItem> = choices.iter().map(|c| place_item(c, machines.len())).collect();
        let selected = items.iter().find(|i| i.value.as_ref() == chosen.key()).cloned();
        let select = cx.new(|cx| {
            let mut select = Select::new("drive-memory-form-scope", window, cx);
            select.set_items(items, cx);
            select.set_selected(selected, cx);
            select
        });
        let place = Place { select, choices, chosen: chosen.clone(), private: false };
        Self::build(MemoryDraft::new_in(chosen.clone()), chosen.takes_paths(), Some(place), window, cx)
    }

    fn build(draft: MemoryDraft, takes_paths: bool, place: Option<Place>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let title = cx.new(|cx| line(&draft.title, "One line an agent sees in a recall", window, cx));
        let kind = cx.new(|cx| line(&draft.kind, "lesson, convention, hazard or fact", window, cx));
        let paths = cx.new(|cx| line(&draft.paths, "src/** docs/*.md", window, cx));
        let cites = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx).placeholder("src/build.rs:fn build(").rows(3);
            state.set_value(draft.cites.clone(), window, cx);
            state
        });
        let body = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx).placeholder("The lesson, in Markdown").rows(10);
            state.set_value(draft.body.clone(), window, cx);
            state
        });
        let tags = cx.new(|cx| TagInput::new(draft.tags.clone(), tag_input::known_tags(), "Add a tag", window, cx));
        let mut subscriptions: Vec<Subscription> = [&title, &kind, &paths]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } => this.save(cx),
                    InputEvent::Change => this.clear_error(cx),
                    _ => {}
                })
            })
            .collect();
        subscriptions.push(cx.subscribe(&tags, |this, _, event: &TagInputEvent, cx| match event {
            TagInputEvent::Submit => this.save(cx),
            TagInputEvent::Cancel => cx.emit(MemoryFormEvent::Cancel),
            TagInputEvent::Change(_) => this.clear_error(cx),
        }));
        if let Some(place) = &place {
            subscriptions.push(cx.subscribe(&place.select, |this, _, SelectEvent::Change(item), cx| this.pick_place(item.value.as_ref(), cx)));
        }
        let weak = cx.entity().downgrade();
        // Esc cancels and Cmd+Enter saves from any field, the body included, where Enter types a newline. The tag
        // field answers its own Esc (it closes its suggestions first).
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            let Some(this) = weak.upgrade() else { return };
            if !this.read(cx).focus.contains_focused(window, cx) {
                return;
            }
            let k = &event.keystroke;
            if let Some(select) = this.read(cx).place.as_ref().map(|p| p.select.clone())
                && select.update(cx, |s, cx| s.handle_key(k, window, cx))
            {
                cx.stop_propagation();
                return;
            }
            let tags_focused = this.read(cx).tags.read(cx).focus_handle(cx).is_focused(window);
            match crate::ui::dialog::key_answer(&k.key, &k.modifiers, true) {
                Some(crate::ui::dialog::Answer::Cancel) if !tags_focused => this.update(cx, |_, cx| cx.emit(MemoryFormEvent::Cancel)),
                Some(crate::ui::dialog::Answer::Confirm) => this.update(cx, |this, cx| this.save(cx)),
                _ => return,
            }
            cx.stop_propagation();
        }));
        MemoryForm { title, kind, tags, paths, cites, takes_paths, place, body, error: None, saving: false, focused_once: false, focus: cx.focus_handle(), _subscriptions: subscriptions }
    }

    fn pick_place(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(place) = &mut self.place else { return };
        let Some(choice) = place.choices.iter().find(|c| c.key() == key).cloned() else { return };
        self.takes_paths = choice.takes_paths();
        place.chosen = choice;
        self.error = None;
        cx.notify();
    }

    fn set_private(&mut self, private: bool, cx: &mut Context<Self>) {
        if let Some(place) = &mut self.place {
            place.private = private;
            cx.notify();
        }
    }

    /// A new memory's form, as against an edit.
    pub fn is_new(&self) -> bool {
        self.place.is_some()
    }

    fn clear_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    pub fn draft(&self, cx: &App) -> MemoryDraft {
        let mut tags = tag_input::Tags::new(self.tags.read(cx).tags().to_vec());
        // A tag still being typed counts, as if Enter had committed it; a bad one is the daemon's to refuse.
        let _ = tags.commit(self.tags.read(cx).pending());
        MemoryDraft {
            title: self.title.read(cx).value().to_string(),
            kind: self.kind.read(cx).value().to_string(),
            tags: tags.list,
            paths: self.paths.read(cx).value().to_string(),
            cites: self.cites.read(cx).value().to_string(),
            body: self.body.read(cx).value().to_string(),
            place: self.place.as_ref().map(|p| p.chosen.clone()),
            private: self.place.as_ref().is_some_and(|p| p.private && p.chosen.takes_visibility()),
        }
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if !self.saving {
            cx.emit(MemoryFormEvent::Save(self.draft(cx)));
        }
    }

    /// The daemon or the form refused: the form stays with what was typed.
    pub fn failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.saving = false;
        self.error = Some(error);
        cx.notify();
    }

    pub fn saving(&mut self, cx: &mut Context<Self>) {
        self.saving = true;
        cx.notify();
    }

    #[cfg(test)]
    pub fn set_for_test(&mut self, title: &str, body: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.title.update(cx, |s, cx| s.set_value(title.to_owned(), window, cx));
        self.body.update(cx, |s, cx| s.set_value(body.to_owned(), window, cx));
    }

    #[cfg(test)]
    pub fn pick_place_for_test(&mut self, scope: &str, machine: &str, private: bool, cx: &mut Context<Self>) {
        let key = ScopeChoice { scope: scope.into(), machine: machine.into(), label: String::new() }.key();
        self.pick_place(&key, cx);
        self.set_private(private, cx);
    }

    #[cfg(test)]
    pub fn set_cites_for_test(&mut self, cites: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.cites.update(cx, |s, cx| s.set_value(cites.to_owned(), window, cx));
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

impl MemoryForm {
    fn save_label(&self) -> &'static str {
        match (self.saving, self.is_new()) {
            (true, true) => "Adding…",
            (true, false) => "Saving…",
            (false, true) => "Add memory",
            (false, false) => "Save",
        }
    }
}

impl Render for MemoryForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for input in [&self.title, &self.kind, &self.paths] {
            input.update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
        }
        if !self.focused_once {
            self.focused_once = true;
            self.title.update(cx, |s, cx| s.focus(window, cx));
        }
        let focused = |input: &Entity<InputState>| input.read(cx).focus_handle(cx).is_focused(window);
        let (title_focused, kind_focused, paths_focused) = (focused(&self.title), focused(&self.kind), focused(&self.paths));
        let body_focused = self.body.read(cx).focus_handle(cx).is_focused(window);
        let cites_focused = self.cites.read(cx).focus_handle(cx).is_focused(window);
        let paths = if self.takes_paths {
            text_field("Paths", true, &self.paths, paths_focused).into_any_element()
        } else {
            form_field("Paths", false, div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("Only a repository's memories have paths: they are globs from its root.")).into_any_element()
        };
        // A cite only means something against a repository's files, as a path does.
        let cites = if self.takes_paths {
            text_area_field("Cites, one PATH:QUOTE a line", true, &self.cites, cites_focused, 72.0).into_any_element()
        } else {
            form_field("Cites", false, div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("Only a repository's memories cite lines: a quote from a file under its root."))
                .into_any_element()
        };
        let place = self.place.as_ref().map(|place| {
            let can_hide = place.chosen.takes_visibility();
            let weak = cx.entity().downgrade();
            let why = if can_hide {
                "Private keeps it out of other people's lists. Anyone can still read it by id."
            } else {
                "Only your own memories can be private: the others are for everyone who works there."
            };
            let private = div()
                .id("drive-memory-form-private")
                .debug_selector(|| "drive-memory-form-private".into())
                .flex()
                .items_center()
                .gap(z(8.0))
                .h(z(28.0))
                .text_size(z(tokens::text::BODY))
                .text_color(c(if can_hide { "foreground" } else { "dim" }))
                .child("Private")
                .child(Switch::new("drive-memory-form-private-switch", place.private && can_hide).disabled(!can_hide).label("Private").on_change(move |on, _, cx| {
                    weak.update(cx, |this, cx| this.set_private(on, cx)).ok();
                }))
                .tooltip(move |_, cx| cx.new(|_| crate::ui::Tip(why.into())).into());
            div().flex().items_end().gap(z(12.0)).child(div().flex_1().min_w_0().child(form_field("Applies to", false, place.select.clone()))).child(private)
        });
        div().id("drive-memory-form").debug_selector(|| "drive-memory-form".into()).track_focus(&self.focus).size_full().overflow_y_scroll().child(
            div()
                .flex()
                .flex_col()
                .gap(z(16.0))
                .px(z(32.0))
                .py(z(24.0))
                .children(place)
                .child(text_field("Title", false, &self.title, title_focused))
                .child(div().flex().gap(z(12.0)).child(div().flex_1().child(text_field("Kind", false, &self.kind, kind_focused))).child(div().flex_1().child(form_field(
                    "Tags",
                    true,
                    self.tags.clone(),
                ))))
                .child(paths)
                .child(cites)
                .child(text_area_field("Body", true, &self.body, body_focused, 260.0))
                .when_some(self.error.clone(), |d, e| d.child(error_band(e, None).mx(px(0.)).mb(px(0.))))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(z(8.0))
                        .child(Button::new("drive-memory-form-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(MemoryFormEvent::Cancel))))
                        .child(
                            Button::new("drive-memory-form-save", self.save_label(), ButtonKind::Primary).kbd(SAVE_KEYS).disabled(self.saving).on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                        ),
                ),
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RetireEvent {
    Cancel,
    Retire(String),
}

/// Retire asks why: the store keeps the reason, and an agent that finds the memory retired reads it.
pub struct RetireForm {
    reason: Entity<InputState>,
    error: Option<String>,
    focused_once: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RetireEvent> for RetireForm {}

impl RetireForm {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reason = cx.new(|cx| line("", "It no longer holds because…", window, cx));
        let weak = cx.entity().downgrade();
        let subscriptions = vec![
            cx.subscribe_in(&reason, window, |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.retire(cx),
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                _ => {}
            }),
            cx.intercept_keystrokes(move |event, window, cx| {
                let Some(this) = weak.upgrade() else { return };
                if event.keystroke.key != "escape" || event.keystroke.modifiers.modified() || !this.read(cx).reason.read(cx).focus_handle(cx).is_focused(window) {
                    return;
                }
                this.update(cx, |_, cx| cx.emit(RetireEvent::Cancel));
                cx.stop_propagation();
            }),
        ];
        RetireForm { reason, error: None, focused_once: false, _subscriptions: subscriptions }
    }

    fn retire(&mut self, cx: &mut Context<Self>) {
        let reason = self.reason.read(cx).value().trim().to_owned();
        if reason.is_empty() {
            self.error = Some("Say why it no longer holds: agents read the reason".to_owned());
            return cx.notify();
        }
        cx.emit(RetireEvent::Retire(reason));
    }

    pub fn failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    #[cfg(test)]
    pub fn set_reason_for_test(&mut self, reason: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.reason.update(cx, |s, cx| s.set_value(reason.to_owned(), window, cx));
    }

    #[cfg(test)]
    pub fn submit_for_test(&mut self, cx: &mut Context<Self>) {
        self.retire(cx);
    }
}

impl Render for RetireForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reason.update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
        if !self.focused_once {
            self.focused_once = true;
            self.reason.update(cx, |s, cx| s.focus(window, cx));
        }
        let focused = self.reason.read(cx).focus_handle(cx).is_focused(window);
        div()
            .debug_selector(|| "drive-memory-retire".into())
            .flex()
            .flex_col()
            .gap(z(10.0))
            .child(text_field("Why retire it?", false, &self.reason, focused))
            .when_some(self.error.clone(), |d, e| d.child(error_band(e, None).mx(px(0.)).mb(px(0.))))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(z(8.0))
                    .child(Button::new("drive-memory-retire-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(RetireEvent::Cancel))))
                    .child(Button::new("drive-memory-retire-confirm", "Retire", ButtonKind::Primary).kbd("\u{21b5}").on_click(cx.listener(|this, _, _, cx| this.retire(cx)))),
            )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FeedbackEvent {
    /// A verdict, and the note when one was typed.
    Send { verdict: &'static str, note: Option<String> },
}

/// Accurate or Wrong on the shown memory, with an optional note on why. The note clears once the daemon takes it.
pub struct FeedbackForm {
    note: Entity<InputState>,
    /// Accurate or Wrong, picked and not yet sent: the note shows while one is.
    picked: Option<&'static str>,
    /// The score and the verdict count, as the shown memory has them.
    summary: SharedString,
    error: Option<String>,
    sending: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FeedbackEvent> for FeedbackForm {}

const VERDICTS: [(&str, &str, Icon, &str); 2] =
    [("accurate", "Accurate", Icon::Check, "It holds: adds 1 to its score"), ("wrong", "Wrong", Icon::Close, "It is wrong: takes 2 from its score, and recall ranks it lower")];

impl FeedbackForm {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let note = cx.new(|cx| line("", "Why, for the agents that recall it (optional)", window, cx));
        let weak = cx.entity().downgrade();
        let subscriptions = vec![
            cx.subscribe_in(&note, window, |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.send(cx),
                InputEvent::Change if this.error.take().is_some() => cx.notify(),
                _ => {}
            }),
            cx.intercept_keystrokes(move |event, window, cx| {
                let Some(this) = weak.upgrade() else { return };
                if event.keystroke.key != "escape" || event.keystroke.modifiers.modified() || !this.read(cx).note.read(cx).focus_handle(cx).is_focused(window) {
                    return;
                }
                this.update(cx, |this, cx| this.cancel(window, cx));
                cx.stop_propagation();
            }),
        ];
        FeedbackForm { note, picked: None, summary: SharedString::default(), error: None, sending: false, _subscriptions: subscriptions }
    }

    pub fn set_summary(&mut self, summary: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.summary = summary.into();
        cx.notify();
    }

    /// A pick opens the note and sends nothing yet, so a note can go with the verdict. Picking the other one switches.
    pub fn pick(&mut self, verdict: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        self.picked = Some(verdict);
        self.error = None;
        self.note.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub fn send(&mut self, cx: &mut Context<Self>) {
        let Some(verdict) = self.picked.filter(|_| !self.sending) else { return };
        let note = self.note.read(cx).value().trim().to_owned();
        self.sending = true;
        cx.notify();
        cx.emit(FeedbackEvent::Send { verdict, note: (!note.is_empty()).then_some(note) });
    }

    /// Esc: no verdict, and the note goes with it.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        self.picked = None;
        self.error = None;
        self.note.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        cx.notify();
    }

    /// The daemon took the verdict: the note was for it.
    pub fn sent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sending = false;
        self.picked = None;
        self.note.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        cx.notify();
    }

    pub fn failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.sending = false;
        self.error = Some(error);
        cx.notify();
    }

    pub fn set_note(&mut self, note: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.note.update(cx, |s, cx| s.set_value(note.to_owned(), window, cx));
    }

    pub fn has_note(&self, cx: &App) -> bool {
        !self.note.read(cx).value().is_empty()
    }

    /// `accurate` or `wrong` as the form names them, for `drive.memory_verdict`.
    pub fn verdict(word: &str) -> Option<&'static str> {
        VERDICTS.iter().map(|(verdict, ..)| *verdict).find(|v| *v == word)
    }

    #[cfg(test)]
    pub fn note_for_test(&self, cx: &App) -> String {
        self.note.read(cx).value().to_string()
    }

    #[cfg(test)]
    pub fn picked_for_test(&self) -> Option<&'static str> {
        self.picked
    }

    #[cfg(test)]
    pub fn note_focused_for_test(&self, window: &Window, cx: &App) -> bool {
        self.note.read(cx).focus_handle(cx).is_focused(window)
    }
}

impl Render for FeedbackForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.note.update(cx, |s, _| s.set_editor_style(crate::ui::input_style()));
        let focused = self.note.read(cx).focus_handle(cx).is_focused(window);
        let picks = VERDICTS.map(|(verdict, label, glyph, tip)| {
            Button::new(SharedString::from(format!("drive-memory-{verdict}")), label, ButtonKind::Secondary)
                .compact()
                .with_icon(glyph)
                .selected(self.picked == Some(verdict))
                .disabled(self.sending)
                .tip(tip)
                .on_click(cx.listener(move |this, _, window, cx| this.pick(verdict, window, cx)))
        });
        let note = self.picked.map(|_| {
            div()
                .flex()
                .flex_col()
                .gap(z(4.0))
                .child(div().flex().items_center().gap(z(8.0)).child(div().flex_1().min_w_0().child(crate::ui::field(&self.note, None).border_color(crate::ui::form::ring(focused)))).child(
                    Button::new("drive-memory-feedback-send", "Send", ButtonKind::Secondary).compact().kbd("\u{21b5}").disabled(self.sending).on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                ))
                .child(div().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child("Why, for the agents that recall it. Esc cancels."))
        });
        div()
            .debug_selector(|| "drive-memory-feedback-form".into())
            .flex()
            .flex_col()
            .gap(z(8.0))
            .child(
                super::memories::section_head("Feedback")
                    // In a narrow pane the score line and the question give way; the two picks always fit.
                    .child(div().debug_selector(|| "drive-memory-score".into()).min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(self.summary.clone()))
                    .child(div().flex_1().min_w_0().truncate().text_right().text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child("Is this still right?"))
                    .children(picks),
            )
            .children(note)
            .when_some(self.error.clone(), |d, e| d.child(error_band(e, None).mx(px(0.)).mb(px(0.))))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RelocateEvent {
    Cancel,
    /// The picked item's value.
    Go(String),
}

/// Move or copy, under the memory's actions: one picker with the moves and the copies, and a button named for the pick.
pub struct RelocateForm {
    select: Entity<Select>,
    error: Option<String>,
    working: bool,
    focused_once: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RelocateEvent> for RelocateForm {}

impl RelocateForm {
    pub fn new(items: Vec<SelectItem>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let first = items.first().cloned();
        let select = cx.new(|cx| {
            let mut select = Select::new("drive-memory-relocate-to", window, cx);
            select.set_items(items, cx);
            select.set_selected(first, cx);
            select
        });
        let weak = cx.entity().downgrade();
        let subscriptions = vec![
            cx.subscribe(&select, |this, _, SelectEvent::Change(_), cx| {
                this.error = None;
                cx.notify();
            }),
            cx.intercept_keystrokes(move |event, window, cx| {
                let Some(this) = weak.upgrade() else { return };
                if !this.read(cx).focus.contains_focused(window, cx) {
                    return;
                }
                let select = this.read(cx).select.clone();
                if select.update(cx, |s, cx| s.handle_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                } else if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    this.update(cx, |_, cx| cx.emit(RelocateEvent::Cancel));
                    cx.stop_propagation();
                }
            }),
        ];
        RelocateForm { select, error: None, working: false, focused_once: false, focus: cx.focus_handle(), _subscriptions: subscriptions }
    }

    fn picked(&self, cx: &App) -> Option<SelectItem> {
        self.select.read(cx).selected().cloned()
    }

    fn go(&mut self, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(item) = self.picked(cx) else { return };
        self.working = true;
        cx.notify();
        cx.emit(RelocateEvent::Go(item.value.to_string()));
    }

    pub fn failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.working = false;
        self.error = Some(error);
        cx.notify();
    }

    #[cfg(test)]
    pub fn pick_for_test(&mut self, value: &str, cx: &mut Context<Self>) {
        let item = self.select.read(cx).items_for_test().iter().find(|i| i.value.as_ref() == value).cloned();
        assert!(item.is_some(), "{value} is offered");
        self.select.update(cx, |s, cx| s.set_selected(item, cx));
    }

    #[cfg(test)]
    pub fn values_for_test(&self, cx: &App) -> Vec<String> {
        self.select.read(cx).items_for_test().iter().map(|i| i.value.to_string()).collect()
    }
}

impl Render for RelocateForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused_once {
            self.focused_once = true;
            let handle = self.select.read(cx).focus_handle().clone();
            window.focus(&handle, cx);
        }
        let copy = self.picked(cx).is_some_and(|i| i.value.starts_with("copy\t"));
        let label = match (copy, self.working) {
            (true, true) => "Copying\u{2026}",
            (true, false) => "Copy",
            (false, true) => "Moving\u{2026}",
            (false, false) => "Move",
        };
        div()
            .debug_selector(|| "drive-memory-relocate".into())
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap(z(10.0))
            .child(form_field("Move or copy to", false, self.select.clone()))
            .when_some(self.error.clone(), |d, e| d.child(error_band(e, None).mx(px(0.)).mb(px(0.))))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(z(8.0))
                    .child(Button::new("drive-memory-relocate-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(RelocateEvent::Cancel))))
                    .child(Button::new("drive-memory-relocate-go", label, ButtonKind::Primary).disabled(self.working).on_click(cx.listener(|this, _, _, cx| this.go(cx)))),
            )
    }
}
