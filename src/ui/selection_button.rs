//! The button that floats at the end of a settled text selection: Drive's Comment, a conversation reply's Quote.
//! One look, clear of the line the selection ends on and on the side away from the selection, so it never covers
//! the text it acts on.

use gpui::*;
use gpui_base::ElementExt as _;

use super::{Icon, tokens};
use crate::settings::{color as c, z};

/// How far the button sits from the point where the selection ended.
pub const GAP: f32 = 18.0;

pub struct Float {
    pub id: &'static str,
    pub icon: Icon,
    pub label: &'static str,
    pub tip: &'static str,
}

/// The button at `at` (window coordinates), above it when the person dragged upward (`above`) so the selection lies
/// below.
pub fn button(float: Float, at: Point<Pixels>, above: bool, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> AnyElement {
    let Float { id, icon, label, tip } = float;
    let button = div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .items_center()
        .gap(z(5.0))
        .h(z(26.0))
        .px(z(9.0))
        .rounded(z(tokens::radius::MD))
        .border_1()
        .border_color(c("border"))
        .bg(c("popover"))
        .shadow(vec![BoxShadow { color: c("shadow"), offset: point(px(0.0), px(2.0)), blur_radius: px(8.0), spread_radius: px(0.0), inset: false }])
        .text_size(z(tokens::text::BODY))
        .text_color(c("foreground"))
        .cursor_pointer()
        .hover(|s| s.bg(c("popover_hover")))
        .child(super::icon(icon, 13.0, c("muted")))
        .child(label)
        // The press would clear the selection the button acts on, and with it the button.
        .keep_text_selection(SharedString::from(format!("{id}-keeps-selection")))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
        .tooltip(super::tip(tip));
    let placed = if above { anchored().anchor(Anchor::BottomLeft).position(at - point(z(0.0), z(GAP))) } else { anchored().position(at + point(z(0.0), z(GAP))) };
    deferred(placed.snap_to_window().child(button)).with_priority(1).into_any_element()
}
