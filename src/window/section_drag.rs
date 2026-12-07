//! Sidebar sections move by dragging their header: the titled children of
//! the sections column, whichever view or mod draws each header.
use super::*;

/// The header row at the top of a section that starts a drag (its 30 px
/// header plus the gap some sections keep above it).
const HEADER: f32 = super::section_size::SECTION_HEADER + 1.;

pub(super) struct SectionDrag {
    id: String,
    down: Point<Pixels>,
    moving: bool,
    /// The index among the column's children it would land at, and the y of the drop line.
    target: Option<(usize, Pixels)>,
}

/// A shown section: its index among the column's children and where it is.
type Placed = (String, usize, Bounds<Pixels>);

/// Where a section dropped at `y` lands, as `layout_sync::move_to` counts
/// (after taking it out), and the y of the line between sections. None when
/// the shown order would not change (hidden sections sit between shown ones).
fn drop_at(sections: &[Placed], from: &str, y: Pixels) -> Option<(usize, Pixels)> {
    let at = sections.iter().position(|s| s.0 == from)?;
    let source = sections[at].1;
    let after_previous = at.checked_sub(1).map_or(0, |p| sections[p].1 + 1);
    let next = sections.get(at + 1).map_or(usize::MAX, |n| n.1);
    let (_, index, b) = sections
        .iter()
        .find(|s| y < s.2.bottom())
        .or_else(|| sections.last())?;
    let before = y < b.top() + b.size.height / 2.;
    let slot = if before { *index } else { index + 1 };
    if (after_previous..=next).contains(&slot) {
        return None;
    }
    let line = if before { b.top() } else { b.bottom() };
    Some((if slot > source { slot - 1 } else { slot }, line))
}

impl AppWindow {
    fn placed_sections(&self) -> Vec<Placed> {
        let Some(column) = self.shown_chrome().find(session_tree::SECTIONS) else {
            return Vec::new();
        };
        let bounds = self.bounds.borrow();
        column
            .children()
            .iter()
            .enumerate()
            .filter(|(_, n)| n.title.is_some() && !n.hidden)
            .filter_map(|(i, n)| Some((n.id.clone(), i, *bounds.get(&n.id)?)))
            .collect()
    }

    fn section_press(&mut self, at: Point<Pixels>) {
        let sections = self.placed_sections();
        if sections.len() < 2 {
            return;
        }
        let header = |b: &Bounds<Pixels>| b.contains(&at) && at.y < b.top() + settings::z(HEADER);
        if let Some((id, _, _)) = sections.into_iter().find(|s| header(&s.2)) {
            self.section_drag = Some(SectionDrag {
                id,
                down: at,
                moving: false,
                target: None,
            });
        }
    }

    fn section_move(&mut self, at: Point<Pixels>, pressed: bool, cx: &mut Context<Self>) {
        let Some(d) = self.section_drag.as_ref() else {
            return;
        };
        if !pressed {
            self.section_drag = None;
            cx.notify();
            return;
        }
        if !d.moving && (at.x - d.down.x).abs().max((at.y - d.down.y).abs()) < settings::z(4.) {
            return;
        }
        let target = drop_at(&self.placed_sections(), &d.id, at.y);
        let d = self.section_drag.as_mut().unwrap();
        d.moving = true;
        d.target = target;
        cx.notify();
    }

    /// True when the release ended a drag, so the header doesn't also take it as a click.
    fn section_release(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.section_drag.take() else {
            return false;
        };
        if !d.moving {
            return false;
        }
        if let Some((to, _)) = d.target {
            self.run("layout.move", json!({ "id": d.id, "to": to }), window, cx);
        }
        cx.notify();
        true
    }

    pub(super) fn section_drag_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let moving = self.section_drag.as_ref().is_some_and(|d| d.moving);
        let line = self.section_drag.as_ref().and_then(|d| {
            let (_, y) = d.target?;
            let column = *self.bounds.borrow().get(session_tree::SECTIONS)?;
            Some(
                div()
                    .absolute()
                    .left(column.left())
                    .w(column.size.width)
                    .top(y - px(1.))
                    .h(px(2.))
                    .bg(c(settings::DRAG)),
            )
        });
        let this = cx.entity().downgrade();
        div()
            .id("section-drag-layer")
            .absolute()
            .inset_0()
            .when(moving, |d| d.occlude().cursor(CursorStyle::ClosedHand))
            .children(line)
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let t = this.clone();
                        window.on_mouse_event(move |ev: &MouseDownEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture
                                && ev.button == MouseButton::Left
                                && ev.click_count == 1
                            {
                                let _ = t.update(cx, |this, _| this.section_press(ev.position));
                            }
                        });
                        let t = this.clone();
                        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = t.update(cx, |this, cx| {
                                    this.section_move(
                                        ev.position,
                                        ev.pressed_button == Some(MouseButton::Left),
                                        cx,
                                    )
                                });
                            }
                        });
                        let t = this.clone();
                        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture
                                && ev.button == MouseButton::Left
                                && t.update(cx, |this, cx| this.section_release(window, cx))
                                    .unwrap_or(false)
                            {
                                cx.stop_propagation();
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::drop_at;
    use gpui::{Bounds, point, px, size};

    fn sections() -> Vec<(String, usize, Bounds<gpui::Pixels>)> {
        // Three shown sections, 100 px tall, with a hidden one at index 1.
        [
            ("sessions", 0, 0.),
            ("terminals", 2, 100.),
            ("agents", 3, 200.),
        ]
        .into_iter()
        .map(|(id, i, top)| {
            (
                id.to_owned(),
                i,
                Bounds::new(point(px(0.), px(top)), size(px(200.), px(100.))),
            )
        })
        .collect()
    }

    #[test]
    fn a_header_dropped_on_another_section_takes_its_place() {
        let s = sections();
        assert_eq!(
            drop_at(&s, "agents", px(10.)),
            Some((0, px(0.))),
            "top half of the first: first"
        );
        assert_eq!(
            drop_at(&s, "sessions", px(260.)),
            Some((3, px(300.))),
            "bottom half of the last: last"
        );
        assert_eq!(
            drop_at(&s, "sessions", px(160.)),
            Some((2, px(200.))),
            "below terminals"
        );
        assert_eq!(drop_at(&s, "terminals", px(110.)), None, "onto itself");
        assert_eq!(
            drop_at(&s, "terminals", px(80.)),
            None,
            "only past the hidden one: nothing to see"
        );
        assert_eq!(
            drop_at(&s, "sessions", px(120.)),
            None,
            "above the next shown one is where it is"
        );
        assert_eq!(
            drop_at(&s, "agents", px(120.)),
            Some((2, px(100.))),
            "above terminals"
        );
    }
}
