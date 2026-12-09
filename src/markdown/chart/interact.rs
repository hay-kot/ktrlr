//! The chart's pointer and keyboard math, apart from drawing: which value a pointer is on, which
//! side of the crosshair the tooltip takes, and what a legend click or a key does to the state.

/// The index whose time is nearest the pointer, `x` pixels in from the plot's left edge. `None`
/// when the pointer is outside the plot. The plot spans `t0` to `t1` over `width` pixels.
pub fn nearest_index(times: &[f64], t0: f64, t1: f64, width: f32, x: f32) -> Option<usize> {
    if times.is_empty() || width <= 0.0 || !(0.0..=width).contains(&x) {
        return None;
    }
    let at = t0 + (t1 - t0) * f64::from(x / width);
    let after = times.partition_point(|t| *t < at);
    let Some(before) = after.checked_sub(1) else { return Some(0) };
    if after == times.len() || at - times[before] <= times[after] - at { Some(before) } else { Some(after) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// The side of the crosshair (at `x` of `width`) with more room, where the tooltip goes so it
/// does not cover the points beside the crosshair.
pub fn tooltip_side(x: f32, width: f32) -> Side {
    if x < width / 2.0 { Side::Right } else { Side::Left }
}

/// A click on legend entry `index` of `count`. Plain: flips that series. Alt: shows only it, or
/// every series when it is already the only one shown.
pub fn click_legend(hidden: &mut Vec<bool>, count: usize, index: usize, alt: bool) {
    hidden.resize(count, false);
    if !alt {
        hidden[index] = !hidden[index];
        return;
    }
    let solo = !hidden[index] && hidden.iter().enumerate().all(|(i, h)| i == index || *h);
    for (i, h) in hidden.iter_mut().enumerate() {
        *h = !solo && i != index;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    First,
    Last,
}

/// Where a key puts the crosshair among the values `shown` (the indices inside the zoom, or all of
/// them). With no crosshair yet, or one outside `shown`, Left starts at the newest shown value and
/// Right at the oldest.
pub fn step(current: Option<usize>, movement: Move, shown: std::ops::RangeInclusive<usize>) -> Option<usize> {
    let (first, last) = (*shown.start(), *shown.end());
    if shown.is_empty() {
        return None;
    }
    let current = current.filter(|i| shown.contains(i));
    Some(match (movement, current) {
        (Move::First, _) | (Move::Right, None) => first,
        (Move::Last, _) | (Move::Left, None) => last,
        (Move::Left, Some(i)) => i.saturating_sub(1).max(first),
        (Move::Right, Some(i)) => (i + 1).min(last),
    })
}

/// The time at `x` pixels in from the left of a plot `width` wide that spans `t0` to `t1`, held
/// inside the plot so a drag that leaves it still ends on an edge.
pub fn time_at(t0: f64, t1: f64, width: f32, x: f32) -> f64 {
    if width <= 0.0 {
        return t0;
    }
    t0 + (t1 - t0) * f64::from((x / width).clamp(0.0, 1.0))
}

/// The pixels a drag must cross before it zooms; anything shorter is a click.
pub const MIN_DRAG: f32 = 6.0;

/// The zoom a drag from time `a` to time `b` makes, in order, or `None` when it would show less
/// than two values' worth of time (`least`): a window that narrow has nothing to draw a line with.
pub fn zoom_to(a: f64, b: f64, least: f64) -> Option<(f64, f64)> {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    (hi - lo >= least).then_some((lo, hi))
}

/// The zoom moved by `delta` seconds, kept inside the data's `full` span at the same width.
pub fn pan(view: (f64, f64), full: (f64, f64), delta: f64) -> (f64, f64) {
    let width = view.1 - view.0;
    let lo = (view.0 + delta).clamp(full.0, (full.1 - width).max(full.0));
    (lo, lo + width)
}

/// The indices whose times fall inside `t0..=t1`, plus one on each side so a line runs on to the
/// plot's edge instead of stopping short of it. `None` when no value is near the window.
pub fn indices_near(times: &[f64], t0: f64, t1: f64) -> Option<std::ops::RangeInclusive<usize>> {
    let first = times.partition_point(|t| *t < t0);
    let after = times.partition_point(|t| *t <= t1);
    if times.is_empty() {
        return None;
    }
    Some(first.saturating_sub(1)..=after.min(times.len() - 1))
}

/// The indices whose times fall inside `t0..=t1`: the values a key can put the crosshair on.
pub fn indices_inside(times: &[f64], t0: f64, t1: f64) -> std::ops::RangeInclusive<usize> {
    let first = times.partition_point(|t| *t < t0);
    let after = times.partition_point(|t| *t <= t1);
    if after == 0 {
        #[allow(clippy::reversed_empty_ranges)]
        return 1..=0;
    }
    first..=after - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMES: [f64; 4] = [0.0, 60.0, 120.0, 400.0];

    #[test]
    fn the_pointer_snaps_to_the_nearest_time() {
        let at = |x| nearest_index(&TIMES, 0.0, 400.0, 400.0, x);
        assert_eq!(at(0.0), Some(0));
        assert_eq!(at(20.0), Some(0));
        assert_eq!(at(40.0), Some(1));
        assert_eq!(at(95.0), Some(2), "uneven times snap by time, not by position in the list");
        assert_eq!(at(300.0), Some(3));
        assert_eq!(at(400.0), Some(3));
    }

    #[test]
    fn a_pointer_outside_the_plot_is_on_nothing() {
        assert_eq!(nearest_index(&TIMES, 0.0, 400.0, 400.0, -1.0), None);
        assert_eq!(nearest_index(&TIMES, 0.0, 400.0, 400.0, 401.0), None);
        assert_eq!(nearest_index(&[], 0.0, 1.0, 100.0, 5.0), None);
        assert_eq!(nearest_index(&[100.0], 70.0, 130.0, 100.0, 80.0), Some(0), "one value is every position's nearest");
    }

    #[test]
    fn the_tooltip_takes_the_roomier_side() {
        assert_eq!(tooltip_side(10.0, 400.0), Side::Right);
        assert_eq!(tooltip_side(199.0, 400.0), Side::Right);
        assert_eq!(tooltip_side(200.0, 400.0), Side::Left);
        assert_eq!(tooltip_side(390.0, 400.0), Side::Left);
    }

    #[test]
    fn a_click_flips_one_series_and_alt_solos_it() {
        let mut hidden = Vec::new();
        click_legend(&mut hidden, 3, 1, false);
        assert_eq!(hidden, [false, true, false]);
        click_legend(&mut hidden, 3, 1, false);
        assert_eq!(hidden, [false, false, false]);
        click_legend(&mut hidden, 3, 2, true);
        assert_eq!(hidden, [true, true, false]);
        click_legend(&mut hidden, 3, 2, true);
        assert_eq!(hidden, [false, false, false], "alt on the solo series shows all");
        click_legend(&mut hidden, 3, 0, true);
        click_legend(&mut hidden, 3, 1, true);
        assert_eq!(hidden, [true, false, true], "alt on another series moves the solo");
    }

    #[test]
    fn alt_on_a_hidden_series_shows_only_it() {
        let mut hidden = vec![false, true, true];
        click_legend(&mut hidden, 3, 1, true);
        assert_eq!(hidden, [true, false, true]);
    }

    #[test]
    fn keys_step_by_one_and_clamp_at_the_ends() {
        assert_eq!(step(Some(1), Move::Left, 0..=3), Some(0));
        assert_eq!(step(Some(0), Move::Left, 0..=3), Some(0));
        assert_eq!(step(Some(2), Move::Right, 0..=3), Some(3));
        assert_eq!(step(Some(3), Move::Right, 0..=3), Some(3));
        assert_eq!(step(Some(2), Move::First, 0..=3), Some(0));
        assert_eq!(step(Some(0), Move::Last, 0..=3), Some(3));
        assert_eq!(step(None, Move::Left, 0..=3), Some(3));
        assert_eq!(step(None, Move::Right, 0..=3), Some(0));
        #[allow(clippy::reversed_empty_ranges)]
        let nothing = 1..=0;
        assert_eq!(step(None, Move::Right, nothing), None);
    }

    #[test]
    fn keys_stay_inside_the_zoom() {
        assert_eq!(step(Some(2), Move::Left, 2..=5), Some(2), "Left stops at the first shown value");
        assert_eq!(step(Some(5), Move::Right, 2..=5), Some(5));
        assert_eq!(step(Some(0), Move::Right, 2..=5), Some(2), "a crosshair outside the zoom starts over at its edge");
        assert_eq!(step(None, Move::Left, 2..=5), Some(5));
        assert_eq!((step(None, Move::First, 2..=5), step(None, Move::Last, 2..=5)), (Some(2), Some(5)));
    }

    #[test]
    fn a_drag_turns_into_times_held_inside_the_plot() {
        assert_eq!(time_at(100.0, 500.0, 400.0, 100.0), 200.0);
        assert_eq!(time_at(100.0, 500.0, 400.0, -30.0), 100.0, "left of the plot is its first time");
        assert_eq!(time_at(100.0, 500.0, 400.0, 900.0), 500.0);
    }

    #[test]
    fn a_zoom_is_ordered_and_never_narrower_than_two_values() {
        assert_eq!(zoom_to(300.0, 100.0, 60.0), Some((100.0, 300.0)), "a drag to the left zooms the same way");
        assert_eq!(zoom_to(100.0, 140.0, 60.0), None);
        assert_eq!(zoom_to(100.0, 160.0, 60.0), Some((100.0, 160.0)));
    }

    #[test]
    fn a_pan_keeps_the_width_and_stays_inside_the_data() {
        assert_eq!(pan((100.0, 200.0), (0.0, 1000.0), 50.0), (150.0, 250.0));
        assert_eq!(pan((100.0, 200.0), (0.0, 1000.0), -500.0), (0.0, 100.0));
        assert_eq!(pan((800.0, 950.0), (0.0, 1000.0), 500.0), (850.0, 1000.0));
    }

    #[test]
    fn the_drawn_values_reach_one_past_each_edge_of_the_zoom() {
        let times = [0.0, 60.0, 120.0, 180.0, 240.0];
        assert_eq!(indices_near(&times, 70.0, 170.0), Some(1..=3));
        assert_eq!(indices_near(&times, 0.0, 240.0), Some(0..=4));
        assert_eq!(indices_inside(&times, 70.0, 170.0), 2..=2);
        assert_eq!(indices_inside(&times, 0.0, 240.0), 0..=4);
        assert!(indices_inside(&times, 250.0, 300.0).is_empty());
    }
}
