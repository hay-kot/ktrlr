//! The chart card: a header, the plot drawn on gpui-base's plot primitives (or the same values as
//! a table), and a legend. Colours are theme tokens (`chart_1`..`chart_8`, `chart_grid`,
//! `chart_crosshair`); series colours follow a series' position in the fence, so hiding a series
//! never recolours the rest. Hover, hidden series, the table switch and the keyboard's crosshair
//! live in a keyed state per chart, so they survive the document re-rendering.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::plot::label::{Text, measure_text_width};
use gpui_base::plot::scale::{Scale as _, ScaleLinear};
use gpui_base::plot::shape::{Area, Line};
use gpui_base::plot::{Curve, Grid, PlotLabel};

use super::interact::{self, Move, Side};
use super::{Chart, Series, runs, scale};
use crate::markdown::fences::{Density, frame};
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, tokens};

const PLOT_HEIGHT: f32 = 220.0;
const COMPACT_PLOT_HEIGHT: f32 = 130.0;
/// About one y tick per this many pixels.
const Y_TICK_SPACING: f32 = 44.0;
/// About one x tick per this many pixels: room for "HH:MM" and a gap.
const X_TICK_SPACING: f32 = 84.0;
const LINE_WIDTH: f32 = 1.5;
const AREA_OPACITY: f32 = 0.14;
const DOT_RADIUS: f32 = 3.5;
const TOOLTIP_GAP: f32 = 12.0;
const TABLE_ROW: f32 = 22.0;
const TABLE_TIME_WIDTH: f32 = 104.0;

/// Where the last painted plot sits, which the pointer handlers read to turn a position into a value.
#[derive(Clone, Copy)]
struct Geometry {
    bounds: Bounds<Pixels>,
    plot: Bounds<Pixels>,
    t0: f64,
    t1: f64,
}

struct ChartState {
    /// The value the crosshair is on, from the pointer or the keyboard.
    index: Option<usize>,
    hidden: Vec<bool>,
    table: bool,
    /// The y range of the last frame with a visible series, kept while every series is hidden.
    last_range: Option<(f64, f64)>,
    focus: FocusHandle,
    geometry: Rc<Cell<Option<Geometry>>>,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Snapshot {
    pub index: Option<usize>,
    pub hidden: Vec<bool>,
    pub table: bool,
    pub swatches: Vec<Hsla>,
}

#[cfg(test)]
thread_local! {
    pub(super) static SNAPSHOT: std::cell::RefCell<Option<Snapshot>> = const { std::cell::RefCell::new(None) };
}

fn set_index(state: &Entity<ChartState>, index: Option<usize>, cx: &mut App) {
    state.update(cx, |s, cx| {
        if s.index != index {
            s.index = index;
            cx.notify();
        }
    });
}

pub fn render(chart: &Chart, key: usize, density: Density, window: &mut Window, cx: &mut App) -> AnyElement {
    let height = if density == Density::Compact { COMPACT_PLOT_HEIGHT } else { PLOT_HEIGHT };
    let state = window.use_keyed_state(SharedString::from(format!("fence-chart-{key}")), cx, |_, cx| ChartState {
        index: None,
        hidden: Vec::new(),
        table: false,
        last_range: None,
        focus: cx.focus_handle().tab_stop(true),
        geometry: Rc::default(),
    });
    let (index, hidden, table, focus, geometry) = {
        let s = state.read(cx);
        (s.index.filter(|i| *i < chart.times.len()), s.hidden.clone(), s.table, s.focus.clone(), s.geometry.clone())
    };
    let range = chart.visible_range(&hidden).or(state.read(cx).last_range);
    state.update(cx, |s, _| s.last_range = range);
    let colors: Vec<Hsla> = (1..=super::MAX_SERIES).map(|n| c(&format!("chart_{n}"))).collect();
    #[cfg(test)]
    SNAPSHOT.with(|snapshot| *snapshot.borrow_mut() = Some(Snapshot { index, hidden: hidden.clone(), table, swatches: colors[..chart.series.len()].to_vec() }));

    let chart = Rc::new(chart.clone());
    let body = if table { table_view(&chart, key, height) } else { plot_view(&chart, key, height, &state, index, &hidden, range, &colors, geometry) };
    frame()
        .id(SharedString::from(format!("fence-chart-{key}")))
        .debug_selector(|| "chart-card".into())
        .flex()
        .flex_col()
        .gap(z(8.0))
        .px(z(12.0))
        .py(z(10.0))
        .track_focus(&focus)
        // The reader has no Tab navigation between its blocks, so a click is what hands the chart the keys.
        .on_mouse_down(MouseButton::Left, {
            let focus = focus.clone();
            move |_, window, cx| window.focus(&focus, cx)
        })
        .focus_visible(|s| s.border_color(c("focus")))
        .on_key_down({
            let (state, count) = (state.clone(), chart.times.len());
            move |event, _, cx| {
                if event.keystroke.modifiers.modified() || state.read(cx).table {
                    return;
                }
                let movement = match event.keystroke.key.as_str() {
                    "left" => Move::Left,
                    "right" => Move::Right,
                    "home" => Move::First,
                    "end" => Move::Last,
                    "escape" if state.read(cx).index.is_some() => {
                        set_index(&state, None, cx);
                        cx.stop_propagation();
                        return;
                    }
                    _ => return,
                };
                let next = interact::step(state.read(cx).index.filter(|i| *i < count), movement, count);
                set_index(&state, next, cx);
                cx.stop_propagation();
            }
        })
        .child(header(&chart, key, table, &state))
        .child(body)
        .child(legend(&chart, key, &colors, &hidden, &state))
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn plot_view(
    chart: &Rc<Chart>,
    key: usize,
    height: f32,
    state: &Entity<ChartState>,
    index: Option<usize>,
    hidden: &[bool],
    range: Option<(f64, f64)>,
    colors: &[Hsla],
    geometry: Rc<Cell<Option<Geometry>>>,
) -> AnyElement {
    let plot = Plot { chart: chart.clone(), colors: colors.to_vec(), grid: c("chart_grid"), ink: c("dim"), hidden: hidden.to_vec(), range, index, geometry: geometry.clone() };
    let tooltip = index.zip(geometry.get()).map(|(i, g)| tooltip(chart, hidden, colors, i, g));
    div()
        .id(SharedString::from(format!("fence-chart-{key}-plot")))
        .debug_selector(|| "chart-plot".into())
        .relative()
        .w_full()
        .h(z(height))
        .on_mouse_move({
            let (state, geometry, times) = (state.clone(), geometry, chart.times.clone());
            move |event, _, cx| {
                let Some(g) = geometry.get() else { return };
                let x = (event.position.x - g.plot.origin.x).as_f32();
                set_index(&state, interact::nearest_index(&times, g.t0, g.t1, g.plot.size.width.as_f32(), x), cx);
            }
        })
        .on_hover({
            let state = state.clone();
            move |hovered, _, cx| {
                if !hovered {
                    set_index(&state, None, cx);
                }
            }
        })
        .child(canvas(|_, _, _| (), move |bounds, _, window, cx| plot.paint(bounds, window, cx)).size_full())
        .children(tooltip)
        .into_any_element()
}

/// The tooltip beside the crosshair, on the side with more room and never wider than that room, so it stays in the card.
fn tooltip(chart: &Chart, hidden: &[bool], colors: &[Hsla], index: usize, g: Geometry) -> Div {
    let offset = crate::ui::time::local_offset_now() as f64;
    let width = g.bounds.size.width.as_f32();
    let at = (g.plot.origin.x - g.bounds.origin.x).as_f32() + crosshair_x(chart, index, &g);
    let gap = z(TOOLTIP_GAP).as_f32();
    let (side, room) = match interact::tooltip_side(at, width) {
        side @ Side::Right => (side, width - at - gap),
        side @ Side::Left => (side, at - gap),
    };
    let rows = chart.series.iter().enumerate().filter(|(i, _)| !hidden.get(*i).copied().unwrap_or(false)).map(|(i, series)| {
        let value = series.values[index].map_or_else(|| "-".to_owned(), |v| chart.unit.format_value(v));
        div()
            .flex()
            .items_center()
            .gap(z(6.0))
            .child(div().flex_none().w(z(10.0)).h(z(3.0)).rounded(z(tokens::radius::SM / 2.0)).bg(colors[i]))
            .child(div().flex_none().text_color(c("foreground")).child(value))
            .child(div().min_w_0().truncate().text_color(c("dim")).child(series.name.clone()))
    });
    div()
        .debug_selector(move || format!("chart-tooltip-{index}"))
        .absolute()
        .top(z(2.0))
        .map(|d| match side {
            Side::Right => d.left(px(at + gap)),
            Side::Left => d.right(px(width - at + gap)),
        })
        .max_w(px(room.max(0.0)))
        .max_h(g.bounds.size.height)
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(z(2.0))
        .px(z(8.0))
        .py(z(5.0))
        .rounded(z(tokens::radius::MD))
        .border_1()
        .border_color(c("border"))
        .bg(c("popover"))
        .text_size(z(tokens::text::CAPTION))
        .child(div().text_color(c("dim")).child(scale::stamp(chart.times[index], offset)))
        .children(rows)
}

/// The crosshair's x in the plot, from the plot's left edge.
fn crosshair_x(chart: &Chart, index: usize, g: &Geometry) -> f32 {
    let span = g.t1 - g.t0;
    (((chart.times[index] - g.t0) / span) as f32) * g.plot.size.width.as_f32()
}

fn header(chart: &Chart, key: usize, table: bool, state: &Entity<ChartState>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(z(8.0))
        .child(div().min_w_0().truncate().text_size(z(tokens::text::BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(chart.title.clone()))
        .when_some(chart.unit.label().map(str::to_owned), |d, unit| d.child(caption(unit)))
        .when_some(chart.as_of.clone(), |d, as_of| d.child(caption(as_of)))
        .child(div().flex_1())
        .child(table_button(key, table, state))
        .children(chart.links.iter().enumerate().map(|(i, link)| link_button(key, i, &link.label, &link.url)))
}

fn caption(text: String) -> Div {
    div().flex_none().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(text)
}

fn header_button(id: String, selector: String) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .debug_selector(move || selector.clone())
        .flex()
        .flex_none()
        .items_center()
        .gap(z(4.0))
        .h(z(22.0))
        .px(z(8.0))
        .rounded(z(tokens::radius::MD))
        .border_1()
        .border_color(c("border"))
        .text_size(z(tokens::text::CAPTION))
        .text_color(c("muted"))
        .cursor_pointer()
        .hover(|s| s.bg(c("hover")).text_color(c("foreground")))
}

fn table_button(key: usize, table: bool, state: &Entity<ChartState>) -> Stateful<Div> {
    let state = state.clone();
    let (label, tip) = if table { ("Chart", "Show the chart") } else { ("Table", "Show the values as a table") };
    header_button(format!("fence-chart-{key}-table"), "chart-table-toggle".into())
        .tooltip(ui::tip(tip))
        .on_click(move |_, _, cx| {
            state.update(cx, |s, cx| {
                s.table = !s.table;
                s.index = None;
                cx.notify();
            });
        })
        .child(label)
}

/// Opens `url` in the system browser, as a forge card does. The parser keeps only http and https.
fn link_button(key: usize, index: usize, label: &str, url: &str) -> Stateful<Div> {
    let open = url.to_owned();
    header_button(format!("fence-chart-{key}-link-{index}"), format!("chart-link-{index}"))
        .tooltip(ui::tip(url.to_owned()))
        .on_click(move |_, _, cx| cx.open_url(&open))
        .child(label.to_owned())
        .child(ui::icon(Icon::ExternalLink, 11.0, c("dim")))
}

fn legend(chart: &Chart, key: usize, colors: &[Hsla], hidden: &[bool], state: &Entity<ChartState>) -> Div {
    let count = chart.series.len();
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(z(8.0))
        .gap_y(z(2.0))
        .children(chart.series.iter().zip(colors).enumerate().map(|(i, (series, color))| {
            let off = hidden.get(i).copied().unwrap_or(false);
            let state = state.clone();
            div()
                .id(SharedString::from(format!("fence-chart-{key}-legend-{i}")))
                .debug_selector(move || format!("chart-legend-{i}"))
                .flex()
                .flex_none()
                .items_center()
                .gap(z(6.0))
                .px(z(4.0))
                .rounded(z(tokens::radius::SM))
                .cursor_pointer()
                .hover(|s| s.bg(c("hover")))
                .when(off, |d| d.opacity(tokens::fade::INACTIVE))
                .on_click(move |event, _, cx| {
                    let alt = event.modifiers().alt;
                    state.update(cx, |s, cx| {
                        interact::click_legend(&mut s.hidden, count, i, alt);
                        cx.notify();
                    });
                })
                .child(div().flex_none().size(z(8.0)).rounded(z(tokens::radius::SM / 2.0)).bg(*color))
                .child(div().text_size(z(tokens::text::CAPTION)).text_color(c("muted")).when(off, |d| d.line_through()).child(series.name.clone()))
        }))
        .when(!chart.folded.is_empty(), |d| d.child(caption(format!("{} more series", chart.folded.len()))))
}

/// The table's header cells: the time, then every series, the folded ones too.
fn table_header(chart: &Chart) -> Vec<String> {
    std::iter::once("Time".to_owned()).chain(chart.series.iter().chain(&chart.folded).map(|s| s.name.clone())).collect()
}

/// One table row: the time, then each series' value in the unit, `-` for a gap.
fn table_row(chart: &Chart, index: usize, offset: f64) -> Vec<String> {
    std::iter::once(scale::stamp(chart.times[index], offset))
        .chain(chart.series.iter().chain(&chart.folded).map(|s| s.values[index].map_or_else(|| "-".to_owned(), |v| chart.unit.format_value(v))))
        .collect()
}

/// The values as a table in the plot's own height, so toggling does not move the card. Rows scroll inside it. Many series
/// share the width and cut their text, rather than scroll sideways.
fn table_view(chart: &Rc<Chart>, key: usize, height: f32) -> AnyElement {
    let offset = crate::ui::time::local_offset_now() as f64;
    let cell = |first: bool, ink: Hsla| {
        let d = div().min_w_0().truncate().text_color(ink);
        if first { d.flex_none().w(z(TABLE_TIME_WIDTH)) } else { d.flex_1().text_right() }
    };
    let head = div()
        .flex()
        .gap(z(10.0))
        .h(z(TABLE_ROW))
        .items_center()
        .border_b_1()
        .border_color(c("border"))
        .children(table_header(chart).into_iter().enumerate().map(|(col, name)| cell(col == 0, c("dim")).child(name)));
    let rows = Rc::clone(chart);
    let list = uniform_list(SharedString::from(format!("fence-chart-{key}-rows")), chart.times.len(), move |range, _, _| {
        range
            .map(|row| {
                div().flex().gap(z(10.0)).h(z(TABLE_ROW)).items_center().children(table_row(&rows, row, offset).into_iter().enumerate().map(|(col, text)| {
                    let ink = if col == 0 { c("dim") } else { c("foreground") };
                    cell(col == 0, ink).debug_selector(move || format!("chart-cell-{row}-{col}")).child(text)
                }))
            })
            .collect::<Vec<_>>()
    })
    .flex_1()
    .min_h_0();
    div()
        .id(SharedString::from(format!("fence-chart-{key}-table-view")))
        .debug_selector(|| "chart-table".into())
        .flex()
        .flex_col()
        .w_full()
        .h(z(height))
        .text_size(z(tokens::text::DETAIL))
        .child(head)
        .child(list)
        .into_any_element()
}

struct Plot {
    chart: Rc<Chart>,
    colors: Vec<Hsla>,
    grid: Hsla,
    ink: Hsla,
    hidden: Vec<bool>,
    range: Option<(f64, f64)>,
    index: Option<usize>,
    geometry: Rc<Cell<Option<Geometry>>>,
}

type Point2 = (f32, f32);

impl Plot {
    fn shown(&self) -> impl Iterator<Item = (usize, &Series, Hsla)> {
        self.chart.series.iter().enumerate().filter(|(i, _)| !self.hidden.get(*i).copied().unwrap_or(false)).map(|(i, s)| (i, s, self.colors[i]))
    }

    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        self.geometry.set(None);
        let font = z(tokens::text::CAPTION);
        let Some((lo, hi)) = self.range else { return };
        let y_target = (bounds.size.height.as_f32() / z(Y_TICK_SPACING).as_f32()).round().max(2.0) as usize;
        let y_axis = scale::y_axis(lo, hi, self.chart.area, y_target);
        let y_labels: Vec<SharedString> = y_axis.ticks.iter().map(|t| SharedString::from(self.chart.unit.format(*t, y_axis.step))).collect();
        let widest = y_labels.iter().map(|label| measure_text_width(label, font, window)).fold(0.0, f32::max);
        let gap = z(6.0).as_f32();
        let left = widest + gap * 2.0;
        let top = font.as_f32() / 2.0 + 2.0;
        let right = z(10.0).as_f32();
        let bottom = font.as_f32() + z(10.0).as_f32();
        let plot_width = bounds.size.width.as_f32() - left - right;
        let plot_height = bounds.size.height.as_f32() - top - bottom;
        if plot_width < 20.0 || plot_height < 20.0 {
            return;
        }
        let plot = Bounds::new(point(bounds.origin.x + px(left), bounds.origin.y + px(top)), size(px(plot_width), px(plot_height)));

        let (first, last) = (self.chart.times[0], self.chart.times[self.chart.times.len() - 1]);
        // One value has no span: centre it in a minute.
        let (t0, t1) = if last > first { (first, last) } else { (first - 30.0, first + 30.0) };
        let x = ScaleLinear::new([t0, t1], [0.0, plot_width]);
        let y = ScaleLinear::new([y_axis.min(), y_axis.max()], [plot_height, 0.0]);

        let y_ticks: Vec<f32> = y_axis.ticks.iter().filter_map(|t| y.tick(t)).collect();
        Grid::new().y(y_ticks.iter().copied().map(px)).stroke(self.grid).paint(&plot, window);

        let mut labels: Vec<Text> = Vec::new();
        for (label, at) in y_labels.iter().zip(&y_ticks) {
            labels.push(Text::new(label.clone(), point(px(left - gap), px(top + at - font.as_f32() * 0.6)), self.ink).font_size(font).align(TextAlign::Right));
        }
        let x_target = (plot_width / z(X_TICK_SPACING).as_f32()).floor().max(1.0) as usize;
        let offset = crate::ui::time::local_offset_now() as f64;
        let (ticks, interval) = scale::time_ticks(t0, t1, x_target, offset);
        for tick in ticks {
            let Some(at) = x.tick(&tick) else { continue };
            let label = SharedString::from(scale::time_label(tick, interval, offset));
            let half = measure_text_width(&label, font, window) / 2.0;
            if at - half < -left + gap || at + half > plot_width + right {
                continue;
            }
            labels.push(Text::new(label, point(px(left + at), px(top + plot_height + z(6.0).as_f32())), self.ink).font_size(font).align(TextAlign::Center));
        }
        PlotLabel::new(labels).paint(&bounds, window, cx);

        self.geometry.set(Some(Geometry { bounds, plot, t0, t1 }));

        if self.chart.area {
            for (_, series, color) in self.shown() {
                for run in runs(&series.values) {
                    let area =
                        Area::new().data(self.points(series, &run, &x, &y)).x(|p: &Point2| Some(p.0)).y0(plot_height).y1(|p: &Point2| Some(p.1)).fill(color.opacity(AREA_OPACITY)).curve(Curve::Linear);
                    area.paint(&plot, window);
                }
            }
        }
        for (_, series, color) in self.shown() {
            for run in runs(&series.values) {
                let line = Line::new().data(self.points(series, &run, &x, &y)).x(|p: &Point2| Some(p.0)).y(|p: &Point2| Some(p.1)).stroke(color).stroke_width(px(LINE_WIDTH)).curve(Curve::Linear);
                // A lone value between gaps has no segment to draw, so it is a dot.
                let line = if run.len() == 1 { line.dot().dot_size(px(4.0)).dot_fill(color) } else { line };
                line.paint(&plot, window);
            }
        }
        if let Some(index) = self.index {
            let at = plot.origin.x + px(x.tick(&self.chart.times[index]).unwrap_or(0.0));
            window.paint_quad(fill(Bounds::new(point(at, plot.origin.y), size(px(1.0), plot.size.height)), c("chart_crosshair")));
            let radius = z(DOT_RADIUS);
            for (_, series, color) in self.shown() {
                let Some(value_y) = series.values[index].and_then(|v| y.tick(&v)) else { continue };
                let centre = point(at, plot.origin.y + px(value_y));
                let dot = Bounds::new(point(centre.x - radius, centre.y - radius), size(radius * 2.0, radius * 2.0));
                window.paint_quad(quad(dot, radius, color, z(1.5), c("chrome"), BorderStyle::Solid));
            }
        }
    }

    fn points(&self, series: &Series, run: &[usize], x: &ScaleLinear<f64>, y: &ScaleLinear<f64>) -> Vec<Point2> {
        run.iter().filter_map(|i| Some((x.tick(&self.chart.times[*i])?, y.tick(&series.values[*i]?)?))).collect()
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, Bounds, Context, Entity, IntoElement, Modifiers, ParentElement as _, Pixels, Render, Styled as _, TestAppContext, Window, div, point, px};
    use gpui_base::{TextView, TextViewState};

    use super::{SNAPSHOT, Snapshot, table_header, table_row};

    use crate::markdown::fences::{self, Density};
    use crate::markdown::mermaid::card::ColumnWidth;

    struct Root {
        view: Entity<TextViewState>,
        density: Density,
    }

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let extensions = fences::extensions(ColumnWidth::default(), None, self.density);
            div().w(px(640.)).h(px(900.)).text_size(px(14.)).child(TextView::new(&self.view).markdown_extensions(extensions))
        }
    }

    fn open<'a>(source: &str, density: Density, cx: &'a mut TestAppContext) -> &'a mut gpui::VisualTestContext {
        cx.update(gpui_base::init);
        let (_, cx) = cx.add_window_view(|_, cx| Root { view: cx.new(|cx| TextViewState::markdown(source, cx)), density });
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        cx
    }

    const BODY: &str = "title: Rate\nstart: 1796744400\nstep: 60\nfill: area\nseries:\n  - name: a\n    values: [1, 2, null, 4]\n  - name: b\n    values: [3, 1, 2, 5]\nlinks:\n  - label: Grafana\n    url: https://example.grafana.net/d/abc\n";

    #[gpui::test]
    fn a_valid_chart_draws_a_card_and_its_link_opens_the_url(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{BODY}```\n"), Density::Full, cx);
        assert!(cx.debug_bounds("chart-card").is_some(), "the chart draws as a card");
        assert!(cx.debug_bounds("fence-invalid").is_none());
        let link = cx.debug_bounds("chart-link-0").expect("the link has a button");
        cx.simulate_click(link.center(), Modifiers::none());
        assert_eq!(cx.opened_url().as_deref(), Some("https://example.grafana.net/d/abc"));
    }

    fn settle(cx: &mut gpui::VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    fn snapshot() -> Snapshot {
        SNAPSHOT.with(|s| s.borrow().clone()).expect("the chart rendered")
    }

    fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
        inner.left() >= outer.left() && inner.right() <= outer.right() && inner.top() >= outer.top() && inner.bottom() <= outer.bottom()
    }

    #[gpui::test]
    fn hovering_the_plot_shows_one_tooltip_at_the_nearest_index_on_the_roomier_side(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{BODY}```\n"), Density::Full, cx);
        let plot = cx.debug_bounds("chart-plot").expect("the plot");
        let card = cx.debug_bounds("chart-card").expect("the card");
        assert!(cx.debug_bounds("chart-tooltip-0").is_none(), "no tooltip without the pointer");

        cx.simulate_mouse_move(point(plot.right() - px(11.0), plot.center().y), None, Modifiers::none());
        settle(cx);
        let tooltip = cx.debug_bounds("chart-tooltip-3").expect("the pointer at the right end is on the last value");
        assert_eq!(snapshot().index, Some(3));
        assert!(tooltip.right() < plot.right() - px(11.0), "the tooltip sits left of a crosshair at the right end: {tooltip:?}");
        assert!(inside(tooltip, card), "{tooltip:?} in {card:?}");

        cx.simulate_mouse_move(point(plot.left() + px(60.0), plot.center().y), None, Modifiers::none());
        settle(cx);
        assert_eq!(snapshot().index, Some(0), "near the left edge is the first value");
        let tooltip = cx.debug_bounds("chart-tooltip-0").expect("a tooltip at the first value");
        assert!(tooltip.left() > plot.left() && tooltip.center().x < plot.center().x, "the tooltip sits right of a crosshair at the left end: {tooltip:?}");

        cx.simulate_mouse_move(point(card.right() + px(30.0), card.top() - px(30.0)), None, Modifiers::none());
        settle(cx);
        assert_eq!(snapshot().index, None, "leaving the plot clears the hover");
        assert!(cx.debug_bounds("chart-tooltip-0").is_none());
    }

    #[gpui::test]
    fn hovering_does_not_move_the_card(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{BODY}```\n"), Density::Full, cx);
        let before = cx.debug_bounds("chart-card").expect("card");
        let plot = cx.debug_bounds("chart-plot").expect("the plot");
        cx.simulate_mouse_move(plot.center(), None, Modifiers::none());
        settle(cx);
        assert_eq!(cx.debug_bounds("chart-card"), Some(before));
    }

    #[gpui::test]
    fn a_legend_click_hides_a_series_and_the_rest_keep_their_colours(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{BODY}```\n"), Density::Full, cx);
        let colours = snapshot().swatches;
        assert_eq!(colours, [crate::settings::color("chart_1"), crate::settings::color("chart_2")]);
        let first = cx.debug_bounds("chart-legend-0").expect("legend entry");
        cx.simulate_click(first.center(), Modifiers::none());
        settle(cx);
        assert_eq!(snapshot().hidden, [true, false]);
        assert_eq!(snapshot().swatches, colours, "a hidden series keeps its colour and the others do not shift");
        assert!(cx.debug_bounds("chart-legend-0").is_some(), "the entry stays");
        let first = cx.debug_bounds("chart-legend-0").expect("legend entry");
        cx.simulate_click(first.center(), Modifiers::none());
        settle(cx);
        assert_eq!(snapshot().hidden, [false, false]);
    }

    #[gpui::test]
    fn alt_click_solos_a_series_and_alt_click_again_shows_all(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{BODY}```\n"), Density::Full, cx);
        let second = cx.debug_bounds("chart-legend-1").expect("legend entry");
        cx.simulate_click(second.center(), Modifiers::alt());
        settle(cx);
        assert_eq!(snapshot().hidden, [true, false]);
        cx.simulate_click(second.center(), Modifiers::alt());
        settle(cx);
        assert_eq!(snapshot().hidden, [false, false]);
    }

    #[gpui::test]
    fn the_keyboard_moves_the_crosshair_and_clamps_at_the_ends(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{BODY}```\n"), Density::Full, cx);
        let card = cx.debug_bounds("chart-card").expect("the card");
        cx.simulate_click(card.origin + point(px(24.0), px(16.0)), Modifiers::none());
        settle(cx);
        assert_eq!(snapshot().index, None, "a click on the title focuses the chart and shows no crosshair");
        for (keys, expected) in [("left", Some(3)), ("left", Some(2)), ("home", Some(0)), ("left", Some(0)), ("right", Some(1)), ("end", Some(3)), ("right", Some(3)), ("escape", None)] {
            cx.simulate_keystrokes(keys);
            settle(cx);
            assert_eq!(snapshot().index, expected, "after {keys}");
        }
        cx.simulate_keystrokes("right");
        settle(cx);
        assert!(cx.debug_bounds("chart-tooltip-0").is_some(), "a key-placed crosshair shows its tooltip");
    }

    #[gpui::test]
    fn the_table_lists_every_value_in_the_same_card_height(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{BODY}```\n"), Density::Full, cx);
        let before = cx.debug_bounds("chart-card").expect("card").size.height;
        let toggle = cx.debug_bounds("chart-table-toggle").expect("the table button");
        cx.simulate_click(toggle.center(), Modifiers::none());
        settle(cx);
        assert!(snapshot().table);
        assert!(cx.debug_bounds("chart-plot").is_none() && cx.debug_bounds("chart-table").is_some());
        for row in 0..4 {
            for col in 0..3 {
                let cell: &'static str = Box::leak(format!("chart-cell-{row}-{col}").into_boxed_str());
                assert!(cx.debug_bounds(cell).is_some(), "cell {row},{col}");
            }
        }
        assert_eq!(cx.debug_bounds("chart-card").expect("card").size.height, before, "the card keeps its height");
        let toggle = cx.debug_bounds("chart-table-toggle").expect("the chart button");
        cx.simulate_click(toggle.center(), Modifiers::none());
        settle(cx);
        assert!(cx.debug_bounds("chart-plot").is_some());
    }

    #[gpui::test]
    fn a_compact_chart_takes_hover_and_legend_clicks(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{BODY}```\n"), Density::Compact, cx);
        let plot = cx.debug_bounds("chart-plot").expect("the plot");
        cx.simulate_mouse_move(point(plot.right() - px(11.0), plot.center().y), None, Modifiers::none());
        settle(cx);
        assert_eq!(snapshot().index, Some(3));
        let first = cx.debug_bounds("chart-legend-0").expect("legend entry");
        cx.simulate_click(first.center(), Modifiers::none());
        settle(cx);
        assert_eq!(snapshot().hidden, [true, false]);
    }

    #[test]
    fn the_table_has_a_column_per_series_including_the_folded_ones() {
        let series: String = (0..10).map(|i| format!("  - name: s{i}\n    values: [{i}, null]\n")).collect();
        let chart = super::super::parse(&format!("title: T\nunit: ms\nstart: 0\nstep: 60\nseries:\n{series}")).unwrap();
        let header = table_header(&chart);
        assert_eq!((header.len(), header[0].as_str(), header[10].as_str()), (11, "Time", "s9"));
        assert_eq!(table_row(&chart, 0, 0.0), ["Jan 1 00:00:00", "0 ms", "1 ms", "2 ms", "3 ms", "4 ms", "5 ms", "6 ms", "7 ms", "8 ms", "9 ms"]);
        assert!(table_row(&chart, 1, 0.0)[1..].iter().all(|cell| cell == "-"), "a gap is a dash, not blank");
    }

    #[gpui::test]
    fn a_compact_chart_is_shorter_than_a_full_one(cx: &mut TestAppContext) {
        let source = format!("```ktrlr-chart\n{BODY}```\n");
        let full = open(&source, Density::Full, cx).debug_bounds("chart-card").expect("full card").size.height;
        let compact = open(&source, Density::Compact, cx).debug_bounds("chart-card").expect("compact card").size.height;
        assert!(compact < full, "{compact:?} < {full:?}");
    }

    #[gpui::test]
    fn a_bad_body_shows_its_error_above_the_source_and_no_chart(cx: &mut TestAppContext) {
        let cx = open("```ktrlr-chart\ntitle: Rate\nstart: 0\nstep: 0\nseries:\n  - name: a\n    values: [1]\n```\n", Density::Full, cx);
        assert!(cx.debug_bounds("fence-invalid").is_some());
        assert!(cx.debug_bounds("chart-card").is_none());
    }

    #[gpui::test]
    fn a_non_web_link_makes_a_bad_body_with_no_button(cx: &mut TestAppContext) {
        let body = BODY.replace("https://example.grafana.net/d/abc", "file:///etc/passwd");
        let cx = open(&format!("```ktrlr-chart\n{body}```\n"), Density::Full, cx);
        assert!(cx.debug_bounds("fence-invalid").is_some());
        assert!(cx.debug_bounds("chart-link-0").is_none());
    }
}
