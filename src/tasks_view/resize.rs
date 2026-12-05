//! The detail panel's left edge resizes it, as a layout divider does: a
//! 6 px grab area, the drag color while hovered or held, and a double-click
//! that goes back to the default width. The width is kept in shared.json per
//! place (the Tasks page, a Tasks pane in a session), like a page's sidebar.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Map, Value};

use super::TasksView;
use crate::settings::{self, color as c, z};

const KEY: &str = "tasks.detail-width";
const HANDLE: f32 = 6.0;
/// Narrower than this and the detail's header wraps.
pub(super) const MIN: f32 = 320.0;
/// The list keeps at least this share of the view.
const MAX_SHARE: f32 = 0.75;

/// A drag in progress: where it started and the panel's width then, in px.
pub(super) struct Resizing {
    from_x: Pixels,
    from_width: Pixels,
}

/// What the view keeps for its panel's width.
#[derive(Default)]
pub(super) struct DetailWidth {
    /// Where this view's width is kept: `page` or `pane`.
    pub(super) place: &'static str,
    /// Unzoomed px; None follows the default share of the view.
    pub(super) width: Option<f32>,
    pub(super) resizing: Option<Resizing>,
    pub(super) hovered: bool,
    /// The panel's width as last drawn, for a drag to start from.
    pub(super) drawn: Rc<Cell<Pixels>>,
}

impl DetailWidth {
    pub(super) fn load(place: &'static str) -> Self {
        let width = crate::mods::shared(KEY).and_then(|v| v.get(place)?.as_f64()).map(|w| (w as f32).max(MIN));
        DetailWidth { place, width, ..Default::default() }
    }

    fn save(&self) {
        let mut all = crate::mods::shared(KEY).and_then(|v| v.as_object().cloned()).unwrap_or_else(Map::new);
        match self.width {
            Some(w) => all.insert(self.place.to_owned(), Value::from(w.round())),
            None => all.remove(self.place),
        };
        crate::mods::set_shared(KEY.to_owned(), Value::Object(all));
    }
}

/// The width a drag from `from_width` at `from_x` gives at `x`: the panel is
/// on the right, so moving left widens it. Unzoomed px, never under MIN.
fn dragged(from_width: Pixels, from_x: Pixels, x: Pixels, zoom: f32) -> f32 {
    (f32::from(from_width + (from_x - x)) / zoom).max(MIN)
}

impl TasksView {
    /// The kept width (unzoomed px) and the panel's width as drawn, for window tests.
    #[cfg(test)]
    pub(crate) fn detail_widths(&self) -> (Option<f32>, Pixels) {
        (self.detail_width.width, self.detail_width.drawn.get())
    }

    /// The detail panel's box: the kept width, else `share` of the view, with
    /// its resize edge on the left.
    pub(super) fn detail_panel(&self, share: f32, cx: &mut Context<Self>) -> Div {
        let w = &self.detail_width;
        let drawn = w.drawn.clone();
        let lit = w.hovered || w.resizing.is_some();
        let edge = div()
            .id("tasks-detail-edge")
            .absolute()
            .top_0()
            .bottom_0()
            .left(-px(HANDLE / 2.0))
            .w(px(HANDLE))
            .cursor_col_resize()
            .flex()
            .justify_center()
            .when(lit, |d| d.child(div().w(px(1.0)).h_full().bg(c(settings::DRAG))))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.detail_width.hovered = *over;
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        this.detail_width.width = None;
                        this.detail_width.resizing = None;
                        this.detail_width.save();
                    } else {
                        this.detail_width.resizing = Some(Resizing { from_x: event.position.x, from_width: drawn.get() });
                    }
                    cx.notify();
                }),
            );
        let measured = w.drawn.clone();
        div()
            .relative()
            .h_full()
            .flex_shrink_0()
            .min_w(z(MIN))
            .max_w(relative(MAX_SHARE))
            .map(|d| match w.width {
                Some(kept) => d.w(z(kept)),
                None => d.w(relative(share)),
            })
            .border_l_1()
            .border_color(c("border"))
            .bg(c("chrome"))
            .child(canvas(move |bounds, _, _| measured.set(bounds.size.width), |_, _, _, _| {}).absolute().size_full())
            .child(edge)
    }

    /// Follows the pointer while the edge is held, from the window's capture
    /// phase, so a pointer over another element or outside the view still drives it.
    pub(super) fn resize_listener(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        canvas(|_, _, _| {}, move |_, _, window, _| {
            let t = this.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let _ = t.update(cx, |this, cx| {
                    let Some(r) = &this.detail_width.resizing else { return };
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.finish_resize(cx);
                        return;
                    }
                    this.detail_width.width = Some(dragged(r.from_width, r.from_x, ev.position.x, settings::zoom()));
                    cx.notify();
                });
            });
            let t = this.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let _ = t.update(cx, |this, cx| this.finish_resize(cx));
                }
            });
        })
        .absolute()
        .size_full()
        .into_any_element()
    }

    fn finish_resize(&mut self, cx: &mut Context<Self>) {
        if self.detail_width.resizing.take().is_some() {
            if let Some(w) = self.detail_width.width {
                // Keep what was drawn: past MAX_SHARE the panel stops growing, and so does the kept width.
                let drawn = f32::from(self.detail_width.drawn.get()) / settings::zoom();
                self.detail_width.width = Some(if drawn > 0.0 { w.min(drawn) } else { w });
            }
            self.detail_width.save();
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MIN, dragged};
    use gpui::px;

    #[test]
    fn dragging_left_widens_the_panel_and_it_never_goes_under_the_minimum() {
        assert_eq!(dragged(px(400.0), px(500.0), px(450.0), 1.0), 450.0);
        assert_eq!(dragged(px(400.0), px(500.0), px(560.0), 1.0), 340.0);
        assert_eq!(dragged(px(400.0), px(500.0), px(900.0), 1.0), MIN);
        assert_eq!(dragged(px(800.0), px(500.0), px(400.0), 2.0), 450.0, "zoomed px are stored unzoomed");
    }
}
