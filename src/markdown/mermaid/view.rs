//! The `diagram` view kind: one Mermaid diagram full screen, in a modal overlay the window opens
//! (`drive.diagram`, or a card's full-screen button). The overlay's layout is a single view block of
//! this kind, so full screen is an ordinary dialog and not a Drive-only mechanism.

use crate::ui::tokens;
use std::cell::Cell;
use std::rc::Rc;

use gpui::*;
use serde_json::Value;

use super::card::{self, FullScreen, Sizing};
use crate::settings::{color as c, z};
use crate::ui::{self, Icon};

pub const VIEW: &str = "diagram";

/// The header row's height, in design px.
const HEADER_HEIGHT: f32 = 36.0;

/// What the view asks the window to do: the window owns the overlay.
pub enum DiagramViewEvent {
    Close,
}

impl EventEmitter<DiagramViewEvent> for DiagramView {}

pub struct DiagramView {
    document: String,
    index: usize,
    source: String,
    /// The space under the header on the last frame, which the card fills.
    area: Rc<Cell<Size<Pixels>>>,
}

impl DiagramView {
    /// From the block's props: `{ project, path, index, source }`. The source travels in them, so
    /// the diagram shows from the same cache entry the reader used, with no second read.
    pub fn from_props(props: &Value) -> Self {
        let path = props["path"].as_str().unwrap_or_default();
        Self {
            document: path.rsplit('/').next().unwrap_or(path).to_owned(),
            index: props["index"].as_u64().unwrap_or(0) as usize,
            source: props["source"].as_str().unwrap_or_default().to_owned(),
            area: Rc::new(Cell::new(Size::default())),
        }
    }
}

impl Render for DiagramView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = cx.listener(|_, _, _, cx| cx.emit(DiagramViewEvent::Close));
        let exit = cx.entity();
        let leave: FullScreen = FullScreen::Exit(Rc::new(move |_, cx| {
            exit.update(cx, |_, cx| cx.emit(DiagramViewEvent::Close));
        }));
        let area = self.area.clone();
        let measure = canvas(
            move |bounds, window, _| {
                if area.replace(bounds.size) != bounds.size {
                    // A refresh asked for while the frame draws is dropped (`Window::refresh`).
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let size = self.area.get();
        let card = (size.width > px(0.0) && size.height > px(0.0))
            .then(|| card::render(&self.source, 0, Sizing::Fixed(size), leave, window, cx));
        div()
            .flex()
            .flex_col()
            .size_full()
            .text_color(c("foreground"))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(z(HEADER_HEIGHT))
                    .px(z(12.0))
                    .gap(z(8.0))
                    .text_size(z(tokens::text::BODY))
                    .child(div().min_w_0().truncate().child(self.document.clone()))
                    .child(
                        div()
                            .text_color(c("dim"))
                            .child(format!("Diagram {}", self.index + 1)),
                    )
                    .child(div().flex_1())
                    .child(
                        ui::icon_button("diagram-close", Icon::Close, false)
                            .debug_selector(|| "diagram-close".into())
                            .tooltip(|_, cx| cx.new(|_| ui::Tip("Close".into())).into())
                            .on_click(close),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .mx(z(8.0))
                    .mb(z(8.0))
                    .child(measure)
                    .children(card),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{Modifiers, TestAppContext, VisualTestContext, px};
    use serde_json::json;

    use super::{DiagramView, DiagramViewEvent};
    use crate::markdown::mermaid::testing;
    use crate::settings::z;

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    fn open(cx: &mut TestAppContext) -> (gpui::Entity<DiagramView>, &mut VisualTestContext) {
        cx.update(ktrlr_shell::init);
        cx.update(|cx| testing::install(cx, |_| testing::tiny()));
        let props = json!({ "project": "local/drive/a/app", "path": "plans/plan.md", "index": 1, "source": "flowchart LR\n  A-->B" });
        let (view, cx) = cx.add_window_view(|_, _| DiagramView::from_props(&props));
        for _ in 0..4 {
            draw(cx);
        }
        (view, cx)
    }

    #[gpui::test]
    fn the_card_fills_the_space_under_the_header_and_starts_fitted(cx: &mut TestAppContext) {
        let (_, cx) = open(cx);
        let card = cx.debug_bounds("mermaid-card").expect("the card");
        let window = cx.update(|window, _| window.viewport_size());
        assert_eq!(
            card.size.height,
            window.height - z(super::HEADER_HEIGHT) - z(8.0),
            "no maximum height"
        );
        assert_eq!(card.size.width, window.width - z(16.0));
        let image = cx.debug_bounds("mermaid-image").expect("the diagram");
        assert_eq!(
            (image.size.width, image.size.height),
            (z(200.0), z(100.0)),
            "100% never enlarges a small diagram"
        );
        assert_eq!(
            cx.debug_bounds("mermaid-zoom")
                .map(|b| b.size.width > px(0.0)),
            Some(true),
            "the same controls"
        );
    }

    #[gpui::test]
    fn the_x_and_the_exit_control_ask_to_close(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let closes = Rc::new(Cell::new(0));
        let seen = closes.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, _: &DiagramViewEvent, _| {
                seen.set(seen.get() + 1)
            })
            .detach()
        });
        let at = cx.debug_bounds("diagram-close").expect("the X").center();
        cx.simulate_click(at, Modifiers::none());
        assert_eq!(closes.get(), 1);
        let at = cx
            .debug_bounds("mermaid-full-screen")
            .expect("the exit control")
            .center();
        cx.simulate_click(at, Modifiers::none());
        assert_eq!(closes.get(), 2);
    }
}
