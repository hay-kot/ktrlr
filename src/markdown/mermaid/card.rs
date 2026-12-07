//! The diagram card the reader draws for a Mermaid fence, and the error block for one Mermaid
//! refuses. The card shows the diagram at 100% (fitted to the card, never enlarged), which the
//! controls zoom and a drag pans. The same card fills the full-screen overlay, where it takes the
//! overlay's size instead of the reader's column.

use crate::ui::tokens;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::{Diagrams, Entry, Key, RenderError, mix};
use crate::markdown::fences::{frame, mono};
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

/// The zoom steps, relative to 100% (the diagram fitted to the card).
pub const STEPS: [f32; 11] = [0.25, 0.33, 0.5, 0.67, 0.8, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];
const STEP_100: usize = 5;

/// A position in `STEPS`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Zoom(usize);

impl Default for Zoom {
    fn default() -> Self {
        Self(STEP_100)
    }
}

impl Zoom {
    pub fn scale(self) -> f32 {
        STEPS[self.0]
    }

    pub fn percent(self) -> u32 {
        (self.scale() * 100.0).round() as u32
    }

    /// The next step down, or `None` at the least: the button fades.
    pub fn out(self) -> Option<Zoom> {
        self.0.checked_sub(1).map(Zoom)
    }

    /// The next step up, or `None` at the greatest.
    pub fn into(self) -> Option<Zoom> {
        (self.0 + 1 < STEPS.len()).then_some(Zoom(self.0 + 1))
    }
}

/// Keeps the diagram's edges from leaving the card; centered on an axis where it fits. `pan` is
/// the offset of the diagram's center from the card's center.
pub fn clamp_pan(pan: Point<f32>, drawn: Size<f32>, card: Size<f32>) -> Point<f32> {
    let axis = |pan: f32, drawn: f32, card: f32| {
        let reach = ((drawn - card) / 2.0).max(0.0);
        pan.clamp(-reach, reach)
    };
    point(
        axis(pan.x, drawn.width, card.width),
        axis(pan.y, drawn.height, card.height),
    )
}

/// Zooming keeps the card's center on the same diagram point.
pub fn zoom_about_center(pan: Point<f32>, from: f32, to: f32) -> Point<f32> {
    point(pan.x * to / from, pan.y * to / from)
}

/// What the zoom and pan math needs of a card: the diagram at 100% and the card, in design px.
#[derive(Clone, Copy)]
struct Geometry {
    at_100: Size<f32>,
    card: Size<f32>,
}

impl Geometry {
    fn drawn(self, zoom: Zoom) -> Size<f32> {
        gpui::size(
            self.at_100.width * zoom.scale(),
            self.at_100.height * zoom.scale(),
        )
    }

    fn can_pan(self, zoom: Zoom) -> bool {
        let drawn = self.drawn(zoom);
        drawn.width > self.card.width || drawn.height > self.card.height
    }
}

/// One fence's zoom and pan. It is also the entity `Diagrams` wakes when a render lands.
#[derive(Default)]
pub struct CardState {
    zoom: Zoom,
    pan: Point<f32>,
    /// Where the pointer was at the last drag event, while the button is held.
    dragging: Option<Point<Pixels>>,
}

impl CardState {
    fn set_zoom(&mut self, zoom: Zoom, geometry: Geometry) {
        let pan = zoom_about_center(self.pan, self.zoom.scale(), zoom.scale());
        self.pan = clamp_pan(pan, geometry.drawn(zoom), geometry.card);
        self.zoom = zoom;
    }

    fn reset(&mut self) {
        self.zoom = Zoom::default();
        self.pan = Point::default();
    }

    fn drag_to(&mut self, position: Point<Pixels>, geometry: Geometry) {
        let Some(last) = self.dragging.replace(position) else {
            return;
        };
        let ui_zoom = crate::settings::zoom();
        let moved = point(
            f32::from(position.x - last.x) / ui_zoom,
            f32::from(position.y - last.y) / ui_zoom,
        );
        let pan = point(self.pan.x + moved.x, self.pan.y + moved.y);
        self.pan = clamp_pan(pan, geometry.drawn(self.zoom), geometry.card);
    }
}

fn end_drag(state: &Entity<CardState>, cx: &mut App) {
    state.update(cx, |state, cx| {
        if state.dragging.take().is_some() {
            cx.notify();
        }
    });
}

/// A raster of the diagram, the diagram's size and the fit scale.
type Shown = (Arc<RenderImage>, Size<f32>, f32);

/// Asks the window to show a diagram full screen: its index among the document's diagrams and its
/// Mermaid text. A reader's block renderer must be `Send + Sync`, so this is too.
pub type OpenFullScreen = Arc<dyn Fn(usize, String, &mut App) + Send + Sync>;

/// What the card's size comes from.
#[derive(Clone, Copy)]
pub enum Sizing {
    /// The reader: as wide as its text column (px), as tall as the fitted diagram.
    Column(Pixels),
    /// Full screen: exactly this much (px), however tall the diagram is.
    Fixed(gpui::Size<Pixels>),
}

impl Sizing {
    /// The space above and below the card: the reader's blocks have it, the full-screen card fills its area.
    fn margin(self) -> f32 {
        match self {
            Sizing::Column(_) => 6.0,
            Sizing::Fixed(_) => 0.0,
        }
    }

    /// The card in design px for a diagram of `diagram` (none while nothing is drawn yet).
    fn card(self, diagram: Option<Size<f32>>) -> Size<f32> {
        let ui_zoom = crate::settings::zoom();
        match self {
            Sizing::Column(column) => {
                let width = f32::from(column) / ui_zoom;
                gpui::size(width, diagram.map_or(MIN_HEIGHT, |d| card_height(d, width)))
            }
            Sizing::Fixed(size) => gpui::size(
                f32::from(size.width) / ui_zoom,
                f32::from(size.height) / ui_zoom,
            ),
        }
    }
}

/// How a card's full-screen control acts.
#[derive(Clone)]
pub enum FullScreen {
    /// Nothing to show a diagram in (the release notes have no Drive pane): no control, since one
    /// that never acts is a dead button. It never appears later, so nothing shifts.
    Unavailable,
    /// Opens the diagram full screen.
    Enter(Rc<dyn Fn(&mut Window, &mut App)>),
    /// Closes the full-screen diagram this card is in.
    Exit(Rc<dyn Fn(&mut Window, &mut App)>),
}

/// A diagram's card, or the error block when Mermaid refused it. `key` is the fence's source
/// offset, which keys its state.
pub fn render(
    source: &str,
    key: usize,
    sizing: Sizing,
    full_screen: FullScreen,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let state = window.use_keyed_state(SharedString::from(format!("mermaid-{key}")), cx, |_, _| {
        CardState::default()
    });
    let (diagram, entry) = Diagrams::get(cx, source, state.entity_id());
    let zoom = crate::settings::zoom();
    let draw = |shown: Option<Shown>, opacity: f32, card_size: Size<f32>, cx: &App| {
        card(
            &state,
            key,
            card_size,
            sizing.margin(),
            shown,
            opacity,
            &full_screen,
            cx,
        )
        .into_any_element()
    };
    match entry {
        Entry::Failed(error) => failed(source, &error).into_any_element(),
        Entry::Ready { size, .. } => {
            let card_size = sizing.card(Some(size));
            let fitted = fit(size, card_size);
            let scale = window.scale_factor() * zoom * fitted * state.read(cx).zoom.scale();
            match Diagrams::raster(cx, diagram, scale, state.entity_id()) {
                Some(image) => draw(Some((image, size, fitted)), 1.0, card_size, cx),
                // The first frame after a theme change has the new diagram but not its raster yet.
                None => match stale(cx, source, diagram, sizing) {
                    Some(shown) => draw(Some(shown), tokens::fade::INACTIVE, card_size, cx),
                    None => draw(None, tokens::fade::INACTIVE, card_size, cx),
                },
            }
        }
        Entry::Pending => match stale(cx, source, diagram, sizing) {
            Some(shown) => {
                let card_size = sizing.card(Some(shown.1));
                draw(Some(shown), tokens::fade::INACTIVE, card_size, cx)
            }
            None => draw(None, 1.0, sizing.card(None), cx),
        },
    }
}

/// Another theme's raster of the diagram, fitted to the card, while this theme's renders.
fn stale(cx: &App, source: &str, current: Key, sizing: Sizing) -> Option<Shown> {
    let (size, image) = Diagrams::stale(cx, source, current)?;
    Some((image, size, fit(size, sizing.card(Some(size)))))
}

fn card(
    state: &Entity<CardState>,
    key: usize,
    card_size: Size<f32>,
    margin: f32,
    diagram: Option<Shown>,
    opacity: f32,
    full_screen: &FullScreen,
    cx: &App,
) -> Div {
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
    let (zoom, pan, dragging) = {
        let state = state.read(cx);
        (state.zoom, state.pan, state.dragging.is_some())
    };
    let geometry = diagram.as_ref().map(|(_, size, fitted)| Geometry {
        at_100: gpui::size(size.width * fitted, size.height * fitted),
        card: card_size,
    });
    let can_pan = geometry.is_some_and(|geometry| geometry.can_pan(zoom));
    let drawn = diagram.zip(geometry).map(|((image, ..), geometry)| {
        let size = geometry.drawn(zoom);
        let pan = clamp_pan(pan, size, card_size);
        let left = (card_size.width - size.width) / 2.0 + pan.x;
        let top = (card_size.height - size.height) / 2.0 + pan.y;
        div()
            .absolute()
            .size_full()
            .overflow_hidden()
            .opacity(opacity)
            .child(
                img(ImageSource::Render(image))
                    .debug_selector(|| "mermaid-image".into())
                    .absolute()
                    .left(z(left))
                    .top(z(top))
                    .w(z(size.width))
                    .h(z(size.height)),
            )
    });
    let held = state.clone();
    let moved = state.clone();
    let released = state.clone();
    let released_outside = state.clone();
    frame()
        .py_0()
        .my(z(margin))
        .relative()
        .h(z(card_size.height))
        .w_full()
        .overflow_hidden()
        .debug_selector(|| "mermaid-card".into())
        .cursor(match (dragging, can_pan) {
            (true, _) => CursorStyle::ClosedHand,
            (false, true) => CursorStyle::OpenHand,
            (false, false) => CursorStyle::Arrow,
        })
        // A press on the card must not reach the text view, which would start a selection.
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            cx.stop_propagation();
            held.update(cx, |state, cx| {
                state.dragging = Some(event.position);
                cx.notify();
            });
        })
        .on_mouse_move(move |event, _, cx| {
            if moved.read(cx).dragging.is_none() {
                return;
            }
            let Some(geometry) = geometry else { return };
            moved.update(cx, |state, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    state.drag_to(event.position, geometry);
                } else {
                    state.dragging = None;
                }
                cx.notify();
            });
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| end_drag(&released, cx))
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            end_drag(&released_outside, cx)
        })
        .child(grid)
        .children(drawn)
        .child(controls(state, key, zoom, geometry, full_screen))
}

/// Element ids are global, and a document holds several cards: a shared id would share the
/// buttons' press state across cards and swallow clicks.
fn element_id(name: &'static str, key: usize) -> ElementId {
    ElementId::NamedInteger(name.into(), key as u64)
}

/// Zoom out, the percent, zoom in and full screen. Zoom is live when there is a diagram to zoom
/// and fades at the ends of `STEPS`; full screen fades when there is no pane to show it in.
fn controls(
    state: &Entity<CardState>,
    key: usize,
    zoom: Zoom,
    geometry: Option<Geometry>,
    full_screen: &FullScreen,
) -> Div {
    let tip = |tip: &'static str| {
        move |_: &mut Window, cx: &mut App| cx.new(|_| ui::Tip(tip.into())).into()
    };
    let off = |button: Stateful<Div>| button.cursor_default().opacity(tokens::fade::DISABLED);
    let step = |id: &'static str, icon: Icon, label: &'static str, target: Option<Zoom>| {
        let button = ui::icon_button(element_id(id, key), icon, false)
            .debug_selector(move || id.into())
            .tooltip(tip(label));
        match (target, geometry) {
            (Some(target), Some(geometry)) => {
                let state = state.clone();
                button.on_click(move |_, _, cx| {
                    state.update(cx, |state, cx| {
                        state.set_zoom(target, geometry);
                        cx.notify();
                    })
                })
            }
            _ => off(button),
        }
    };
    let percent = div()
        .id(element_id("mermaid-zoom-percent", key))
        .debug_selector(|| "mermaid-zoom".into())
        .flex()
        .items_center()
        .justify_center()
        .h(z(24.0))
        .min_w(z(40.0))
        .px(z(4.0))
        .rounded(z(tokens::radius::MD))
        .text_size(z(tokens::text::CAPTION))
        .text_color(c("muted"))
        .tooltip(tip("Reset zoom"))
        .child(format!("{}%", zoom.percent()));
    let percent = match geometry {
        Some(_) => {
            let state = state.clone();
            percent
                .cursor_pointer()
                .hover(|s| s.bg(c("hover")))
                .on_click(move |_, _, cx| {
                    state.update(cx, |state, cx| {
                        state.reset();
                        cx.notify();
                    })
                })
        }
        None => percent.cursor_default().opacity(tokens::fade::DISABLED),
    };
    div()
        .absolute()
        .top(z(8.0))
        .right(z(8.0))
        .flex()
        .items_center()
        .gap(z(2.0))
        .p(z(2.0))
        .rounded(z(tokens::radius::LG))
        .border_1()
        .border_color(c("border"))
        .bg(c("chrome"))
        // A press on a control is not the start of a drag or of a text selection.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(step(
            "mermaid-zoom-out",
            Icon::Minus,
            "Zoom out",
            zoom.out(),
        ))
        .child(percent)
        .child(step("mermaid-zoom-in", Icon::Plus, "Zoom in", zoom.into()))
        .children(full_screen_button(key, full_screen))
}

fn full_screen_button(key: usize, full_screen: &FullScreen) -> Option<Stateful<Div>> {
    let tip = |tip: &'static str| {
        move |_: &mut Window, cx: &mut App| cx.new(|_| ui::Tip(tip.into())).into()
    };
    let id = element_id("mermaid-full-screen", key);
    let button = |icon: Icon| {
        ui::icon_button(id.clone(), icon, false).debug_selector(|| "mermaid-full-screen".into())
    };
    match full_screen {
        FullScreen::Unavailable => None,
        FullScreen::Enter(action) => {
            let action = action.clone();
            Some(
                button(Icon::Expand)
                    .tooltip(tip("Full screen"))
                    .on_click(move |_, window, cx| action(window, cx)),
            )
        }
        FullScreen::Exit(action) => {
            let action = action.clone();
            Some(
                button(Icon::Collapse)
                    .tooltip(tip("Exit full screen"))
                    .on_click(move |_, window, cx| action(window, cx)),
            )
        }
    }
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
                .text_size(z(tokens::text::DETAIL))
                .text_color(danger)
                .child(heading.to_owned()),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .py(z(8.0))
                .rounded(z(tokens::radius::LG))
                .overflow_hidden()
                .bg(c("code"))
                .text_color(c("code_foreground"))
                .font_family(mono())
                .text_size(z(tokens::text::BODY))
                .children(lines),
        )
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::prelude::*;
    use gpui::{
        Context, IntoElement, Modifiers, MouseButton, Render, TestAppContext, VisualTestContext,
        Window, div, point, px, size,
    };

    use super::{
        FullScreen, MAX_HEIGHT, MIN_HEIGHT, RenderError, STEPS, Sizing, Zoom, card_height,
        clamp_pan, failure_heading, fit, render, zoom_about_center,
    };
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

    #[test]
    fn zoom_walks_the_steps_and_stops_at_both_ends() {
        let start = Zoom::default();
        assert_eq!(start.percent(), 100);
        assert_eq!(start.into().map(Zoom::percent), Some(125));
        assert_eq!(start.out().map(Zoom::percent), Some(80));
        let mut least = start;
        while let Some(next) = least.out() {
            least = next;
        }
        assert_eq!((least.percent(), least.out()), (25, None));
        let mut greatest = start;
        while let Some(next) = greatest.into() {
            greatest = next;
        }
        assert_eq!((greatest.percent(), greatest.into()), (400, None));
        assert_eq!(STEPS.len(), 11);
        assert_eq!(
            Zoom::default().out().and_then(Zoom::out).map(Zoom::percent),
            Some(67)
        );
    }

    #[test]
    fn clamp_pan_keeps_the_edges_inside_and_centers_what_fits() {
        let card = size(400.0, 200.0);
        let pan = clamp_pan(point(500.0, -500.0), size(800.0, 600.0), card);
        assert_eq!((pan.x, pan.y), (200.0, -200.0));
        let pan = clamp_pan(point(30.0, 10.0), size(800.0, 600.0), card);
        assert_eq!((pan.x, pan.y), (30.0, 10.0));
        let pan = clamp_pan(point(30.0, 10.0), size(300.0, 100.0), card);
        assert_eq!(
            (pan.x, pan.y),
            (0.0, 0.0),
            "a diagram that fits is centered"
        );
        let pan = clamp_pan(point(90.0, 90.0), size(800.0, 100.0), card);
        assert_eq!((pan.x, pan.y), (90.0, 0.0), "each axis on its own");
    }

    #[test]
    fn zooming_keeps_the_cards_center_on_the_same_diagram_point() {
        let (pan, from, to) = (point(40.0, -20.0), 1.0, 2.0);
        let zoomed = zoom_about_center(pan, from, to);
        // The diagram point under the card center, in diagram px from the diagram's center.
        let under_center = |pan: gpui::Point<f32>, scale: f32| (-pan.x / scale, -pan.y / scale);
        assert_eq!(under_center(pan, from), under_center(zoomed, to));
        assert_eq!(
            zoom_about_center(point(0.0, 0.0), 1.0, 4.0),
            point(0.0, 0.0)
        );
    }

    struct Probe(&'static str, FullScreen);

    impl Render for Probe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(render(
                self.0,
                0,
                Sizing::Column(px(700.0)),
                self.1.clone(),
                window,
                cx,
            ))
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
        let (probe, cx) =
            cx.add_window_view(|_, _| Probe("flowchart LR\n  A-->B", FullScreen::Unavailable));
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

    fn centered(bounds: gpui::Bounds<gpui::Pixels>) -> gpui::Point<gpui::Pixels> {
        bounds.center()
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = centered(cx.debug_bounds(selector).expect(selector));
        cx.simulate_click(at, Modifiers::none());
        draw(cx);
    }

    fn ready_card(cx: &mut TestAppContext) -> &mut VisualTestContext {
        use super::super::testing;
        cx.update(ktrlr_shell::init);
        cx.update(|cx| testing::install(cx, |_| testing::tiny()));
        let (_, cx) =
            cx.add_window_view(|_, _| Probe("flowchart LR\n  A-->B", FullScreen::Unavailable));
        for _ in 0..3 {
            draw(cx);
            cx.run_until_parked();
        }
        cx
    }

    #[gpui::test]
    fn plus_zooms_the_diagram_and_the_percent_resets_it_without_moving_the_card(
        cx: &mut TestAppContext,
    ) {
        let cx = ready_card(cx);
        let card = cx.debug_bounds("mermaid-card").unwrap();
        click(cx, "mermaid-zoom-in");
        cx.run_until_parked();
        draw(cx);
        let image = cx.debug_bounds("mermaid-image").unwrap();
        assert_eq!(
            (image.size.width, image.size.height),
            (z(250.0), z(125.0)),
            "125%"
        );
        assert_eq!(
            cx.debug_bounds("mermaid-card").unwrap().size,
            card.size,
            "the card keeps its height"
        );
        click(cx, "mermaid-zoom");
        let image = cx.debug_bounds("mermaid-image").unwrap();
        assert_eq!(
            (image.size.width, image.size.height),
            (z(200.0), z(100.0)),
            "back to 100%"
        );
    }

    #[gpui::test]
    fn the_buttons_fade_at_the_ends_of_the_steps(cx: &mut TestAppContext) {
        let cx = ready_card(cx);
        for _ in 0..5 {
            click(cx, "mermaid-zoom-out");
        }
        let small = cx.debug_bounds("mermaid-image").unwrap();
        assert_eq!(small.size.width, z(50.0), "25%");
        click(cx, "mermaid-zoom-out");
        assert_eq!(
            cx.debug_bounds("mermaid-image").unwrap().size.width,
            z(50.0),
            "minus does nothing at 25%"
        );
        for _ in 0..10 {
            click(cx, "mermaid-zoom-in");
        }
        assert_eq!(
            cx.debug_bounds("mermaid-image").unwrap().size.width,
            z(800.0),
            "400%"
        );
        click(cx, "mermaid-zoom-in");
        assert_eq!(
            cx.debug_bounds("mermaid-image").unwrap().size.width,
            z(800.0),
            "plus does nothing at 400%"
        );
    }

    #[gpui::test]
    fn dragging_a_zoomed_card_pans_the_diagram_and_stops_at_its_edge(cx: &mut TestAppContext) {
        let cx = ready_card(cx);
        let centered_at_100 = cx.debug_bounds("mermaid-image").unwrap().origin;
        for _ in 0..5 {
            click(cx, "mermaid-zoom-in");
        }
        cx.run_until_parked();
        draw(cx);
        let before = cx.debug_bounds("mermaid-image").unwrap();
        assert_eq!(before.size.width, z(800.0));
        let card = cx.debug_bounds("mermaid-card").unwrap();
        let start = point(card.center().x, card.center().y + px(30.0));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            point(start.x - px(30.0), start.y - px(10.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        draw(cx);
        let moved = cx.debug_bounds("mermaid-image").unwrap();
        assert_eq!(moved.origin.x, before.origin.x - px(30.0));
        assert_eq!(moved.origin.y, before.origin.y - px(10.0));
        cx.simulate_mouse_move(
            point(start.x - px(900.0), start.y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::none());
        draw(cx);
        let edge = cx.debug_bounds("mermaid-image").unwrap();
        let reach = z((800.0 - f32::from(px(700.0)) / crate::settings::zoom()) / 2.0);
        assert_eq!(
            edge.origin.x,
            before.origin.x - reach,
            "the diagram's right edge stops at the card's"
        );

        cx.simulate_mouse_move(point(start.x, start.y), None, Modifiers::none());
        draw(cx);
        assert_eq!(
            cx.debug_bounds("mermaid-image").unwrap().origin,
            edge.origin,
            "no drag after the button is up"
        );
        click(cx, "mermaid-zoom");
        assert_eq!(
            cx.debug_bounds("mermaid-image").unwrap().origin,
            centered_at_100,
            "reset centers it"
        );
    }

    #[gpui::test]
    fn a_small_diagram_does_not_pan(cx: &mut TestAppContext) {
        let cx = ready_card(cx);
        let before = cx.debug_bounds("mermaid-image").unwrap();
        let start = cx.debug_bounds("mermaid-card").unwrap().center();
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            point(start.x - px(40.0), start.y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::none());
        draw(cx);
        assert_eq!(cx.debug_bounds("mermaid-image").unwrap(), before);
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
        let (_, cx) = cx.add_window_view(|_, _| {
            Probe("flowchart LR\n  A --> [oops\n  B", FullScreen::Unavailable)
        });
        draw(cx);
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("mermaid-card").is_none());
        assert!(
            cx.debug_bounds("mermaid-marked-line").is_some(),
            "line 2 is marked"
        );
    }

    fn counted(
        cx: &mut TestAppContext,
        full_screen: impl Fn(Rc<Cell<usize>>) -> FullScreen,
    ) -> (Rc<Cell<usize>>, &mut VisualTestContext) {
        use super::super::testing;
        cx.update(ktrlr_shell::init);
        cx.update(|cx| testing::install(cx, |_| testing::tiny()));
        let calls = Rc::new(Cell::new(0));
        let full = full_screen(calls.clone());
        let (_, cx) = cx.add_window_view(|_, _| Probe("flowchart LR\n  A-->B", full));
        for _ in 0..3 {
            draw(cx);
            cx.run_until_parked();
        }
        (calls, cx)
    }

    #[gpui::test]
    fn the_full_screen_button_runs_its_action_and_is_dead_without_one(cx: &mut TestAppContext) {
        let (calls, cx) = counted(cx, |calls| {
            FullScreen::Enter(Rc::new(move |_, _| calls.set(calls.get() + 1)))
        });
        click(cx, "mermaid-full-screen");
        assert_eq!(calls.get(), 1);

        let (calls, cx) = counted(cx, |calls| {
            FullScreen::Exit(Rc::new(move |_, _| calls.set(calls.get() + 10)))
        });
        click(cx, "mermaid-full-screen");
        assert_eq!(calls.get(), 10, "the exit control runs its own action");

        let (_, cx) = counted(cx, |_| FullScreen::Unavailable);
        assert!(
            cx.debug_bounds("mermaid-full-screen").is_none(),
            "no dead control where nothing can show it"
        );
    }

    #[test]
    fn a_fixed_card_is_the_size_it_is_given_and_a_column_card_follows_the_diagram() {
        let ui = crate::settings::zoom();
        let fixed = Sizing::Fixed(gpui::size(px(1000.0 * ui), px(600.0 * ui)));
        assert_eq!(fixed.card(Some(size(200.0, 100.0))), size(1000.0, 600.0));
        assert_eq!(fixed.card(None), size(1000.0, 600.0));
        assert_eq!(fixed.margin(), 0.0);
        let column = Sizing::Column(px(800.0 * ui));
        assert_eq!(column.card(Some(size(400.0, 200.0))), size(800.0, 248.0));
        assert_eq!(column.card(None), size(800.0, MIN_HEIGHT));
        assert!(
            (fit(size(2000.0, 1000.0), fixed.card(None)) - 0.476).abs() < 1e-3,
            "100% fits the overlay"
        );
    }
}
