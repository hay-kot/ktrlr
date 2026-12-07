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
    focus: FocusHandle,
    _keys: Subscription,
}

impl EventEmitter<ConfirmEvent> for Confirm {}

impl Confirm {
    /// `danger`: the answer deletes or removes something, so the dialog and its primary wear `danger`.
    pub fn new(
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        primary: impl Into<SharedString>,
        danger: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let weak = cx.entity().downgrade();
        // The window's other key handlers must not see Esc or Enter while this is open.
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            let k = &event.keystroke;
            if let Some(answer) = key_answer(&k.key, &k.modifiers) {
                weak.update(cx, |_, cx| cx.emit(answer)).ok();
                cx.stop_propagation();
            }
        });
        Confirm {
            title: title.into(),
            detail: detail.into(),
            primary: primary.into(),
            danger,
            focus: cx.focus_handle(),
            _keys: keys,
        }
    }

    #[cfg(test)]
    pub fn title(&self) -> &str {
        &self.title
    }

    #[cfg(test)]
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl Render for Confirm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        let weak = cx.entity().downgrade();
        div()
            .id("confirm")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .child(
                Dialog::new("confirm-panel", self.title.clone(), Icon::Ban)
                    .child(
                        div()
                            .text_size(z(tokens::text::FIELD))
                            .text_color(c("muted"))
                            .child(self.detail.clone()),
                    )
                    .actions(
                        Button::new("confirm-cancel", "Cancel", ButtonKind::Secondary)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ConfirmEvent::Cancel))),
                        Button::new("confirm-primary", self.primary.clone(), ButtonKind::Primary)
                            .kbd("\u{21b5}")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ConfirmEvent::Confirm))),
                    )
                    .narrow()
                    .danger(self.danger)
                    .on_dismiss(move |_, cx| {
                        weak.update(cx, |_, cx| cx.emit(ConfirmEvent::Cancel)).ok();
                    }),
            )
    }
}

fn key_answer(key: &str, modifiers: &Modifiers) -> Option<ConfirmEvent> {
    crate::ui::dialog::key_answer(key, modifiers, false).map(|answer| match answer {
        crate::ui::dialog::Answer::Cancel => ConfirmEvent::Cancel,
        crate::ui::dialog::Answer::Confirm => ConfirmEvent::Confirm,
    })
}

/// "1 terminal", "3 terminals".
pub fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// What closing a plain space asks: "Close 3 terminals?", and its name with its tabs.
pub fn close_space_question(name: &str, tabs: usize, terminals: usize) -> (String, String) {
    (
        format!("Close {}?", count(terminals, "terminal")),
        format!("{name} - {}", count(tabs, "tab")),
    )
}

#[cfg(test)]
mod tests {
    use super::{ConfirmEvent, close_space_question, count, key_answer};

    #[test]
    fn enter_confirms_and_esc_cancels() {
        assert_eq!(
            key_answer("enter", &gpui::Modifiers::default()),
            Some(ConfirmEvent::Confirm)
        );
        assert_eq!(
            key_answer("escape", &gpui::Modifiers::default()),
            Some(ConfirmEvent::Cancel)
        );
        assert_eq!(
            key_answer(
                "enter",
                &gpui::Modifiers {
                    control: true,
                    ..Default::default()
                }
            ),
            None
        );
        assert_eq!(key_answer("x", &gpui::Modifiers::default()), None);
    }

    #[test]
    fn the_close_question_has_plurals_and_the_display_name() {
        assert_eq!(count(1, "tab"), "1 tab");
        assert_eq!(count(0, "tab"), "0 tabs");
        assert_eq!(
            close_space_question("scratch", 1, 1),
            ("Close 1 terminal?".to_owned(), "scratch - 1 tab".to_owned())
        );
        assert_eq!(
            close_space_question("scratch", 2, 3),
            (
                "Close 3 terminals?".to_owned(),
                "scratch - 2 tabs".to_owned()
            )
        );
    }
}
