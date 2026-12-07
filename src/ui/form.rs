//! Fields for dialogs and forms: a label with its control, text inputs in a
//! bordered box with a focus ring, and the error band.

use crate::ui::tokens;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Input, InputState, Textarea, TextareaState};

use super::{danger, warm};
use crate::settings::{color as c, z};

/// The border a control has: the warm ring while it holds the keyboard.
pub fn ring(focused: bool) -> Hsla {
    if focused { warm() } else { c("ring") }
}

/// A label above a control. `optional` adds a dim "(optional)" after it.
pub fn form_field(
    label: impl Into<SharedString>,
    optional: bool,
    control: impl IntoElement,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(z(8.0))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(z(5.0))
                .text_size(z(tokens::text::BODY))
                .text_color(c("muted"))
                .child(label.into())
                .when(optional, |d| {
                    d.child(div().text_color(c("dim")).child("(optional)"))
                }),
        )
        .child(control)
}

/// A one-line text input with its label. Pass whether the input has the
/// keyboard (`focus_handle(cx).is_focused(window)`) for the ring. The caller
/// sets `ui::input_style()` on the state.
pub fn text_field(
    label: impl Into<SharedString>,
    optional: bool,
    state: &Entity<InputState>,
    focused: bool,
) -> Div {
    form_field(
        label,
        optional,
        div()
            .flex()
            .items_center()
            .h(z(40.0))
            .px(z(12.0))
            .rounded(z(tokens::radius::XL))
            .border_1()
            .border_color(ring(focused))
            .bg(c("canvas"))
            .text_size(z(tokens::text::FIELD))
            .child(div().flex_1().min_w_0().child(Input::new(state))),
    )
}

/// A multi-line text input with its label, `height` tall (in unzoomed
/// pixels). Clicking anywhere in the box puts the caret in the text.
pub fn text_area_field(
    label: impl Into<SharedString>,
    optional: bool,
    state: &Entity<TextareaState>,
    focused: bool,
    height: f32,
) -> Div {
    let target = state.clone();
    form_field(
        label,
        optional,
        div()
            .id("text-area-box")
            .h(z(height))
            .px(z(12.0))
            .py(z(10.0))
            .rounded(z(tokens::radius::XL))
            .border_1()
            .border_color(ring(focused))
            .bg(c("canvas"))
            .text_size(z(tokens::text::FIELD))
            .cursor_text()
            .overflow_hidden()
            .on_click(move |_, window, cx| target.update(cx, |s, cx| s.focus(window, cx)))
            .child(Textarea::new(state)),
    )
}

/// What went wrong, in a band under the body: the message, and the hint that
/// says what to do about it.
pub fn error_band(message: impl Into<SharedString>, hint: Option<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(z(2.0))
        .mx(z(20.0))
        .mb(z(16.0))
        .px(z(12.0))
        .py(z(10.0))
        .rounded(z(tokens::radius::LG))
        .border_1()
        .border_color(Hsla {
            a: 0.35,
            ..danger()
        })
        .bg(Hsla { a: 0.1, ..danger() })
        .text_size(z(tokens::text::BODY))
        .child(div().text_color(c("foreground")).child(message.into()))
        .when_some(hint.filter(|h| !h.is_empty()), |d, hint| {
            d.child(div().text_color(c("muted")).child(hint))
        })
}
