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
use super::{Chart, Kind, Series, bands, runs, scale};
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

pub struct ChartState {
    /// The value the crosshair is on, from the pointer or the keyboard.
    index: Option<usize>,
    hidden: Vec<bool>,
    table: bool,
    /// The y range of the last frame with a visible series, kept while every series is hidden.
    last_range: Option<(f64, f64)>,
    /// The time window shown, when zoomed in; `None` shows every value.
    view: Option<(f64, f64)>,
    /// A drag in progress across the plot: where it started and where the pointer is now.
    drag: Option<(Pixels, Pixels)>,
    pub(super) focus: FocusHandle,
    geometry: Rc<Cell<Option<Geometry>>>,
    bands: Rc<Cell<Option<bands::Geometry>>>,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Snapshot {
    pub index: Option<usize>,
    pub hidden: Vec<bool>,
    pub table: bool,
    pub swatches: Vec<Hsla>,
    pub view: Option<(f64, f64)>,
}

#[cfg(test)]
thread_local! {
    pub(super) static SNAPSHOT: std::cell::RefCell<Option<Snapshot>> = const { std::cell::RefCell::new(None) };
}

/// The value range widened to every threshold, so a limit the data has not reached stays in view.
fn with_thresholds(chart: &Chart, range: (f64, f64)) -> (f64, f64) {
    chart.thresholds.iter().fold(range, |(lo, hi), t| (lo.min(t.value), hi.max(t.value)))
}

fn set_view(state: &Entity<ChartState>, view: Option<(f64, f64)>, cx: &mut App) {
    state.update(cx, |s, cx| {
        s.view = view;
        s.drag = None;
        cx.notify();
    });
}

/// The time span every value covers. One value has no span, so it is centred in a minute.
fn full_span(chart: &Chart) -> (f64, f64) {
    let (first, last) = (chart.times[0], chart.times[chart.times.len() - 1]);
    if last > first { (first, last) } else { (first - 30.0, first + 30.0) }
}

/// What a frame of the plot shows, read from the chart's state.
struct Shown<'a> {
    index: Option<usize>,
    hidden: &'a [bool],
    range: Option<(f64, f64)>,
    /// The time window drawn: the zoom, or every value.
    view: (f64, f64),
    full: (f64, f64),
    drag: Option<(Pixels, Pixels)>,
}

pub(super) fn set_index(state: &Entity<ChartState>, index: Option<usize>, cx: &mut App) {
    state.update(cx, |s, cx| {
        if s.index != index {
            s.index = index;
            cx.notify();
        }
    });
}

pub fn render(chart: &Chart, key: usize, density: Density, machine: Option<&str>, window: &mut Window, cx: &mut App) -> AnyElement {
    if chart.kind == Kind::Stat {
        return super::stat::render(chart, key, density, machine);
    }
    let height = bands::height(chart, if density == Density::Compact { COMPACT_PLOT_HEIGHT } else { PLOT_HEIGHT });
    let state = window.use_keyed_state(SharedString::from(format!("fence-chart-{key}")), cx, |_, cx| ChartState {
        index: None,
        hidden: Vec::new(),
        table: false,
        last_range: None,
        view: None,
        drag: None,
        focus: cx.focus_handle().tab_stop(true),
        geometry: Rc::default(),
        bands: Rc::default(),
    });
    let banded = chart.kind.banded();
    let full = if banded { (0.0, chart.len() as f64 - 1.0) } else { full_span(chart) };
    let (index, hidden, table, focus, geometry, view, drag) = {
        let s = state.read(cx);
        (s.index.filter(|i| *i < chart.len()), s.hidden.clone(), s.table, s.focus.clone(), s.geometry.clone(), s.view, s.drag)
    };
    let window_span = view.unwrap_or(full);
    let near = interact::indices_near(&chart.times, window_span.0, window_span.1);
    let range = near.and_then(|near| chart.visible_range(&hidden, near)).map(|range| with_thresholds(chart, range)).or(state.read(cx).last_range);
    state.update(cx, |s, _| s.last_range = range);
    let colors: Vec<Hsla> = (1..=super::MAX_SERIES).map(|n| c(&format!("chart_{n}"))).collect();
    #[cfg(test)]
    SNAPSHOT.with(|snapshot| *snapshot.borrow_mut() = Some(Snapshot { index, hidden: hidden.clone(), table, swatches: colors[..chart.series.len()].to_vec(), view }));

    let chart = Rc::new(chart.clone());
    let shown = Shown { index, hidden: &hidden, range, view: window_span, full, drag };
    let body = if table {
        table_view(&chart, key, height)
    } else if banded {
        let geometry = state.read(cx).bands.clone();
        bands::plot_view(&chart, key, height, &state, (index, &hidden), &colors, geometry)
    } else {
        plot_view(&chart, key, height, &state, shown, &colors, geometry)
    };
    let horizontal = matches!(chart.kind, Kind::Bar { horizontal: true, .. });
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
            let (state, times, len) = (state.clone(), chart.times.clone(), chart.len());
            move |event, _, cx| {
                if event.keystroke.modifiers.modified() || state.read(cx).table {
                    return;
                }
                let movement = match event.keystroke.key.as_str() {
                    "left" => Move::Left,
                    "right" => Move::Right,
                    "up" if horizontal => Move::Left,
                    "down" if horizontal => Move::Right,
                    "home" => Move::First,
                    "end" => Move::Last,
                    "escape" if state.read(cx).index.is_some() => {
                        set_index(&state, None, cx);
                        cx.stop_propagation();
                        return;
                    }
                    "escape" if state.read(cx).view.is_some() => {
                        set_view(&state, None, cx);
                        cx.stop_propagation();
                        return;
                    }
                    _ => return,
                };
                let (t0, t1) = state.read(cx).view.unwrap_or(full);
                let shown = if banded { 0..=len - 1 } else { interact::indices_inside(&times, t0, t1) };
                let next = interact::step(state.read(cx).index, movement, shown);
                set_index(&state, next, cx);
                cx.stop_propagation();
            }
        })
        .child(header(&chart, key, table, view.is_some(), machine, &state))
        .child(body)
        // One series on a band axis needs no legend: the title and the axis name it.
        .when(!(banded && chart.series.len() == 1 && chart.folded.is_empty()), |d| d.child(legend(&chart, key, &colors, &hidden, &state)))
        .into_any_element()
}

fn plot_view(chart: &Rc<Chart>, key: usize, height: f32, state: &Entity<ChartState>, shown: Shown, colors: &[Hsla], geometry: Rc<Cell<Option<Geometry>>>) -> AnyElement {
    let band = shown.drag.and_then(|(from, to)| {
        let g = geometry.get()?;
        let (lo, hi) = if from <= to { (from, to) } else { (to, from) };
        let left = lo.max(g.plot.left()) - g.plot.left();
        let right = hi.min(g.plot.right()) - g.plot.left();
        ((right - left).as_f32() >= interact::MIN_DRAG).then_some((left.as_f32(), right.as_f32()))
    });
    let plot = Plot {
        chart: chart.clone(),
        colors: colors.to_vec(),
        grid: c("chart_grid"),
        ink: c("dim"),
        hidden: shown.hidden.to_vec(),
        range: shown.range,
        index: shown.index,
        view: shown.view,
        band,
        geometry: geometry.clone(),
    };
    let tooltip = shown.index.filter(|_| band.is_none()).zip(geometry.get()).map(|(i, g)| tooltip(chart, shown.hidden, colors, i, g));
    let (full, least) = (shown.full, least_zoom(chart));
    div()
        .id(SharedString::from(format!("fence-chart-{key}-plot")))
        .debug_selector(|| "chart-plot".into())
        .relative()
        .w_full()
        .h(z(height))
        .on_mouse_down(MouseButton::Left, {
            let state = state.clone();
            move |event, window, cx| {
                let focus = state.read(cx).focus.clone();
                window.focus(&focus, cx);
                // The reader would start a text selection under a drag; the plot keeps the drag for zooming.
                cx.stop_propagation();
                if event.click_count >= 2 {
                    set_view(&state, None, cx);
                    return;
                }
                state.update(cx, |s, cx| {
                    s.drag = Some((event.position.x, event.position.x));
                    cx.notify();
                });
            }
        })
        .on_mouse_move({
            let (state, geometry, times) = (state.clone(), geometry.clone(), chart.times.clone());
            move |event, _, cx| {
                let Some(g) = geometry.get() else { return };
                if event.pressed_button == Some(MouseButton::Left) && state.read(cx).drag.is_some() {
                    state.update(cx, |s, cx| {
                        if let Some((from, _)) = s.drag {
                            s.drag = Some((from, event.position.x));
                            cx.notify();
                        }
                    });
                }
                let x = (event.position.x - g.plot.origin.x).as_f32();
                set_index(&state, interact::nearest_index(&times, g.t0, g.t1, g.plot.size.width.as_f32(), x), cx);
            }
        })
        .on_mouse_up(MouseButton::Left, {
            let (state, geometry) = (state.clone(), geometry.clone());
            move |event, _, cx| finish_drag(&state, &geometry, event.position.x, least, cx)
        })
        .on_mouse_up_out(MouseButton::Left, {
            let (state, geometry) = (state.clone(), geometry.clone());
            move |event, _, cx| finish_drag(&state, &geometry, event.position.x, least, cx)
        })
        .on_scroll({
            let (state, geometry) = (state.clone(), geometry.clone());
            move |event, _, cx| {
                // Only Shift+scroll on a zoomed chart pans; any other wheel scrolls the document.
                let (Some(view), Some(g)) = (state.read(cx).view, geometry.get()) else { return };
                if !event.modifiers.shift {
                    return;
                }
                let delta = event.delta.pixel_delta(z(16.0));
                let moved = if delta.x != px(0.0) { delta.x } else { delta.y };
                let seconds = -f64::from(moved.as_f32() / g.plot.size.width.as_f32()) * (view.1 - view.0);
                set_view(&state, Some(interact::pan(view, full, seconds)), cx);
                cx.stop_propagation();
            }
        })
        .on_hover({
            let (state, geometry) = (state.clone(), geometry.clone());
            move |hovered, window, cx| {
                // A redraw can report the plot unhovered while the pointer still rests on it (seen after a key moved
                // the crosshair); only a pointer that really left clears the crosshair.
                let still_over = geometry.get().is_some_and(|g| g.bounds.contains(&window.mouse_position()));
                if !hovered && !still_over {
                    set_index(&state, None, cx);
                }
            }
        })
        .child(canvas(|_, _, _| (), move |bounds, _, window, cx| plot.paint(bounds, window, cx)).size_full())
        .children(tooltip)
        .into_any_element()
}

/// The narrowest zoom: two steps of the data, so a zoomed plot always has a line to draw.
fn least_zoom(chart: &Chart) -> f64 {
    let smallest = chart.times.windows(2).map(|w| w[1] - w[0]).fold(f64::INFINITY, f64::min);
    if smallest.is_finite() { smallest * 2.0 } else { 60.0 }
}

fn finish_drag(state: &Entity<ChartState>, geometry: &Rc<Cell<Option<Geometry>>>, to: Pixels, least: f64, cx: &mut App) {
    let Some((from, _)) = state.read(cx).drag else { return };
    let zoom = geometry.get().filter(|_| (to - from).abs().as_f32() >= interact::MIN_DRAG).and_then(|g| {
        let width = g.plot.size.width.as_f32();
        let at = |x: Pixels| interact::time_at(g.t0, g.t1, width, (x - g.plot.left()).as_f32());
        interact::zoom_to(at(from), at(to), least)
    });
    let view = zoom.or(state.read(cx).view);
    set_view(state, view, cx);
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

fn header(chart: &Chart, key: usize, table: bool, zoomed: bool, machine: Option<&str>, state: &Entity<ChartState>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(z(8.0))
        .child(div().min_w_0().truncate().text_size(z(tokens::text::BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(chart.title.clone()))
        .when_some(chart.unit.label().map(str::to_owned), |d, unit| d.child(caption(unit)))
        .when_some(chart.as_of.as_deref().map(super::as_of_label), |d, as_of| d.child(caption(as_of)))
        .when(zoomed, |d| d.child(caption("Zoomed: double-click or Esc shows all".to_owned()).debug_selector(|| "chart-zoomed".into())))
        .child(div().flex_1())
        .child(table_button(key, table, state))
        .children(chart.links.iter().enumerate().map(|(i, link)| link_button(key, i, &link.label, &link.url, machine)))
}

pub(super) fn caption(text: String) -> Div {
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
            cx.stop_propagation();
            state.update(cx, |s, cx| {
                s.table = !s.table;
                s.index = None;
                cx.notify();
            });
        })
        .child(label)
}

/// Opens `url` in the system browser, as a forge card does. The parser keeps only http and https.
pub(super) fn link_button(key: usize, index: usize, label: &str, url: &str, machine: Option<&str>) -> Stateful<Div> {
    let (open, machine) = (url.to_owned(), machine.map(str::to_owned));
    header_button(format!("fence-chart-{key}-link-{index}"), format!("chart-link-{index}"))
        .tooltip(ui::tip(url.to_owned()))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            crate::links::open_url_from(&open, machine.as_deref(), cx);
        })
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
                    cx.stop_propagation();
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
    std::iter::once(chart.axis_name().to_owned()).chain(chart.series.iter().chain(&chart.folded).map(|s| s.name.clone())).collect()
}

/// One table row: the time, then each series' value in the unit, `-` for a gap.
fn table_row(chart: &Chart, index: usize, offset: f64) -> Vec<String> {
    std::iter::once(chart.row_label(index, offset))
        .chain(chart.series.iter().chain(&chart.folded).map(|s| s.values[index].map_or_else(|| "-".to_owned(), |v| chart.value_unit().format_value(v))))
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
    let list = uniform_list(SharedString::from(format!("fence-chart-{key}-rows")), chart.len(), move |range, _, _| {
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
    /// The time window drawn.
    view: (f64, f64),
    /// A drag's selection band, from and to in pixels from the plot's left edge.
    band: Option<(f32, f32)>,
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
        let y_axis = scale::value_axis(lo, hi, self.chart.area, y_target, &self.chart.unit);
        let y_labels: Vec<SharedString> = y_axis.labels(&self.chart.unit).into_iter().map(SharedString::from).collect();
        let widest = y_labels.iter().map(|label| measure_text_width(label, font, window)).fold(0.0, f32::max);
        let gap = z(6.0).as_f32();
        let left = widest + gap * 2.0;
        let right = z(10.0).as_f32();
        let bottom = font.as_f32() + z(10.0).as_f32();
        let labelled = self.chart.thresholds.iter().filter(|t| t.label.is_some()).map(|t| t.value);
        let top = scale::threshold_headroom(font.as_f32() / 2.0 + 2.0, bottom, bounds.size.height.as_f32(), font.as_f32(), &y_axis, labelled);
        let plot_width = bounds.size.width.as_f32() - left - right;
        let plot_height = bounds.size.height.as_f32() - top - bottom;
        if plot_width < 20.0 || plot_height < 20.0 {
            return;
        }
        let plot = Bounds::new(point(bounds.origin.x + px(left), bounds.origin.y + px(top)), size(px(plot_width), px(plot_height)));

        let (t0, t1) = self.view;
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
        for threshold in &self.chart.thresholds {
            let Some(at) = y.tick(&threshold.value) else { continue };
            window.paint_quad(fill(Bounds::new(point(plot.origin.x, plot.origin.y + px(at)), size(plot.size.width, px(1.0))), c("chart_threshold")));
            if let Some(label) = threshold.label.clone() {
                labels.push(Text::new(label, point(px(left + plot_width - 2.0), px(top + scale::threshold_label_y(at, font.as_f32()))), self.ink).font_size(font).align(TextAlign::Right));
            }
        }
        PlotLabel::new(labels).paint(&bounds, window, cx);

        self.geometry.set(Some(Geometry { bounds, plot, t0, t1 }));
        let Some(near) = interact::indices_near(&self.chart.times, t0, t1) else { return };
        // A zoomed line runs on past the plot's edges to the next value; the mask cuts it there.
        window.with_content_mask(Some(ContentMask { bounds: plot }), |window| self.paint_series(plot, &near, &x, &y, plot_height, window));
        if let Some((from, to)) = self.band {
            window.paint_quad(fill(Bounds::new(point(plot.origin.x + px(from), plot.origin.y), size(px(to - from), plot.size.height)), c("chart_selection")));
        }
    }

    fn paint_series(&self, plot: Bounds<Pixels>, near: &std::ops::RangeInclusive<usize>, x: &ScaleLinear<f64>, y: &ScaleLinear<f64>, plot_height: f32, window: &mut Window) {
        let runs_near =
            |series: &Series| runs(&series.values).into_iter().map(|run| run.into_iter().filter(|i| near.contains(i)).collect::<Vec<_>>()).filter(|run| !run.is_empty()).collect::<Vec<_>>();
        if self.chart.area {
            for (_, series, color) in self.shown() {
                for run in runs_near(series) {
                    let area =
                        Area::new().data(self.points(series, &run, x, y)).x(|p: &Point2| Some(p.0)).y0(plot_height).y1(|p: &Point2| Some(p.1)).fill(color.opacity(AREA_OPACITY)).curve(Curve::Linear);
                    area.paint(&plot, window);
                }
            }
        }
        for (_, series, color) in self.shown() {
            for run in runs_near(series) {
                let line = Line::new().data(self.points(series, &run, x, y)).x(|p: &Point2| Some(p.0)).y(|p: &Point2| Some(p.1)).stroke(color).stroke_width(px(LINE_WIDTH)).curve(Curve::Linear);
                // A lone value between gaps has no segment to draw, so it is a dot.
                let line = if run.len() == 1 { line.dot().dot_size(px(4.0)).dot_fill(color) } else { line };
                line.paint(&plot, window);
            }
        }
        if let Some(index) = self.index {
            let Some(at) = x.tick(&self.chart.times[index]).map(|at| plot.origin.x + px(at)) else { return };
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
    use gpui::{
        AppContext as _, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton, MouseDownEvent, ParentElement as _, Pixels, Point, Render, ScrollDelta, ScrollEvent, Styled as _,
        TestAppContext, Window, div, point, px,
    };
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

    const LONG: &str = "title: Long\nstart: 0\nstep: 60\nseries:\n  - name: a\n    values: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]\n";

    fn drag(cx: &mut gpui::VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(point((from.x + to.x) / 2.0, to.y), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        settle(cx);
    }

    fn scroll(cx: &mut gpui::VisualTestContext, at: Point<Pixels>, dx: f32, modifiers: Modifiers) {
        cx.simulate_event(ScrollEvent { position: at, delta: ScrollDelta::Pixels(point(px(dx), px(0.0))), modifiers, ..Default::default() });
        settle(cx);
    }

    #[gpui::test]
    fn a_drag_across_the_plot_zooms_to_it_and_double_click_shows_all(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{LONG}```\n"), Density::Full, cx);
        let plot = cx.debug_bounds("chart-plot").expect("the plot");
        assert!(cx.debug_bounds("chart-zoomed").is_none());
        let (from, to) = (plot.left() + plot.size.width * 0.3, plot.left() + plot.size.width * 0.7);
        drag(cx, point(from, plot.center().y), point(to, plot.center().y));
        let (lo, hi) = snapshot().view.expect("the drag zoomed");
        assert!(lo > 0.0 && hi < 660.0 && hi - lo < 660.0 * 0.6, "zoomed to about the middle: {lo}..{hi}");
        assert!(cx.debug_bounds("chart-zoomed").is_some(), "the header says the chart is zoomed");

        cx.simulate_event(MouseDownEvent { position: plot.center(), modifiers: Modifiers::none(), button: MouseButton::Left, click_count: 2, first_mouse: false });
        cx.simulate_mouse_up(plot.center(), MouseButton::Left, Modifiers::none());
        settle(cx);
        assert_eq!(snapshot().view, None, "a double-click shows every value again");
    }

    #[gpui::test]
    fn a_short_drag_is_a_click_and_does_not_zoom(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{LONG}```\n"), Density::Full, cx);
        let plot = cx.debug_bounds("chart-plot").expect("the plot");
        drag(cx, plot.center(), plot.center() + point(px(3.0), px(0.0)));
        assert_eq!(snapshot().view, None);
    }

    #[gpui::test]
    fn esc_clears_the_crosshair_then_the_zoom(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{LONG}```\n"), Density::Full, cx);
        let plot = cx.debug_bounds("chart-plot").expect("the plot");
        drag(cx, point(plot.left() + plot.size.width * 0.2, plot.center().y), point(plot.left() + plot.size.width * 0.8, plot.center().y));
        assert!(snapshot().view.is_some());
        cx.simulate_keystrokes("left");
        settle(cx);
        let (lo, hi) = snapshot().view.unwrap();
        let index = snapshot().index.expect("a key puts the crosshair");
        assert!((lo..=hi).contains(&(index as f64 * 60.0)), "the key's crosshair is inside the zoom");
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert_eq!((snapshot().index, snapshot().view.is_some()), (None, true), "the first Esc clears the crosshair");
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert_eq!(snapshot().view, None, "the second shows every value");
    }

    #[gpui::test]
    fn shift_scroll_pans_a_zoomed_chart_and_a_plain_wheel_leaves_it(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{LONG}```\n"), Density::Full, cx);
        let plot = cx.debug_bounds("chart-plot").expect("the plot");
        scroll(cx, plot.center(), -40.0, Modifiers::shift());
        assert_eq!(snapshot().view, None, "an unzoomed chart has nothing to pan");
        drag(cx, point(plot.left() + plot.size.width * 0.3, plot.center().y), point(plot.left() + plot.size.width * 0.6, plot.center().y));
        let before = snapshot().view.expect("zoomed");
        scroll(cx, plot.center(), -40.0, Modifiers::none());
        assert_eq!(snapshot().view, Some(before), "a plain wheel scrolls the document, not the chart");
        scroll(cx, plot.center(), -40.0, Modifiers::shift());
        let after = snapshot().view.expect("still zoomed");
        assert!(after.0 > before.0 && ((after.1 - after.0) - (before.1 - before.0)).abs() < 1e-6, "Shift+scroll moves the window at the same width: {before:?} -> {after:?}");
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

    const BARS: &str = "title: Bars\nkind: bar\nlayout: stacked\ncategories: [api, web, worker, cron]\nseries:\n  - name: a\n    values: [1, 2, 3, 4]\n  - name: b\n    values: [4, 3, null, 1]\nthresholds:\n  - value: 6\n    label: budget\n";

    #[gpui::test]
    fn every_kind_draws_a_card_with_no_error(cx: &mut TestAppContext) {
        let bodies = [
            BODY.to_owned(),
            BARS.to_owned(),
            BARS.replace("layout: stacked", "orientation: horizontal"),
            "title: L\nkind: line\nfill: area\ncategories: [v1, v2, v3]\nseries:\n  - name: a\n    values: [3, null, 5]\n".to_owned(),
            "title: H\nkind: histogram\nedges: [0, 10, 20, 50]\nseries:\n  - name: a\n    values: [3, 9, 2]\n".to_owned(),
            "title: S\nkind: stat\nunit: ms\nseries:\n  - name: p50\n    values: [40, 42, 41]\n  - name: p99\n    values: [null]\n".to_owned(),
        ];
        let source: String = bodies.iter().map(|body| format!("```ktrlr-chart\n{body}```\n\n")).collect();
        let cx = open(&source, Density::Full, cx);
        assert!(cx.debug_bounds("fence-invalid").is_none(), "every body parses");
        assert!(cx.debug_bounds("chart-stat-0").is_some() && cx.debug_bounds("chart-stat-1").is_some(), "a tile per series");
    }

    #[gpui::test]
    fn hovering_a_bar_shows_the_band_and_a_stack_adds_its_total(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{BARS}```\n"), Density::Full, cx);
        let plot = cx.debug_bounds("chart-plot").expect("the plot");
        cx.simulate_mouse_move(point(plot.right() - px(30.0), plot.center().y), None, Modifiers::none());
        settle(cx);
        assert_eq!(snapshot().index, Some(3), "the right end is the last category");
        let tooltip = cx.debug_bounds("chart-tooltip-3").expect("a tooltip on the hovered band");
        assert!(inside(tooltip, cx.debug_bounds("chart-card").expect("card")));
        cx.simulate_click(point(plot.right() - px(30.0), plot.center().y), Modifiers::none());
        cx.simulate_keystrokes("home");
        settle(cx);
        assert_eq!(snapshot().index, Some(0), "the keys step through categories");
    }

    #[gpui::test]
    fn a_horizontal_bar_chart_takes_up_and_down_and_its_table_keeps_the_height(cx: &mut TestAppContext) {
        let body = BARS.replace("layout: stacked", "orientation: horizontal");
        let cx = open(&format!("```ktrlr-chart\n{body}```\n"), Density::Full, cx);
        let plot = cx.debug_bounds("chart-plot").expect("the plot");
        cx.simulate_mouse_move(point(plot.center().x, plot.top() + px(20.0)), None, Modifiers::none());
        settle(cx);
        assert_eq!(snapshot().index, Some(0), "the top row is the first category");
        cx.simulate_click(point(plot.center().x, plot.top() + px(20.0)), Modifiers::none());
        cx.simulate_keystrokes("down");
        settle(cx);
        assert_eq!(snapshot().index, Some(1));
        let before = cx.debug_bounds("chart-card").expect("card").size.height;
        let toggle = cx.debug_bounds("chart-table-toggle").expect("the table button");
        cx.simulate_click(toggle.center(), Modifiers::none());
        settle(cx);
        assert!(cx.debug_bounds("chart-cell-3-0").is_some());
        assert_eq!(cx.debug_bounds("chart-card").expect("card").size.height, before);
    }

    #[test]
    fn a_category_table_names_its_rows_by_category() {
        let chart = super::super::parse(BARS).unwrap();
        assert_eq!(table_header(&chart), ["Category", "a", "b"]);
        assert_eq!(table_row(&chart, 2, 0.0), ["worker", "3", "-"]);
    }

    #[gpui::test]
    fn the_fence_gallery_renders_with_no_error(cx: &mut TestAppContext) {
        cx.update(|cx| crate::markdown::mermaid::testing::install(cx, |_| crate::markdown::mermaid::testing::tiny()));
        let cx = open(crate::markdown::fences::tests::GALLERY, Density::Full, cx);
        assert!(cx.debug_bounds("fence-invalid").is_none(), "every example in docs/fences-demo.md renders");
        assert!(cx.debug_bounds("chart-card").is_some() && cx.debug_bounds("chart-stat-0").is_some());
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
