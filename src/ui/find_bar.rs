//! The find bar a view opens over its top right corner: the query field, how many matches there are, a step to the
//! older and to the newer match, and Close. The terminal and the conversation draw this one, so find looks and works
//! the same in both. The owner keeps the field (so its query survives a close) and answers its Enter and Esc.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Input, InputEditorStyle, InputState};

use crate::settings::color as c;

/// The field's editor colours. Set them on every open, so a theme change while the bar was closed shows.
pub fn input_style() -> InputEditorStyle {
    InputEditorStyle {
        foreground: c("foreground"),
        muted_foreground: c("muted"),
        background: c("input"),
        border: c("border"),
        selection: c("selection"),
        caret: c("foreground"),
        ..InputEditorStyle::default()
    }
}

/// "3 / 12", "12 matches" before a step, "No matches", or nothing while the query is empty.
pub fn count_label(query_empty: bool, total: usize, current: Option<usize>) -> String {
    if query_empty {
        String::new()
    } else if total == 0 {
        "No matches".to_owned()
    } else if let Some(current) = current {
        format!("{} / {total}", current + 1)
    } else {
        format!("{total} matches")
    }
}

/// The bar, keyed by `id`. `on_step(older)` runs for the up (`true`) and down (`false`) buttons.
pub fn find_bar(id: &str, input: &Entity<InputState>, label: String, on_step: impl Fn(bool, &mut Window, &mut App) + 'static, on_close: impl Fn(&mut Window, &mut App) + 'static) -> Stateful<Div> {
    let on_step = std::rc::Rc::new(on_step);
    let button = |key: &str, selector: &'static str, glyph: &'static str| {
        div()
            .id(SharedString::from(format!("{key}-{id}")))
            .debug_selector(move || selector.to_owned())
            .flex_none()
            .ml_1()
            .w(px(26.0))
            .h(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .hover(|d| d.bg(c("hover")))
            .cursor_pointer()
            .child(glyph)
    };
    let (up, down) = (on_step.clone(), on_step);
    div()
        .flex()
        .id(SharedString::from(format!("find-bar-{id}")))
        .debug_selector(|| "find-bar".to_owned())
        .absolute()
        .top_2()
        .left_0()
        .right_0()
        .ml_auto()
        .mr_2()
        .max_w(px(460.0))
        .min_h(px(38.0))
        .items_center()
        .justify_end()
        .overflow_hidden()
        .px_1()
        .rounded_md()
        .border_1()
        .border_color(c("border"))
        .bg(c("popover"))
        .shadow_md()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(div().flex_1().min_w(px(48.0)).self_stretch().child(Input::new(input)))
        .when(!label.is_empty(), |bar| {
            bar.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_initial()
                    .min_w_0()
                    .overflow_hidden()
                    // Keep the preferred slot and its gap shrinkable together.
                    .child(div().ml_1().w(px(58.0)).h_0())
                    .child(div().pl_1().whitespace_nowrap().text_ellipsis().text_xs().text_color(c("muted")).child(label)),
            )
        })
        .child(button("find-up", "find-up", "\u{2191}").on_click(move |_, window, cx| up(true, window, cx)))
        .child(button("find-down", "find-down", "\u{2193}").on_click(move |_, window, cx| down(false, window, cx)))
        .child(button("find-close", "find-close", "\u{d7}").on_click(move |_, window, cx| on_close(window, cx)))
}

#[cfg(test)]
mod tests {
    use super::count_label;

    #[test]
    fn the_count_says_where_the_step_is_or_how_many_there_are() {
        assert_eq!(count_label(true, 0, None), "");
        assert_eq!(count_label(false, 0, None), "No matches");
        assert_eq!(count_label(false, 12, None), "12 matches");
        assert_eq!(count_label(false, 12, Some(2)), "3 / 12");
    }
}
