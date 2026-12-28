//! A chart card laid out for the phone: `ktrlr_chart` says what it means and where bars and ticks go, and this turns that into lines,
//! bars and words at points of a given width. Swift paints them and decides nothing. The desktop draws the same rules with its own
//! painter (`src/markdown/chart`).

use ktrlr_chart::bands::{self, BAR_RADIUS, DOTS_FROM_BAND, GAP, LABEL_SHARE};
use ktrlr_chart::plot::{self, COMPACT_PLOT_HEIGHT, PLOT_HEIGHT, X_TICK_SPACING, Y_TICK_SPACING};
use ktrlr_chart::{Chart, Kind, runs, scale};

/// The room between a label and the plot.
const LABEL_GAP: f32 = 6.0;
const EDGE: f32 = 10.0;
/// The widest a category's label gets under a chart.
const NAME_MAX: f32 = 120.0;

/// What stands around the plot.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChartCard {
    pub title: String,
    /// "As of 21:40", when the chart says when its data is from.
    pub as_of: Option<String>,
    /// The series in the order of their colours. Empty for a chart of figures.
    pub series: Vec<ChartSeries>,
    /// The tiles of a chart of figures, which has no plot.
    pub figures: Vec<ChartFigure>,
    /// Series past the eighth, which no chart draws.
    pub folded: u32,
    /// Whether the names of the series need a legend: one series over categories is named by the title.
    pub has_legend: bool,
    pub links: Vec<ChartLink>,
}

/// A page about the chart, always an http or https address.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChartLink {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChartSeries {
    pub name: String,
    /// Its last value, for a screen reader, which cannot see the plot.
    pub last: String,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChartFigure {
    pub name: String,
    pub value: String,
    /// Its course from left to right, each part from 0 to 1 with 0 at the top. Empty with fewer than two values.
    pub course: Vec<ChartPoint>,
}

#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct ChartPoint {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ChartRuleKind {
    Grid,
    Threshold,
}

/// A hairline from one point to another.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChartRule {
    pub kind: ChartRuleKind,
    pub from: ChartPoint,
    pub to: ChartPoint,
}

/// A bar in the colour of series `series`. The radii go clockwise from the top left corner.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChartBar {
    pub series: u32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub radii: Vec<f32>,
}

/// A stretch of a line without a gap.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChartStroke {
    pub series: u32,
    pub points: Vec<ChartPoint>,
    /// A dot on each point: a lone value has no line to draw.
    pub dots: bool,
    /// Where the fill under the line ends. None for a line without one.
    pub floor: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ChartAnchor {
    Leading,
    Center,
    Trailing,
}

/// Words whose `anchor` edge is at `x` and whose middle is at `y`.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChartLabel {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub anchor: ChartAnchor,
}

#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct ChartPlot {
    pub height: f32,
    pub rules: Vec<ChartRule>,
    pub bars: Vec<ChartBar>,
    pub strokes: Vec<ChartStroke>,
    pub labels: Vec<ChartLabel>,
}

/// The size of the labels: the font's, and the width of one of its digits, which says how much room a label takes.
#[derive(Clone, Copy, Debug, uniffi::Record)]
pub struct ChartType {
    pub font: f32,
    pub digit: f32,
}

impl ChartType {
    fn width(&self, text: &str) -> f32 {
        text.chars().count() as f32 * self.digit
    }

    fn widest<'a>(&self, texts: impl IntoIterator<Item = &'a String>) -> f32 {
        texts.into_iter().map(|text| self.width(text)).fold(0.0, f32::max)
    }

    fn fit(&self, text: &str, room: f32) -> String {
        if self.width(text) <= room {
            return text.to_owned();
        }
        let kept = ((room / self.digit).floor() as usize).saturating_sub(1).max(1);
        format!("{}\u{2026}", text.chars().take(kept).collect::<String>().trim_end())
    }
}

fn read(data: &str) -> Option<Chart> {
    ktrlr_chart::from_json(&serde_json::from_str(data).ok()?).ok()
}

/// When a chart card's data is from, in seconds since the Unix epoch; None when it does not say so in UTC.
#[uniffi::export]
pub fn chart_as_of(data: String) -> Option<i64> {
    plot::as_of_seconds(read(&data)?.as_of.as_deref()?)
}

/// The words around a chart card's plot. `data` is the card's data as JSON and `offset_secs` the phone's zone ahead of UTC at
/// `chart_as_of`. None for data that is not a chart.
#[uniffi::export]
pub fn chart_card(data: String, offset_secs: i64) -> Option<ChartCard> {
    let chart = read(&data)?;
    let last = |series: &ktrlr_chart::Series| {
        let unit = series.unit.as_ref().unwrap_or(chart.value_unit());
        plot::current(series).map_or_else(|| "-".to_owned(), |value| unit.format_value(value))
    };
    let (mut series, mut figures) = (Vec::new(), Vec::new());
    for one in &chart.series {
        if chart.kind == Kind::Stat {
            figures.push(ChartFigure { name: one.name.clone(), value: last(one), course: course(&one.values) });
        } else {
            series.push(ChartSeries { name: one.name.clone(), last: last(one) });
        }
    }
    let as_of = chart.as_of.as_deref().map(|raw| plot::as_of_label(raw, offset_secs));
    let links = chart.links.iter().map(|link| ChartLink { label: link.label.clone(), url: link.url.clone() }).collect();
    Some(ChartCard {
        title: chart.title.clone(),
        as_of,
        series,
        figures,
        folded: chart.folded.len() as u32,
        has_legend: !(chart.kind.banded() && chart.series.len() == 1 && chart.folded.is_empty()),
        links,
    })
}

fn course(values: &[Option<f64>]) -> Vec<ChartPoint> {
    let shown: Vec<(usize, f64)> = values.iter().enumerate().filter_map(|(i, v)| v.map(|v| (i, v))).collect();
    if shown.len() < 2 {
        return Vec::new();
    }
    let (lo, hi) = shown.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (_, v)| (lo.min(*v), hi.max(*v)));
    let span = (values.len() - 1) as f32;
    let up = |v: f64| if hi > lo { ((v - lo) / (hi - lo)) as f32 } else { 0.5 };
    shown.into_iter().map(|(i, v)| ChartPoint { x: i as f32 / span, y: 1.0 - up(v) }).collect()
}

/// The plot of a chart card at `width` points. `compact` is the lower one of a feed's column. None for data that is not a chart, a chart
/// of figures and a width that leaves no room.
#[uniffi::export]
pub fn chart_plot(data: String, width: f32, compact: bool, text: ChartType, offset_secs: i64) -> Option<ChartPlot> {
    let chart = read(&data)?;
    let base = if compact { COMPACT_PLOT_HEIGHT } else { PLOT_HEIGHT };
    match chart.kind {
        Kind::Stat => None,
        Kind::Timeseries => over_time(&chart, width, base, text, offset_secs as f64),
        _ => over_bands(&chart, width, bands::height(&chart, base), text),
    }
}

/// A value to its place on an axis that runs from `from` to `to`.
#[derive(Clone, Copy)]
struct Axis {
    lo: f64,
    hi: f64,
    from: f32,
    to: f32,
}

impl Axis {
    fn at(&self, value: f64) -> f32 {
        if self.hi <= self.lo {
            return self.from;
        }
        self.from + ((value - self.lo) / (self.hi - self.lo)) as f32 * (self.to - self.from)
    }
}

/// Where the plot sits within the drawing.
#[derive(Clone, Copy)]
struct Frame {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Frame {
    fn has_room(&self) -> bool {
        self.right - self.left >= 20.0 && self.bottom - self.top >= 20.0
    }

    fn across(&self, kind: ChartRuleKind, y: f32) -> ChartRule {
        ChartRule { kind, from: ChartPoint { x: self.left, y }, to: ChartPoint { x: self.right, y } }
    }

    fn down(&self, kind: ChartRuleKind, x: f32) -> ChartRule {
        ChartRule { kind, from: ChartPoint { x, y: self.top }, to: ChartPoint { x, y: self.bottom } }
    }
}

fn labelled(chart: &Chart) -> impl Iterator<Item = f64> + '_ {
    chart.thresholds.iter().filter(|t| t.label.is_some()).map(|t| t.value)
}

/// The value axis of a chart that stands up: its frame, its scale, and its grid with the labels on the left.
fn upright(chart: &Chart, (lo, hi): (f64, f64), from_zero: bool, (width, height): (f32, f32), text: ChartType, plot: &mut ChartPlot) -> Option<(Frame, Axis)> {
    let target = (height / Y_TICK_SPACING).round().max(2.0) as usize;
    let axis = scale::value_axis(lo, hi, from_zero, target, chart.value_unit());
    let names = axis.labels(chart.value_unit());
    let left = text.widest(&names) + LABEL_GAP * 2.0;
    let below = text.font + EDGE;
    let top = scale::threshold_headroom(text.font / 2.0 + 2.0, below, height, text.font, &axis, labelled(chart));
    let frame = Frame { left, top, right: width - EDGE, bottom: height - below };
    if !frame.has_room() {
        return None;
    }
    let value = Axis { lo: axis.min(), hi: axis.max(), from: frame.bottom, to: frame.top };
    for (name, tick) in names.into_iter().zip(&axis.ticks) {
        let y = value.at(*tick);
        plot.rules.push(frame.across(ChartRuleKind::Grid, y));
        plot.labels.push(ChartLabel { text: name, x: left - LABEL_GAP, y, anchor: ChartAnchor::Trailing });
    }
    Some((frame, value))
}

fn limits_across(chart: &Chart, frame: Frame, value: Axis, text: ChartType, plot: &mut ChartPlot) {
    for limit in &chart.thresholds {
        let y = value.at(limit.value);
        plot.rules.push(frame.across(ChartRuleKind::Threshold, y));
        if let Some(name) = &limit.label {
            let middle = scale::threshold_label_y(y, text.font) + text.font * 0.6;
            plot.labels.push(ChartLabel { text: name.clone(), x: frame.right - 2.0, y: middle, anchor: ChartAnchor::Trailing });
        }
    }
}

fn over_time(chart: &Chart, width: f32, height: f32, text: ChartType, offset: f64) -> Option<ChartPlot> {
    let range = plot::with_thresholds(chart, chart.visible_range(&[], 0..=chart.len() - 1)?);
    let mut plot = ChartPlot { height, ..ChartPlot::default() };
    let (frame, value) = upright(chart, range, chart.area, (width, height), text, &mut plot)?;
    let (start, end) = plot::full_span(chart);
    let time = Axis { lo: start, hi: end, from: frame.left, to: frame.right };
    let target = ((frame.right - frame.left) / X_TICK_SPACING).floor().max(1.0) as usize;
    let (ticks, interval) = scale::time_ticks(start, end, target, offset);
    for tick in ticks {
        let (x, name) = (time.at(tick), scale::time_label(tick, interval, offset));
        let half = text.width(&name) / 2.0;
        if x - half >= LABEL_GAP && x + half <= width {
            plot.labels.push(ChartLabel { text: name, x, y: under(frame, text), anchor: ChartAnchor::Center });
        }
    }
    limits_across(chart, frame, value, text, &mut plot);
    strokes(chart, frame, value, |i| time.at(chart.times[i]), false, &mut plot);
    Some(plot)
}

/// The middle of the labels under a plot.
fn under(frame: Frame, text: ChartType) -> f32 {
    frame.bottom + LABEL_GAP + text.font / 2.0
}

fn strokes(chart: &Chart, frame: Frame, value: Axis, x: impl Fn(usize) -> f32, dots: bool, plot: &mut ChartPlot) {
    for (i, series) in chart.series.iter().enumerate() {
        for run in runs(&series.values) {
            let points: Vec<ChartPoint> = run.iter().filter_map(|&at| Some(ChartPoint { x: x(at), y: value.at(series.values[at]?) })).collect();
            let dots = dots || points.len() == 1;
            plot.strokes.push(ChartStroke { series: i as u32, points, dots, floor: chart.area.then_some(frame.bottom) });
        }
    }
}

fn over_bands(chart: &Chart, width: f32, height: f32, text: ChartType) -> Option<ChartPlot> {
    let range = bands::value_range(chart, &[])?;
    let starts = bands::band_starts(chart);
    let mut plot = ChartPlot { height, ..ChartPlot::default() };
    if matches!(chart.kind, Kind::Bar { horizontal: true, .. }) {
        let (frame, value) = sideways(chart, range, &starts, (width, height), text, &mut plot)?;
        bars(chart, frame, value, &starts, true, &mut plot);
        return Some(plot);
    }
    let from_zero = chart.kind != Kind::Line || chart.area;
    let (frame, value) = upright(chart, range, from_zero, (width, height), text, &mut plot)?;
    names_under(chart, frame, &starts, text, &mut plot);
    if chart.kind == Kind::Line {
        let length = frame.right - frame.left;
        let middle = |i: usize| {
            let (start, band) = bands::band_span(&starts, length, i);
            frame.left + start + band / 2.0
        };
        strokes(chart, frame, value, middle, length / chart.categories.len() as f32 >= DOTS_FROM_BAND, &mut plot);
    } else {
        bars(chart, frame, value, &starts, false, &mut plot);
    }
    limits_across(chart, frame, value, text, &mut plot);
    Some(plot)
}

/// Category names under a plot, or a histogram's edges.
fn names_under(chart: &Chart, frame: Frame, starts: &[f32], text: ChartType, plot: &mut ChartPlot) {
    let (length, y) = (frame.right - frame.left, under(frame, text));
    let mut name = |text: String, x: f32| plot.labels.push(ChartLabel { text, x: frame.left + x, y, anchor: ChartAnchor::Center });
    if chart.kind == Kind::Histogram {
        let step = chart.edges.windows(2).map(|w| w[1] - w[0]).fold(f64::INFINITY, f64::min);
        let edges: Vec<String> = chart.edges.iter().map(|edge| chart.unit.format(*edge, step)).collect();
        let at: Vec<f32> = starts.iter().map(|start| start * length).collect();
        let widths: Vec<f32> = edges.iter().map(|edge| text.width(edge)).collect();
        for i in bands::edge_labels(&at, &widths, LABEL_GAP) {
            name(edges[i].clone(), at[i]);
        }
        return;
    }
    let band = length / chart.categories.len() as f32;
    let every = bands::label_every(band, text.widest(&chart.categories).min(NAME_MAX), LABEL_GAP);
    for (i, category) in chart.categories.iter().enumerate().step_by(every) {
        let (start, band_length) = bands::band_span(starts, length, i);
        name(text.fit(category, band * every as f32 - LABEL_GAP), start + band_length / 2.0);
    }
}

/// The axes of bars that lie: names on the left, values below, and a limit's label over the plot, where it covers no bar.
fn sideways(chart: &Chart, (lo, hi): (f64, f64), starts: &[f32], (width, height): (f32, f32), text: ChartType, plot: &mut ChartPlot) -> Option<(Frame, Axis)> {
    let target = (width / X_TICK_SPACING).round().max(2.0) as usize;
    let axis = scale::value_axis(lo, hi, true, target, chart.value_unit());
    let values = axis.labels(chart.value_unit());
    let left = text.widest(&chart.categories).min(width * LABEL_SHARE) + LABEL_GAP * 2.0;
    let top = if labelled(chart).next().is_some() { text.font + 8.0 } else { 4.0 };
    let frame = Frame { left, top, right: width - text.widest(&values) / 2.0 - 4.0, bottom: height - text.font - EDGE };
    if !frame.has_room() {
        return None;
    }
    let value = Axis { lo: axis.min(), hi: axis.max(), from: frame.left, to: frame.right };
    for (name, tick) in values.into_iter().zip(&axis.ticks) {
        let x = value.at(*tick);
        plot.rules.push(frame.down(ChartRuleKind::Grid, x));
        plot.labels.push(ChartLabel { text: name, x, y: under(frame, text), anchor: ChartAnchor::Center });
    }
    for (i, category) in chart.categories.iter().enumerate() {
        let (start, band) = bands::band_span(starts, frame.bottom - frame.top, i);
        plot.labels.push(ChartLabel { text: text.fit(category, left - LABEL_GAP * 2.0), x: left - LABEL_GAP, y: top + start + band / 2.0, anchor: ChartAnchor::Trailing });
    }
    for limit in &chart.thresholds {
        let x = value.at(limit.value);
        plot.rules.push(frame.down(ChartRuleKind::Threshold, x));
        if let Some(name) = &limit.label {
            plot.labels.push(ChartLabel { text: name.clone(), x, y: top - LABEL_GAP - text.font / 2.0, anchor: ChartAnchor::Center });
        }
    }
    Some((frame, value))
}

fn bars(chart: &Chart, frame: Frame, value: Axis, starts: &[f32], lying: bool, plot: &mut ChartPlot) {
    let (origin, length) = if lying { (frame.top, frame.bottom - frame.top) } else { (frame.left, frame.right - frame.left) };
    let stacked = matches!(chart.kind, Kind::Bar { stacked: true, .. });
    let zero = value.at(0.0);
    // From the baseline to the data end, whichever way that is.
    let mut bar = |series: usize, along: f32, thick: f32, from: f32, to: f32, rounded: bool| {
        let radius = if rounded { BAR_RADIUS.min(thick / 2.0).min((to - from).abs()) } else { 0.0 };
        let (start, span) = (from.min(to), (to - from).abs());
        let (x, y, width, height) = if lying { (start, along, span, thick) } else { (along, start, thick, span) };
        let radii = match (lying, to > from) {
            (false, false) => [radius, radius, 0.0, 0.0],
            (false, true) => [0.0, 0.0, radius, radius],
            (true, true) => [0.0, radius, radius, 0.0],
            (true, false) => [radius, 0.0, 0.0, radius],
        };
        plot.bars.push(ChartBar { series: series as u32, x, y, width, height, radii: radii.to_vec() });
    };
    for at in 0..chart.categories.len() {
        let (start, band) = bands::band_span(starts, length, at);
        let (offset, thick) = bands::slots(band, if stacked { 1 } else { chart.series.len() }, chart.kind == Kind::Histogram);
        let along = origin + start + offset;
        if stacked {
            let parts: Vec<(usize, f64)> = chart.series.iter().enumerate().filter_map(|(i, s)| s.values[at].filter(|v| *v > 0.0).map(|v| (i, v))).collect();
            let mut sum = 0.0;
            for (n, (i, part)) in parts.iter().enumerate() {
                let (from, to) = (value.at(sum), value.at(sum + part));
                sum += part;
                // The gap comes off the far end, so the stack still starts on the baseline.
                let to = if lying { (to - GAP).max(from) } else { (to + GAP).min(from) };
                bar(*i, along, thick, from, to, n + 1 == parts.len());
            }
            continue;
        }
        for (i, series) in chart.series.iter().enumerate() {
            if let Some(v) = series.values[at] {
                bar(i, along + i as f32 * (thick + GAP), thick, zero, value.at(v), true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const TEXT: ChartType = ChartType { font: 11.0, digit: 7.0 };
    const WIDTH: f32 = 340.0;

    fn plot(data: Value) -> ChartPlot {
        chart_plot(data.to_string(), WIDTH, true, TEXT, 0).expect("a chart with a plot")
    }

    fn inside(plot: &ChartPlot) {
        let ok = |x: f32, y: f32| (0.0..=WIDTH).contains(&x) && (0.0..=plot.height).contains(&y);
        assert!(plot.labels.iter().all(|l| ok(l.x, l.y)), "{:?}", plot.labels);
        assert!(plot.bars.iter().all(|b| ok(b.x, b.y) && ok(b.x + b.width, b.y + b.height)), "{:?}", plot.bars);
        assert!(plot.strokes.iter().flat_map(|s| &s.points).all(|p| ok(p.x, p.y)), "{:?}", plot.strokes);
        assert!(plot.rules.iter().all(|r| ok(r.from.x, r.from.y) && ok(r.to.x, r.to.y)), "{:?}", plot.rules);
    }

    #[test]
    fn a_line_over_time_breaks_at_a_gap_and_a_lone_value_is_a_dot() {
        let drawn = plot(
            json!({"title": "Rate", "start": 1_796_744_400, "step": 600, "unit": "percent", "series": [{"name": "a", "values": [10, 20, null, 40]}], "thresholds": [{"value": 50, "label": "limit"}]}),
        );
        inside(&drawn);
        assert_eq!(drawn.height, COMPACT_PLOT_HEIGHT);
        assert_eq!(drawn.strokes.iter().map(|s| (s.points.len(), s.dots)).collect::<Vec<_>>(), [(2, false), (1, true)]);
        assert!(drawn.strokes[0].points[1].y < drawn.strokes[0].points[0].y, "a larger value is higher up");
        assert!(drawn.labels.iter().any(|l| l.text == "limit"));
        assert_eq!(drawn.rules.iter().filter(|r| r.kind == ChartRuleKind::Threshold).count(), 1);
    }

    #[test]
    fn bars_stand_on_the_baseline_and_a_stack_rounds_only_its_end() {
        let grouped = plot(json!({"title": "T", "kind": "bar", "categories": ["a", "b"], "series": [{"name": "x", "values": [3, 5]}, {"name": "y", "values": [4, null]}]}));
        inside(&grouped);
        assert_eq!(grouped.bars.iter().map(|b| b.series).collect::<Vec<_>>(), [0, 1, 0]);
        let floor = grouped.bars[0].y + grouped.bars[0].height;
        assert!(grouped.bars.iter().all(|b| (b.y + b.height - floor).abs() < 0.01), "one baseline");

        let stacked = plot(json!({"title": "T", "kind": "bar", "layout": "stacked", "categories": ["a"], "series": [{"name": "x", "values": [3]}, {"name": "y", "values": [4]}]}));
        assert_eq!(stacked.bars[0].radii, [0.0; 4]);
        assert!(stacked.bars[1].radii[0] > 0.0 && stacked.bars[1].radii[2] == 0.0);
    }

    #[test]
    fn lying_bars_keep_their_names_on_the_left_and_a_row_for_each() {
        let names: Vec<String> = (0..12).map(|i| format!("a rather long category name {i}")).collect();
        let drawn = plot(json!({"title": "T", "kind": "bar", "orientation": "horizontal", "categories": names, "series": [{"name": "x", "values": (1..=12).collect::<Vec<_>>()}]}));
        inside(&drawn);
        assert_eq!(drawn.height, 12.0 * bands::ROW + 24.0);
        assert!(drawn.labels.iter().any(|l| l.text.ends_with('\u{2026}')), "a name that does not fit is cut");
        assert!(drawn.bars.iter().all(|b| b.x == drawn.bars[0].x) && drawn.bars[11].width > drawn.bars[0].width);
    }

    #[test]
    fn a_chart_of_figures_has_tiles_and_no_plot() {
        let data = json!({"title": "Today", "kind": "stat", "as_of": "2026-12-08T21:40Z", "series": [{"name": "Visits", "values": [10, 30, 20]}, {"name": "Errors", "values": [2]}]});
        assert_eq!(chart_plot(data.to_string(), WIDTH, true, TEXT, 0), None);
        let card = chart_card(data.to_string(), 3600).unwrap();
        assert_eq!(card.as_of.as_deref(), Some("As of 22:40"));
        assert_eq!(card.figures[0].course, [ChartPoint { x: 0.0, y: 1.0 }, ChartPoint { x: 0.5, y: 0.0 }, ChartPoint { x: 1.0, y: 0.5 }]);
        assert!(card.figures[1].course.is_empty() && card.series.is_empty());
        assert_eq!(chart_card("{}".into(), 0), None, "data that is not a chart");
    }

    #[test]
    fn no_room_draws_nothing() {
        let data = json!({"title": "T", "kind": "line", "categories": ["a", "b"], "series": [{"name": "x", "values": [1, 2]}]});
        assert_eq!(chart_plot(data.to_string(), 30.0, true, TEXT, 0), None);
    }
}
