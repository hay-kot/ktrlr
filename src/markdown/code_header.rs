//! The header row every Markdown code block has (t-xrwyv1on): the language on the left, then Wrap
//! and Copy on the right. Code keeps its lines whole and scrolls sideways; Wrap shows once a line
//! runs past the block, and stays while the block wraps so it can be turned off again.

use gpui::{prelude::FluentBuilder as _, *};
use gpui_base::text::{CodeBlock, TextView};

use crate::settings::{color as c, z};
use crate::ui::{self, Icon, tokens};

/// Gives `view` its code block headers.
pub fn with_headers(view: TextView) -> TextView {
    view.code_block_header(true).code_block_actions(actions)
}

fn actions(block: &CodeBlock, window: &mut Window, cx: &mut App) -> Div {
    div().flex().items_center().gap(z(2.0)).when(block.overflows() || block.wrapped(), |d| d.child(wrap_button(block))).child(ui::copy_button::for_code_block(block, window, cx))
}

fn wrap_button(block: &CodeBlock) -> Stateful<Div> {
    let wrapped = block.wrapped();
    let block = block.clone();
    div()
        .id("code-wrap")
        .debug_selector(move || if wrapped { "code-wrap-on".into() } else { "code-wrap".into() })
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(z(24.0))
        .rounded(z(tokens::radius::MD))
        .cursor_pointer()
        .when(wrapped, |d| d.bg(c("hover")))
        .hover(|s| s.bg(c("hover")))
        .tooltip(move |_, cx| cx.new(|_| ui::Tip(if wrapped { "Don't wrap lines" } else { "Wrap lines" }.into())).into())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            block.set_wrapped(!wrapped);
            window.refresh();
        })
        .child(ui::icon(Icon::Wrap, 14.0, c(if wrapped { "foreground" } else { "muted" })))
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _, TestAppContext, Window, div, px};
    use gpui_base::{TextView, TextViewState};

    struct Root(Entity<TextViewState>);

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(320.)).h(px(600.)).text_size(px(14.)).child(super::with_headers(TextView::new(&self.0)))
        }
    }

    fn draw(cx: &mut gpui::VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    fn open<'a>(source: &str, cx: &'a mut TestAppContext) -> &'a mut gpui::VisualTestContext {
        cx.update(gpui_base::init);
        let (_, cx) = cx.add_window_view(|_, cx| Root(cx.new(|cx| TextViewState::markdown(source, cx))));
        draw(cx);
        cx
    }

    #[gpui::test]
    fn a_short_block_offers_copy_and_no_wrap(cx: &mut TestAppContext) {
        let cx = open("```rust\nlet x = 1;\n```\n", cx);
        assert!(cx.debug_bounds("code-wrap").is_none(), "nothing overflows, so there is nothing to wrap");
        let copy = ["let x = 1;", "let x = 1;\n"].iter().any(|code| {
            use std::hash::{Hash, Hasher};
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            code.hash(&mut hash);
            cx.debug_bounds(format!("copy-{:x}", hash.finish()).leak()).is_some()
        });
        assert!(copy, "the header has Copy");
    }

    #[gpui::test]
    fn a_long_line_scrolls_until_wrap_wraps_it_and_wrap_turns_it_back(cx: &mut TestAppContext) {
        let long = "x".repeat(400);
        let cx = open(&format!("```sh\necho {long}\n```\n"), cx);
        let wrap = cx.debug_bounds("code-wrap").expect("a line runs past the block, so Wrap shows");
        cx.simulate_click(wrap.center(), Modifiers::none());
        draw(cx);
        let on = cx.debug_bounds("code-wrap-on").expect("the block wraps and Wrap shows it is on");
        cx.simulate_click(on.center(), Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("code-wrap").is_some(), "a second click keeps the lines whole again");
    }
}
