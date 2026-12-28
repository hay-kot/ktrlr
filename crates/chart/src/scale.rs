//! The tick and time math of a chart's axes, as plain functions.

/// The y axis: ticks at a nice step, and the domain they span, so grid lines sit on the plot's edges.
#[derive(Clone, Debug, PartialEq)]
pub struct YAxis {
    pub ticks: Vec<f64>,
    pub step: f64,
}

impl YAxis {
    pub fn min(&self) -> f64 {
        self.ticks[0]
    }

    pub fn max(&self) -> f64 {
        self.ticks[self.ticks.len() - 1]
    }
}

/// The nearest 1, 2, 5 or 10 times a power of ten that is not below `raw`.
pub fn nice_step(raw: f64) -> f64 {
    if !(raw.is_finite() && raw > 0.0) {
        return 1.0;
    }
    let exponent = raw.log10().floor();
    let base = 10f64.powf(exponent);
    let fraction = raw / base;
    let nice = if fraction <= 1.0 {
        1.0
    } else if fraction <= 2.0 {
        2.0
    } else if fraction <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * base
}

/// Ticks for values from `lo` to `hi`, about `target` of them. `area` puts the baseline at zero, as
/// does data that sits close to it: an axis that starts above zero would flatter a small series.
pub fn y_axis(lo: f64, hi: f64, area: bool, target: usize) -> YAxis {
    let (mut lo, mut hi) = (lo.min(hi), lo.max(hi));
    if lo >= 0.0 && (area || lo <= hi / 2.0) {
        lo = 0.0;
    }
    if hi <= 0.0 && area {
        hi = 0.0;
    }
    if hi <= lo {
        let pad = if lo == 0.0 { 1.0 } else { lo.abs() * 0.1 };
        hi = lo + pad;
        if lo != 0.0 {
            lo -= pad;
        }
    }
    let step = nice_step((hi - lo) / target.max(1) as f64);
    let first = (lo / step).floor() as i64;
    let last = (hi / step).ceil() as i64;
    // A span too wide for f64 makes the step 1, and the ticks between would never end: show the two ends.
    if last.saturating_sub(first) > 10 * target.max(1) as i64 {
        return YAxis { ticks: vec![lo, hi], step: hi - lo };
    }
    YAxis { ticks: (first..=last).map(|k| k as f64 * step).collect(), step }
}

/// `y_axis` with steps nice in the unit the range reads in: whole KiB or minutes, not 97.65625 KiB.
pub fn value_axis(lo: f64, hi: f64, area: bool, target: usize, unit: &super::Unit) -> YAxis {
    let size = unit.axis_size(lo.abs().max(hi.abs()));
    let axis = y_axis(lo / size, hi / size, area, target);
    YAxis { ticks: axis.ticks.iter().map(|t| t * size).collect(), step: axis.step * size }
}

impl YAxis {
    /// Each tick's label in `unit`, all in the top tick's unit.
    pub fn labels(&self, unit: &super::Unit) -> Vec<String> {
        let top = self.ticks.iter().fold(0.0f64, |top, t| top.max(t.abs()));
        self.ticks.iter().map(|t| unit.format_axis(*t, self.step, top)).collect()
    }
}

/// A threshold label's top, from the plot's top, for a line `at` pixels down: always above the line, so it never
/// sits on the data under it. `threshold_headroom` makes room for a line near the top.
pub fn threshold_label_y(at: f32, font: f32) -> f32 {
    at - font * 1.4
}

/// The plot's top margin, grown from `top` so the label over each labelled threshold at `values` fits inside a
/// chart `height` tall with a `bottom` margin. A line at the top of the axis would otherwise push its label
/// out of the card or onto the data.
pub fn threshold_headroom(top: f32, bottom: f32, height: f32, font: f32, axis: &YAxis, values: impl Iterator<Item = f64>) -> f32 {
    let span = axis.max() - axis.min();
    if span <= 0.0 {
        return top;
    }
    values.fold(top, |top, value| {
        let down = ((axis.max() - value) / span).clamp(0.0, 1.0) as f32;
        if down >= 1.0 {
            return top;
        }
        // The label's top is top + down * (height - top - bottom) - 1.4 font; solve for it at 2 px.
        let need = (font * 1.4 + 2.0 - down * (height - bottom)) / (1.0 - down);
        top.max(need)
    })
}

/// Tick spacings in seconds: 1, 5, 15 and 30 minutes, 1, 3, 6 and 12 hours, 1, 2 and 7 days. Past those, a nice number of weeks.
const INTERVALS: [f64; 11] = [60.0, 300.0, 900.0, 1800.0, 3600.0, 10800.0, 21600.0, 43200.0, 86400.0, 172800.0, 604800.0];

/// The smallest spacing that gives at most `target` ticks over `span` seconds.
pub fn time_interval(span: f64, target: usize) -> f64 {
    let target = target.max(1) as f64;
    let week = INTERVALS[INTERVALS.len() - 1];
    INTERVALS.into_iter().find(|interval| span / interval <= target).unwrap_or_else(|| week * nice_step(span / target / week))
}

/// Ticks at multiples of the spacing on the clock `offset` seconds ahead of UTC, from `start` to `end`.
pub fn time_ticks(start: f64, end: f64, target: usize, offset: f64) -> (Vec<f64>, f64) {
    let interval = time_interval(end - start, target);
    let first = ((start + offset) / interval).ceil() as i64;
    let last = ((end + offset) / interval).floor() as i64;
    ((first..=last).map(|k| k as f64 * interval - offset).collect(), interval)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// (year, month 1-12, day 1-31) of a unix time, in UTC.
pub fn civil_date(seconds: f64) -> (i64, u32, u32) {
    let days = ((seconds / 86400.0).floor() as i64).saturating_add(719_468);
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// An x tick's label on the clock `offset` seconds ahead of UTC: "MMM D" for whole-day spacing and at midnight, else "HH:MM".
pub fn time_label(seconds: f64, interval: f64, offset: f64) -> String {
    let seconds = seconds + offset;
    let into_day = seconds.rem_euclid(86400.0);
    if interval >= 86400.0 || into_day == 0.0 {
        let (_, month, day) = civil_date(seconds);
        return format!("{} {day}", MONTHS[month as usize - 1]);
    }
    format!("{:02}:{:02}", (into_day / 3600.0) as u32, (into_day % 3600.0 / 60.0) as u32)
}

/// The inverse of `civil_date`: days since the Unix epoch (Howard Hinnant's days_from_civil).
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468
}

/// A moment on the clock `offset` seconds ahead of UTC, for a tooltip or a table row: "Dec 8 21:40:05".
pub fn stamp(seconds: f64, offset: f64) -> String {
    let local = seconds + offset;
    let (_, month, day) = civil_date(local);
    let into_day = local.rem_euclid(86400.0) as u32;
    format!("{} {day} {:02}:{:02}:{:02}", MONTHS[month as usize - 1], into_day / 3600, into_day % 3600 / 60, into_day % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_labelled_threshold_at_the_top_gets_room_for_its_label_above_it() {
        let axis = YAxis { ticks: vec![0.0, 50.0, 100.0], step: 50.0 };
        assert_eq!(threshold_headroom(8.0, 20.0, 200.0, 12.0, &axis, [50.0].into_iter()), 8.0, "a line mid-plot already has room");
        let top = threshold_headroom(8.0, 20.0, 200.0, 12.0, &axis, [100.0].into_iter());
        assert_eq!(top, 12.0 * 1.4 + 2.0, "a line on the top tick moves the plot down by its label");
        assert!(top + threshold_label_y(0.0, 12.0) >= 0.0, "the label stays inside the chart");
        let near = threshold_headroom(8.0, 20.0, 200.0, 12.0, &axis, [95.0].into_iter());
        let at = (100.0 - 95.0) / 100.0 * (200.0 - near - 20.0);
        assert!((near + threshold_label_y(at as f32, 12.0) - 2.0).abs() < 0.01, "a line near the top gets just enough room");
    }

    #[test]
    fn a_stamp_reads_the_offset_clock() {
        assert_eq!(stamp(0.0, 0.0), "Jan 1 00:00:00");
        assert_eq!(stamp(2.0 * 86400.0 + 3661.0, 3600.0), "Jan 3 02:01:01");
        assert_eq!(stamp(0.0, -60.0), "Dec 31 23:59:00");
    }

    #[test]
    fn a_nice_step_is_one_two_five_or_ten_times_a_power_of_ten() {
        assert_eq!(nice_step(0.8), 1.0);
        assert_eq!(nice_step(1.4), 2.0);
        assert_eq!(nice_step(3.0), 5.0);
        assert_eq!(nice_step(7.0), 10.0);
        assert_eq!(nice_step(0.03), 0.05);
        assert_eq!(nice_step(250.0), 500.0);
        assert_eq!(nice_step(0.0), 1.0);
    }

    #[test]
    fn y_ticks_cover_the_data_at_a_nice_step() {
        let axis = y_axis(27.9, 44.2, false, 5);
        assert_eq!((axis.min(), axis.max(), axis.step), (25.0, 45.0, 5.0), "data far from zero keeps its range");
        let low = y_axis(3.0, 44.2, false, 5);
        assert_eq!(low.ticks, [0.0, 10.0, 20.0, 30.0, 40.0, 50.0], "data that reaches down near zero starts at zero");
        let high = y_axis(98.0, 100.0, false, 5);
        assert!(high.min() > 90.0 && high.max() >= 100.0, "{high:?}: data far from zero keeps its range");
        let signed = y_axis(-3.0, 4.0, false, 5);
        assert!(signed.min() <= -3.0 && signed.max() >= 4.0 && signed.ticks.contains(&0.0));
        assert_eq!(y_axis(7.0, 9.0, true, 4).min(), 0.0, "an area starts at zero");
    }

    #[test]
    fn a_flat_series_still_gets_a_range() {
        let zero = y_axis(0.0, 0.0, false, 5);
        assert!(zero.max() > zero.min());
        let flat = y_axis(5.0, 5.0, false, 5);
        assert!(flat.min() < 5.0 && flat.max() > 5.0);
    }

    #[test]
    fn the_time_spacing_follows_the_span() {
        assert_eq!(time_interval(3.0 * 3600.0, 6), 1800.0);
        assert_eq!(time_interval(6.0 * 3600.0, 6), 3600.0);
        assert_eq!(time_interval(24.0 * 3600.0, 6), 21600.0);
        assert_eq!(time_interval(10.0 * 60.0, 6), 300.0);
        assert_eq!(time_interval(3.0 * 86400.0, 6), 43200.0);
        assert_eq!(time_interval(400.0 * 86400.0, 6), 10.0 * 604800.0, "past the table the spacing is a nice number of weeks");
    }

    #[test]
    fn time_ticks_sit_on_multiples_of_the_spacing() {
        let start = 1_796_744_400.0 + 7.0 * 60.0;
        let (ticks, interval) = time_ticks(start, start + 3.0 * 3600.0, 6, 0.0);
        assert_eq!(interval, 1800.0);
        assert!(ticks.iter().all(|t| t % 1800.0 == 0.0 && *t >= start));
        assert_eq!(ticks.len(), 6);
    }

    #[test]
    fn ticks_and_labels_follow_the_local_clock() {
        let half_hour_ahead = 5.5 * 3600.0;
        let start = 1_796_744_400.0;
        let (ticks, _) = time_ticks(start, start + 6.0 * 3600.0, 6, half_hour_ahead);
        assert!(ticks.iter().all(|t| (t + half_hour_ahead) % 3600.0 == 0.0), "{ticks:?}: whole local hours");
        assert_eq!(time_label(start, 3600.0, half_hour_ahead), "21:10", "15:40 UTC");
        assert_eq!(time_label(1_796_774_400.0 - half_hour_ahead, 3600.0, half_hour_ahead), "Dec 9", "local midnight shows the date");
    }

    #[test]
    fn dates_and_labels_without_an_offset_are_utc() {
        assert_eq!(civil_date(0.0), (1970, 1, 1));
        assert_eq!(civil_date(1_796_744_400.0), (2026, 12, 8));
        assert_eq!(civil_date(1_709_164_800.0), (2024, 2, 29), "a leap day");
        assert_eq!(time_label(1_796_744_400.0 + 40.0 * 60.0, 900.0, 0.0), "16:20");
        assert_eq!(time_label(1_796_774_400.0, 3600.0, 0.0), "Dec 9", "midnight shows the date");
        assert_eq!(time_label(1_796_744_400.0, 86400.0, 0.0), "Dec 8");
    }

    #[test]
    fn a_wide_span_keeps_its_ticks_near_the_target() {
        let (ticks, interval) = time_ticks(0.0, 5.4e9, 5, 0.0);
        assert!(ticks.len() <= 6 && interval % 604_800.0 == 0.0, "{} ticks every {interval} s", ticks.len());
        let y = y_axis(-1e308, 1e308, false, 5);
        assert!(y.ticks.len() <= 50 && y.min() <= -1e308 && y.max() >= 1e308, "{y:?}");
        assert_eq!(civil_date(1e300).1.clamp(1, 12), civil_date(1e300).1, "a time past any calendar still has a month");
    }
}
