//! A long form in sections (Hayden, t-fycp7ivl, after Tailwind's settings forms): each section is a
//! row with its title and a one-line description on the left and its fields on the right, and a thin
//! rule between sections. When the pane is too narrow for two columns, each section's title and
//! description stack above its fields. The breakpoint follows the pane's width, not the window's, so
//! a split pane stacks while the window is wide.
//!
//! The owner keeps a `Columns`, puts `columns.probe()` in the form's box, and draws its sections with
//! `sections(columns.stacked(), ...)`. The workspace editor is the worked example.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::tokens;
use crate::settings::{color as c, z};

/// Below this width (unzoomed px) of the form's box, sections stack. The left column needs about
/// 200 px for a title and a two-line description, the fields about 380 to stay usable.
pub const BREAKPOINT: f32 = 640.0;
/// The left column's width in two columns.
pub const ASIDE: f32 = 220.0;
/// Between the left column and the fields.
pub const GUTTER: f32 = 32.0;
/// Above and below each section's content, so the rule sits midway between two sections.
pub const PAD: f32 = 24.0;
/// The widest the two columns get together; wider panes center them.
pub const MAX_WIDTH: f32 = 960.0;

/// Whether a form `width` unzoomed px wide stacks its sections. A width of 0 has not been measured
/// yet: it draws two columns, as most panes are wide.
pub fn stacks(width: f32) -> bool {
    width > 0.0 && width < BREAKPOINT
}

/// The measured width of a form's box, shared between the view and the probe that measures it.
#[derive(Clone, Default)]
pub struct Columns {
    /// Unzoomed px, 0 until the first paint.
    width: Rc<Cell<f32>>,
}

impl Columns {
    /// Whether the sections stack, from the last measured width.
    pub fn stacked(&self) -> bool {
        stacks(self.width.get())
    }

    /// An empty box that fills its parent and measures it. Put it in the form's box (which must be
    /// `relative`). When the width crosses the breakpoint it asks for another frame, which draws
    /// the other layout: one frame late, so a resize never loops.
    pub fn probe(&self) -> impl IntoElement {
        let width = self.width.clone();
        canvas(
            move |bounds, window, _| {
                let measured = f32::from(bounds.size.width) / crate::settings::zoom();
                let was = stacks(width.get());
                width.set(measured);
                if stacks(measured) != was {
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

/// One section: its title, a short description of what its fields are for, and the fields.
pub struct Section {
    pub id: SharedString,
    pub title: SharedString,
    pub description: SharedString,
    pub body: AnyElement,
}

impl Section {
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
        body: impl IntoElement,
    ) -> Self {
        Section {
            id: id.into(),
            title: title.into(),
            description: description.into(),
            body: body.into_any_element(),
        }
    }
}

/// The sections, a rule between each two, in two columns or stacked.
pub fn sections(stacked: bool, sections: impl IntoIterator<Item = Section>) -> Div {
    div().flex().flex_col().w_full().children(
        sections
            .into_iter()
            .enumerate()
            .map(move |(i, s)| section(s, i == 0, stacked)),
    )
}

fn section(s: Section, first: bool, stacked: bool) -> Stateful<Div> {
    let aside_id = format!("{}-aside", s.id);
    let body_id = format!("{}-body", s.id);
    let aside = div()
        .debug_selector(move || aside_id)
        .flex()
        .flex_col()
        .gap(z(4.0))
        .when(stacked, |d| d.w_full())
        .when(!stacked, |d| d.flex_none().w(z(ASIDE)))
        .child(
            div()
                .text_size(z(tokens::text::TITLE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(c("foreground"))
                .child(s.title),
        )
        .child(
            div()
                .text_size(z(tokens::text::BODY))
                .text_color(c("muted"))
                .child(s.description),
        );
    let body = div()
        .debug_selector(move || body_id)
        .flex()
        .flex_col()
        .gap(z(16.0))
        .flex_1()
        .min_w_0()
        .w_full()
        .child(s.body);
    div()
        .id(s.id)
        .flex()
        .w_full()
        .py(z(PAD))
        .when(!first, |d| d.border_t_1().border_color(c("border")))
        .when(stacked, |d| d.flex_col().gap(z(16.0)))
        .when(!stacked, |d| d.flex_row().gap(z(GUTTER)))
        .child(aside)
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::{BREAKPOINT, Columns, Section, sections, stacks};
    use gpui::{
        Bounds, Context, IntoElement, ParentElement as _, Pixels, Render, Styled as _,
        TestAppContext, VisualTestContext, Window, div, px, size,
    };

    #[test]
    fn a_form_stacks_below_the_breakpoint_and_not_before_it_is_measured() {
        assert!(!stacks(0.0), "unmeasured draws two columns");
        assert!(stacks(BREAKPOINT - 1.0));
        assert!(!stacks(BREAKPOINT));
        assert!(!stacks(1200.0));
    }

    struct Form(Columns);

    impl Render for Form {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(self.0.probe())
                .child(sections(
                    self.0.stacked(),
                    [
                        Section::new("one", "One", "The first.", div().h(px(40.0)).child("a")),
                        Section::new("two", "Two", "The second.", div().h(px(40.0)).child("b")),
                    ],
                ))
        }
    }

    fn draw(cx: &mut TestAppContext, width: f32) -> (Bounds<Pixels>, Bounds<Pixels>) {
        cx.update(ktrlr_shell::init);
        let (_, cx): (_, &mut VisualTestContext) =
            cx.add_window_view(|_, _| Form(Columns::default()));
        cx.simulate_resize(size(px(width), px(600.0)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        let aside = cx
            .debug_bounds("one-aside")
            .expect("the title column is drawn");
        let body = cx.debug_bounds("one-body").expect("the fields are drawn");
        (aside, body)
    }

    #[gpui::test]
    fn a_wide_pane_puts_the_title_beside_the_fields(cx: &mut TestAppContext) {
        let (aside, body) = draw(cx, 900.0);
        assert!(
            body.left() >= aside.right(),
            "fields right of the title: {aside:?} {body:?}"
        );
        assert_eq!(body.top(), aside.top());
    }

    #[gpui::test]
    fn a_narrow_pane_puts_the_title_above_the_fields(cx: &mut TestAppContext) {
        let (aside, body) = draw(cx, 480.0);
        assert!(
            body.top() >= aside.bottom(),
            "fields under the title: {aside:?} {body:?}"
        );
        assert_eq!(body.left(), aside.left());
    }
}
