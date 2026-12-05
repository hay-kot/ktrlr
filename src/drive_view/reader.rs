//! The Drive reader: a document's Markdown in one text view. Other places that show Markdown to
//! read (the release notes) use it too, so there is one renderer.

use gpui::*;
use gpui_base::{TextView, TextViewState};

/// The state for a document's Markdown.
pub fn state(markdown: &str, cx: &mut App) -> Entity<TextViewState> {
    cx.new(|cx| TextViewState::markdown(markdown, cx))
}

/// The document as the reader draws it: selectable, and it scrolls on its own.
pub fn view(state: &Entity<TextViewState>) -> TextView {
    TextView::new(state).scrollable(true).selectable(true)
}
