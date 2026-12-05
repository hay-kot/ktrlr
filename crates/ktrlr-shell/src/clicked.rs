//! The element a script's `on_click` last ran for, so the host can anchor a
//! menu that click opens to the button instead of the pointer.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui::{Bounds, Pixels, Point};

thread_local! {
    static LAST: Cell<Option<(Bounds<Pixels>, Instant)>> = const { Cell::new(None) };
}

/// How long after a click its element still counts as what opened a menu:
/// scripts open overlays through the host, a frame or two later.
const FRESH: Duration = Duration::from_millis(750);

/// Records `bounds` as what was just clicked. Scripts' clicks set it here;
/// the app's own buttons (the session tree's ⋮) call it before opening a menu.
pub fn set(bounds: Bounds<Pixels>) {
    LAST.with(|last| last.set(Some((bounds, Instant::now()))));
}

/// The bounds of the element just clicked, if the click was recent and
/// `pointer` (the press) is inside it. Taken: a second menu from the same
/// click falls back to the pointer.
pub fn take(pointer: Point<Pixels>) -> Option<Bounds<Pixels>> {
    LAST.with(|last| last.take()).filter(|(bounds, at)| at.elapsed() < FRESH && bounds.contains(&pointer)).map(|(bounds, _)| bounds)
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, point, px, size};

    #[test]
    fn the_clicked_button_anchors_one_menu_opened_from_inside_it() {
        let button = Bounds::new(point(px(10.), px(10.)), size(px(80.), px(28.)));
        super::set(button);
        assert_eq!(super::take(point(px(500.), px(500.))), None, "a press elsewhere (a right-click menu) keeps the pointer");
        super::set(button);
        assert_eq!(super::take(point(px(20.), px(20.))), Some(button));
        assert_eq!(super::take(point(px(20.), px(20.))), None, "taken once");
    }
}
