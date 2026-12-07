//! A comment card in the diff stream: who wrote it, how much it matters, where it points, its text
//! and what a person can do with it. The author's mark, the text and the actions are the caller's, so an
//! agent's comment and a person's own use one card.

use crate::ui::tokens;
use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::data::Severity;
use crate::settings::{color as c, z};
use crate::ui::{self, Icon};

/// What a card says before its text.
pub struct CardHead {
    pub id: SharedString,
    pub author: SharedString,
    /// The author's mark, 14 px.
    pub mark: AnyElement,
    pub severity: Option<Severity>,
    /// `L4-6`, `file`: where the comment points.
    pub lines: SharedString,
    /// The rows it points at no longer read as they did when the comment was written.
    pub outdated: bool,
    /// The walk is on this card.
    pub focused: bool,
}

const OUTDATED: &str = "The rows under this comment changed after it was written";

pub fn card(head: CardHead, body: AnyElement, actions: Vec<AnyElement>) -> Stateful<Div> {
    let id = head.id.clone();
    let outdated_id = SharedString::from(format!("{id}-outdated"));
    div()
        .id(head.id)
        .debug_selector({
            let id = id.clone();
            move || format!("diff-card-{id}")
        })
        .flex()
        .flex_col()
        .gap(z(6.0))
        .mx(z(12.0))
        .my(z(6.0))
        .px(z(12.0))
        .py(z(8.0))
        .rounded(z(tokens::radius::LG))
        .border_1()
        .border_color(if head.focused {
            c("focus")
        } else {
            c("border")
        })
        .bg(c("raised"))
        .font_family(crate::settings::get().ui_font_family.clone())
        .text_size(z(tokens::text::FIELD))
        .text_color(c("foreground"))
        .child(
            div()
                .flex()
                .items_center()
                .gap(z(8.0))
                .h(z(24.0))
                .child(head.mark)
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(z(tokens::text::BODY))
                        .child(head.author),
                )
                .children(head.severity.map(severity_chip))
                .when(head.outdated, |d| {
                    d.child(
                        div()
                            .id(outdated_id)
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(z(5.0))
                            .text_size(z(tokens::text::DETAIL))
                            .text_color(c("dim"))
                            .tooltip(|_, cx| cx.new(|_| ui::Tip(OUTDATED.into())).into())
                            .child(div().size(z(6.0)).rounded_full().bg(ui::warm()))
                            .child("outdated"),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(crate::settings::get().font_family.clone())
                        .text_size(z(tokens::text::DETAIL))
                        .text_color(c("dim"))
                        .child(head.lines),
                )
                .children(actions),
        )
        .child(body)
}

/// The Dismiss action of a card: an X that keeps its place.
pub fn dismiss_button(
    id: impl Into<ElementId>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    ui::icon_button(id, Icon::Close, false)
        .tooltip(|_, cx| cx.new(|_| ui::Tip("Dismiss".into())).into())
        .on_click(on_click)
        .into_any_element()
}

/// An agent's mark from the programs table, or a plain glyph for an agent it does not know.
pub fn agent_mark(agent: &str) -> AnyElement {
    let program = crate::programs::of(Some(agent).filter(|a| !a.is_empty()), &[]);
    match program["icon"].as_str().filter(|i| !i.is_empty()) {
        Some(path) => ui::program_mark(
            path,
            program["tint"].as_bool().unwrap_or(true),
            14.0,
            c("foreground"),
        ),
        None => ui::icon(Icon::Chat, 14.0, c("dim")).into_any_element(),
    }
}

/// issue, suggestion or note, as a small pill. Issues are the theme's red and suggestions its info blue, as in Hive.
pub fn severity_chip(severity: Severity) -> Div {
    severity_pill(severity, severity.label().to_owned())
}

/// The severity's pill with other words in it, such as the Overview's "2 issues".
pub fn severity_pill(severity: Severity, text: String) -> Div {
    let tint = |color: Hsla| (color, Hsla { a: 0.16, ..color });
    let (fg, bg) = match severity {
        Severity::Issue => tint(ui::danger()),
        Severity::Suggestion => tint(c("info")),
        Severity::Note => (c("chip_foreground"), c("chip")),
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(z(18.0))
        .px(z(7.0))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .text_size(z(tokens::text::CAPTION))
        .child(text)
}
