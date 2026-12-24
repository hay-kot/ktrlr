//! What the agent's extensions keep on screen (pi's `setStatus` and `setWidget`), in the line under the composer: their
//! status texts, and a chip that opens their widgets.

use gpui::*;
use serde_json::{Value, json};

use super::{ChipLook, ChipMenu, ConversationView, plural};
use crate::daemon;
use crate::settings::{color as c, z};
use crate::ui::{self, mono, tokens};

/// The widgets popover: as wide as the shells popover, since both show lines meant for a terminal.
const WIDTH: f32 = 480.0;

/// The least room the status texts take before the line wraps.
const STATUS_MIN: f32 = 80.0;

/// The (key, text) pairs of the view's `field`.
fn texts<'a>(view: &'a Value, field: &str) -> Vec<(&'a str, &'a str)> {
    view[field].as_array().into_iter().flatten().filter_map(|t| Some((t["key"].as_str()?, t["text"].as_str()?))).collect()
}

fn widgets(view: &Value) -> Vec<(&str, &str)> {
    texts(view, "extension_widgets")
}

/// The chip's words: the only widget's key, else how many there are. None hides the chip.
fn chip_label(widgets: &[(&str, &str)]) -> Option<String> {
    match widgets {
        [] => None,
        [(key, _)] => Some((*key).to_owned()),
        many => Some(plural(many.len(), "widget", "widgets")),
    }
}

/// The status texts on one line. It takes the room the line has left, whatever it says: an extension can change its text
/// many times a second, and nothing around it may move.
pub(super) fn status_line(view: &Value) -> Option<AnyElement> {
    let statuses: Vec<&str> = texts(view, "extension_statuses").into_iter().map(|(_, text)| text).collect();
    let tip = statuses.join("\n");
    (!statuses.is_empty()).then(|| {
        div()
            .id("conversation-context-statuses")
            .debug_selector(|| "conversation-context-statuses".into())
            .flex_1()
            .min_w(z(STATUS_MIN))
            .truncate()
            .text_size(z(tokens::text::CAPTION))
            .tooltip(ui::tip(tip))
            .child(statuses.join(" \u{b7} "))
            .into_any_element()
    })
}

impl ConversationView {
    /// The context line's widgets chip, while an extension shows any.
    pub(super) fn widgets_chip(&self, view: &Value, cx: &mut Context<Self>) -> Option<AnyElement> {
        let label = div().max_w(z(160.0)).truncate().child(chip_label(&widgets(view))?);
        Some(self.chip(ChipMenu::Widgets, label, "What the agent's extensions show".to_owned(), ChipLook::Quiet, true, cx))
    }

    /// `conversation.widgets`: shows or hides the popover (toggles without `shown`) and answers what the extensions show.
    pub(crate) fn widgets_act(&mut self, shown: Option<bool>, cx: &mut Context<Self>) -> Value {
        let view = daemon::with_conversation(&self.session, &self.agent, |c| c.map(|c| c.view.clone())).unwrap_or_default();
        let open = self.chip_menu == Some(ChipMenu::Widgets);
        let show = shown.unwrap_or(!open) && !widgets(&view).is_empty();
        if show != open {
            self.chip_menu = show.then_some(ChipMenu::Widgets);
            self.menu_list = ui::MenuList::default();
            cx.notify();
        }
        let list = |field: &str| view.get(field).cloned().unwrap_or_else(|| json!([]));
        json!({ "shown": show, "widgets": list("extension_widgets"), "statuses": list("extension_statuses") })
    }

    /// Closes the popover once no widget is left. Not drawing it is not enough: an open menu takes the window's keys, and it
    /// would be back with the next widget. Answers whether it closed.
    pub(super) fn close_empty_widgets(&mut self) -> bool {
        let empty = || daemon::with_conversation(&self.session, &self.agent, |c| c.is_none_or(|c| widgets(&c.view).is_empty()));
        let close = self.chip_menu == Some(ChipMenu::Widgets) && empty();
        if close {
            self.chip_menu = None;
        }
        close
    }

    /// The widgets popover, hung from its chip: each widget's lines as the extension wrote them, under its key when there are several.
    /// None once no widget is left.
    pub(super) fn widgets_popover(&self, view: &Value, cx: &mut Context<Self>) -> Option<AnyElement> {
        let widgets = widgets(view);
        if widgets.is_empty() {
            return None;
        }
        let several = widgets.len() > 1;
        let this = cx.entity().downgrade();
        let sections = widgets.into_iter().map(|(key, text)| {
            let title = several.then(|| div().pb(z(2.0)).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(key.to_owned()));
            // An empty line keeps its height.
            let lines = text.lines().map(|line| div().min_w_0().child(if line.is_empty() { " ".to_owned() } else { line.to_owned() }));
            div().flex().flex_col().min_w_0().px(z(8.0)).py(z(6.0)).children(title).child(div().flex().flex_col().min_w_0().font_family(mono()).text_size(z(tokens::text::DETAIL)).children(lines))
        });
        let body = div()
            .id("conversation-widgets-menu")
            .debug_selector(|| "conversation-widgets-menu".into())
            .occlude()
            .flex()
            .flex_col()
            .w(z(WIDTH))
            .max_h(z(480.0))
            .overflow_y_scroll()
            .p(z(4.0))
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(c("border"))
            .bg(c("popover"))
            .shadow_lg()
            .on_mouse_down_out(move |_, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.chip_menu = None;
                    cx.notify();
                });
            })
            .children(sections);
        Some(deferred(ui::popover::place(self.anchors.below(ChipMenu::Widgets.anchor(), Point::default())).child(body)).with_priority(2).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob import brings its own `test` attribute.
    use super::super::{ConversationView, session_info::context_row};
    use super::{chip_label, status_line};
    use crate::daemon;
    use gpui::{AppContext as _, InteractiveElement as _, IntoElement as _, ParentElement as _, Styled as _, div, px};
    use serde_json::{Value, json};

    #[test]
    fn the_chip_names_the_one_widget_and_counts_several() {
        assert_eq!(chip_label(&[]), None);
        assert_eq!(chip_label(&[("todo", "a")]).as_deref(), Some("todo"));
        assert_eq!(chip_label(&[("todo", "a"), ("ci", "b")]).as_deref(), Some("2 widgets"));
    }

    struct Line(String);

    impl gpui::Render for Line {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            let view = json!({"extension_statuses": [{"key": "ci", "text": self.0}]});
            let chip = div().debug_selector(|| "chip".into()).flex_none().w(px(120.0)).h(px(20.0)).into_any_element();
            let meter = div().debug_selector(|| "meter".into()).flex_none().w(px(50.0)).h(px(20.0)).into_any_element();
            div().w(px(300.0)).child(context_row(vec![chip].into_iter().chain(status_line(&view)).collect(), Some(meter), None))
        }
    }

    /// An extension can animate its status: no length of it moves the chips, the meter or the composer.
    #[gpui::test]
    fn a_status_text_of_any_length_moves_nothing_in_the_line(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let (line, cx) = cx.add_window_view(|_, _| Line("ok".to_owned()));
        let mut places = Vec::new();
        for text in ["ok".to_owned(), "waits for the build ".repeat(20)] {
            line.update(cx, |line, cx| {
                line.0 = text;
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            places.push(["conversation-context", "chip", "meter", "conversation-context-statuses"].map(|id| cx.debug_bounds(id).expect("each part drawn")));
        }
        assert_eq!(places[0], places[1]);
        let [row, chip, meter, status] = places[1];
        assert!(status.left() >= chip.right() && status.right() <= meter.left() && meter.right() <= row.right(), "{places:?}");
    }

    struct Pane(gpui::Entity<ConversationView>);

    impl gpui::Render for Pane {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    #[gpui::test]
    fn the_widgets_popover_opens_from_its_chip_and_goes_with_the_last_widget(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let session = "s-widgets-test";
        let shown = |widgets: Value| {
            daemon::set_conversation(
                session,
                "pi",
                json!({"view": "conversation", "agent": "pi", "status": "idle", "extension_widgets": widgets, "items": [{"id": "u1", "kind": "user", "text": "Go"}]}),
            )
        };
        shown(json!([{"key": "todo", "text": "[x] Read\n\n[ ] Write"}]));
        let (pane, cx) = cx.add_window_view(|window, cx| Pane(cx.new(|cx| ConversationView::from_props(&json!({"session": session, "agent": "pi"}), window, cx))));
        let view = pane.read_with(cx, |pane, _| pane.0.clone());
        let draw = |cx: &mut gpui::VisualTestContext| {
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        draw(cx);
        assert!(cx.debug_bounds("conversation-widgets-menu").is_none());
        let answer = view.update(cx, |view, cx| view.widgets_act(None, cx));
        assert_eq!((&answer["shown"], &answer["widgets"][0]["key"]), (&json!(true), &json!("todo")));
        draw(cx);
        assert!(cx.debug_bounds("conversation-widgets-menu").is_some());
        shown(json!([]));
        draw(cx);
        assert!(cx.debug_bounds("conversation-widgets-menu").is_none());
        assert_eq!(view.update(cx, |view, cx| view.widgets_act(Some(true), cx))["shown"], json!(false), "nothing to show");
    }

    #[gpui::test]
    fn a_popover_whose_widgets_went_takes_no_keys_and_stays_shut(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let session = "s-widgets-stale";
        let shown = |widgets: Value| {
            daemon::set_conversation(
                session,
                "pi",
                json!({"view": "conversation", "agent": "pi", "status": "idle", "extension_widgets": widgets, "items": [{"id": "u1", "kind": "user", "text": "Go"}]}),
            )
        };
        shown(json!([{"key": "todo", "text": "a"}]));
        let (pane, cx) = cx.add_window_view(|window, cx| Pane(cx.new(|cx| ConversationView::from_props(&json!({"session": session, "agent": "pi"}), window, cx))));
        let view = pane.read_with(cx, |pane, _| pane.0.clone());
        let draw = |cx: &mut gpui::VisualTestContext| {
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        draw(cx);
        view.update(cx, |view, cx| view.widgets_act(Some(true), cx));
        draw(cx);
        shown(json!([]));
        view.update(cx, |view, cx| view.follow_daemon(cx));
        draw(cx);
        cx.update(|window, cx| {
            let focus = view.read(cx).focus_target(cx);
            window.focus(&focus, cx);
        });
        cx.simulate_keystrokes("h i");
        let typed = view.read_with(cx, |view, cx| view.composer.read(cx).value().to_string());
        shown(json!([{"key": "todo", "text": "b"}]));
        draw(cx);
        assert_eq!((typed.as_str(), cx.debug_bounds("conversation-widgets-menu").is_some()), ("hi", false));
    }
}
