//! The `ktrlr-chart` fence: a chart of data the document carries. ktrlr never runs a query, so
//! the fence is everything the chart draws and it reads the same offline and years later
//! (`.hive/design-docs/2026-12-08-native-graph-views.md`, "Proposal 1"). `parse` and the checks
//! here are plain functions; `scale` and `unit` hold the tick and number math, `render` draws.

mod interact;
mod render;
pub mod scale;
pub mod unit;

use serde::Deserialize;

pub use render::render;
pub use unit::Unit;

/// Series drawn; the rest fold into "N more series" (the palette has 8 slots).
pub const MAX_SERIES: usize = 8;
/// Values in one series: about two per pixel on a wide pane.
pub const MAX_VALUES: usize = 1500;
/// The fence body, so a document stays readable as text and a feed card stays under the kv cap.
pub const MAX_BODY: usize = 256 * 1024;

/// The chart kinds this version draws.
const KINDS: &[&str] = &["timeseries"];

#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub title: String,
    pub unit: Unit,
    /// The header's "As of" text, ready to show.
    pub as_of: Option<String>,
    pub area: bool,
    /// One unix second per value, ascending.
    pub times: Vec<f64>,
    /// The first `MAX_SERIES` series, in the document's order: a series' colour is its position.
    pub series: Vec<Series>,
    /// Series past `MAX_SERIES`: not drawn, but the table view lists them.
    pub folded: Vec<Series>,
    pub links: Vec<Link>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub name: String,
    /// `None` is a gap.
    pub values: Vec<Option<f64>>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Deserialize)]
struct Raw {
    title: Option<String>,
    kind: Option<String>,
    unit: Option<String>,
    as_of: Option<String>,
    fill: Option<String>,
    start: Option<f64>,
    step: Option<f64>,
    times: Option<Vec<f64>>,
    series: Option<Vec<RawSeries>>,
    #[serde(default)]
    links: Vec<Link>,
}

#[derive(Deserialize)]
struct RawSeries {
    name: String,
    values: Vec<Option<f64>>,
}

/// The chart a fence body describes, or the reason it is not one.
pub fn parse(body: &str) -> Result<Chart, String> {
    if body.len() > MAX_BODY {
        return Err(format!("the body is {} KiB; the limit is {} KiB", body.len().div_ceil(1024), MAX_BODY / 1024));
    }
    let raw: Raw = serde_yaml::from_str(body).map_err(|e| e.to_string())?;
    let title = raw.title.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).ok_or("title is required")?;
    if let Some(kind) = raw.kind.as_deref().filter(|k| !KINDS.contains(k)) {
        return Err(format!("kind `{kind}` is not supported; use {}", KINDS.join(", ")));
    }
    let area = match raw.fill.as_deref() {
        None | Some("none") => false,
        Some("area") => true,
        Some(other) => return Err(format!("fill `{other}` is not supported; use area")),
    };
    let series = raw.series.filter(|s| !s.is_empty()).ok_or("series is required: give at least one series with a name and values")?;
    let count = series[0].values.len();
    if count == 0 {
        return Err(format!("series `{}` has no values", series[0].name));
    }
    for s in &series {
        if s.values.len() > MAX_VALUES {
            return Err(format!("series `{}` has {} values; the limit is {MAX_VALUES}, so widen the step", s.name, s.values.len()));
        }
    }
    let times = match (raw.start, raw.step, raw.times) {
        (Some(start), Some(step), None) => {
            if !(step.is_finite() && step > 0.0) {
                return Err("step must be above 0".into());
            }
            if !start.is_finite() {
                return Err("start must be a number of unix seconds".into());
            }
            (0..count).map(|i| start + step * i as f64).collect()
        }
        (None, None, Some(times)) => {
            if times.iter().any(|t| !t.is_finite()) || times.windows(2).any(|w| w[1] <= w[0]) {
                return Err("times must be unix seconds in ascending order".into());
            }
            if times.len() != count {
                return Err(format!("times has {} entries but series `{}` has {count} values", times.len(), series[0].name));
            }
            times
        }
        (_, _, Some(_)) if raw.start.is_some() || raw.step.is_some() => return Err("give either start and step, or times, not both".into()),
        _ => return Err("give start and step, or times, so the values have a time".into()),
    };
    for s in &series {
        if s.values.len() != count {
            return Err(format!("series `{}` has {} values but the time axis has {count}", s.name, s.values.len()));
        }
    }
    for link in &raw.links {
        if !is_web_url(&link.url) {
            return Err(format!("link `{}` must be an http or https URL", link.label));
        }
    }
    let mut series: Vec<Series> = series.into_iter().map(|s| Series { name: s.name, values: s.values.into_iter().map(|v| v.filter(|v| v.is_finite())).collect() }).collect();
    let folded = series.split_off(series.len().min(MAX_SERIES));
    Ok(Chart { title, unit: Unit::parse(raw.unit.as_deref().unwrap_or("")), as_of: raw.as_of.as_deref().map(as_of_label), area, times, series, folded, links: raw.links })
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
        assert!(error(&format!("title: T\nkind: bar\nstart: 0\nstep: 1\n{series}")).contains("timeseries"));
        assert!(error(&format!("title: T\nfill: stack\nstart: 0\nstep: 1\n{series}")).contains("area"));
        assert!(error("title: [unclosed").len() > 3);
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
