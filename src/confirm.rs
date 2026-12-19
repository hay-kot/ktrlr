//! A yes/no question on the shared dialog widgets: "Close 3 terminals?",
//! "Turn on Tasks?". The window opens it and runs a command when the person
//! confirms. Cancel is on the left, the primary action on the right, Enter
//! takes the primary action and Esc cancels (hc-ikq30o6j).

use crate::ui::tokens;
use gpui::*;

use crate::settings::{color as c, z};
use crate::ui::{Button, ButtonKind, Dialog, Icon};

#[derive(Debug, PartialEq)]
pub enum ConfirmEvent {
    Cancel,
    Confirm,
}

pub struct Confirm {
    title: SharedString,
    detail: SharedString,
    primary: SharedString,
    danger: bool,
    /// Text the answer acts on, shown as code: its first lines and how many it has in all.
    preview: Option<(Vec<SharedString>, usize)>,
    focus: FocusHandle,
    _keys: Subscription,
}

impl EventEmitter<ConfirmEvent> for Confirm {}

impl Confirm {
    /// `danger`: the answer deletes or removes something, so the dialog and its primary wear `danger`.
    pub fn new(title: impl Into<SharedString>, detail: impl Into<SharedString>, primary: impl Into<SharedString>, danger: bool, cx: &mut Context<Self>) -> Self {
        let weak = cx.entity().downgrade();
        // The window's other key handlers must not see Esc or Enter while this is open.
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            let k = &event.keystroke;
            if let Some(answer) = key_answer(&k.key, &k.modifiers) {
                weak.update(cx, |_, cx| cx.emit(answer)).ok();
                cx.stop_propagation();
            }
        });
        Confirm { title: title.into(), detail: detail.into(), primary: primary.into(), danger, preview: None, focus: cx.focus_handle(), _keys: keys }
    }

    /// Shows `lines` in a code block under the detail, with a count of the rest of `total`.
    pub fn preview(mut self, lines: Vec<String>, total: usize) -> Self {
        self.preview = Some((lines.into_iter().map(Into::into).collect(), total));
        self
    }

    #[cfg(test)]
    pub fn title(&self) -> &str {
        &self.title
    }

    #[cfg(test)]
    pub fn is_danger(&self) -> bool {
        self.danger
    }

    #[cfg(test)]
    pub fn detail(&self) -> &str {
        &self.detail
    }

    #[cfg(test)]
    pub fn previewed(&self) -> Option<(Vec<&str>, usize)> {
        self.preview.as_ref().map(|(lines, total)| (lines.iter().map(|l| l.as_ref()).collect(), *total))
    }
}

impl Render for Confirm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        let weak = cx.entity().downgrade();
        let mut dialog = Dialog::new("confirm-panel", self.title.clone(), Icon::Ban).child(div().text_size(z(tokens::text::FIELD)).text_color(c("muted")).child(self.detail.clone()));
        if let Some((lines, total)) = &self.preview {
            dialog = dialog.child(preview_block(lines, *total));
        }
        div().id("confirm").absolute().inset_0().track_focus(&self.focus).child(
            dialog
                .actions(
                    Button::new("confirm-cancel", "Cancel", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(ConfirmEvent::Cancel))),
                    Button::new("confirm-primary", self.primary.clone(), ButtonKind::Primary).kbd("\u{21b5}").on_click(cx.listener(|_, _, _, cx| cx.emit(ConfirmEvent::Confirm))),
                )
                .narrow()
                .danger(self.danger)
                .on_dismiss(move |_, cx| {
                    weak.update(cx, |_, cx| cx.emit(ConfirmEvent::Cancel)).ok();
                }),
        )
    }
}

fn preview_block(lines: &[SharedString], total: usize) -> Div {
    let more = total.saturating_sub(lines.len());
    div()
        .mt(z(10.0))
        .flex()
        .flex_col()
        .p(z(10.0))
        .rounded(z(tokens::radius::MD))
        .border_1()
        .border_color(c("border"))
        .bg(c("code"))
        .text_color(c("code_foreground"))
        .font_family(crate::ui::mono())
        .text_size(z(tokens::text::DETAIL))
        .children(lines.iter().map(|line| div().whitespace_nowrap().overflow_hidden().text_ellipsis().child(line.clone())))
        .children((more > 0).then(|| div().mt(z(4.0)).text_color(c("muted")).font_family(crate::settings::get().ui_font_family.clone()).child(count(more, "more line"))))
}

fn key_answer(key: &str, modifiers: &Modifiers) -> Option<ConfirmEvent> {
    crate::ui::dialog::key_answer(key, modifiers, false).map(|answer| match answer {
        crate::ui::dialog::Answer::Cancel => ConfirmEvent::Cancel,
        crate::ui::dialog::Answer::Confirm => ConfirmEvent::Confirm,
    })
}

/// "1 terminal", "3 terminals".
pub fn count(n: usize, noun: &str) -> String {
    if n == 1 { format!("1 {noun}") } else { format!("{n} {noun}s") }
}

/// What closing a plain space asks: "Close 3 terminals?", and its name with its tabs.
pub fn close_space_question(name: &str, tabs: usize, terminals: usize) -> (String, String) {
    (format!("Close {}?", count(terminals, "terminal")), format!("{name} - {}", count(tabs, "tab")))
}

#[cfg(test)]
mod tests {
    use super::{ConfirmEvent, close_space_question, count, key_answer};

    #[test]
    fn enter_confirms_and_esc_cancels() {
        assert_eq!(key_answer("enter", &gpui::Modifiers::default()), Some(ConfirmEvent::Confirm));
        assert_eq!(key_answer("escape", &gpui::Modifiers::default()), Some(ConfirmEvent::Cancel));
        assert_eq!(key_answer("enter", &gpui::Modifiers { control: true, ..Default::default() }), None);
        assert_eq!(key_answer("x", &gpui::Modifiers::default()), None);
    }

    #[test]
    fn the_close_question_has_plurals_and_the_display_name() {
        assert_eq!(count(1, "tab"), "1 tab");
        assert_eq!(count(0, "tab"), "0 tabs");
        assert_eq!(close_space_question("scratch", 1, 1), ("Close 1 terminal?".to_owned(), "scratch - 1 tab".to_owned()));
        assert_eq!(close_space_question("scratch", 2, 3), ("Close 3 terminals?".to_owned(), "scratch - 2 tabs".to_owned()));
    }
}
