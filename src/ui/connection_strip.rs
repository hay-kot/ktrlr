//! The strip along the bottom of a list whose machines can't all be reached (t-vs8xubmq): an alert and a short
//! label, the full errors on hover. A machine or remote that does not answer shows here and never as wrapped text
//! in the list (Hayden): the strip sits under the list, so a machine that drops or comes back moves no row above
//! it, and it is gone while every machine answers. Drive and the Inbox panel use it.

use crate::ui::tokens;
use gpui::*;

use super::icons::{Icon, icon};
use super::shell;
use super::sidebar_icons;
use crate::settings::{color as c, z};

/// One strip line for `machine`: `Couldn't connect to <machine>: <error>`. The label shows the part before the
/// first colon, the tooltip the whole line.
pub fn line(machine: &str, error: &str) -> String {
    format!("Couldn't connect to {machine}: {error}")
}

/// What the strip shows: one line's head, or a count when several machines fail.
fn label(lines: &[String]) -> Option<String> {
    match lines {
        [] => None,
        [one] => Some(one.split_once(':').map_or(one.as_str(), |(head, _)| head).to_owned()),
        many => Some(format!("{} machines unreachable", many.len())),
    }
}

/// The strip for `lines` (see `line`), or None while there are none. `id` names it for tests.
pub fn strip(id: &'static str, lines: Vec<String>) -> Option<AnyElement> {
    let label = label(&lines)?;
    let detail = SharedString::from(lines.join("\n"));
    Some(
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(shell::FOOTER))
            .px(z(16.0))
            .border_t_1()
            .border_color(c("border"))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .child(icon(Icon::Alert, sidebar_icons::ROW_ICON, super::warm()))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .tooltip(move |_, cx| cx.new(|_| super::Tip(detail.clone())).into())
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{label, line};

    #[test]
    fn the_label_names_one_machine_or_counts_several() {
        assert_eq!(label(&[]), None);
        assert_eq!(label(&[line("lab", "ssh: timed out")]).as_deref(), Some("Couldn't connect to lab"));
        assert_eq!(label(&[line("a", "x"), line("b", "y")]).as_deref(), Some("2 machines unreachable"));
    }
}
