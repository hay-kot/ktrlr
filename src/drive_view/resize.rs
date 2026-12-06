//! The tree's right edge resizes it, as a layout divider does: a 6 px grab area, the drag color
//! while hovered or held, and a double-click that goes back to the default width. The tree also
//! folds away from the reader's top bar. Both are kept in shared.json, for every Drive view.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use super::DriveView;
use crate::settings::{self, color as c, z};

const KEY: &str = "drive.tree";
const HANDLE: f32 = 6.0;
pub(super) const DEFAULT: f32 = crate::ui::shell::SIDEBAR;
/// Narrower than this and the project picker clips its name.
pub(super) const MIN: f32 = 180.0;
/// The reader keeps at least this share of the view.
const MAX_SHARE: f32 = 0.6;

pub(super) struct Resizing {
    from_x: Pixels,
    from_width: Pixels,
}

#[derive(Default)]
pub(super) struct TreeWidth {
    /// Unzoomed px; None is the default.
    pub(super) width: Option<f32>,
    pub(super) hidden: bool,
    pub(super) resizing: Option<Resizing>,
    pub(super) hovered: bool,
    pub(super) drawn: Rc<Cell<Pixels>>,
}

impl TreeWidth {
    pub(super) fn load() -> Self {
        let kept = crate::mods::shared(KEY).unwrap_or(Value::Null);
        let width = kept["width"].as_f64().map(|w| (w as f32).max(MIN));
        TreeWidth { width, hidden: kept["hidden"].as_bool().unwrap_or(false), ..Default::default() }
    }

    #[cfg(test)]
    pub(super) fn hold_edge_for_test(&mut self) {
        self.resizing = Some(Resizing { from_x: px(0.0), from_width: px(DEFAULT) });
    }

    fn save(&self) {
        crate::mods::set_shared(KEY.to_owned(), json!({ "width": self.width.map(f32::round), "hidden": self.hidden }));
    }
}

/// The width a drag from `from_width` at `from_x` gives at `x`: the tree is on the left, so moving
/// right widens it. Unzoomed px, never under MIN.
fn dragged(from_width: Pixels, from_x: Pixels, x: Pixels, zoom: f32) -> f32 {
    (f32::from(from_width + (x - from_x)) / zoom).max(MIN)
}

impl DriveView {
    pub(super) fn toggle_tree(&mut self, cx: &mut Context<Self>) {
        self.tree.hidden = !self.tree.hidden;
        self.tree.save();
        cx.notify();
    }

    /// The tree's box at its kept width, with its resize edge on the right.
    pub(super) fn tree_panel(&self, cx: &mut Context<Self>) -> Div {
        let w = &self.tree;
        let drawn = w.drawn.clone();
        let lit = w.hovered || w.resizing.is_some();
        let edge = div()
            .id("drive-tree-edge")
            .absolute()
            .top_0()
            .bottom_0()
            .right(-px(HANDLE / 2.0))
            .w(px(HANDLE))
            .cursor_col_resize()
            .flex()
            .justify_center()
            .when(lit, |d| d.child(div().w(px(1.0)).h_full().bg(c(settings::DRAG))))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.tree.hovered = *over;
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        this.tree.width = None;
                        this.tree.resizing = None;
                        this.tree.save();
                    } else {
                        this.tree.resizing = Some(Resizing { from_x: event.position.x, from_width: drawn.get() });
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
            .w(z(w.width.unwrap_or(DEFAULT)))
            .border_r_1()
            .border_color(c("border"))
            .child(canvas(move |bounds, _, _| measured.set(bounds.size.width), |_, _, _, _| {}).absolute().size_full())
            .child(edge)
    }

    /// Follows the pointer while the edge is held, from the window's capture phase, so a pointer
    /// over the reader or outside the view still drives it.
    pub(super) fn resize_listener(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        canvas(|_, _, _| {}, move |_, _, window, _| {
            let t = this.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let _ = t.update(cx, |this, cx| {
                    let Some(r) = &this.tree.resizing else { return };
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.finish_resize(cx);
                        return;
                    }
                    this.tree.width = Some(dragged(r.from_width, r.from_x, ev.position.x, settings::zoom()));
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
        if self.tree.resizing.take().is_some() {
            if let Some(w) = self.tree.width {
                // Keep what was drawn: past MAX_SHARE the tree stops growing, and so does the kept width.
                let drawn = f32::from(self.tree.drawn.get()) / settings::zoom();
                self.tree.width = Some(if drawn > 0.0 { w.min(drawn) } else { w });
            }
            self.tree.save();
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MIN, dragged};
    use gpui::px;

    #[test]
    fn dragging_right_widens_the_tree_and_it_never_goes_under_the_minimum() {
        assert_eq!(dragged(px(260.0), px(260.0), px(300.0), 1.0), 300.0);
        assert_eq!(dragged(px(260.0), px(260.0), px(100.0), 1.0), MIN);
        assert_eq!(dragged(px(520.0), px(500.0), px(600.0), 2.0), 310.0, "zoomed px are stored unzoomed");
    }
}
