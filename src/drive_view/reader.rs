//! The Drive reader: a document's Markdown in one text view, with its code fences highlighted, and
//! any other text file in a read-only code editor. Other places that show Markdown to read (the
//! release notes) use the same text view, so there is one renderer. Highlighting is ktrlr-shell's
//! syntect code, the one mod editors use (.hive/research/zed-reuse-for-drive.md).

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use gpui::*;
use gpui_base::input::{Editor, EditorState, InputEditorStyle};
use gpui_base::text::CodeBlock;
use gpui_base::{TextView, TextViewState};
use serde_json::Value;

use crate::settings::{Reader, color as c, z};

// settings.json's `drive.reader`, for every Drive view, which must not read the file on each render.
static SETTINGS: Mutex<Option<Reader>> = Mutex::new(None);

pub fn publish(reader: Reader) {
    *SETTINGS.lock().unwrap_or_else(|e| e.into_inner()) = Some(reader);
}

pub fn settings() -> Reader {
    SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or_default()
}

/// The state for a document's Markdown.
pub fn state(markdown: &str, cx: &mut App) -> Entity<TextViewState> {
    cx.new(|cx| TextViewState::markdown(markdown, cx))
}

/// The document as the reader draws it: selectable, and it scrolls on its own.
pub fn view(state: &Entity<TextViewState>) -> TextView {
    TextView::new(state).scrollable(true).selectable(true).markdown_extensions(super::fences::extensions()).shared_code_block_highlighter(fence_highlighter())
}

/// Syntax colors from the theme, as the shipped `files` mod gives its editor.
fn syntax_colors() -> HashMap<String, Hsla> {
    [("keyword", "ansi5"), ("string", "ansi2"), ("comment", "dim"), ("function", "ansi4"), ("type", "ansi3"), ("number", "ansi1"), ("constant", "ansi6")]
        .into_iter()
        .map(|(scope, token)| (scope.to_owned(), c(token)))
        .collect()
}

type FenceHighlighter = Arc<dyn Fn(&CodeBlock) -> Vec<(Range<usize>, HighlightStyle)> + Send + Sync>;

// A code block keeps its highlights only while the highlighter is the same Arc, so one is kept
// and replaced only when the theme's colors change.
static FENCES: Mutex<Option<(HashMap<String, Hsla>, FenceHighlighter)>> = Mutex::new(None);

fn fence_highlighter() -> FenceHighlighter {
    let colors = syntax_colors();
    let mut kept = FENCES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, highlighter)) = kept.as_ref().filter(|(was, _)| *was == colors) {
        return highlighter.clone();
    }
    let styles = ktrlr_shell::SyntaxStyles(colors.clone());
    let highlighter: FenceHighlighter = Arc::new(move |block: &CodeBlock| match block.lang() {
        Some(lang) => ktrlr_shell::highlight_code(lang.as_ref(), block.code().as_ref(), &styles),
        None => Vec::new(),
    });
    *kept = Some((colors, highlighter.clone()));
    highlighter
}

/// What syntect is asked for: the extension, else the file name (`Makefile`, `Dockerfile`).
pub fn language_of(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext.to_owned(),
        _ => name.to_owned(),
    }
}

/// A text file that is not Markdown, read-only with line numbers, folds and syntax colors.
pub fn code_state(text: &str, path: &str, window: &mut Window, cx: &mut App) -> Entity<EditorState> {
    let state = cx.new(|cx| {
        let mut state = EditorState::new(window, cx).language(language_of(path)).line_number(true).folding(true).soft_wrap(false);
        state.set_readonly(true, cx);
        state.set_editor_style(InputEditorStyle { highlight_styles: Arc::new(ktrlr_shell::SyntaxStyles(syntax_colors())), ..Default::default() });
        state.set_highlighter_factory(ktrlr_shell::code_highlighter_factory(), cx);
        state
    });
    state.update(cx, |state, cx| state.set_value(text.to_owned(), window, cx));
    state
}

/// The code editor in the reader's place, in the terminal's font.
pub fn code_view(state: &Entity<EditorState>) -> Div {
    let reader = settings();
    div().size_full().font_family(crate::settings::get().font_family.clone()).text_size(z(reader.text_size - 1.0)).child(Editor::new(state))
}

/// The document's text column: its size, line spacing and width from `drive.reader`.
pub fn column(state: &Entity<TextViewState>) -> Div {
    let reader = settings();
    div().size_full().max_w(z(reader.width)).text_size(z(reader.text_size)).line_height(relative(reader.line_spacing)).child(view(state).size_full())
}

/// The front matter's keys and values as text, `title` left out (the header shows it). A list
/// reads as its items joined by commas, and anything else as compact JSON.
pub fn front_matter_rows(front_matter: Option<&Value>) -> Vec<(String, String)> {
    let Some(Value::Object(map)) = front_matter else { return Vec::new() };
    map.iter()
        .filter(|(k, _)| k.as_str() != "title")
        .map(|(k, v)| {
            let text = match v {
                Value::String(s) => s.clone(),
                Value::Array(items) => items.iter().map(|i| i.as_str().map(str::to_owned).unwrap_or_else(|| i.to_string())).collect::<Vec<_>>().join(", "),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            (k.clone(), text)
        })
        .collect()
}

/// The front matter as a small key table above the body.
pub fn front_matter(rows: &[(String, String)]) -> Option<Div> {
    if rows.is_empty() {
        return None;
    }
    let table = div().flex().flex_col().gap(z(4.0)).px(z(12.0)).py(z(8.0)).rounded(z(8.0)).border_1().border_color(c("border")).bg(c("chrome")).text_size(z(12.0));
    Some(table.children(rows.iter().map(|(k, v)| {
        div()
            .flex()
            .gap(z(12.0))
            .child(div().flex_none().w(z(110.0)).truncate().text_color(c("dim")).child(k.clone()))
            .child(div().flex_1().min_w_0().text_color(c("foreground")).child(v.clone()))
    })))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn front_matter_reads_as_text_rows_without_the_title() {
        let rows = super::front_matter_rows(Some(&json!({"title": "T", "status": "draft", "tags": ["drive", "ui"], "hc": null, "n": 3})));
        let want: Vec<(String, String)> = [("status", "draft"), ("tags", "drive, ui"), ("hc", ""), ("n", "3")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let mut got = rows.clone();
        got.sort();
        let mut want = want;
        want.sort();
        assert_eq!(got, want);
        assert!(super::front_matter_rows(Some(&json!("x"))).is_empty());
        assert!(super::front_matter_rows(None).is_empty());
    }
}
