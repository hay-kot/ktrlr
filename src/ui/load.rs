//! A view's data while the daemon answers: loading, there, or failed. One type and one look, so
//! every list and pane says "Loading…", "Nothing here" and "Couldn't load" the same way, and a
//! failure never passes for an empty list.

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::{Tip, empty_hint, empty_state};
use crate::settings::{color as c, z};

/// What a view has from the daemon.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Load<T> {
    #[default]
    Loading,
    Ready(T),
    /// The daemon's error, for the tooltip or the body. A machine that can't be reached shows in
    /// `connection_strip` instead.
    Failed(SharedString),
}

impl<T> Load<T> {
    /// A daemon reply: `Ready` on success, `Failed` with the error's words.
    pub fn from_result<E: std::fmt::Display>(result: Result<T, E>) -> Self {
        match result {
            Ok(value) => Load::Ready(value),
            Err(error) => Load::Failed(error.to_string().into()),
        }
    }
}

/// Where the note sits: in place of a pane's content (centred, a title and a body), or as a list's
/// first row (one line in the row's box).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Pane,
    List,
}

/// The note a view shows instead of its content, or `None` when there is content to show.
/// `empty` is what an empty answer says ("No runs yet").
pub fn load_note<T>(
    id: impl Into<ElementId>,
    load: &Load<T>,
    is_empty: impl FnOnce(&T) -> bool,
    empty: &str,
    place: Place,
) -> Option<AnyElement> {
    let note = match load {
        Load::Ready(value) if !is_empty(value) => return None,
        Load::Ready(_) => Note::Empty(empty.to_owned().into()),
        Load::Loading => Note::Loading,
        Load::Failed(error) => Note::Failed(error.clone()),
    };
    Some(note.render(id.into(), place))
}

enum Note {
    Loading,
    Empty(SharedString),
    Failed(SharedString),
}

/// What a list or pane says while the daemon answers.
pub const LOADING: &str = "Loading…";
const FAILED: &str = "Couldn't load";

impl Note {
    fn render(self, id: ElementId, place: Place) -> AnyElement {
        match (self, place) {
            (Note::Loading, Place::Pane) => empty_state(LOADING, None).into_any_element(),
            (Note::Loading, Place::List) => empty_hint(LOADING).into_any_element(),
            (Note::Empty(text), Place::Pane) => empty_state(text, None).into_any_element(),
            (Note::Empty(text), Place::List) => empty_hint(text).into_any_element(),
            (Note::Failed(error), place) => failed_note(id, error, place, None),
        }
    }
}

/// A failed load's note, with `retry` (a button that loads again) under it when the view has one.
/// In a pane it is "Couldn't load" over the error; in a list one line in the row's box, the error on
/// hover, so a long one never wraps the list.
pub fn failed_note(
    id: impl Into<ElementId>,
    error: SharedString,
    place: Place,
    retry: Option<AnyElement>,
) -> AnyElement {
    match place {
        Place::Pane => empty_state(FAILED, Some(error))
            .children(retry)
            .into_any_element(),
        Place::List => div()
            .flex()
            .flex_col()
            .items_start()
            .max_w_full()
            .min_w(z(0.0))
            .child(
                div()
                    .id(id.into())
                    .child(
                        empty_hint(format!("{FAILED}."))
                            .text_color(c("danger"))
                            .whitespace_nowrap()
                            .truncate(),
                    )
                    .tooltip(move |_, cx| cx.new(|_| Tip(error.clone())).into())
                    .max_w_full()
                    .min_w(z(0.0)),
            )
            .when_some(retry, |d, retry| {
                d.child(div().pl(z(14.0)).pt(z(4.0)).child(retry))
            })
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::Load;

    #[test]
    fn a_reply_becomes_ready_or_failed() {
        assert_eq!(Load::from_result::<String>(Ok(3)), Load::Ready(3));
        assert_eq!(
            Load::<u8>::from_result(Err("socket closed")),
            Load::Failed("socket closed".into())
        );
        assert_eq!(Load::<u8>::default(), Load::Loading);
    }
}
