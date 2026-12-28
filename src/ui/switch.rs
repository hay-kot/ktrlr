//! The switch: one yes or no that takes effect as it flips (Hayden, t-fycp7ivl: no checkboxes for
//! on/off). A pill track with a round knob, the theme's `accent` when on and the `ring` track when
//! off, in every theme. It is gpui-kit's `Switch` underneath, so a click, Enter and Space flip it,
//! Tab reaches it, the keyboard's place shows as the `focus` ring, and a disabled one fades and
//! ignores the pointer. Mods draw the same face (`SwitchFace`) inside gpui-base's `Switch`.
//!
//! A list of independent options where each row is a setting (MCP servers, a feature list) takes a
//! switch per row. A filter's value list stays checkboxes: ticking values there builds a query, it
//! does not turn anything on.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use super::tokens;
use crate::settings::{color as c, z};

/// The track, unzoomed px.
pub const WIDTH: f32 = 30.0;
pub const HEIGHT: f32 = 18.0;
/// The knob, inset by `PAD` on every side.
pub const KNOB: f32 = 14.0;
pub const PAD: f32 = 2.0;

type Change = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// The track and knob alone, as drawn for `on`. `Switch` wraps it; a mod puts it in gpui-base's
/// `Switch` through the `SwitchFace` component.
pub fn face(on: bool) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .w(z(WIDTH))
        .h(z(HEIGHT))
        .p(z(PAD))
        .rounded_full()
        .bg(c(track_token(on)))
        .when(on, |d| d.justify_end())
        .child(div().size(z(KNOB)).rounded_full().bg(c(knob_token(on))))
}

/// The theme token of the track.
pub fn track_token(on: bool) -> &'static str {
    // Off is `ring`, not `border`: `border` vanishes on a light card.
    if on { "accent" } else { "ring" }
}

/// The theme token of the knob.
pub fn knob_token(on: bool) -> &'static str {
    if on { "accent_foreground" } else { "dim" }
}

/// The switch's sizes for mods, in `shell().switch`.
pub fn spec() -> Value {
    json!({ "width": WIDTH, "height": HEIGHT, "knob": KNOB, "pad": PAD })
}

/// A switch that reports the next value through `on_change`; the owner keeps the value and draws
/// it back with `new`.
#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    on: bool,
    disabled: bool,
    label: Option<SharedString>,
    focus: Option<FocusHandle>,
    on_change: Option<Change>,
}

impl Switch {
    pub fn new(id: impl Into<ElementId>, on: bool) -> Self {
        Switch { id: id.into(), on, disabled: false, label: None, focus: None, on_change: None }
    }

    /// Faded, and neither the pointer nor the keyboard flips it.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// What a screen reader calls it, when no text beside it says.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// The owner's focus handle, so its own Tab order can move onto the switch.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus = Some(handle.clone());
        self
    }

    pub fn on_change(mut self, f: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let on = self.on;
        let change = self.on_change;
        gpui_base::Switch::new(self.id)
            .checked(on)
            .disabled(self.disabled)
            .when_some(self.label, |s, label| s.accessibility_label(label))
            .when_some(self.focus.as_ref(), |s, handle| s.track_focus(handle))
            // A row around the switch may flip it on a click too; the switch's own click is the only one.
            .when_some(change, |s, change| {
                s.on_change(move |next, _, window, cx| {
                    cx.stop_propagation();
                    change(next, window, cx);
                })
            })
            .flex_none()
            .rounded_full()
            .border_1()
            .border_color(transparent_black())
            // A gap, so the ring shows beside an on track: both start from the accent.
            .p(z(1.0))
            .focus_visible(|s| s.border_color(c("focus")))
            .when(self.disabled, |s| s.opacity(tokens::fade::DISABLED).cursor(CursorStyle::OperationNotAllowed))
            .when(!self.disabled, |s| s.cursor_pointer())
            .child(face(on))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::Switch;
    use gpui::{
        Context, Entity, InteractiveElement as _, IntoElement, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window, div,
        point, px,
    };

    struct Harness {
        on: bool,
        disabled: bool,
        changes: Rc<Cell<usize>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let (changes, view) = (self.changes.clone(), cx.entity());
            div().size_full().flex().items_start().child(div().debug_selector(|| "face".into()).absolute().top(px(200.0)).child(super::face(self.on))).child(
                div().debug_selector(|| "switch".into()).flex_none().child(Switch::new("sw", self.on).disabled(self.disabled).on_change(move |next, _, cx| {
                    changes.set(changes.get() + 1);
                    view.update(cx, |h, cx| {
                        h.on = next;
                        cx.notify();
                    });
                })),
            )
        }
    }

    fn harness(cx: &mut TestAppContext, disabled: bool) -> (Entity<Harness>, Rc<Cell<usize>>, &mut VisualTestContext) {
        cx.update(ktrlr_shell::init);
        let changes = Rc::new(Cell::new(0));
        let shared = changes.clone();
        let (view, cx) = cx.add_window_view(move |_, _| Harness { on: false, disabled, changes: shared });
        cx.run_until_parked();
        (view, changes, cx)
    }

    /// A whole key press: gpui clicks a focused element on the release of a key it saw go down.
    pub(crate) fn press(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyDownEvent { keystroke: keystroke.clone(), is_held: false, prefer_character_input: false });
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.run_until_parked();
    }

    /// The ring and an on track both start from the accent, so without the gap a focused switch looks like any other.
    #[gpui::test]
    fn the_ring_stands_a_gap_away_from_the_track(cx: &mut TestAppContext) {
        let (_, _, cx) = harness(cx, false);
        let (outer, face) = (cx.debug_bounds("switch").unwrap().size, cx.debug_bounds("face").unwrap().size);
        let ring_and_gap = crate::settings::z(2.0) + px(2.0);
        assert_eq!((outer.width - face.width, outer.height - face.height), (ring_and_gap, ring_and_gap));
    }

    #[gpui::test]
    fn a_click_flips_it_and_space_and_enter_flip_it_from_the_keyboard(cx: &mut TestAppContext) {
        let (view, changes, cx) = harness(cx, false);
        cx.simulate_click(point(px(10.0), px(8.0)), Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |h, _| h.on));
        press(cx, "space");
        assert!(!view.read_with(cx, |h, _| h.on));
        press(cx, "enter");
        assert!(view.read_with(cx, |h, _| h.on));
        assert_eq!(changes.get(), 3);
    }

    #[gpui::test]
    fn a_disabled_switch_ignores_the_pointer(cx: &mut TestAppContext) {
        let (view, changes, cx) = harness(cx, true);
        cx.simulate_click(point(px(10.0), px(8.0)), Modifiers::default());
        cx.run_until_parked();
        assert!(!view.read_with(cx, |h, _| h.on));
        assert_eq!(changes.get(), 0);
    }
}
