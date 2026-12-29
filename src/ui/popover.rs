use std::rc::Rc;

use gpui::*;

use crate::settings::z;

/// Gap between a button and the popover that hangs from it, in unzoomed px like every UI size.
pub const GAP: f32 = 4.0;
/// Least distance between a popover and the window edge.
pub const MARGIN: f32 = 8.0;
/// A menu's least width; it grows with its longest row (label and key hint) up to `MENU_MAX_WIDTH`, and only past
/// that cuts a label short.
pub const MENU_WIDTH: f32 = 220.0;
pub const MENU_MAX_WIDTH: f32 = 380.0;

/// Where a popover menu opens. A menu from a button hangs from the button
/// (below it, left edges aligned, above it when there is no room below);
/// only a right-click menu opens at the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MenuAt {
    Below(Bounds<Pixels>),
    /// Over a box at the bottom of its pane, left edges aligned.
    Above(Bounds<Pixels>),
    Pointer(Point<Pixels>),
}

/// Remembers where a view's menu buttons were last drawn, for `MenuAt::Below`:
/// a click event carries only the pointer.
#[derive(Clone, Default)]
pub struct Anchors(Rc<std::cell::RefCell<std::collections::HashMap<SharedString, Bounds<Pixels>>>>);

impl Anchors {
    /// A child for the button (which must be `relative()`) that records its bounds as `key`.
    pub fn track(&self, key: impl Into<SharedString>) -> impl IntoElement {
        let (map, key) = (self.0.clone(), key.into());
        canvas(move |bounds, _, _| _ = map.borrow_mut().insert(key, bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
    }

    /// Where `key` was last drawn.
    pub fn bounds(&self, key: &str) -> Option<Bounds<Pixels>> {
        self.0.borrow().get(key).copied()
    }

    /// Below the button `key`, else at `pointer` (it was never drawn).
    pub fn below(&self, key: &str, pointer: Point<Pixels>) -> MenuAt {
        self.0.borrow().get(key).map_or(MenuAt::Pointer(pointer), |b| MenuAt::Below(*b))
    }
}

/// The anchored frame for a popover at `at`. Under a button it flips above when it overflows the
/// window's bottom (gpui does that for an attached anchor). Both shapes snap inside the window.
pub fn place(at: MenuAt) -> Anchored {
    let frame = match at {
        MenuAt::Below(button) => anchored().anchor(Anchor::TopLeft).attach(button, Anchor::BottomLeft).offset(point(px(0.0), z(GAP))),
        MenuAt::Above(field) => anchored().anchor(Anchor::BottomLeft).attach(field, Anchor::TopLeft).offset(point(px(0.0), -z(GAP))),
        MenuAt::Pointer(pointer) => anchored().position(point(pointer.x.max(z(MARGIN)), pointer.y.max(z(MARGIN)))),
    };
    frame.snap_to_window_with_margin(z(MARGIN))
}

/// How tall a popover may be: what it `asked` for, inside the window's margins. Hanging from a
/// `button` (the side with more room, matching where `place` puts it) or `top`, only the room it
/// has there, so a list scrolls instead of running past the window.
pub fn room(asked: Pixels, viewport: Size<Pixels>, button: Option<Bounds<Pixels>>, top: Option<Pixels>) -> Pixels {
    let (gap, margin) = (z(GAP), z(MARGIN));
    let room = match (button, top) {
        (Some(b), _) => (viewport.height - b.bottom() - gap - margin).max(b.top() - gap - margin),
        (None, Some(top)) => viewport.height - top - margin,
        (None, None) => viewport.height - margin * 2.0,
    };
    asked.min(room.max(px(1.0)))
}
