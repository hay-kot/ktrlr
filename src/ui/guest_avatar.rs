//! A guest's avatar: their initials in a disc. One look for the share chip, both popovers, the host's guest rows, proposal cards and
//! the guest's own bar, so the two letters sit centred in the same disc everywhere.

use gpui::*;

use crate::settings::{color as c, z};
use crate::ui::button::ink_on;
use crate::ui::tokens;

/// The theme's categorical series, which its themes keep apart for neighbouring entries.
const SERIES: [&str; 8] = ["chart_1", "chart_2", "chart_3", "chart_4", "chart_5", "chart_6", "chart_7", "chart_8"];

/// A guest's fill: by id, so it holds for as long as the share does (ids are not reused while a share lives) and is the same on every
/// screen that draws that guest. Ids count up from 1, so guests who join one after another get neighbouring series.
pub fn fill_of(guest: u8) -> Hsla {
    c(SERIES[usize::from(guest.wrapping_sub(1)) % SERIES.len()])
}

/// The disc. `guest` is None where the id is not known (the host's own avatar on a guest's screen): a neutral wash then.
pub fn guest_avatar(initials: impl Into<SharedString>, guest: Option<u8>, id: (&'static str, usize)) -> Stateful<Div> {
    let (fill, ink) = match guest {
        Some(guest) => {
            let fill = fill_of(guest);
            (fill, ink_on(fill))
        }
        None => (tokens::tint(c("foreground"), tokens::Tint::Fill), c("foreground")),
    };
    div()
        .id(id)
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(z(tokens::size::GUEST_TILE))
        .rounded_full()
        .bg(fill)
        .text_size(z(tokens::size::GUEST_INITIALS))
        .line_height(z(tokens::size::GUEST_TILE))
        .whitespace_nowrap()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink)
        .child(div().debug_selector(move || format!("{}-{}-initials", id.0, id.1)).child(initials.into()))
}

#[cfg(test)]
mod tests {
    use super::fill_of;

    #[test]
    fn a_guest_keeps_one_fill_and_neighbouring_ids_differ() {
        assert_eq!(fill_of(3), fill_of(3));
        assert!((1..=7).all(|id| fill_of(id) != fill_of(id + 1)));
        assert_ne!(fill_of(1), fill_of(2));
    }
}
