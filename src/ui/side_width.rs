//! A side panel on the left of a view (Drive's tree, the diff pane's file tree) that resizes and
//! folds away as a layout divider does: a 6 px grab area on its right edge, the drag color while
//! hovered or held, and a double-click that goes back to the default width. The width and whether
//! it is folded are kept in shared.json under the panel's key, for every view of that kind.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::settings::{self, color as c, z};

const HANDLE: f32 = 6.0;
const BORDER: f32 = 1.0;

/// Where a panel's sizes come from: its shared.json key and its limits, in unzoomed px.
#[derive(Clone, Copy)]
pub struct Spec {
    pub key: &'static str,
    pub default: f32,
    pub min: f32,
    /// The panel never takes more than this share of its view.
    pub max_share: f32,
}

struct Resizing {
    from_x: Pixels,
    from_width: Pixels,
}

pub struct SideWidth {
    spec: Spec,
    /// Unzoomed px; None is the default.
    width: Option<f32>,
    hidden: bool,
    resizing: Option<Resizing>,
    hovered: bool,
    drawn: Rc<Cell<Pixels>>,
}

impl SideWidth {
    pub fn load(spec: Spec) -> Self {
        let kept = crate::mods::shared(spec.key).unwrap_or(Value::Null);
        let width = kept["width"].as_f64().map(|w| (w as f32).max(spec.min));
        SideWidth { spec, width, hidden: kept["hidden"].as_bool().unwrap_or(false), resizing: None, hovered: false, drawn: Rc::default() }
    }

    pub fn hidden(&self) -> bool {
        self.hidden
    }

    /// The edge is held: the view keeps the pointer's moves (see `drag_listener`).
    pub fn resizing(&self) -> bool {
        self.resizing.is_some()
    }

    pub fn toggle(&mut self) {
        self.hidden = !self.hidden;
        self.save();
    }

    #[cfg(test)]
    pub fn hold_edge_for_test(&mut self) {
        self.resizing = Some(Resizing { from_x: px(0.0), from_width: px(self.spec.default) });
    }

    fn save(&self) {
        crate::mods::set_shared(self.spec.key.to_owned(), json!({ "width": self.width.map(f32::round), "hidden": self.hidden }));
    }

    fn finish(&mut self) -> bool {
        if self.resizing.take().is_none() {
            return false;
        }
        if let Some(w) = self.width {
            // Keep what was drawn: past max_share the panel stops growing, and so does the kept width.
            let drawn = f32::from(self.drawn.get()) / settings::zoom();
            self.width = Some(if drawn > 0.0 { w.min(drawn) } else { w });
        }
        self.save();
        true
    }

    /// The panel's box at its kept width, with its resize edge (`edge_id`) on the right. `get`
    /// finds this panel in the view.
    pub fn panel<V: 'static>(&self, edge_id: &'static str, get: fn(&mut V) -> &mut SideWidth, cx: &mut Context<V>) -> Div {
        let drawn = self.drawn.clone();
        let lit = self.hovered || self.resizing.is_some();
        let edge = div()
            .id(edge_id)
            .debug_selector(move || edge_id.to_owned())
            .absolute()
            .top_0()
            .bottom_0()
            .right(-px(HANDLE / 2.0))
            .w(px(HANDLE))
            .cursor_col_resize()
            .flex()
            .justify_center()
            .when(lit, |d| d.child(div().w(px(1.0)).h_full().bg(c(settings::DRAG))))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                get(this).hovered = *over;
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let side = get(this);
                    if event.click_count >= 2 {
                        side.width = None;
                        side.resizing = None;
                        side.save();
                    } else {
                        side.resizing = Some(Resizing { from_x: event.position.x, from_width: drawn.get() });
                    }
                    cx.notify();
                }),
            );
        let measured = self.drawn.clone();
        div()
            .relative()
            .h_full()
            .flex_shrink_0()
            .min_w(z(self.spec.min))
            .max_w(relative(self.spec.max_share))
            .w(z(self.width.unwrap_or(self.spec.default)))
            .border_r(px(BORDER))
            .border_color(c("border"))
            // The canvas fills the box inside the right border; a drag starts from the whole width.
            .child(canvas(move |bounds, _, _| measured.set(bounds.size.width + px(BORDER)), |_, _, _, _| {}).absolute().size_full())
            .child(edge)
    }

    /// Follows the pointer while the edge is held, from the window's capture phase, so a pointer
    /// anywhere in the window still drives it. Draw it over the view only while `resizing`.
    pub fn drag_listener<V: 'static>(get: fn(&mut V) -> &mut SideWidth, cx: &mut Context<V>) -> AnyElement {
        let view = cx.entity().downgrade();
        canvas(|_, _, _| {}, move |_, _, window, _| {
            let v = view.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let _ = v.update(cx, |this, cx| {
                    let side = get(this);
                    let Some(r) = &side.resizing else { return };
                    if ev.pressed_button != Some(MouseButton::Left) {
                        if side.finish() {
                            cx.notify();
                        }
                        return;
                    }
                    side.width = Some(dragged(r.from_width, r.from_x, ev.position.x, settings::zoom(), side.spec.min));
                    cx.notify();
                });
            });
            let v = view.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let _ = v.update(cx, |this, cx| {
                        if get(this).finish() {
                            cx.notify();
                        }
                    });
                }
            });
        })
        .absolute()
        .size_full()
        .into_any_element()
    }
}

/// The width a drag from `from_width` at `from_x` gives at `x`: the panel is on the left, so
/// moving right widens it. Unzoomed px, never under `min`.
fn dragged(from_width: Pixels, from_x: Pixels, x: Pixels, zoom: f32, min: f32) -> f32 {
    (f32::from(from_width + (x - from_x)) / zoom).max(min)
}

#[cfg(test)]
mod tests {
    use super::dragged;
    use gpui::px;

    #[test]
    fn dragging_right_widens_the_panel_and_it_never_goes_under_the_minimum() {
        assert_eq!(dragged(px(260.0), px(260.0), px(300.0), 1.0, 180.0), 300.0);
        assert_eq!(dragged(px(260.0), px(260.0), px(100.0), 1.0, 180.0), 180.0);
        assert_eq!(dragged(px(520.0), px(500.0), px(600.0), 2.0, 180.0), 310.0, "zoomed px are stored unzoomed");
    }
}
