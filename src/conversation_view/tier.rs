//! How much the conversation view draws, picked from its own pane's width and never the window's: a
//! pane in a narrow split is compact however wide the window is.

/// Under this a pane is Compact.
pub(super) const COMPACT_BELOW: f32 = 480.0;
/// The rail's width until someone drags it.
pub(super) const RAIL_DEFAULT: f32 = 300.0;
/// Empty room kept either side of the conversation column at the wide point.
const GUTTER: f32 = 60.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tier {
    Compact,
    Regular,
    /// Wide enough for the column and the rail side by side.
    Wide,
}

/// The pane width at which the rail fits beside a column of `column_width`. Unzoomed pt, like both arguments of `Tier::of`.
pub(super) fn wide_point(column_width: f32) -> f32 {
    column_width + RAIL_DEFAULT + 2.0 * GUTTER
}

impl Tier {
    /// `pane_width` and `column_width` (settings.json `conversation.width`) are unzoomed pt: divide a drawn width by the zoom first.
    pub(super) fn of(pane_width: f32, column_width: f32) -> Tier {
        if pane_width < COMPACT_BELOW {
            Tier::Compact
        } else if pane_width < wide_point(column_width) {
            Tier::Regular
        } else {
            Tier::Wide
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Tier, wide_point};

    #[test]
    fn the_tiers_change_at_480_and_at_the_column_plus_the_rail_plus_the_gutters() {
        assert_eq!(Tier::of(479.0, 760.0), Tier::Compact);
        assert_eq!(Tier::of(480.0, 760.0), Tier::Regular);
        assert_eq!(Tier::of(1179.0, 760.0), Tier::Regular);
        assert_eq!(Tier::of(1180.0, 760.0), Tier::Wide);
    }

    #[test]
    fn a_wider_column_moves_the_wide_point() {
        assert_eq!(wide_point(900.0), 1320.0);
        assert_eq!(Tier::of(1319.0, 900.0), Tier::Regular);
        assert_eq!(Tier::of(1320.0, 900.0), Tier::Wide);
    }
}
