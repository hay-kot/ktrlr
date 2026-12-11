//! A Drive file that is not Markdown: a read-only code editor with line numbers, folds and syntax
//! colors, in the terminal's font.

use std::sync::Arc;

use gpui::*;
use gpui_base::input::{Editor, EditorState, InputEditorStyle};

use crate::markdown::highlight::{language_of, syntax_colors};
use crate::markdown::reader::settings;
use crate::settings::z;

/// A text file that is not Markdown, read-only with line numbers, folds and syntax colors.
pub fn code_state(text: &str, path: &str, window: &mut Window, cx: &mut App) -> Entity<EditorState> {
    let state = cx.new(|cx| {
        let mut state = EditorState::new(window, cx).language(language_of(path)).line_number(true).folding(true).soft_wrap(false);
        state.set_readonly(true, cx);
        state.set_editor_style(theme_style());
        state.set_highlighter_factory(ktrlr_shell::code_highlighter_factory(), cx);
        state
    });
    state.update(cx, |state, cx| state.set_value(text.to_owned(), window, cx));
    state
}

fn theme_style() -> InputEditorStyle {
    InputEditorStyle { highlight_styles: Arc::new(ktrlr_shell::SyntaxStyles(syntax_colors())), ..Default::default() }
}

/// The code editor in the reader's place, in the terminal's font.
pub fn code_view(state: &Entity<EditorState>, cx: &mut App) -> Div {
    // The editor keeps the colors it was given, so a theme switch while the file is open needs them again.
    state.update(cx, |state, _| state.set_editor_style(theme_style()));
    let reader = settings();
    div().size_full().font_family(crate::settings::get().font_family.clone()).text_size(z(reader.text_size - 1.0)).child(Editor::new(state))
}
