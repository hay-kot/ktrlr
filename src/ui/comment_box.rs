//! Where a comment on a document is written: the place a settled selection gives the Comment button, the box that floats beside it and
//! moves by its header, and the text area with Cancel and Save, which a card also holds in place of its text.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::TextViewSelection;
use gpui_base::input::{InputEvent, TextareaState};
use gpui_base::text::TextViewState;

use super::tokens;
use crate::settings::{color as c, z};

/// From the point a selection ends to the Comment button's near edge: past the rest of that line in reader text and
/// headings.
pub const GAP: f32 = super::selection_button::GAP;
pub const WIDTH: f32 = 360.0;

/// Where a selection settled in a reader.
#[derive(Clone, Copy, Debug)]
pub struct Settled {
    /// Where it ended, in window coordinates, when the reader was scrolled to `scroll`.
    at: Point<Pixels>,
    scroll: Point<Pixels>,
    /// The person dragged upward, so the selection lies below `at` and the button goes above it.
    pub above: bool,
}

impl Settled {
    pub fn of(selection: &TextViewSelection, state: &TextViewState) -> Settled {
        let bounds = state.bounds();
        // A drag released past the reader (over the comments column, past the window's edge) keeps the button
        // in the reader, at the nearest point to the release.
        let at = selection.position.unwrap_or_else(|| bounds.center());
        let at = point(
            at.x.clamp(bounds.left() + z(8.0), (bounds.right() - z(120.0)).max(bounds.left() + z(8.0))),
            at.y.clamp(bounds.top() + z(8.0), (bounds.bottom() - z(40.0)).max(bounds.top() + z(8.0))),
        );
        let above = selection.anchor.zip(selection.position).is_some_and(|(anchor, end)| end.y < anchor.y - z(4.0));
        Settled { at, scroll: state.list_state().scroll_px_offset_for_scrollbar(), above }
    }

    /// Its place now, moved with the reader's scroll. None while it is scrolled out of the reader.
    pub fn shown_at(&self, state: &TextViewState) -> Option<Point<Pixels>> {
        let at = self.at + (state.list_state().scroll_px_offset_for_scrollbar() - self.scroll);
        state.bounds().contains(&at).then_some(at)
    }
}

/// A floating box's place in window coordinates: where it opened, plus how far it was dragged.
#[derive(Clone, Copy, Debug)]
pub struct Float {
    at: Point<Pixels>,
    /// Opens above `at`, as the Comment button does after an upward drag.
    above: bool,
    offset: Point<Pixels>,
    /// The pointer minus `offset` while the header is held.
    held: Option<Point<Pixels>>,
}

impl Float {
    pub fn at(at: Point<Pixels>, above: bool) -> Float {
        Float { at, above, offset: Point::default(), held: None }
    }
}

/// The element ids of one view's box.
pub struct Names {
    pub panel: &'static str,
    pub grip: &'static str,
    pub cancel: &'static str,
    pub save: &'static str,
}

/// A focused text area where Enter types a newline and Cmd+Enter (Ctrl+Enter off macOS) saves.
pub fn input<V: 'static>(placeholder: &'static str, save: fn(&mut V, &mut Window, &mut Context<V>), window: &mut Window, cx: &mut Context<V>) -> (Entity<TextareaState>, Subscription) {
    let input = cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder).auto_grow(3, 10));
    let submit = cx.subscribe_in(&input, window, move |this, _, event: &InputEvent, window, cx| {
        if let InputEvent::PressEnter { secondary: true, .. } = event {
            save(this, window, cx);
        }
    });
    input.update(cx, |s, cx| s.focus(window, cx));
    (input, submit)
}

/// What was typed, trimmed and without the newline the save key may have typed.
pub fn typed(input: &Entity<TextareaState>, cx: &App) -> String {
    let field = input.read(cx);
    crate::tasks_view::without_newline_before(&field.value(), field.cursor()).trim().to_owned()
}

pub struct Editor<'a> {
    pub input: &'a Entity<TextareaState>,
    pub names: &'static Names,
    /// The save button's label, and its verb in the hint.
    pub save: &'static str,
    pub verb: &'static str,
    pub error: Option<String>,
    pub saving: bool,
}

/// The text area with its error, then Cancel and Save.
pub fn editor<V: 'static>(editor: Editor, cancel: fn(&mut V, &mut Window, &mut Context<V>), save: fn(&mut V, &mut Window, &mut Context<V>), cx: &mut Context<V>) -> Div {
    let keys = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
    let link = |id: &'static str, label: &'static str| {
        div().id(id).debug_selector(move || id.into()).px(z(6.0)).py(z(2.0)).rounded(z(tokens::radius::SM)).text_size(z(tokens::text::DETAIL)).cursor_pointer().child(label)
    };
    let actions = div()
        .flex()
        .items_center()
        .gap(z(4.0))
        .child(div().font_family(super::mono()).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(keys))
        .child(div().flex_1())
        .child(
            link(editor.names.cancel, "Cancel")
                .text_color(c("muted"))
                .hover(|s| s.bg(c("hover")).text_color(c("foreground")))
                .on_click(cx.listener(move |this, _, window, cx| cancel(this, window, cx))),
        )
        .child(
            link(editor.names.save, editor.save)
                .text_color(c("focus"))
                .font_weight(FontWeight::MEDIUM)
                .hover(|s| s.bg(c("hover")))
                .when(editor.saving, |d| d.opacity(tokens::fade::INACTIVE))
                .on_click(cx.listener(move |this, _, window, cx| save(this, window, cx))),
        );
    div()
        .flex()
        .flex_col()
        .gap(z(8.0))
        .child(super::text_area(editor.input, format!("{keys} to {}, Esc to cancel", editor.verb)))
        .when_some(editor.error, |d, error| d.child(div().text_size(z(tokens::text::DETAIL)).text_color(super::danger()).child(error)))
        .child(actions)
}

/// The floating box: the place and an excerpt of what is commented on in a header that drags it, then `editor`.
pub fn floating<V: 'static>(float: Float, names: &'static Names, place: Option<String>, excerpt: String, editor: Div, get: fn(&mut V) -> Option<&mut Float>, cx: &mut Context<V>) -> AnyElement {
    let header = div()
        .id(names.grip)
        .debug_selector(|| names.grip.into())
        .flex()
        .items_center()
        .gap(z(8.0))
        .min_w_0()
        .cursor(if float.held.is_some() { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
        .when_some(place, |d, place| d.child(div().flex_none().font_family(super::mono()).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(place)))
        .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::BODY)).text_color(c("muted")).child(excerpt))
        .child(div().flex_none().font_family(super::mono()).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child("Esc"))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                if let Some(float) = get(this) {
                    float.held = Some(event.position - float.offset);
                    cx.notify();
                }
            }),
        )
        .tooltip(super::tip("Drag to move"));
    let panel = div()
        .id(names.panel)
        .debug_selector(|| names.panel.into())
        .occlude()
        .flex()
        .flex_col()
        .gap(z(10.0))
        .w(z(WIDTH))
        .p(z(12.0))
        .rounded(z(tokens::radius::XL))
        .border_1()
        .border_color(c("border"))
        .bg(c("popover"))
        .shadow(vec![BoxShadow { color: c("shadow"), offset: point(px(0.0), px(16.0)), blur_radius: px(34.0), spread_radius: px(-12.0), inset: false }])
        .child(header)
        .child(editor)
        .when(float.held.is_some(), |d| d.child(drag_listener(get, cx)));
    let gap = point(px(0.0), z(GAP));
    let placed = if float.above { anchored().anchor(Anchor::BottomLeft).position(float.at + float.offset - gap) } else { anchored().position(float.at + float.offset + gap) };
    deferred(placed.snap_to_window().child(panel)).with_priority(2).into_any_element()
}

/// Follows the pointer from the window's capture phase while the header is held, so the pointer can leave the box.
fn drag_listener<V: 'static>(get: fn(&mut V) -> Option<&mut Float>, cx: &mut Context<V>) -> AnyElement {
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
                    let Some(float) = get(this) else { return };
                    let Some(held) = float.held else { return };
                    if ev.pressed_button == Some(MouseButton::Left) {
                        float.offset = ev.position - held;
                    } else {
                        float.held = None;
                    }
                    cx.notify();
                });
            });
            let v = view.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let _ = v.update(cx, |this, cx| {
                        if let Some(float) = get(this) {
                            float.held = None;
                            cx.notify();
                        }
                    });
                }
            });
        },
    )
    .absolute()
    .size_0()
    .into_any_element()
}
