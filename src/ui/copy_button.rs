//! The copy button every code block uses: Copy writes the text, then for a moment the icon is a
//! check and the tooltip says Copied, so a click shows that it worked (Hayden, t-a0sh1x5c).

use crate::ui::tokens;
use std::hash::{Hash, Hasher};
use std::time::Duration;

use gpui::*;
use gpui_base::text::CodeBlock;

use crate::settings::{color as c, z};
use crate::ui::{self, Icon};

/// How long the check shows before Copy comes back.
pub const SHOWN: Duration = Duration::from_millis(1500);

#[derive(Default)]
struct Copied {
    shown: bool,
    /// Each click counts, so only the last click's timer hides the check.
    clicks: u64,
}

/// A copy button for `text`. `key` tells its state apart from the other copy buttons in the window,
/// and names it for tests: `copy-<key>`, `copy-<key>-copied` while the check shows.
pub fn copy_button(
    key: impl Into<SharedString>,
    text: SharedString,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let key = key.into();
    let state = window.use_keyed_state(
        SharedString::from(format!("copy-state-{key}")),
        cx,
        |_, _| Copied::default(),
    );
    let shown = state.read(cx).shown;
    let selector = if shown {
        format!("copy-{key}-copied")
    } else {
        format!("copy-{key}")
    };
    let glyph = if shown {
        ui::icon(Icon::Check, 14.0, c("working"))
            .with_animation(
                SharedString::from(format!("copy-fade-{key}")),
                Animation::new(Duration::from_millis(140)),
                |icon, delta| icon.opacity(delta),
            )
            .into_any_element()
    } else {
        ui::icon(Icon::Copy, 14.0, c("muted")).into_any_element()
    };
    div()
        .id(SharedString::from(format!("copy-{key}")))
        .debug_selector(move || selector.clone())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(z(24.0))
        .rounded(z(tokens::radius::MD))
        .cursor_pointer()
        .hover(|s| s.bg(c("hover")))
        .tooltip(move |_, cx| {
            cx.new(|_| ui::Tip(if shown { "Copied" } else { "Copy" }.into()))
                .into()
        })
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            state.update(cx, |copied, cx| {
                copied.shown = true;
                copied.clicks += 1;
                let click = copied.clicks;
                cx.notify();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SHOWN).await;
                    this.update(cx, |copied, cx| {
                        if copied.clicks == click {
                            copied.shown = false;
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            });
        })
        .child(glyph)
}

/// A Markdown code block's copy button, for `TextView::code_block_actions`. Blocks with the same code share a state, which only means both show the check.
pub fn for_code_block(block: &CodeBlock, window: &mut Window, cx: &mut App) -> Stateful<Div> {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    block.code().as_ref().hash(&mut hash);
    copy_button(
        format!("{:x}", hash.finish()),
        SharedString::from(block.code().to_string()),
        window,
        cx,
    )
}

#[cfg(test)]
mod tests {
    use gpui::{IntoElement, Modifiers, Render, TestAppContext, Window, div, prelude::*};

    use super::{SHOWN, copy_button};

    struct Host;

    impl Render for Host {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div()
                .size_full()
                .child(copy_button("t", "let x = 1;".into(), window, cx))
        }
    }

    #[gpui::test]
    fn a_click_copies_shows_the_check_and_it_goes_back_to_copy(cx: &mut TestAppContext) {
        let (_host, cx) = cx.add_window_view(|_, _| Host);
        cx.run_until_parked();
        let button = cx.debug_bounds("copy-t").expect("Copy shows");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("let x = 1;")
        );
        assert!(
            cx.debug_bounds("copy-t-copied").is_some(),
            "the check shows after the click"
        );

        cx.executor().advance_clock(SHOWN / 2);
        cx.simulate_click(button.center(), Modifiers::none());
        cx.executor()
            .advance_clock(SHOWN / 2 + std::time::Duration::from_millis(10));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("copy-t-copied").is_some(),
            "a second click keeps the check for its own time"
        );

        cx.executor().advance_clock(SHOWN);
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("copy-t-copied").is_none() && cx.debug_bounds("copy-t").is_some(),
            "Copy comes back"
        );
    }
}
