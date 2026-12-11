//! Every side panel of a view (Drive's tree and comments, the diff pane's file tree, the task
//! detail, the Runs and Inbox lists) resizes and folds away as a layout divider does: a 6 px grab
//! area on its inner edge, the drag color while hovered or held, and a double-click that goes back
//! to the default width. The width and whether it is folded are kept in shared.json under the
//! panel's key. Build a side panel with `SideWidth::panel`: `every_side_panel_resizes` fails on
//! a fixed-width one.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::settings::{self, color as c, z};

const HANDLE: f32 = 6.0;
/// How far the grab area reaches past the panel's border into the view beside it. A scroll bar
/// at that view's edge keeps this clear, or the edge takes its pointer.
pub const REACH: f32 = HANDLE / 2.0;
const BORDER: f32 = 1.0;

/// Which side of its view the panel sits on; its resize edge is the other one.
#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Left,
    Right,
}

/// A panel's width until someone drags it: unzoomed px, or a share of its view.
#[derive(Clone, Copy)]
pub enum Size {
    Px(f32),
    Share(f32),
}

/// Where a panel's sizes come from: its shared.json key and its limits, in unzoomed px.
#[derive(Clone, Copy)]
pub struct Spec {
    pub key: &'static str,
    pub side: Side,
    pub default: Size,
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

    /// Takes the kept width again, for a panel that several views share by key, unless this one is being dragged.
    pub fn reload(&mut self) {
        if self.resizing.is_none() {
            *self = SideWidth { drawn: self.drawn.clone(), hovered: self.hovered, ..SideWidth::load(self.spec) };
        }
    }

    pub fn hidden(&self) -> bool {
        self.hidden
    }

    /// The kept width, else a px default, unzoomed: for cells that line up under a header drawn with `panel`.
    /// None for a default that is a share of the view.
    pub fn fixed_width(&self) -> Option<f32> {
        match (self.width, self.spec.default) {
            (Some(kept), _) | (None, Size::Px(kept)) => Some(kept),
            (None, Size::Share(_)) => None,
        }
    }

    /// The edge is held: the view keeps the pointer's moves (see `drag_listener`).
    pub fn resizing(&self) -> bool {
        self.resizing.is_some()
    }

    pub fn toggle(&mut self) {
        self.hidden = !self.hidden;
        self.save();
    }

    /// Folds (`Some(true)`), shows (`Some(false)`) or flips (`None`) the panel. Returns whether it changed.
    pub fn fold(&mut self, hidden: Option<bool>) -> bool {
        if hidden.is_none_or(|h| h != self.hidden) {
            self.toggle();
            return true;
        }
        false
    }

    #[cfg(test)]
    pub fn hold_edge_for_test(&mut self) {
        self.resizing = Some(Resizing { from_x: px(0.0), from_width: self.drawn.get() });
    }

    /// The kept width (unzoomed px) and the width as drawn.
    #[cfg(test)]
    pub fn widths(&self) -> (Option<f32>, Pixels) {
        (self.width, self.drawn.get())
    }

    /// The width the last frame drew, in design px (0 before the first frame).
    pub fn drawn_width(&self) -> f32 {
        f32::from(self.drawn.get()) / settings::zoom()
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

    /// The panel's box at its kept width, with its resize edge (`edge_id`) on its inner side and
    /// its border there. `get` finds this panel in the view.
    pub fn panel<V: 'static>(&self, edge_id: &'static str, get: fn(&mut V) -> &mut SideWidth, cx: &mut Context<V>) -> Div {
        let drawn = self.drawn.clone();
        let lit = self.hovered || self.resizing.is_some();
        let edge = div()
            .id(edge_id)
            .debug_selector(move || edge_id.to_owned())
            .absolute()
            .top_0()
            .bottom_0()
            .map(|d| match self.spec.side {
                Side::Left => d.right(-px(REACH)),
                Side::Right => d.left(-px(REACH)),
            })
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
            .map(|d| match (self.width, self.spec.default) {
                (Some(kept), _) | (None, Size::Px(kept)) => d.w(z(kept)),
                (None, Size::Share(share)) => d.w(relative(share)),
            })
            .map(|d| match self.spec.side {
                Side::Left => d.border_r(px(BORDER)),
                Side::Right => d.border_l(px(BORDER)),
            })
            .border_color(c("border"))
            // The canvas fills the box inside the border; a drag starts from the whole width.
            .child(canvas(move |bounds, _, _| measured.set(bounds.size.width + px(BORDER)), |_, _, _, _| {}).absolute().size_full())
            // The caller adds the panel's content after this, and the view beside it paints later
            // still: painted in place, the rows' separators and hover fills cover the drag line and
            // the outer half of the grab area. Deferred, the edge paints and takes the pointer on top.
            .child(deferred(edge))
    }

    /// Follows the pointer while the edge is held, from the window's capture phase, so a pointer
    /// anywhere in the window still drives it. Draw it over the view only while `resizing`.
    pub fn drag_listener<V: 'static>(get: fn(&mut V) -> &mut SideWidth, cx: &mut Context<V>) -> AnyElement {
        let view = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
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
                        side.width = Some(dragged(side.spec.side, r.from_width, r.from_x, ev.position.x, settings::zoom(), side.spec.min));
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
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }
}

/// The width a drag from `from_width` at `from_x` gives at `x`: moving away from the panel's side
/// widens it. Unzoomed px, never under `min`.
fn dragged(side: Side, from_width: Pixels, from_x: Pixels, x: Pixels, zoom: f32, min: f32) -> f32 {
    let moved = match side {
        Side::Left => x - from_x,
        Side::Right => from_x - x,
    };
    (f32::from(from_width + moved) / zoom).max(min)
}

#[cfg(test)]
mod tests {
    use super::{Side, SideWidth, Size, Spec, dragged};
    use gpui::px;

    #[test]
    fn views_sharing_a_key_see_each_others_width_and_a_held_edge_keeps_its_own() {
        crate::mods::install_check_policy();
        let spec = Spec { key: "test.shared", side: Side::Left, default: Size::Px(260.0), min: 180.0, max_share: 0.6 };
        let (mut one, mut other) = (SideWidth::load(spec), SideWidth::load(spec));
        one.width = Some(333.0);
        one.save();
        assert_eq!(other.widths().0, None);
        other.reload();
        assert_eq!(other.widths().0, Some(333.0));
        other.hold_edge_for_test();
        other.width = Some(400.0);
        other.reload();
        assert_eq!(other.widths().0, Some(400.0), "a drag in progress is not overwritten");
    }

    struct Probe {
        side: SideWidth,
        covered: bool,
    }

    impl gpui::Render for Probe {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::prelude::*;
            let page = gpui::div().size_full().flex().child(self.side.panel("probe-edge", |p: &mut Probe| &mut p.side, cx)).child(gpui::div().flex_1());
            let dialog = gpui::div().absolute().inset_0().occlude().into_any_element();
            gpui::div()
                .size_full()
                .relative()
                .child(page)
                .when(self.covered, |d| d.child(crate::ui::layer::overlays([dialog])))
                .when(self.side.resizing(), |d| d.child(SideWidth::drag_listener(|p: &mut Probe| &mut p.side, cx)))
        }
    }

    /// Hayden (t-5240dsz3): the sidebar's resize line showed through Settings. A side panel's edge
    /// is deferred, so it paints over the rows beside it; the window's overlay layer must still
    /// cover it, and a press there must not start a drag.
    #[gpui::test]
    fn an_overlay_over_a_side_panels_edge_hides_it_from_the_pointer(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton};
        crate::mods::install_check_policy();
        let spec = Spec { key: "test.covered", side: Side::Left, default: Size::Px(200.0), min: 120.0, max_share: 0.6 };
        for covered in [false, true] {
            let (probe, cx) = cx.add_window_view(|_, _| Probe { side: SideWidth::load(spec), covered });
            cx.run_until_parked();
            let edge = cx.debug_bounds("probe-edge").expect("the panel draws its edge").center();
            cx.simulate_mouse_move(edge, None, Modifiers::default());
            cx.simulate_mouse_down(edge, MouseButton::Left, Modifiers::default());
            let (hovered, held) = probe.read_with(cx, |p, _| (p.side.hovered, p.side.resizing()));
            assert_eq!((hovered, held), (!covered, !covered), "covered: {covered}");
            cx.simulate_mouse_up(edge, MouseButton::Left, Modifiers::default());
        }
    }

    #[test]
    fn dragging_away_from_the_panels_side_widens_it_and_it_never_goes_under_the_minimum() {
        assert_eq!(dragged(Side::Left, px(260.0), px(260.0), px(300.0), 1.0, 180.0), 300.0);
        assert_eq!(dragged(Side::Left, px(260.0), px(260.0), px(100.0), 1.0, 180.0), 180.0);
        assert_eq!(dragged(Side::Left, px(520.0), px(500.0), px(600.0), 2.0, 180.0), 310.0, "zoomed px are stored unzoomed");
        assert_eq!(dragged(Side::Right, px(400.0), px(500.0), px(450.0), 1.0, 320.0), 450.0);
        assert_eq!(dragged(Side::Right, px(400.0), px(500.0), px(560.0), 1.0, 320.0), 340.0);
        assert_eq!(dragged(Side::Right, px(400.0), px(500.0), px(900.0), 1.0, 320.0), 320.0);
    }

    /// Hayden asked for a resizable edge on nearly every new side panel (t-epxb6xua). A column
    /// drawn at a fixed width with a border on its side is a side panel that cannot resize: build
    /// it with `SideWidth::panel` instead. Narrow fixed strips (buttons, gutters, under 100 px) pass.
    #[test]
    fn every_side_panel_resizes() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut fixed = Vec::new();
        let mut stack = vec![src.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("ui/side_width.rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    for line in fixed_side_columns(&text) {
                        fixed.push(format!("{}:{line}", path.strip_prefix(&src).unwrap().display()));
                    }
                }
            }
        }
        fixed.sort();
        assert!(fixed.is_empty(), "side panels at a fixed width; build them with ui::side_width::SideWidth::panel: {fixed:?}");
    }

    /// The lines where a `div()` sets a full height, a fixed width and a left or right border
    /// before its first child.
    fn fixed_side_columns(text: &str) -> Vec<usize> {
        let mut found = Vec::new();
        for (at, _) in text.match_indices("div()") {
            let rest = &text[at..];
            let end = ["child(", "children(", ";"].iter().filter_map(|stop| rest.find(stop)).min().unwrap_or(rest.len());
            let head: String = rest[..end].split_whitespace().collect();
            let bordered = [".border_l_1()", ".border_r_1()", ".border_l(", ".border_r("].iter().any(|b| head.contains(b));
            if bordered && head.contains(".h_full()") && fixed_width(&head) {
                found.push(text[..at].matches('\n').count() + 1);
            }
        }
        found
    }

    fn fixed_width(head: &str) -> bool {
        [".w(z(", ".w(px("].iter().any(|open| {
            head.match_indices(open).any(|(i, _)| {
                let arg = &head[i + open.len()..];
                let arg = &arg[..arg.find(')').unwrap_or(arg.len())];
                arg.parse::<f32>().map_or(true, |w| w >= 100.0)
            })
        })
    }

    #[test]
    fn the_guard_finds_a_fixed_side_column_and_passes_narrow_strips() {
        let fixed = "let a = 1;\ndiv().flex_none().w(z(COLUMN_WIDTH)).h_full().border_l_1().child(x);";
        assert_eq!(fixed_side_columns(fixed), [2]);
        assert!(fixed_side_columns("div().h_full().w(z(24.0)).border_l_1().child(x)").is_empty(), "a button strip");
        assert!(fixed_side_columns("div().h_full().border_l_1().child(div().w(z(300.0)))").is_empty(), "a child's width is the child's");
        assert!(fixed_side_columns("div().flex_1().h_full().border_l_1()").is_empty(), "no fixed width");
    }
}

/// A view that draws a sidebar of its own (Drive's tree, the diff's file rail, the workflow's descriptions panel,
/// the conversation's rail). `layout.toggle`, `layout.show` and `layout.hide` with id `sidebar` reach it when it
/// holds the focus, so View > Toggle Sidebar can always bring that sidebar back.
pub trait OwnSidebar: Sized + 'static {
    /// Folds (`Some(true)`), shows (`Some(false)`) or flips (`None`) the sidebar.
    fn fold_sidebar(&mut self, hidden: Option<bool>, cx: &mut Context<Self>);

    #[cfg(test)]
    fn sidebar_hidden(&self) -> bool;
}

/// One view's `OwnSidebar`, without the view's type.
#[derive(Clone)]
pub struct SidebarFold(Rc<dyn Fn(Option<bool>, &mut App)>);

impl SidebarFold {
    pub fn of<V: OwnSidebar>(view: &Entity<V>) -> Self {
        let view = view.clone();
        SidebarFold(Rc::new(move |hidden, cx| view.update(cx, |v, cx| v.fold_sidebar(hidden, cx))))
    }

    pub fn apply(&self, hidden: Option<bool>, cx: &mut App) {
        (self.0)(hidden, cx);
    }
}
