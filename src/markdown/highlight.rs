//! Syntax colors for code: Markdown code blocks, the Drive code viewer and the diff. Highlighting
//! is ktrlr-shell's syntect code, the one mod editors use (.hive/research/zed-reuse-for-drive.md).

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use gpui::{HighlightStyle, Hsla};
use gpui_base::text::CodeBlock;

use crate::settings::color as c;

/// Syntax colors from the theme, as the shipped `files` mod gives its editor.
pub fn syntax_colors() -> HashMap<String, Hsla> {
    [
        ("keyword", "ansi5"),
        ("string", "ansi2"),
        ("comment", "dim"),
        ("function", "ansi4"),
        ("type", "ansi3"),
        ("number", "ansi1"),
        ("constant", "ansi6"),
    ]
    .into_iter()
    .map(|(scope, token)| (scope.to_owned(), c(token)))
    .collect()
}

pub type FenceHighlighter =
    Arc<dyn Fn(&CodeBlock) -> Vec<(Range<usize>, HighlightStyle)> + Send + Sync>;

// A code block keeps its highlights only while the highlighter is the same Arc, so one is kept
// and replaced only when the theme's colors change.
static FENCES: Mutex<Option<(HashMap<String, Hsla>, FenceHighlighter)>> = Mutex::new(None);

/// The highlighter for Markdown code blocks: one Arc while the theme's colors hold.
pub fn fences() -> FenceHighlighter {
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
