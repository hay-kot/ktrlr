//! The `ktrlr-chart` fence: a chart of data the document carries. ktrlr never runs a query, so
//! the fence is everything the chart draws and it reads the same offline and years later
//! (`.hive/design-docs/2026-12-08-native-graph-views.md`, "Proposal 1"). `parse` and the checks
//! here are plain functions; `scale` and `unit` hold the tick and number math, `render` draws a
//! time plot, `bands` a plot over categories or bins, `stat` the tiles.

mod bands;
mod interact;
mod render;
pub mod scale;
mod stat;
pub mod unit;

use serde::Deserialize;

pub use render::render;
pub use unit::Unit;

/// Series drawn; the rest fold into "N more series" (the palette has 8 slots).
pub const MAX_SERIES: usize = 8;
/// Values in one series: about two per pixel on a wide pane.
pub const MAX_VALUES: usize = 1500;
/// Categories or bins on a band axis: past this a bar is thinner than its 2 px gap on a narrow pane.
pub const MAX_CATEGORIES: usize = 100;
/// Threshold lines: more turn the plot into a grid.
pub const MAX_THRESHOLDS: usize = 4;
/// The fence body, so a document stays readable as text and a feed card stays under the kv cap.
pub const MAX_BODY: usize = 256 * 1024;

/// The chart kinds this version draws, in the order an error lists them.
pub const KINDS: &[&str] = &["timeseries", "bar", "line", "histogram", "stat"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Values over unix time: `times`.
    Timeseries,
    /// One bar per category and series: `categories`.
    Bar { horizontal: bool, stacked: bool },
    /// A line over ordered categories that are not times: `categories`.
    Line,
    /// One series counted into bins: `edges`, and `categories` holds each bin's label.
    Histogram,
    /// One tile per series: its last value and a sparkline.
    Stat,
}

impl Kind {
    /// A band axis: categories or bins rather than time.
    pub fn banded(self) -> bool {
        matches!(self, Kind::Bar { .. } | Kind::Line | Kind::Histogram)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub title: String,
    pub kind: Kind,
    pub unit: Unit,
    /// The header's "As of" text, ready to show.
    pub as_of: Option<String>,
    pub area: bool,
    /// One unix second per value, ascending. Empty unless the kind is `Timeseries`.
    pub times: Vec<f64>,
    /// One label per value: a bar or line chart's categories, a histogram's bins. Empty otherwise.
    pub categories: Vec<String>,
    /// A histogram's bin edges, one more than its values. Empty otherwise.
    pub edges: Vec<f64>,
    /// The first `MAX_SERIES` series, in the document's order: a series' colour is its position.
    pub series: Vec<Series>,
    /// Series past `MAX_SERIES`: not drawn, but the table view lists them.
    pub folded: Vec<Series>,
    pub thresholds: Vec<Threshold>,
    pub links: Vec<Link>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub name: String,
    /// `None` is a gap.
    pub values: Vec<Option<f64>>,
    /// A stat tile's own unit, over the chart's. Other kinds draw every series on one axis, in the chart's unit.
    pub unit: Option<Unit>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Threshold {
    pub value: f64,
    pub label: Option<String>,
}

#[derive(Deserialize)]
struct Raw {
    title: Option<String>,
    kind: Option<String>,
    unit: Option<String>,
    as_of: Option<String>,
    fill: Option<String>,
    orientation: Option<String>,
    layout: Option<String>,
    start: Option<f64>,
    step: Option<f64>,
    times: Option<Vec<f64>>,
    categories: Option<Vec<serde_yaml::Value>>,
    edges: Option<Vec<f64>>,
    series: Option<Vec<RawSeries>>,
    #[serde(default)]
    thresholds: Vec<Threshold>,
    #[serde(default)]
    links: Vec<Link>,
}

#[derive(Deserialize)]
struct RawSeries {
    name: String,
    values: Vec<Option<f64>>,
    unit: Option<String>,
}

fn kind_of(raw: &Raw) -> Result<Kind, String> {
    let choice = |key: &str, value: Option<&str>, options: [&str; 2]| match value {
        None => Ok(false),
        Some(v) if v == options[0] => Ok(false),
        Some(v) if v == options[1] => Ok(true),
        Some(v) => Err(format!("{key} `{v}` is not supported; use {} or {}", options[0], options[1])),
    };
    Ok(match raw.kind.as_deref().unwrap_or("timeseries") {
        "timeseries" => Kind::Timeseries,
        "bar" => Kind::Bar { horizontal: choice("orientation", raw.orientation.as_deref(), ["vertical", "horizontal"])?, stacked: choice("layout", raw.layout.as_deref(), ["grouped", "stacked"])? },
        "line" => Kind::Line,
        "histogram" => Kind::Histogram,
        "stat" => Kind::Stat,
        other => return Err(format!("kind `{other}` is not supported; use {}", KINDS.join(", "))),
    })
}

/// A category as written: YAML reads `2024` or `1.10` as a number, and the label is its text.
fn category_label(value: &serde_yaml::Value) -> Result<String, String> {
    match value {
        serde_yaml::Value::String(s) => Ok(s.clone()),
        serde_yaml::Value::Number(n) => Ok(n.to_string()),
        serde_yaml::Value::Bool(b) => Ok(b.to_string()),
        _ => Err("each category must be a label: text or a number".into()),
    }
}

/// The chart a fence body describes, or the reason it is not one.
pub fn parse(body: &str) -> Result<Chart, String> {
    if body.len() > MAX_BODY {
        return Err(format!("the body is {} KiB; the limit is {} KiB", body.len().div_ceil(1024), MAX_BODY / 1024));
    }
    let raw: Raw = serde_yaml::from_str(body).map_err(|e| e.to_string())?;
    let title = raw.title.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned).ok_or("title is required")?;
    let kind = kind_of(&raw)?;
    let area = match raw.fill.as_deref() {
        None | Some("none") => false,
        Some("area") if matches!(kind, Kind::Timeseries | Kind::Line) => true,
        Some("area") => return Err("fill: area is for timeseries and line charts".into()),
        Some(other) => return Err(format!("fill `{other}` is not supported; use area")),
    };
    let series = raw.series.filter(|s| !s.is_empty()).ok_or("series is required: give at least one series with a name and values")?;
    for s in &series {
        if s.values.is_empty() && (kind == Kind::Stat || s.name == series[0].name) {
            return Err(format!("series `{}` has no values", s.name));
        }
        if s.values.len() > MAX_VALUES {
            return Err(format!("series `{}` has {} values; the limit is {MAX_VALUES}, so widen the step", s.name, s.values.len()));
        }
    }
    let count = series[0].values.len();
    let (mut times, mut categories, mut edges) = (Vec::new(), Vec::new(), Vec::new());
    let axis = match kind {
        Kind::Timeseries => {
            times = time_axis(raw.start, raw.step, raw.times, count, &series[0].name)?;
            Some("the time axis")
        }
        Kind::Bar { .. } | Kind::Line => {
            let given = raw.categories.ok_or_else(|| format!("categories is required for a {} chart: one label per value", KINDS[if kind == Kind::Line { 2 } else { 1 }]))?;
            categories = given.iter().map(category_label).collect::<Result<_, _>>()?;
            if categories.len() != count {
                return Err(format!("categories has {} entries but series `{}` has {count} values", categories.len(), series[0].name));
            }
            Some("categories")
        }
        Kind::Histogram => {
            if series.len() > 1 {
                return Err("a histogram draws one series; put another in its own chart".into());
            }
            edges = raw.edges.ok_or("edges is required for a histogram: the bin edges, one more than the values")?;
            if edges.iter().any(|e| !e.is_finite()) || edges.windows(2).any(|w| w[1] <= w[0]) {
                return Err("edges must be numbers in ascending order".into());
            }
            if edges.len() != count + 1 {
                return Err(format!("edges has {} entries but series `{}` has {count} values; give one more edge than values", edges.len(), series[0].name));
            }
            None
        }
        Kind::Stat => None,
    };
    if kind.banded() && count > MAX_CATEGORIES {
        return Err(format!("the chart has {count} categories; the limit is {MAX_CATEGORIES}"));
    }
    if let Some(axis) = axis {
        for s in &series {
            if s.values.len() != count {
                return Err(format!("series `{}` has {} values but {axis} has {count}", s.name, s.values.len()));
            }
        }
    }
    if let Kind::Bar { stacked: true, .. } = kind
        && let Some((s, v)) = series.iter().find_map(|s| s.values.iter().flatten().find(|v| **v < 0.0).map(|v| (s, v)))
    {
        return Err(format!("stacked bars need values of 0 or more; series `{}` has {v}", s.name));
    }
    if !raw.thresholds.is_empty() {
        if !matches!(kind, Kind::Timeseries | Kind::Line | Kind::Bar { .. }) {
            return Err("thresholds are for timeseries, line and bar charts".into());
        }
        if raw.thresholds.len() > MAX_THRESHOLDS {
            return Err(format!("{} thresholds; the limit is {MAX_THRESHOLDS}", raw.thresholds.len()));
        }
        if raw.thresholds.iter().any(|t| !t.value.is_finite()) {
            return Err("a threshold's value must be a number".into());
        }
    }
    for link in &raw.links {
        if !is_web_url(&link.url) {
            return Err(format!("link `{}` must be an http or https URL", link.label));
        }
    }
    let unit = Unit::parse(raw.unit.as_deref().unwrap_or(""));
    if kind == Kind::Histogram {
        categories = bin_labels(&edges, &unit);
    }
    let mut series: Vec<Series> = series
        .into_iter()
        .map(|s| Series { name: s.name, values: s.values.into_iter().map(|v| v.filter(|v| v.is_finite())).collect(), unit: s.unit.filter(|_| kind == Kind::Stat).map(|u| Unit::parse(&u)) })
        .collect();
    let folded = series.split_off(series.len().min(MAX_SERIES));
    Ok(Chart { title, kind, unit, as_of: raw.as_of.as_deref().map(as_of_label), area, times, categories, edges, series, folded, thresholds: raw.thresholds, links: raw.links })
}

fn time_axis(start: Option<f64>, step: Option<f64>, times: Option<Vec<f64>>, count: usize, first: &str) -> Result<Vec<f64>, String> {
    match (start, step, times) {
        (Some(start), Some(step), None) => {
            if !(step.is_finite() && step > 0.0) {
                return Err("step must be above 0".into());
            }
            if !start.is_finite() {
                return Err("start must be a number of unix seconds".into());
            }
            Ok((0..count).map(|i| start + step * i as f64).collect())
        }
        (None, None, Some(times)) => {
            if times.iter().any(|t| !t.is_finite()) || times.windows(2).any(|w| w[1] <= w[0]) {
                return Err("times must be unix seconds in ascending order".into());
            }
            if times.len() != count {
                return Err(format!("times has {} entries but series `{first}` has {count} values", times.len()));
            }
            Ok(times)
        }
        (start, step, Some(_)) if start.is_some() || step.is_some() => Err("give either start and step, or times, not both".into()),
        _ => Err("give start and step, or times, so the values have a time".into()),
    }
}

/// "0 to 10 ms" per bin: both edges in the unit, at the decimals the narrowest bin needs.
fn bin_labels(edges: &[f64], unit: &Unit) -> Vec<String> {
    let step = edges.windows(2).map(|w| w[1] - w[0]).fold(f64::INFINITY, f64::min);
    edges.windows(2).map(|w| format!("{} to {}", unit.format(w[0], step), unit.format(w[1], step))).collect()
}

/// Only web pages open from a chart: a link comes from an agent's text.
pub fn is_web_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    ["http://", "https://"].iter().any(|scheme| lower.strip_prefix(scheme).is_some_and(|rest| !rest.is_empty())) && !url.contains(char::is_whitespace)
}

/// "As of 21:40" for an ISO time: a UTC stamp (`2026-12-08T21:40Z`) on this computer's clock, one with its own zone as
/// written, anything else as written.
pub fn as_of_label(raw: &str) -> String {
    let raw = raw.trim();
    let utc = if raw.len() == 17 && raw.ends_with('Z') { format!("{}:00Z", &raw[..16]) } else { raw.to_owned() };
    if utc.ends_with('Z') && crate::ui::time::unix_seconds(&utc).is_some() {
        return format!("As of {}", &crate::ui::time::clock(&utc)[..5]);
    }
    let clock = raw.split_once('T').map(|(_, time)| time).and_then(|time| time.get(..5)).filter(|t| t.as_bytes()[2] == b':' && t.bytes().filter(u8::is_ascii_digit).count() == 4);
    format!("As of {}", clock.unwrap_or(raw.trim()))
}

impl Chart {
    /// Values per series on the chart's axis: times, categories or bins. A stat chart's series each have their own.
    pub fn len(&self) -> usize {
        self.series[0].values.len()
    }

    /// The unit of the values: a histogram's `unit` is its edges', and its values are counts.
    pub fn value_unit(&self) -> &Unit {
        if self.kind == Kind::Histogram { &Unit::None } else { &self.unit }
    }

    /// The table's first column: what each row is.
    pub fn axis_name(&self) -> &'static str {
        match self.kind {
            Kind::Timeseries => "Time",
            Kind::Histogram => "Bin",
            _ => "Category",
        }
    }

    /// Row `index`'s label: its time on a clock `offset` seconds ahead of UTC, or its category or bin.
    pub fn row_label(&self, index: usize, offset: f64) -> String {
        match self.times.get(index) {
            Some(time) => scale::stamp(*time, offset),
            None => self.categories.get(index).cloned().unwrap_or_default(),
        }
    }

    /// The smallest and largest value at `indices` of the series `hidden` does not mark (a missing entry is shown), or
    /// `None` when every such value is a gap.
    pub fn visible_range(&self, hidden: &[bool], indices: std::ops::RangeInclusive<usize>) -> Option<(f64, f64)> {
        let shown = self.series.iter().enumerate().filter(|(i, _)| !hidden.get(*i).copied().unwrap_or(false));
        let mut values = shown.flat_map(|(_, s)| s.values.get(indices.clone()).unwrap_or_default().iter().flatten().copied());
        let first = values.next()?;
        Some(values.fold((first, first), |(lo, hi), v| (lo.min(v), hi.max(v))))
    }
}

/// The index runs of `values` between gaps: a line breaks at each gap.
pub fn runs(values: &[Option<f64>]) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    let mut open = false;
    for (i, v) in values.iter().enumerate() {
        match (v, open) {
            (Some(_), true) => out.last_mut().expect("a run is open").push(i),
            (Some(_), false) => {
                out.push(vec![i]);
                open = true;
            }
            (None, _) => open = false,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEPPED: &str = "title: Request rate\nunit: req/s\nas_of: 2026-12-08T21:40Z\nstart: 1796744400\nstep: 60\nseries:\n  - name: checkout\n    values: [42.1, 43.0, null, 44.2]\n  - name: search\n    values: [28.3, 27.9, 29.1, 28.8]\nlinks:\n  - label: Grafana\n    url: https://example.grafana.net/d/abc\n";

    fn error(body: &str) -> String {
        parse(body).expect_err("the body is invalid")
    }

    #[test]
    fn a_start_and_step_body_builds_the_times() {
        let chart = parse(STEPPED).unwrap();
        assert_eq!(chart.title, "Request rate");
        assert_eq!(chart.times, [1796744400.0, 1796744460.0, 1796744520.0, 1796744580.0]);
        assert_eq!(chart.series[0].values, [Some(42.1), Some(43.0), None, Some(44.2)]);
        assert_eq!(chart.unit, Unit::Custom("req/s".into()));
        assert!(chart.as_of.as_deref().is_some_and(|label| label.starts_with("As of ") && label.len() == "As of 21:40".len()));
        assert_eq!(chart.links, [Link { label: "Grafana".into(), url: "https://example.grafana.net/d/abc".into() }]);
        assert!(!chart.area);
        assert!(chart.folded.is_empty());
    }

    #[test]
    fn a_times_body_keeps_its_uneven_times_and_unknown_keys_are_ignored() {
        let chart = parse("title: T\nkind: timeseries\nfill: area\nextra: 1\ntimes: [100, 160, 400]\nseries:\n  - name: a\n    values: [1, 2, 3]\n").unwrap();
        assert_eq!(chart.times, [100.0, 160.0, 400.0]);
        assert!(chart.area);
    }

    #[test]
    fn every_bad_body_says_what_to_fix() {
        let series = "series:\n  - name: a\n    values: [1, 2, 3]\n";
        assert!(error(&format!("start: 0\nstep: 1\n{series}")).contains("title"));
        assert!(error("title: T\nstart: 0\nstep: 1\n").contains("series"));
        assert!(error("title: T\nstart: 0\nstep: 1\nseries: []\n").contains("series"));
        assert!(error(&format!("title: T\n{series}")).contains("start and step"));
        assert!(error(&format!("title: T\nstart: 0\n{series}")).contains("start and step"));
        assert!(error(&format!("title: T\nstart: 0\nstep: 1\ntimes: [0, 1, 2]\n{series}")).contains("not both"));
        assert!(error(&format!("title: T\nstart: 0\nstep: 0\n{series}")).contains("step"));
        assert!(error(&format!("title: T\nstart: 0\nstep: -5\n{series}")).contains("step"));
        assert!(error(&format!("title: T\ntimes: [0, 2, 1]\n{series}")).contains("ascending"));
        assert!(error(&format!("title: T\ntimes: [0, 1, 1]\n{series}")).contains("ascending"));
        assert!(error(&format!("title: T\ntimes: [0, 1]\n{series}")).contains("2 entries"));
        let uneven = "series:\n  - name: a\n    values: [1, 2, 3]\n  - name: b\n    values: [1, 2]\n";
        assert!(error(&format!("title: T\nstart: 0\nstep: 1\n{uneven}")).contains("`b` has 2 values"));
        assert!(error(&format!("title: T\nkind: pie\nstart: 0\nstep: 1\n{series}")).contains("timeseries, bar, line, histogram, stat"));
        assert!(error(&format!("title: T\nfill: stack\nstart: 0\nstep: 1\n{series}")).contains("area"));
        assert!(error("title: [unclosed").len() > 3);
    }

    #[test]
    fn a_bar_chart_takes_categories_and_reads_numbers_as_their_labels() {
        let chart = parse(
            "title: T\nkind: bar\norientation: horizontal\nlayout: stacked\ncategories: [2024, 1.10, api]\nseries:\n  - name: a\n    values: [1, null, 3]\nthresholds:\n  - value: 2\n    label: SLO\n",
        )
        .unwrap();
        assert_eq!(chart.kind, Kind::Bar { horizontal: true, stacked: true });
        assert_eq!(chart.categories, ["2024", "1.1", "api"]);
        assert!(chart.times.is_empty());
        assert_eq!(chart.thresholds, [Threshold { value: 2.0, label: Some("SLO".into()) }]);
        assert_eq!((chart.axis_name(), chart.row_label(2, 0.0).as_str()), ("Category", "api"));
        let plain = parse("title: T\nkind: bar\ncategories: [a]\nseries:\n  - name: a\n    values: [1]\n").unwrap();
        assert_eq!(plain.kind, Kind::Bar { horizontal: false, stacked: false }, "vertical and grouped by default");
    }

    #[test]
    fn a_histogram_labels_its_bins_from_the_edges() {
        let chart = parse("title: T\nkind: histogram\nunit: ms\nedges: [0, 50, 100, 250]\nseries:\n  - name: latency\n    values: [12, 30, 4]\n").unwrap();
        assert_eq!(chart.categories, ["0 ms to 50 ms", "50 ms to 100 ms", "100 ms to 250 ms"]);
        assert_eq!(chart.axis_name(), "Bin");
        assert_eq!(chart.value_unit(), &Unit::None, "the unit is the edges'; the values are counts");
    }

    #[test]
    fn stat_series_may_differ_in_length() {
        let chart = parse("title: T\nkind: stat\nseries:\n  - name: a\n    values: [1, 2, 3]\n  - name: b\n    values: [9]\n").unwrap();
        assert_eq!(chart.kind, Kind::Stat);
        assert_eq!(chart.series[1].values, [Some(9.0)]);
        let units = parse("title: T\nkind: stat\nunit: ms\nseries:\n  - name: a\n    values: [1]\n    unit: percent\n  - name: b\n    values: [2]\n").unwrap();
        assert_eq!((units.series[0].unit.clone(), units.series[1].unit.clone()), (Some(Unit::Percent), None), "a tile's own unit; the rest take the chart's");
    }

    #[test]
    fn every_bad_kind_body_says_what_to_fix() {
        let one = "series:\n  - name: a\n    values: [1, 2]\n";
        assert!(error(&format!("title: T\nkind: bar\n{one}")).contains("categories is required for a bar chart"));
        assert!(error(&format!("title: T\nkind: line\n{one}")).contains("categories is required for a line chart"));
        assert!(error(&format!("title: T\nkind: bar\ncategories: [a]\n{one}")).contains("categories has 1 entries"));
        assert!(error(&format!("title: T\nkind: bar\ncategories: [a, {{b: 1}}]\n{one}")).contains("must be a label"));
        assert!(error(&format!("title: T\nkind: bar\norientation: sideways\ncategories: [a, b]\n{one}")).contains("vertical or horizontal"));
        assert!(error(&format!("title: T\nkind: bar\nlayout: pile\ncategories: [a, b]\n{one}")).contains("grouped or stacked"));
        assert!(error("title: T\nkind: bar\nlayout: stacked\ncategories: [a]\nseries:\n  - name: a\n    values: [-1]\n").contains("0 or more"));
        assert!(error(&format!("title: T\nkind: bar\nfill: area\ncategories: [a, b]\n{one}")).contains("timeseries and line"));
        assert!(error(&format!("title: T\nkind: histogram\n{one}")).contains("edges is required"));
        assert!(error(&format!("title: T\nkind: histogram\nedges: [0, 1]\n{one}")).contains("one more edge"));
        assert!(error(&format!("title: T\nkind: histogram\nedges: [0, 2, 1]\n{one}")).contains("ascending"));
        assert!(error(&format!("title: T\nkind: histogram\nedges: [0, 1, 2]\n{one}  - name: b\n    values: [1, 2]\n")).contains("one series"));
        assert!(error(&format!("title: T\nkind: stat\n{one}thresholds:\n  - value: 1\n")).contains("timeseries, line and bar"));
        assert!(error("title: T\nkind: stat\nseries:\n  - name: a\n    values: [1]\n  - name: b\n    values: []\n").contains("`b` has no values"));
        let five = (0..5).map(|i| format!("  - value: {i}\n")).collect::<String>();
        assert!(error(&format!("title: T\nkind: bar\ncategories: [a, b]\n{one}thresholds:\n{five}")).contains("limit is 4"));
        let labels = (0..=MAX_CATEGORIES).map(|i| i.to_string()).collect::<Vec<_>>().join(", ");
        let values = vec!["1"; MAX_CATEGORIES + 1].join(", ");
        assert!(error(&format!("title: T\nkind: bar\ncategories: [{labels}]\nseries:\n  - name: a\n    values: [{values}]\n")).contains("101 categories"));
    }

    #[test]
    fn a_series_past_the_value_limit_says_to_widen_the_step() {
        let values = vec!["1"; MAX_VALUES + 1].join(", ");
        let message = error(&format!("title: T\nstart: 0\nstep: 1\nseries:\n  - name: a\n    values: [{values}]\n"));
        assert!(message.contains("1501") && message.contains("widen the step"), "{message}");
        let ok = vec!["1"; MAX_VALUES].join(", ");
        assert!(parse(&format!("title: T\nstart: 0\nstep: 1\nseries:\n  - name: a\n    values: [{ok}]\n")).is_ok());
    }

    #[test]
    fn a_body_over_256_kib_is_refused() {
        let body = format!("title: T\n# {}\n", "x".repeat(MAX_BODY));
        assert!(error(&body).contains("256 KiB"));
    }

    #[test]
    fn more_than_eight_series_draw_eight_and_count_the_rest() {
        let series: String = (0..11).map(|i| format!("  - name: s{i}\n    values: [1, 2]\n")).collect();
        let chart = parse(&format!("title: T\nstart: 0\nstep: 1\nseries:\n{series}")).unwrap();
        assert_eq!((chart.series.len(), chart.folded.len()), (8, 3));
        assert_eq!(chart.folded[2].name, "s10");
        assert_eq!(chart.series[7].name, "s7", "colours follow the document's order");
    }

    #[test]
    fn only_web_links_are_accepted() {
        for url in ["https://a.example/d?x=1", "http://a.example", "HTTPS://A.example"] {
            assert!(is_web_url(url), "{url}");
        }
        for url in ["javascript:alert(1)", "file:///etc/passwd", "ftp://a.example", "https://", "https://a b", "//a.example"] {
            assert!(!is_web_url(url), "{url}");
        }
        let body = "title: T\nstart: 0\nstep: 1\nseries:\n  - name: a\n    values: [1]\nlinks:\n  - label: Bad\n    url: file:///etc/passwd\n";
        assert!(error(body).contains("http or https"));
    }

    #[test]
    fn the_as_of_text_is_the_clock_of_an_iso_time_or_what_was_written() {
        assert!(as_of_label("2026-12-08T21:40Z").starts_with("As of ") && as_of_label("2026-12-08T21:40Z").len() == "As of 21:40".len(), "a UTC stamp shows on the local clock");
        assert_eq!(as_of_label("2026-12-08T21:40:05+01:00"), "As of 21:40");
        assert_eq!(as_of_label("yesterday"), "As of yesterday");
    }

    #[test]
    fn a_gap_breaks_a_line_into_runs() {
        assert_eq!(runs(&[Some(1.0), Some(2.0), None, Some(3.0), None, None, Some(1.0), Some(1.0)]), [vec![0, 1], vec![3], vec![6, 7]]);
        assert!(runs(&[None, None]).is_empty());
    }

    #[test]
    fn the_value_range_skips_gaps_and_non_numbers() {
        let chart = parse("title: T\nstart: 0\nstep: 1\nseries:\n  - name: a\n    values: [3, null, .nan, -1]\n  - name: b\n    values: [10, 2, 2, 2]\n").unwrap();
        assert_eq!(chart.visible_range(&[], 0..=3), Some((-1.0, 10.0)));
        assert_eq!(chart.visible_range(&[false, true], 0..=3), Some((-1.0, 3.0)));
        assert_eq!(chart.visible_range(&[true, true], 0..=3), None);
        assert_eq!(chart.visible_range(&[], 1..=3), Some((-1.0, 2.0)), "a zoom ranges over its own values");
    }
}
