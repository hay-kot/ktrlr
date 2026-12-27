//! Draws a `ktrlr-chart`: the `ktrlr_chart` crate reads and checks what it says, `render` draws a time plot, `bands` a plot over
//! categories or bins, `stat` the tiles.

mod bands;
mod interact;
mod render;
mod stat;

pub use ktrlr_chart::*;
pub use render::render;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_as_of_text_is_the_clock_of_an_iso_time_or_what_was_written() {
        assert!(as_of_label("2026-12-08T21:40Z").starts_with("As of ") && as_of_label("2026-12-08T21:40Z").len() == "As of 21:40".len(), "a UTC stamp shows on the local clock");
        assert_eq!(as_of_label("2026-12-08T21:40:05+01:00"), "As of 21:40");
        assert_eq!(as_of_label("yesterday"), "As of yesterday");
    }
}
