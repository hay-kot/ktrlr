//! The Memories page's forms, drawn in the detail pane in place of the memory: Edit (title, kind, tags, paths and
//! the Markdown body) and Retire (why it no longer holds). They hold what the person types and say when they are
//! done; the page makes the daemon writes.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextareaState};

use super::memory_data::{MemoryDetail, MemoryDraft};
use crate::settings::{color as c, z};
use crate::ui::form::{error_band, form_field, text_area_field, text_field};
use crate::ui::{Button, ButtonKind, TagInput, TagInputEvent, tag_input, tokens};

const SAVE_KEYS: &str = if cfg!(target_os = "macos") { "\u{2318}\u{21b5}" } else { "Ctrl\u{21b5}" };

#[derive(Clone, Debug, PartialEq)]
pub enum MemoryFormEvent {
    Cancel,
    Save(MemoryDraft),
}

pub struct MemoryForm {
    title: Entity<InputState>,
    kind: Entity<InputState>,
    tags: Entity<TagInput>,
    paths: Entity<InputState>,
    takes_paths: bool,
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

impl MemoryForm {
    pub fn new(memory: &MemoryDetail, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let draft = MemoryDraft::of(memory);
        let title = cx.new(|cx| line(&draft.title, "One line an agent sees in a recall", window, cx));
        let kind = cx.new(|cx| line(&draft.kind, "lesson, convention, hazard or fact", window, cx));
        let paths = cx.new(|cx| line(&draft.paths, "src/** docs/*.md", window, cx));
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
        let weak = cx.entity().downgrade();
        // Esc cancels and Cmd+Enter saves from any field, the body included, where Enter types a newline. The tag
        // field answers its own Esc (it closes its suggestions first).
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            let Some(this) = weak.upgrade() else { return };
            if !this.read(cx).focus.contains_focused(window, cx) {
                return;
            }
            let k = &event.keystroke;
            let tags_focused = this.read(cx).tags.read(cx).focus_handle(cx).is_focused(window);
            match crate::ui::dialog::key_answer(&k.key, &k.modifiers, true) {
                Some(crate::ui::dialog::Answer::Cancel) if !tags_focused => this.update(cx, |_, cx| cx.emit(MemoryFormEvent::Cancel)),
                Some(crate::ui::dialog::Answer::Confirm) => this.update(cx, |this, cx| this.save(cx)),
                _ => return,
            }
            cx.stop_propagation();
        }));
        MemoryForm { title, kind, tags, paths, takes_paths: memory.takes_paths(), body, error: None, saving: false, focused_once: false, focus: cx.focus_handle(), _subscriptions: subscriptions }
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
            body: self.body.read(cx).value().to_string(),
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
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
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
        let paths = if self.takes_paths {
            text_field("Paths", true, &self.paths, paths_focused).into_any_element()
        } else {
            form_field("Paths", false, div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("Only a repository's memories have paths: they are globs from its root.")).into_any_element()
        };
        div()
            .id("drive-memory-form")
            .debug_selector(|| "drive-memory-form".into())
            .track_focus(&self.focus)
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(z(16.0))
                    .px(z(32.0))
                    .py(z(24.0))
                    .child(text_field("Title", false, &self.title, title_focused))
                    .child(div().flex().gap(z(12.0)).child(div().flex_1().child(text_field("Kind", false, &self.kind, kind_focused))).child(div().flex_1().child(form_field("Tags", true, self.tags.clone()))))
                    .child(paths)
                    .child(text_area_field("Body", true, &self.body, body_focused, 260.0))
                    .when_some(self.error.clone(), |d, e| d.child(error_band(e, None).mx(px(0.)).mb(px(0.))))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(z(8.0))
                            .child(Button::new("drive-memory-form-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(MemoryFormEvent::Cancel))))
                            .child(Button::new("drive-memory-form-save", if self.saving { "Saving…" } else { "Save" }, ButtonKind::Primary).kbd(SAVE_KEYS).disabled(self.saving).on_click(cx.listener(|this, _, _, cx| this.save(cx)))),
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
