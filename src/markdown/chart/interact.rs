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

/// Where a key puts the crosshair among `count` values. With no crosshair yet, Left starts at
/// the newest value and Right at the oldest.
pub fn step(current: Option<usize>, movement: Move, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    Some(match (movement, current) {
        (Move::First, _) | (Move::Right, None) => 0,
        (Move::Last, _) | (Move::Left, None) => last,
        (Move::Left, Some(i)) => i.saturating_sub(1),
        (Move::Right, Some(i)) => (i + 1).min(last),
    })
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
        assert_eq!(step(Some(1), Move::Left, 4), Some(0));
        assert_eq!(step(Some(0), Move::Left, 4), Some(0));
        assert_eq!(step(Some(2), Move::Right, 4), Some(3));
        assert_eq!(step(Some(3), Move::Right, 4), Some(3));
        assert_eq!(step(Some(2), Move::First, 4), Some(0));
        assert_eq!(step(Some(0), Move::Last, 4), Some(3));
        assert_eq!(step(None, Move::Left, 4), Some(3));
        assert_eq!(step(None, Move::Right, 4), Some(0));
        assert_eq!(step(None, Move::Right, 0), None);
    }
}
