//! The plot of a chart on a band axis: bars (grouped or stacked, either way up), a line over
//! categories, and a histogram's bins. A band is one category or bin; hover and the keys pick a
//! band, and the tooltip lists every shown series there. Bars follow the dataviz mark specs: at
//! most 24 px thick, a 4 px round on the data end and square at the baseline, and a 2 px gap
//! between touching bars and stacked segments.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::plot::label::{Text, measure_text_width, truncate_text_to_width};
use gpui_base::plot::scale::{Scale as _, ScaleLinear};
use gpui_base::plot::shape::{Area, Line};
use gpui_base::plot::{Curve, PlotLabel};

use super::interact::{self, Side};
use super::render::{ChartState, set_index};
use super::{Chart, Kind, runs, scale};
use crate::settings::{color as c, z};
use crate::ui::tokens;

/// The thickest a bar draws; the rest of its band is air.
pub const MAX_BAR: f32 = 24.0;
/// The surface gap between touching bars, segments and bins.
pub const GAP: f32 = 2.0;
/// The round on a bar's data end.
const BAR_RADIUS: f32 = 4.0;
/// The share of a band a group of bars may fill.
const GROUP_SHARE: f32 = 0.8;
/// A horizontal bar chart's row per category, so long lists grow the card instead of thinning the bars.
pub const ROW: f32 = 26.0;
/// The widest a horizontal chart's category labels take, as a share of the card.
const LABEL_SHARE: f32 = 0.4;
const Y_TICK_SPACING: f32 = 44.0;
const X_TICK_SPACING: f32 = 84.0;
const LINE_WIDTH: f32 = 1.5;
const AREA_OPACITY: f32 = 0.14;
const DOT_RADIUS: f32 = 3.5;
/// Dots on every value of a line only while its bands leave room between them.
const DOTS_FROM_BAND: f32 = 14.0;
const TOOLTIP_GAP: f32 = 12.0;

/// Where the last painted plot sits, which the pointer handler reads to turn a position into a band.
#[derive(Clone, Copy)]
pub struct Geometry {
    bounds: Bounds<Pixels>,
    plot: Bounds<Pixels>,
    horizontal: bool,
}

impl Geometry {
    fn band_length(&self) -> f32 {
        if self.horizontal { self.plot.size.height.as_f32() } else { self.plot.size.width.as_f32() }
    }
}

/// Where each band starts along the band axis as a share of its length, then 1 for the end. Categories
/// share the axis equally; a histogram's bins are as wide as their edges are apart, so the axis reads
/// as a linear scale of the measure.
pub fn band_starts(chart: &Chart) -> Vec<f32> {
    let count = chart.categories.len();
    if chart.kind == Kind::Histogram
        && let (Some(first), Some(last)) = (chart.edges.first(), chart.edges.last())
        && last > first
    {
        return chart.edges.iter().map(|e| ((e - first) / (last - first)) as f32).collect();
    }
    (0..=count).map(|i| i as f32 / count.max(1) as f32).collect()
}

/// Band `index`'s start and length in pixels on an axis `length` long.
pub fn band_span(starts: &[f32], length: f32, index: usize) -> (f32, f32) {
    let (a, b) = (starts[index], starts[index + 1]);
    (a * length, (b - a) * length)
}

/// The band under a point `at` pixels along an axis `length` long, or `None` off the axis.
pub fn band_at(starts: &[f32], length: f32, at: f32) -> Option<usize> {
    let count = starts.len().saturating_sub(1);
    if count == 0 || length <= 0.0 || !(0.0..length).contains(&at) {
        return None;
    }
    let share = at / length;
    Some(starts[1..].iter().position(|end| share < *end).unwrap_or(count - 1))
}

/// Where `bars` bars side by side sit in a band `band` px long: the first bar's offset from the band's
/// start and each bar's thickness. Bins fill their band less the gap; bars cap at `MAX_BAR`.
pub fn slots(band: f32, bars: usize, bins: bool) -> (f32, f32) {
    let bars = bars.max(1) as f32;
    if bins {
        let width = (band - GAP).max(1.0);
        return (GAP / 2.0, width);
    }
    let room = band * GROUP_SHARE - GAP * (bars - 1.0);
    let width = (room / bars).clamp(1.0, MAX_BAR);
    let group = width * bars + GAP * (bars - 1.0);
    ((band - group) / 2.0, width)
}

/// Show every `n`th label so labels `widest` px wide stay apart on bands `band` px long.
pub fn label_every(band: f32, widest: f32, gap: f32) -> usize {
    if band <= 0.0 {
        return 1;
    }
    ((widest + gap) / band).ceil().max(1.0) as usize
}

/// Which edge labels to draw, centred at `at` with widths `widths`, so none overlaps the one before. The
/// last edge wins over a neighbour that would crowd it, so the axis always shows where it ends.
pub fn edge_labels(at: &[f32], widths: &[f32], gap: f32) -> Vec<usize> {
    let fits = |a: usize, b: usize| at[b] - widths[b] / 2.0 >= at[a] + widths[a] / 2.0 + gap;
    let mut shown: Vec<usize> = Vec::new();
    for i in 0..at.len() {
        if shown.last().is_none_or(|&last| fits(last, i)) {
            shown.push(i);
        }
    }
    let last = at.len().saturating_sub(1);
    if at.len() > 1 && shown.last() != Some(&last) {
        while shown.len() > 1 && !fits(*shown.last().expect("not empty"), last) {
            shown.pop();
        }
        shown.push(last);
    }
    shown
}

/// The value range the plot spans for the shown series: stacks to their tallest total, bars from zero, and
/// every threshold in view.
pub fn value_range(chart: &Chart, hidden: &[bool]) -> Option<(f64, f64)> {
    let len = chart.categories.len();
    if len == 0 {
        return None;
    }
    let shown = |i: &usize| !hidden.get(*i).copied().unwrap_or(false);
    let range = match chart.kind {
        Kind::Bar { stacked: true, .. } => {
            let total = |at: usize| chart.series.iter().enumerate().filter(|(i, _)| shown(i)).filter_map(|(_, s)| s.values[at]).sum::<f64>();
            let any = chart.series.iter().enumerate().any(|(i, s)| shown(&i) && s.values.iter().any(Option::is_some));
            any.then(|| (0.0, (0..len).map(total).fold(0.0, f64::max)))
        }
        _ => chart.visible_range(hidden, 0..=len - 1),
    }?;
    let range = if chart.kind == Kind::Line && !chart.area { range } else { (range.0.min(0.0), range.1.max(0.0)) };
    Some(chart.thresholds.iter().fold(range, |(lo, hi), t| (lo.min(t.value), hi.max(t.value))))
}

/// The plot's height: a horizontal bar chart grows a row per category, the rest take the card's plot height.
pub fn height(chart: &Chart, base: f32) -> f32 {
    match chart.kind {
        Kind::Bar { horizontal: true, .. } => base.max(chart.categories.len() as f32 * ROW + 24.0),
        _ => base,
    }
}

pub fn plot_view(chart: &Rc<Chart>, key: usize, height: f32, state: &Entity<ChartState>, shown: (Option<usize>, &[bool]), colors: &[Hsla], geometry: Rc<Cell<Option<Geometry>>>) -> AnyElement {
    let (index, hidden) = shown;
    let range = value_range(chart, hidden);
    let plot = Plot { chart: chart.clone(), colors: colors.to_vec(), hidden: hidden.to_vec(), range, index, geometry: geometry.clone() };
    let tooltip = index.zip(geometry.get()).map(|(i, g)| tooltip(chart, hidden, colors, i, g));
    let starts: Rc<[f32]> = band_starts(chart).into();
    div()
        .id(SharedString::from(format!("fence-chart-{key}-plot")))
        .debug_selector(|| "chart-plot".into())
        .relative()
        .w_full()
        .h(z(height))
        .on_mouse_down(MouseButton::Left, {
            let state = state.clone();
            move |_, window, cx| {
                let focus = state.read(cx).focus.clone();
                window.focus(&focus, cx);
            }
        })
        .on_mouse_move({
            let (state, geometry) = (state.clone(), geometry.clone());
            move |event, _, cx| {
                let Some(g) = geometry.get() else { return };
                let at = if g.horizontal { event.position.y - g.plot.origin.y } else { event.position.x - g.plot.origin.x };
                let across = if g.horizontal { event.position.x >= g.bounds.left() } else { event.position.y >= g.bounds.top() };
                set_index(&state, band_at(&starts, g.band_length(), at.as_f32()).filter(|_| across), cx);
            }
        })
        .on_hover({
            let (state, geometry) = (state.clone(), geometry.clone());
            move |hovered, window, cx| {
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

fn tooltip(chart: &Chart, hidden: &[bool], colors: &[Hsla], index: usize, g: Geometry) -> Div {
    let shown: Vec<usize> = (0..chart.series.len()).filter(|i| !hidden.get(*i).copied().unwrap_or(false)).collect();
    let row = |value: String, name: String, swatch: Option<Hsla>| {
        div()
            .flex()
            .items_center()
            .gap(z(6.0))
            .child(div().flex_none().w(z(10.0)).h(z(3.0)).rounded(z(tokens::radius::SM / 2.0)).when_some(swatch, |d, color| d.bg(color)))
            .child(div().flex_none().text_color(c("foreground")).child(value))
            .child(div().min_w_0().truncate().text_color(c("dim")).child(name))
    };
    let value = |v: Option<f64>| v.map_or_else(|| "-".to_owned(), |v| chart.value_unit().format_value(v));
    let mut rows: Vec<Div> = shown.iter().map(|&i| row(value(chart.series[i].values[index]), chart.series[i].name.clone(), Some(colors[i]))).collect();
    if let Kind::Bar { stacked: true, .. } = chart.kind
        && shown.len() > 1
    {
        let total = shown.iter().filter_map(|&i| chart.series[i].values[index]).sum::<f64>();
        rows.push(row(chart.value_unit().format_value(total), "Total".to_owned(), None));
    }
    let width = g.bounds.size.width.as_f32();
    let (b0, band) = band_span(&band_starts(chart), g.band_length(), index);
    let gap = z(TOOLTIP_GAP).as_f32();
    let card = div()
        .debug_selector(move || format!("chart-tooltip-{index}"))
        .absolute()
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
        .child(div().text_color(c("dim")).child(chart.categories[index].clone()))
        .children(rows);
    if g.horizontal {
        let top = (g.plot.origin.y - g.bounds.origin.y).as_f32() + b0 + band + GAP;
        let height = g.bounds.size.height.as_f32();
        // Under its bar, or over it near the bottom, so the tooltip never covers the bar it describes.
        let card = card.right(z(4.0)).max_w(px(width * 0.6));
        return if top < height * 0.7 { card.top(px(top)) } else { card.bottom(px(height - top + band + GAP * 2.0)) };
    }
    let at = (g.plot.origin.x - g.bounds.origin.x).as_f32() + b0 + band / 2.0;
    let (side, room) = match interact::tooltip_side(at, width) {
        side @ Side::Right => (side, width - at - gap),
        side @ Side::Left => (side, at - gap),
    };
    card.top(z(2.0))
        .map(|d| match side {
            Side::Right => d.left(px(at + gap)),
            Side::Left => d.right(px(width - at + gap)),
        })
        .max_w(px(room.max(0.0)))
        .max_h(g.bounds.size.height)
}

struct Plot {
    chart: Rc<Chart>,
    colors: Vec<Hsla>,
    hidden: Vec<bool>,
    range: Option<(f64, f64)>,
    index: Option<usize>,
    geometry: Rc<Cell<Option<Geometry>>>,
}

/// The plot's two axes in pixels from its origin: the bands run along the categories, `value` across them.
/// `band` is the mean band's length, which sizes labels and dots.
struct Axes {
    horizontal: bool,
    band: f32,
    length: f32,
    starts: Vec<f32>,
    value: ScaleLinear<f64>,
}

impl Axes {
    /// Band `index`'s start and length in pixels.
    fn span(&self, index: usize) -> (f32, f32) {
        band_span(&self.starts, self.length, index)
    }

    /// A rectangle from `b0` along the band axis, `thick` px thick, between two value pixels.
    fn rect(&self, plot: Bounds<Pixels>, b0: f32, thick: f32, v0: f32, v1: f32) -> Bounds<Pixels> {
        let (lo, len) = (v0.min(v1), (v1 - v0).abs());
        if self.horizontal {
            Bounds::new(point(plot.origin.x + px(lo), plot.origin.y + px(b0)), size(px(len), px(thick)))
        } else {
            Bounds::new(point(plot.origin.x + px(b0), plot.origin.y + px(lo)), size(px(thick), px(len)))
        }
    }

    /// The round on a bar's data end: away from the baseline, toward larger values when `up`.
    fn data_end(&self, radius: f32, up: bool) -> Corners<Pixels> {
        let r = px(radius);
        let none = px(0.0);
        match (self.horizontal, up) {
            (false, true) => Corners { top_left: r, top_right: r, bottom_right: none, bottom_left: none },
            (false, false) => Corners { top_left: none, top_right: none, bottom_right: r, bottom_left: r },
            (true, true) => Corners { top_left: none, top_right: r, bottom_right: r, bottom_left: none },
            (true, false) => Corners { top_left: r, top_right: none, bottom_right: none, bottom_left: r },
        }
    }
}

impl Plot {
    fn shown(&self) -> Vec<usize> {
        (0..self.chart.series.len()).filter(|i| !self.hidden.get(*i).copied().unwrap_or(false)).collect()
    }

    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        self.geometry.set(None);
        let Some((lo, hi)) = self.range else { return };
        let chart = &self.chart;
        let horizontal = matches!(chart.kind, Kind::Bar { horizontal: true, .. });
        let font = z(tokens::text::CAPTION);
        let ink = c("dim");
        let gap = z(6.0).as_f32();
        let count = chart.categories.len();
        let (width, height) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());

        let value_span = if horizontal { width } else { height };
        let spacing = if horizontal { X_TICK_SPACING } else { Y_TICK_SPACING };
        let target = (value_span / z(spacing).as_f32()).round().max(2.0) as usize;
        let axis = scale::value_axis(lo, hi, chart.kind != Kind::Line || chart.area, target, chart.value_unit());
        let value_labels: Vec<SharedString> = axis.labels(chart.value_unit()).into_iter().map(SharedString::from).collect();
        let widest_value = value_labels.iter().map(|l| measure_text_width(l, font, window)).fold(0.0, f32::max);

        let names: Vec<SharedString> = chart.categories.iter().map(|s| SharedString::from(s.clone())).collect();
        let (left, top, right, bottom) = if horizontal {
            let widest = names.iter().map(|l| measure_text_width(l, font, window)).fold(0.0, f32::max).min(width * LABEL_SHARE);
            // A threshold's label sits over the plot, so it never lands on a bar.
            let labelled = chart.thresholds.iter().any(|t| t.label.is_some());
            let top = if labelled { font.as_f32() + z(8.0).as_f32() } else { z(4.0).as_f32() };
            (widest + gap * 2.0, top, widest_value / 2.0 + z(4.0).as_f32(), font.as_f32() + z(10.0).as_f32())
        } else {
            let bottom = font.as_f32() + z(10.0).as_f32();
            let top = scale::threshold_headroom(font.as_f32() / 2.0 + 2.0, bottom, height, font.as_f32(), &axis, labelled_values(chart));
            (widest_value + gap * 2.0, top, z(10.0).as_f32(), bottom)
        };
        let (plot_width, plot_height) = (width - left - right, height - top - bottom);
        if plot_width < 20.0 || plot_height < 20.0 {
            return;
        }
        let plot = Bounds::new(point(bounds.origin.x + px(left), bounds.origin.y + px(top)), size(px(plot_width), px(plot_height)));
        let band_length = if horizontal { plot_height } else { plot_width };
        let value = if horizontal { ScaleLinear::new([axis.min(), axis.max()], [0.0, plot_width]) } else { ScaleLinear::new([axis.min(), axis.max()], [plot_height, 0.0]) };
        let axes = Axes { horizontal, band: band_length / count as f32, length: band_length, starts: band_starts(chart), value };

        let mut labels: Vec<Text> = Vec::new();
        let grid = c("chart_grid");
        for (label, tick) in value_labels.iter().zip(&axis.ticks) {
            let Some(at) = axes.value.tick(tick) else { continue };
            if horizontal {
                window.paint_quad(fill(Bounds::new(point(plot.origin.x + px(at), plot.origin.y), size(px(1.0), plot.size.height)), grid));
                labels.push(Text::new(label.clone(), point(px(left + at), px(top + plot_height + z(6.0).as_f32())), ink).font_size(font).align(TextAlign::Center));
            } else {
                window.paint_quad(fill(Bounds::new(point(plot.origin.x, plot.origin.y + px(at)), size(plot.size.width, px(1.0))), grid));
                labels.push(Text::new(label.clone(), point(px(left - gap), px(top + at - font.as_f32() * 0.6)), ink).font_size(font).align(TextAlign::Right));
            }
        }
        self.band_labels(&mut labels, &names, &axes, (left, top, plot_height), font, window);

        if let Some(index) = self.index.filter(|i| *i < count) {
            let (b0, band) = axes.span(index);
            if chart.kind == Kind::Line {
                let at = b0 + band / 2.0;
                window.paint_quad(fill(axes.rect(plot, at, 1.0, 0.0, plot_height), c("chart_crosshair")));
            } else {
                window.paint_quad(fill(axes.rect(plot, b0, band, 0.0, value_span_of(&axes, plot)), c("chart_selection")));
            }
        }
        match chart.kind {
            Kind::Line => self.paint_lines(plot, &axes, window),
            _ => self.paint_bars(plot, &axes, window),
        }
        self.paint_thresholds(plot, &axes, &mut labels, (left, top), font, window);
        PlotLabel::new(labels).paint(&bounds, window, cx);
        self.geometry.set(Some(Geometry { bounds, plot, horizontal }));
    }

    /// Category names along the band axis; a histogram labels its edges instead of its bins.
    fn band_labels(&self, labels: &mut Vec<Text>, names: &[SharedString], axes: &Axes, (left, top, plot_height): (f32, f32, f32), font: Pixels, window: &mut Window) {
        let ink = c("dim");
        let gap = z(6.0).as_f32();
        if axes.horizontal {
            for (i, name) in names.iter().enumerate() {
                let name = truncate_text_to_width(name, font, left - gap * 2.0, window);
                let (start, band) = axes.span(i);
                let centre = top + start + band / 2.0;
                labels.push(Text::new(name, point(px(left - gap), px(centre - font.as_f32() * 0.6)), ink).font_size(font).align(TextAlign::Right));
            }
            return;
        }
        let below = top + plot_height + z(6.0).as_f32();
        if self.chart.kind == Kind::Histogram {
            let step = self.chart.edges.windows(2).map(|w| w[1] - w[0]).fold(f64::INFINITY, f64::min);
            let edges: Vec<SharedString> = self.chart.edges.iter().map(|e| SharedString::from(self.chart.unit.format(*e, step))).collect();
            let at: Vec<f32> = axes.starts.iter().map(|s| s * axes.length).collect();
            let widths: Vec<f32> = edges.iter().map(|l| measure_text_width(l, font, window)).collect();
            for i in edge_labels(&at, &widths, gap) {
                labels.push(Text::new(edges[i].clone(), point(px(left + at[i]), px(below)), ink).font_size(font).align(TextAlign::Center));
            }
            return;
        }
        let widest = names.iter().map(|l| measure_text_width(l, font, window)).fold(0.0, f32::max);
        let every = label_every(axes.band, widest.min(z(120.0).as_f32()), gap);
        let room = axes.band * every as f32 - gap;
        for (i, name) in names.iter().enumerate().step_by(every) {
            let name = truncate_text_to_width(name, font, room, window);
            let (start, band) = axes.span(i);
            labels.push(Text::new(name, point(px(left + start + band / 2.0), px(below)), ink).font_size(font).align(TextAlign::Center));
        }
    }

    fn paint_bars(&self, plot: Bounds<Pixels>, axes: &Axes, window: &mut Window) {
        let chart = &self.chart;
        let shown = self.shown();
        let stacked = matches!(chart.kind, Kind::Bar { stacked: true, .. });
        let bins = chart.kind == Kind::Histogram;
        let Some(zero) = axes.value.tick(&0.0) else { return };
        // Larger values run up a vertical chart (smaller pixels) and right on a horizontal one.
        let rising = |v: f32| if axes.horizontal { v > zero } else { v < zero };
        for at in 0..chart.categories.len() {
            let (start, band) = axes.span(at);
            let (offset, thick) = slots(band, if stacked { 1 } else { shown.len() }, bins);
            let b0 = start + offset;
            if stacked {
                let segments: Vec<(usize, f64)> = shown.iter().filter_map(|&i| chart.series[i].values[at].filter(|v| *v > 0.0).map(|v| (i, v))).collect();
                let mut sum = 0.0;
                for (n, (i, v)) in segments.iter().enumerate() {
                    let (Some(from), Some(to)) = (axes.value.tick(&sum), axes.value.tick(&(sum + v))) else { continue };
                    sum += v;
                    // The gap comes off each segment's far end, so the stack still starts on the baseline.
                    let to = if axes.horizontal { (to - GAP).max(from) } else { (to + GAP).min(from) };
                    let last = n + 1 == segments.len();
                    let radius = if last { BAR_RADIUS.min(thick / 2.0).min((to - from).abs()) } else { 0.0 };
                    window.paint_quad(quad(axes.rect(plot, b0, thick, from, to), axes.data_end(radius, true), self.colors[*i], px(0.0), transparent_black(), BorderStyle::Solid));
                }
                continue;
            }
            for (slot, &i) in shown.iter().enumerate() {
                let Some(v) = chart.series[i].values[at] else { continue };
                let Some(end) = axes.value.tick(&v) else { continue };
                let start = b0 + slot as f32 * (thick + GAP);
                let radius = BAR_RADIUS.min(thick / 2.0).min((end - zero).abs());
                window.paint_quad(quad(axes.rect(plot, start, thick, zero, end), axes.data_end(radius, rising(end)), self.colors[i], px(0.0), transparent_black(), BorderStyle::Solid));
            }
        }
    }

    fn paint_lines(&self, plot: Bounds<Pixels>, axes: &Axes, window: &mut Window) {
        let chart = &self.chart;
        let centre = |i: usize| {
            let (start, band) = axes.span(i);
            start + band / 2.0
        };
        let plot_height = plot.size.height.as_f32();
        type Point2 = (f32, f32);
        for &i in &self.shown() {
            let (series, color) = (&chart.series[i], self.colors[i]);
            for run in runs(&series.values) {
                let points: Vec<Point2> = run.iter().filter_map(|at| Some((centre(*at), axes.value.tick(&series.values[*at]?)?))).collect();
                if chart.area {
                    Area::new().data(points.clone()).x(|p: &Point2| Some(p.0)).y0(plot_height).y1(|p: &Point2| Some(p.1)).fill(color.opacity(AREA_OPACITY)).curve(Curve::Linear).paint(&plot, window);
                }
                let line = Line::new().data(points).x(|p: &Point2| Some(p.0)).y(|p: &Point2| Some(p.1)).stroke(color).stroke_width(px(LINE_WIDTH)).curve(Curve::Linear);
                let dots = run.len() == 1 || axes.band >= z(DOTS_FROM_BAND).as_f32();
                let line = if dots { line.dot().dot_size(px(4.0)).dot_fill(color) } else { line };
                line.paint(&plot, window);
            }
        }
        if let Some(index) = self.index {
            let radius = z(DOT_RADIUS);
            for &i in &self.shown() {
                let Some(y) = chart.series[i].values.get(index).copied().flatten().and_then(|v| axes.value.tick(&v)) else { continue };
                let at = point(plot.origin.x + px(centre(index)), plot.origin.y + px(y));
                let dot = Bounds::new(point(at.x - radius, at.y - radius), size(radius * 2.0, radius * 2.0));
                window.paint_quad(quad(dot, radius, self.colors[i], z(1.5), c("chrome"), BorderStyle::Solid));
            }
        }
    }

    /// Each threshold as a hairline across the value axis, its label at the far end in `dim`.
    fn paint_thresholds(&self, plot: Bounds<Pixels>, axes: &Axes, labels: &mut Vec<Text>, (left, top): (f32, f32), font: Pixels, window: &mut Window) {
        let ink = c("dim");
        let length = if axes.horizontal { plot.size.height.as_f32() } else { plot.size.width.as_f32() };
        for threshold in &self.chart.thresholds {
            let Some(at) = axes.value.tick(&threshold.value) else { continue };
            window.paint_quad(fill(axes.rect(plot, 0.0, length, at, at + 1.0), c("chart_threshold")));
            let Some(label) = threshold.label.clone() else { continue };
            let text = if axes.horizontal {
                Text::new(label, point(px(left + at), px(top - font.as_f32() - z(6.0).as_f32())), ink).align(TextAlign::Center)
            } else {
                Text::new(label, point(px(left + length - 2.0), px(top + scale::threshold_label_y(at, font.as_f32()))), ink).align(TextAlign::Right)
            };
            labels.push(text.font_size(font));
        }
    }
}

fn labelled_values(chart: &Chart) -> impl Iterator<Item = f64> + '_ {
    chart.thresholds.iter().filter(|t| t.label.is_some()).map(|t| t.value)
}

fn value_span_of(axes: &Axes, plot: Bounds<Pixels>) -> f32 {
    if axes.horizontal { plot.size.width.as_f32() } else { plot.size.height.as_f32() }
}

#[cfg(test)]
mod tests {
    use super::{Chart, GAP, GROUP_SHARE, MAX_BAR, ROW, band_at, band_span, band_starts, edge_labels, height, label_every, slots, value_range};

    #[test]
    fn a_point_falls_in_the_band_under_it_and_off_the_axis_in_none() {
        let four = [0.0, 0.25, 0.5, 0.75, 1.0];
        assert_eq!(band_at(&four, 400.0, 0.0), Some(0));
        assert_eq!(band_at(&four, 400.0, 99.9), Some(0));
        assert_eq!(band_at(&four, 400.0, 100.0), Some(1));
        assert_eq!(band_at(&four, 400.0, 399.0), Some(3));
        assert_eq!(band_at(&four, 400.0, 400.0), None);
        assert_eq!(band_at(&four, 400.0, -1.0), None);
        assert_eq!(band_at(&[0.0], 400.0, 10.0), None);
    }

    #[test]
    fn bars_cap_at_24_px_and_sit_centred_with_a_2_px_gap() {
        let (offset, width) = slots(200.0, 1, false);
        assert_eq!(width, MAX_BAR, "a wide band leaves air, not a fat bar");
        assert_eq!(offset, (200.0 - MAX_BAR) / 2.0);
        let (offset, width) = slots(40.0, 3, false);
        assert!(width < MAX_BAR && (width * 3.0 + GAP * 2.0 - 40.0 * GROUP_SHARE).abs() < 1e-3, "three bars and two gaps fill the group share: {width}");
        assert!((offset - (40.0 - 40.0 * GROUP_SHARE) / 2.0).abs() < 1e-3);
        assert_eq!(slots(30.0, 1, true), (GAP / 2.0, 30.0 - GAP), "bins touch but for the gap");
    }

    #[test]
    fn labels_thin_out_until_they_fit_their_bands() {
        assert_eq!(label_every(80.0, 40.0, 6.0), 1);
        assert_eq!(label_every(20.0, 40.0, 6.0), 3);
        assert_eq!(label_every(0.0, 40.0, 6.0), 1);
    }

    #[test]
    fn histogram_bins_are_as_wide_as_their_edges_are_apart() {
        let h = chart("title: T\nkind: histogram\nedges: [0, 25, 50, 500, 1000]\nseries:\n  - name: n\n    values: [1, 2, 3, 4]\n");
        let starts = band_starts(&h);
        assert_eq!(starts, [0.0, 0.025, 0.05, 0.5, 1.0]);
        assert_eq!(band_span(&starts, 1000.0, 3), (500.0, 500.0), "the 500 to 1000 bin takes half the axis");
        assert_eq!(band_at(&starts, 1000.0, 30.0), Some(1));
        assert_eq!(band_at(&starts, 1000.0, 600.0), Some(3));
        let bars = chart("title: T\nkind: bar\ncategories: [a, b]\nseries:\n  - name: n\n    values: [1, 2]\n");
        assert_eq!(band_starts(&bars), [0.0, 0.5, 1.0], "categories share the axis equally");
    }

    #[test]
    fn edge_labels_skip_crowded_edges_and_always_show_the_last() {
        assert_eq!(edge_labels(&[0.0, 100.0, 200.0], &[40.0; 3], 6.0), [0, 1, 2]);
        assert_eq!(edge_labels(&[0.0, 10.0, 20.0, 500.0, 1000.0], &[40.0; 5], 6.0), [0, 3, 4], "the edges packed at the start thin out");
        assert_eq!(edge_labels(&[0.0, 500.0, 980.0, 1000.0], &[40.0; 4], 6.0), [0, 1, 3], "the last edge replaces a neighbour that crowds it");
    }

    fn chart(body: &str) -> Chart {
        super::super::parse(body).unwrap()
    }

    #[test]
    fn bars_range_from_zero_stacks_to_their_tallest_total_and_thresholds_stay_in_view() {
        let grouped = chart("title: T\nkind: bar\ncategories: [a, b]\nseries:\n  - name: x\n    values: [3, 5]\n  - name: y\n    values: [4, null]\n");
        assert_eq!(value_range(&grouped, &[]), Some((0.0, 5.0)));
        let stacked = chart("title: T\nkind: bar\nlayout: stacked\ncategories: [a, b]\nseries:\n  - name: x\n    values: [3, 5]\n  - name: y\n    values: [4, null]\nthresholds:\n  - value: 9\n");
        assert_eq!(value_range(&stacked, &[]), Some((0.0, 9.0)), "the threshold is above the tallest stack");
        assert_eq!(value_range(&stacked, &[false, true]), Some((0.0, 9.0)));
        assert_eq!(value_range(&stacked, &[true, true]), None, "nothing shown has no range");
        let negative = chart("title: T\nkind: bar\ncategories: [a, b]\nseries:\n  - name: x\n    values: [-2, 5]\n");
        assert_eq!(value_range(&negative, &[]), Some((-2.0, 5.0)));
        let line = chart("title: T\nkind: line\ncategories: [a, b]\nseries:\n  - name: x\n    values: [40, 50]\n");
        assert_eq!(value_range(&line, &[]), Some((40.0, 50.0)), "a line need not start at zero");
        let area = chart("title: T\nkind: line\nfill: area\ncategories: [a, b]\nseries:\n  - name: x\n    values: [40, 50]\n");
        assert_eq!(value_range(&area, &[]), Some((0.0, 50.0)), "an area starts at zero");
    }

    #[test]
    fn a_horizontal_bar_chart_grows_a_row_per_category() {
        let few = chart("title: T\nkind: bar\norientation: horizontal\ncategories: [a, b]\nseries:\n  - name: x\n    values: [1, 2]\n");
        assert_eq!(height(&few, 220.0), 220.0);
        let labels: Vec<String> = (0..20).map(|i| format!("c{i}")).collect();
        let values: Vec<&str> = vec!["1"; 20];
        let many = chart(&format!("title: T\nkind: bar\norientation: horizontal\ncategories: [{}]\nseries:\n  - name: x\n    values: [{}]\n", labels.join(", "), values.join(", ")));
        assert_eq!(height(&many, 220.0), 20.0 * ROW + 24.0);
    }
}
