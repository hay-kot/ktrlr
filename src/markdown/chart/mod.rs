//! Draws a `ktrlr-chart`: the `ktrlr_chart` crate reads and checks what it says, `render` draws a time plot, `bands` a plot over
//! categories or bins, `stat` the tiles.

mod bands;
mod interact;
mod render;
mod stat;

pub use ktrlr_chart::*;
pub use render::render;

/// When a chart's data is from, on this computer's clock.
pub fn as_of_label(raw: &str) -> String {
    plot::as_of_label(raw, plot::as_of_seconds(raw).map_or(0, crate::ui::time::local_offset))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chart_from_winter_and_one_from_summer_show_the_clock_of_their_own_day() {
        for day in ["2026-01-15", "2026-07-15"] {
            let clock = crate::ui::time::clock(&format!("{day}T10:00:00Z"));
            assert_eq!(as_of_label(&format!("{day}T10:00Z")), format!("As of {}", &clock[..5]));
        }
    }
}
