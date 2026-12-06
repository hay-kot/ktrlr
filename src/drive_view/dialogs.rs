//! The dialogs a Drive row menu opens. Each is a `ui::Dialog` with one text field and the error band, as
//! `new_session.rs`. A dialog only collects the answer: the view calls the daemon, and a refusal comes back
//! through `fail` so the dialog stays open with the op's own text.

use std::ops::Range;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState};

use crate::settings::{color as c, z};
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
        Self::build("New folder", Icon::Folder, "Create", Some(place), name, 0..name.len(), window, cx)
    }

    /// `name` is the item's file name. A document opens with its stem selected, so typing keeps the extension.
    pub fn rename(name: &str, folder: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let selected = if folder { 0..name.len() } else { 0..stem_len(name) };
        let hint = (!folder).then(|| "A document keeps its kind: leave out the extension or repeat it.".to_owned());
        Self::build("Rename", if folder { Icon::Folder } else { Icon::Document }, "Rename", hint, name, selected, window, cx)
    }

    #[allow(clippy::too_many_arguments)]
    fn build(title: &str, icon: Icon, button: &str, hint: Option<String>, value: &str, selected: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
        NameDialog { title: title.to_owned().into(), icon, button: button.to_owned().into(), hint: hint.map(Into::into), input, error: None, busy: false, focus: cx.focus_handle(), _subscriptions: subscriptions }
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
        self.input.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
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
        self.input.update(cx, |s, _| s.set_editor_style(ui::input_style()));
        let focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let weak = cx.entity().downgrade();
        let empty = self.input.read(cx).value().trim().is_empty();
        let field = div().flex().flex_col().gap(z(8.0)).child(text_field("Name", false, &self.input, focused)).when_some(self.hint.clone(), |d, hint| d.child(div().text_size(z(11.5)).text_color(c("dim")).child(hint)));
        div().id("drive-dialog").absolute().inset_0().track_focus(&self.focus).child(
            Dialog::new("drive-name-dialog", self.title.clone(), self.icon)
                .child(field)
                .error(self.error.clone().map(|e| error_band(e, None)))
                .actions(
                    Button::new("drive-dialog-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Cancel))),
                    Button::new("drive-dialog-submit", self.button.clone(), ButtonKind::Primary).kbd("\u{21b5}").disabled(self.busy || empty).on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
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
