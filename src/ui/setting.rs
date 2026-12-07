//! Settings rows in a card, as Settings > Features draws them (Hayden, t-z2h2zzgi: reuse it): one
//! bordered card, each row a title with its description under it on the left and the control flush
//! with the card's right edge, a rule between rows. The settings frame draws the same rows from
//! `shell().setting`, so a Rust view and a mod keep one size.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use super::tokens;
use crate::settings::{color as c, z};

/// A row's least height, so a one-line row with a switch is as tall as one with a picker.
pub const ROW_MIN: f32 = 52.0;
pub const PAD_X: f32 = 16.0;
pub const PAD_Y: f32 = 12.0;
/// Between the words and the control.
pub const GAP: f32 = 12.0;
/// Between the title and its description.
pub const TEXT_GAP: f32 = 3.0;
/// The description's line height, so two-line descriptions read as one paragraph.
pub const ABOUT_LINE: f32 = 17.0;
pub const RADIUS: f32 = tokens::radius::XL;

/// What `shell().setting` gives a mod.
pub fn spec() -> Value {
    json!({ "rowMin": ROW_MIN, "padX": PAD_X, "padY": PAD_Y, "gap": GAP, "textGap": TEXT_GAP, "aboutLine": ABOUT_LINE, "radius": RADIUS })
}

/// The card around `rows`, a 1 px rule between them. It clips, so a row's hover fill keeps its corners.
pub fn card(rows: impl IntoIterator<Item = AnyElement>) -> Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .overflow_hidden()
        .rounded(z(RADIUS))
        .border_1()
        .border_color(c("border"))
        .bg(c("popover"))
        .children(rows.into_iter().enumerate().map(|(i, row)| {
            div()
                .w_full()
                .when(i > 0, |d| d.border_t_1().border_color(c("border")))
                .child(row)
        }))
}

/// One setting: `title` over `about` on the left, `control` at the right edge.
pub fn row(title: impl IntoElement, about: Option<AnyElement>, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(z(GAP))
        .w_full()
        .min_h(z(ROW_MIN))
        .px(z(PAD_X))
        .py(z(PAD_Y))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(z(TEXT_GAP))
                .child(
                    div()
                        .text_size(z(tokens::text::FIELD))
                        .text_color(c("foreground"))
                        .child(title),
                )
                .when_some(about, |d, about| {
                    d.child(
                        div()
                            .text_size(z(tokens::text::BODY))
                            .line_height(z(ABOUT_LINE))
                            .text_color(c("muted"))
                            .child(about),
                    )
                }),
        )
        .child(div().flex_none().child(control))
}
