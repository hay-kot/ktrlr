//! The diagram card the reader draws for a Mermaid fence, and the error block for one Mermaid
//! refuses. The card shows the diagram at 100% (fitted to the card, never enlarged); its
//! controls are drawn but disabled until zoom and full screen exist.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::{Diagrams, Entry, Key, RenderError, mix};
use crate::drive_view::fences::{frame, mono};
use crate::settings::{color as c, z};
use crate::ui::{self, Icon};

/// The card's least and greatest height, in design px.
const MIN_HEIGHT: f32 = 120.0;
const MAX_HEIGHT: f32 = 520.0;
/// Space between the card's edge and the diagram, on every side.
const PADDING: f32 = 24.0;
const GRID_SPACING: f32 = 16.0;
const GRID_DOT: f32 = 1.0;
/// A diagram that waits for its new theme shows as it was, faded, so nothing shifts.
const STALE_OPACITY: f32 = 0.6;
const DISABLED_OPACITY: f32 = 0.4;

/// The width of the reader's text column, which the block renderers (they must be `Send`) read.
#[derive(Clone, Default)]
pub struct ColumnWidth(Arc<AtomicU32>);

impl ColumnWidth {
    pub fn set(&self, width: Pixels) {
        self.0.store(f32::from(width).to_bits(), Ordering::Relaxed);
    }

    pub fn get(&self) -> Pixels {
        px(f32::from_bits(self.0.load(Ordering::Relaxed)))
    }
}

/// The scale from diagram px to card px at 100%: the diagram fits the card's inside and is
/// never enlarged. Sizes are in design px (before the UI zoom).
pub fn fit(diagram: Size<f32>, card: Size<f32>) -> f32 {
    let inside = |side: f32| (side - 2.0 * PADDING).max(1.0);
    (inside(card.width) / diagram.width)
        .min(inside(card.height) / diagram.height)
        .min(1.0)
}

/// The card's height for a diagram in a column `width` wide: the fitted diagram plus padding,
/// between the least and greatest height. It depends on the width only, so zooming never moves
/// the text below.
pub fn card_height(diagram: Size<f32>, width: f32) -> f32 {
    let fitted_width = ((width - 2.0 * PADDING).max(1.0) / diagram.width).min(1.0);
    (diagram.height * fitted_width + 2.0 * PADDING).clamp(MIN_HEIGHT, MAX_HEIGHT)
}

/// A diagram's card, or the error block when Mermaid refused it. `key` is the fence's source
/// offset, which keys its state; `column` is the text column's width in px.
pub fn render(
    source: &str,
    key: usize,
    column: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let state = window.use_keyed_state(SharedString::from(format!("mermaid-{key}")), cx, |_, _| ());
    let (diagram, entry) = Diagrams::get(cx, source, state.entity_id());
    let zoom = crate::settings::zoom();
    let width = f32::from(column) / zoom;
    match entry {
        Entry::Failed(error) => failed(source, &error).into_any_element(),
        Entry::Ready { size, .. } => {
            let height = card_height(size, width);
            let fitted = fit(size, gpui::size(width, height));
            let scale = window.scale_factor() * zoom * fitted;
            match Diagrams::raster(cx, diagram, scale, state.entity_id()) {
                Some(image) => card(height, Some((image, size, fitted)), 1.0).into_any_element(),
                // The first frame after a theme change has the new diagram but not its raster yet.
                None => card(height, stale(cx, source, diagram, width), STALE_OPACITY).into_any_element(),
            }
        }
        Entry::Pending => match stale(cx, source, diagram, width) {
            Some((image, size, fitted)) => card(card_height(size, width), Some((image, size, fitted)), STALE_OPACITY).into_any_element(),
            None => card(MIN_HEIGHT, None, 1.0).into_any_element(),
        },
    }
}

/// Another theme's raster of the diagram, fitted to the column, while this theme's renders.
fn stale(cx: &App, source: &str, current: Key, width: f32) -> Option<(Arc<RenderImage>, Size<f32>, f32)> {
    let (size, image) = Diagrams::stale(cx, source, current)?;
    Some((image, size, fit(size, gpui::size(width, card_height(size, width)))))
}

fn card(height: f32, diagram: Option<(Arc<RenderImage>, Size<f32>, f32)>, opacity: f32) -> Div {
    let dots = mix(c("chrome"), c("foreground"), 0.12);
    let grid = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let step = z(GRID_SPACING);
            let dot = z(GRID_DOT);
            let mut y = bounds.origin.y + step / 2.0;
            while y < bounds.bottom() {
                let mut x = bounds.origin.x + step / 2.0;
                while x < bounds.right() {
                    window.paint_quad(fill(Bounds::new(point(x, y), gpui::size(dot, dot)), dots));
                    x += step;
                }
                y += step;
            }
        },
    )
    .absolute()
    .size_full();
    let drawn = diagram.map(|(image, size, fitted)| {
        div()
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .opacity(opacity)
            .child(
                img(ImageSource::Render(image))
                    .debug_selector(|| "mermaid-image".into())
                    .w(z(size.width * fitted))
                    .h(z(size.height * fitted)),
            )
    });
    frame()
        .py_0()
        .relative()
        .h(z(height))
        .w_full()
        .overflow_hidden()
        .debug_selector(|| "mermaid-card".into())
        .child(grid)
        .children(drawn)
        .child(controls())
}

/// Zoom out, the percent, zoom in and full screen: all faded and disabled, in their place.
fn controls() -> Div {
    let off = |id: &'static str, icon: Icon, tip: &'static str| {
        ui::icon_button(id, icon, false)
            .cursor_default()
            .opacity(DISABLED_OPACITY)
            .tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.into())).into())
    };
    div()
        .absolute()
        .top(z(8.0))
        .right(z(8.0))
        .flex()
        .items_center()
        .gap(z(2.0))
        .p(z(2.0))
        .rounded(z(8.0))
        .border_1()
        .border_color(c("border"))
        .bg(c("chrome"))
        .child(off(
            "mermaid-zoom-out",
            Icon::Minus,
            "Zoom is not available yet",
        ))
        .child(
            div()
                .id("mermaid-zoom-percent")
                .debug_selector(|| "mermaid-zoom".into())
                .min_w(z(40.0))
                .text_size(z(11.0))
                .text_color(c("muted"))
                .opacity(DISABLED_OPACITY)
                .flex()
                .justify_center()
                .tooltip(|_, cx| {
                    cx.new(|_| ui::Tip("Zoom is not available yet".into()))
                        .into()
                })
                .child("100%"),
        )
        .child(off(
            "mermaid-zoom-in",
            Icon::Plus,
            "Zoom is not available yet",
        ))
        .child(off(
            "mermaid-full-screen",
            Icon::Expand,
            "Full screen is not available yet",
        ))
}

/// What a fence Mermaid refused shows: no card, the reason, then the source.
fn failed(source: &str, error: &RenderError) -> Div {
    let line = match error {
        RenderError::Syntax { line, .. } => *line,
        RenderError::Failed(_) => None,
    };
    code_block(&failure_heading(error), source, line)
}

fn failure_heading(error: &RenderError) -> String {
    format!(
        "mermaid: {}",
        error.to_string().lines().next().unwrap_or("")
    )
}

/// A heading in the danger color above the source with line numbers. `marked` (1-based) is the
/// line the error names: a bar on its left edge and a faint tint.
pub fn code_block(heading: &str, source: &str, marked: Option<usize>) -> Div {
    let danger = ui::danger();
    let lines = source.trim_end().lines().enumerate().map(|(n, text)| {
        let is_marked = marked == Some(n + 1);
        div()
            .flex()
            .items_start()
            .gap(z(10.0))
            .px(z(10.0))
            .border_l_2()
            .border_color(if is_marked {
                danger
            } else {
                transparent_black()
            })
            .when(is_marked, |d| {
                d.bg(danger.opacity(0.12))
                    .debug_selector(|| "mermaid-marked-line".into())
            })
            .child(
                div()
                    .flex_none()
                    .w(z(24.0))
                    .text_align(TextAlign::Right)
                    .text_color(c("dim"))
                    .child((n + 1).to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .child(text.to_owned()),
            )
    });
    div()
        .my(z(6.0))
        .flex()
        .flex_col()
        .gap(z(4.0))
        .child(
            div()
                .text_size(z(11.5))
                .text_color(danger)
                .child(heading.to_owned()),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .py(z(8.0))
                .rounded(z(8.0))
                .overflow_hidden()
                .bg(c("code"))
                .text_color(c("code_foreground"))
                .font_family(mono())
                .text_size(z(12.0))
                .children(lines),
        )
}

#[cfg(test)]
mod tests {
    use gpui::prelude::*;
    use gpui::{
        Context, IntoElement, Render, TestAppContext, VisualTestContext, Window, div, px, size,
    };

    use super::{MAX_HEIGHT, MIN_HEIGHT, RenderError, card_height, failure_heading, fit, render};
    use crate::settings::z;

    #[test]
    fn fit_never_enlarges_and_shrinks_to_the_inside() {
        let small = size(100.0, 50.0);
        assert_eq!(fit(small, size(800.0, 300.0)), 1.0);
        let wide = size(1000.0, 100.0);
        assert!((fit(wide, size(552.0, 300.0)) - 0.504).abs() < 1e-3);
        let tall = size(100.0, 1000.0);
        assert!((fit(tall, size(800.0, 348.0)) - 0.3).abs() < 1e-3);
    }

    #[test]
    fn card_height_follows_the_fitted_diagram_between_its_limits() {
        assert_eq!(card_height(size(100.0, 20.0), 800.0), MIN_HEIGHT);
        assert_eq!(card_height(size(100.0, 5000.0), 800.0), MAX_HEIGHT);
        assert_eq!(card_height(size(400.0, 200.0), 800.0), 248.0);
        assert_eq!(card_height(size(1000.0, 400.0), 548.0), 500.0 * 0.4 + 48.0);
        assert_eq!(card_height(size(400.0, 200.0), 0.0), MIN_HEIGHT);
    }

    #[test]
    fn a_card_that_is_not_clamped_fits_its_diagram_exactly_to_the_width() {
        let diagram = size(1000.0, 400.0);
        let height = card_height(diagram, 548.0);
        assert!((fit(diagram, size(548.0, height)) - 500.0 / 1000.0).abs() < 1e-3);
    }

    #[test]
    fn a_failure_heading_is_the_first_line_of_the_message() {
        let error = RenderError::Syntax {
            message: "Parse error on line 2:\n  A -->\n  ^".into(),
            line: Some(2),
        };
        assert_eq!(failure_heading(&error), "mermaid: Parse error on line 2:");
        assert_eq!(
            failure_heading(&RenderError::Failed("took too long".into())),
            "mermaid: took too long"
        );
    }

    struct Probe(&'static str);

    impl Render for Probe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(render(self.0, 0, px(700.0), window, cx))
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn a_pending_card_holds_its_least_height_and_the_ready_one_shows_the_diagram(
        cx: &mut TestAppContext,
    ) {
        use super::super::testing;
        cx.update(ktrlr_shell::init);
        let theme = cx.update(|cx| testing::install(cx, |_| testing::tiny()));
        let (probe, cx) = cx.add_window_view(|_, _| Probe("flowchart LR\n  A-->B"));
        cx.run_until_parked();
        draw(cx);
        cx.run_until_parked();
        draw(cx);
        let card = cx.debug_bounds("mermaid-card").expect("a ready card");
        assert_eq!(
            card.size.height,
            z(card_height(
                size(200.0, 100.0),
                f32::from(px(700.0)) / crate::settings::zoom()
            ))
        );
        let image = cx.debug_bounds("mermaid-image").expect("the diagram");
        assert_eq!(
            (image.size.width, image.size.height),
            (z(200.0), z(100.0)),
            "100% never enlarges"
        );
        assert!(cx.debug_bounds("mermaid-zoom").is_some());

        theme.store(1, std::sync::atomic::Ordering::SeqCst);
        probe.update(cx, |_, cx| cx.notify());
        draw(cx);
        assert_eq!(
            cx.debug_bounds("mermaid-card")
                .expect("the card stays")
                .size
                .height,
            card.size.height,
            "a theme change moves nothing"
        );
        assert!(
            cx.debug_bounds("mermaid-image").is_some(),
            "the old diagram shows, faded, until the new one lands"
        );
        cx.run_until_parked();

        probe.update(cx, |probe, cx| {
            probe.0 = "flowchart LR\n  C-->D";
            cx.notify();
        });
        draw(cx);
        let card = cx
            .debug_bounds("mermaid-card")
            .expect("a card while pending");
        assert_eq!(card.size.height, z(MIN_HEIGHT));
        assert!(cx.debug_bounds("mermaid-image").is_none());
        assert!(
            cx.debug_bounds("mermaid-zoom").is_some(),
            "the controls show while pending, faded"
        );
    }

    #[gpui::test]
    fn a_refused_fence_shows_its_source_with_the_error_line_marked_and_no_card(
        cx: &mut TestAppContext,
    ) {
        use super::super::testing;
        cx.update(ktrlr_shell::init);
        cx.update(|cx| {
            testing::install(cx, |_| {
                Err(RenderError::Syntax {
                    message: "Parse error on line 2".into(),
                    line: Some(2),
                })
            })
        });
        let (_, cx) = cx.add_window_view(|_, _| Probe("flowchart LR\n  A --> [oops\n  B"));
        draw(cx);
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("mermaid-card").is_none());
        assert!(
            cx.debug_bounds("mermaid-marked-line").is_some(),
            "line 2 is marked"
        );
    }
}
