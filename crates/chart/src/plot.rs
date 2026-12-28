//! The measures every drawing of a chart shares, and what a plot over time spans.

use super::{Chart, Series};

pub const PLOT_HEIGHT: f32 = 220.0;
/// The plot's height where a chart sits among other things, as in a conversation.
pub const COMPACT_PLOT_HEIGHT: f32 = 130.0;
/// The plot's height on a card in a feed's list: its axes and a threshold still read, and the next card stays in sight.
pub const LIST_PLOT_HEIGHT: f32 = 112.0;
/// About one y tick per this many pixels.
pub const Y_TICK_SPACING: f32 = 44.0;
/// About one x tick per this many pixels: room for "HH:MM" and a gap.
pub const X_TICK_SPACING: f32 = 84.0;
pub const LINE_WIDTH: f32 = 1.5;
pub const AREA_OPACITY: f32 = 0.14;

/// The value range widened to every threshold, so a limit the data has not reached stays in view.
pub fn with_thresholds(chart: &Chart, range: (f64, f64)) -> (f64, f64) {
    chart.thresholds.iter().fold(range, |(lo, hi), t| (lo.min(t.value), hi.max(t.value)))
}

/// The time span every value covers. One value has no span, so it is centred in a minute.
pub fn full_span(chart: &Chart) -> (f64, f64) {
    let (first, last) = (chart.times[0], chart.times[chart.times.len() - 1]);
    if last > first { (first, last) } else { (first - 30.0, first + 30.0) }
}

/// A series' figure: its last value that is not a gap.
pub fn current(series: &Series) -> Option<f64> {
    series.values.iter().rev().find_map(|v| *v)
}

/// The moment a UTC stamp (`2026-12-08T21:40Z`) names, in seconds since the Unix epoch: `as_of_label` wants the zone's offset then,
/// which summer time makes differ from today's.
pub fn as_of_seconds(raw: &str) -> Option<i64> {
    let (date, time) = raw.trim().strip_suffix('Z')?.split_once('T')?;
    let mut parts = date.split('-').chain(time.split(':').take(2)).map(|part| part.parse::<i64>().ok());
    let mut next = || parts.next().flatten();
    let (year, month, day, hours, minutes) = (next()?, next()?, next()?, next()?, next()?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(crate::scale::days_from_civil(year, month, day) * 86_400 + hours * 3600 + minutes * 60)
}

/// "As of 21:40" for an ISO time: a UTC stamp (`2026-12-08T21:40Z`) on the clock `offset` seconds ahead of UTC, one with its own
/// zone as written, anything else as written.
pub fn as_of_label(raw: &str, offset: i64) -> String {
    let raw = raw.trim();
    let two = |text: Option<&str>| text.filter(|t| t.len() == 2 && t.bytes().all(|b| b.is_ascii_digit())).and_then(|t| t.parse::<i64>().ok());
    let time = raw.split_once('T').map(|(_, time)| time).filter(|time| time.as_bytes().get(2) == Some(&b':'));
    let Some((hours, minutes)) = time.and_then(|time| two(time.get(..2)).zip(two(time.get(3..5)))) else { return format!("As of {raw}") };
    let ahead = if raw.ends_with('Z') { offset.div_euclid(60) } else { 0 };
    let shown = (hours * 60 + minutes + ahead).rem_euclid(24 * 60);
    format!("As of {:02}:{:02}", shown / 60, shown % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_figure_is_the_last_value_that_is_not_a_gap() {
        let series = |values: Vec<Option<f64>>| Series { name: "a".into(), values, unit: None };
        assert_eq!(current(&series(vec![Some(1.0), Some(2.0), None])), Some(2.0));
        assert_eq!(current(&series(vec![None, None])), None);
    }

    #[test]
    fn the_as_of_text_is_the_clock_of_an_iso_time_or_what_was_written() {
        assert_eq!(as_of_label("2026-12-08T21:40Z", 0), "As of 21:40");
        assert_eq!(as_of_label("2026-12-08T21:40:10Z", 3 * 3600), "As of 00:40", "a UTC stamp shows on the local clock");
        assert_eq!(as_of_label("2026-12-08T21:40:05+01:00", 3600), "As of 21:40");
        assert_eq!(as_of_label("yesterday", 3600), "As of yesterday");
    }

    #[test]
    fn a_utc_stamp_names_its_moment_and_nothing_else_does() {
        assert_eq!(as_of_seconds("2026-10-20T10:00Z"), Some(1_792_490_400));
        assert_eq!(as_of_seconds("2024-02-29T23:59:30.5Z"), Some(1_709_251_140));
        for other in ["2026-10-20T10:00+02:00", "2026-13-20T10:00Z", "2026-10-20Z", "yesterday"] {
            assert_eq!(as_of_seconds(other), None, "{other}");
        }
    }
}
