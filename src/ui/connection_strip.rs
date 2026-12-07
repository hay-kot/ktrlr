//! The strip along the bottom of a list whose machines can't all be reached (t-vs8xubmq): an alert and a short
//! label, the full errors on hover. A machine or remote that does not answer shows here and never as wrapped text
//! in the list (Hayden): the strip sits under the list, so a machine that drops or comes back moves no row above
//! it, and it is gone while every machine answers. Drive and the Inbox panel use it. `errors` draws the same strip
//! for a view's own errors (Tasks, Inbox, Diff).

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
        [one] => Some(
            one.split_once(':')
                .map_or(one.as_str(), |(head, _)| head)
                .to_owned(),
        ),
        many => Some(format!("{} machines unreachable", many.len())),
    }
}

/// The strip for `lines` (see `line`), or None while there are none. `id` names it for tests.
pub fn strip(id: &'static str, lines: Vec<String>) -> Option<AnyElement> {
    let label = label(&lines)?;
    Some(band(id, label, lines.join("\n"), super::warm(), c("dim")))
}

/// The same strip for a view's own errors (a read or a write the daemon refused), in `danger`: the
/// first error cut to one line, or a count, and every error on hover. A view shows its errors here,
/// under its list, never as a line inserted above it, so an error that comes and goes moves no row.
pub fn errors(id: &'static str, errors: Vec<String>) -> Option<AnyElement> {
    let label = error_label(&errors)?;
    Some(band(
        id,
        label,
        errors.join("\n"),
        super::danger(),
        super::danger(),
    ))
}

fn error_label(errors: &[String]) -> Option<String> {
    match errors {
        [] => None,
        [one] => Some(one.clone()),
        many => Some(format!("{} errors", many.len())),
    }
}

fn band(id: &'static str, label: String, detail: String, mark: Hsla, ink: Hsla) -> AnyElement {
    let detail = SharedString::from(detail);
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
        .text_color(ink)
        .child(icon(Icon::Alert, sidebar_icons::ROW_ICON, mark))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .tooltip(move |_, cx| cx.new(|_| super::Tip(detail.clone())).into())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{error_label, label, line};

    #[test]
    fn the_error_label_shows_one_error_or_counts_several() {
        assert_eq!(error_label(&[]), None);
        assert_eq!(
            error_label(&["ssh: timed out".into()]).as_deref(),
            Some("ssh: timed out"),
            "an error keeps its words, colon and all"
        );
        assert_eq!(
            error_label(&["a".into(), "b".into()]).as_deref(),
            Some("2 errors")
        );
    }

    #[test]
    fn the_label_names_one_machine_or_counts_several() {
        assert_eq!(label(&[]), None);
        assert_eq!(
            label(&[line("lab", "ssh: timed out")]).as_deref(),
            Some("Couldn't connect to lab")
        );
        assert_eq!(
            label(&[line("a", "x"), line("b", "y")]).as_deref(),
            Some("2 machines unreachable")
        );
    }
}
