//! Where bars and bins sit on a band axis, as plain functions. A band is one category or bin. Bars are at most 24 px thick, with a
//! 2 px gap between touching bars and stacked segments.

use super::{Chart, Kind};

/// The thickest a bar draws; the rest of its band is air.
pub const MAX_BAR: f32 = 24.0;
/// The surface gap between touching bars, segments and bins.
pub const GAP: f32 = 2.0;
/// The round on a bar's data end.
pub const BAR_RADIUS: f32 = 4.0;
/// The share of a band a group of bars may fill.
const GROUP_SHARE: f32 = 0.8;
/// A horizontal bar chart's row per category, so long lists grow the card instead of thinning the bars.
pub const ROW: f32 = 26.0;
/// The widest a horizontal chart's category labels take, as a share of the card.
pub const LABEL_SHARE: f32 = 0.4;
/// Dots on every value of a line only while its bands leave room between them.
pub const DOTS_FROM_BAND: f32 = 14.0;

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
        crate::parse(body).unwrap()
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
