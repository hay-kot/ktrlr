//! The Drive reader: a document's Markdown in one text view, with its code fences highlighted, and
//! any other text file in a read-only code editor. Other places that show Markdown to read (the
//! release notes) use the same text view, so there is one renderer. Highlighting is ktrlr-shell's
//! syntect code, the one mod editors use (.hive/research/zed-reuse-for-drive.md).

use crate::ui::tokens;
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Editor, EditorState, InputEditorStyle};
use gpui_base::text::CodeBlock;
use gpui_base::{TextView, TextViewState};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::mermaid::card::{ColumnWidth, OpenFullScreen};
use crate::settings::{Reader, color as c, z};
use crate::ui::{self, Icon};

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
/// `images` reads the document's relative images; without it they keep the text view's own handling.
pub fn view(state: &Entity<TextViewState>, column: ColumnWidth, full_screen: Option<OpenFullScreen>, images: Option<super::images::Resolver>, on_select: Option<OnSelect>, links: Option<super::doc_links::Wiring>, cx: &App) -> TextView {
    let style = super::typography::style(crate::mods::text_view_style(&gpui_base::Theme::global(cx)), settings().text_size);
    let view = TextView::new(state).style(style);
    let view = match images {
        Some(images) => view.image_source(move |uri| images(uri)),
        None => view,
    };
    let view = match on_select {
        Some(on_select) => view.on_selection_change(move |selection, window, cx| on_select(selection, window, cx)),
        None => view,
    };
    let view = match links {
        Some(wiring) => {
            let tips = wiring.links.clone();
            view.link(super::doc_links::hook(wiring.links.clone()))
                .on_link_click(wiring.on_click())
                .link_tooltip(move |url, _, cx| cx.new(|_| ui::Tip(super::doc_links::tooltip_text(&tips, url).into())).into())
        }
        None => view,
    };
    view
        .scrollable(true)
        .selectable(true)
        .markdown_extensions(super::fences::extensions(column, full_screen))
        .shared_code_block_highlighter(fence_highlighter())
        .code_block_actions(ui::copy_button::for_code_block)
}

/// Syntax colors from the theme, as the shipped `files` mod gives its editor.
pub(crate) fn syntax_colors() -> HashMap<String, Hsla> {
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

/// The fence language of the reader's header block. The header is part of the document's
/// Markdown, so it scrolls away with the text and the long view stays virtualized.
pub const HEADER_LANG: &str = "ktrlr-doc-header";

/// What the header block shows: a Properties row (the front matter rows, folded under it, and
/// when the file last changed), then the title when the body does not open with it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Header {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// When the file last changed, as the reader shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<String>,
    #[serde(default)]
    pub rows: Vec<(String, String)>,
}

/// The document's Markdown with the header block in front. The block is one line of JSON, so no
/// value can close the fence early.
pub fn with_header(header: &Header, body: &str) -> String {
    let json = serde_json::to_string(header).expect("a header is JSON");
    format!("```{HEADER_LANG}\n{json}\n```\n\n{body}")
}

pub fn render_header(header: &Header, window: &mut Window, cx: &mut App) -> AnyElement {
    // One fold for every document, so the choice holds as the person moves between them.
    let open = window.use_keyed_state("drive-properties-open", cx, |_, _| true);
    let is_open = *open.read(cx);
    let has_rows = !header.rows.is_empty();
    let label = |text: &str| crate::ui::section_label(text.to_owned());
    let properties = div()
        .id("drive-properties")
        .flex()
        .items_center()
        .gap(z(6.0))
        .h(z(28.0))
        .text_size(z(tokens::text::BODY))
        .text_color(c("muted"))
        .when(has_rows, |d| {
            let open = open.clone();
            d.cursor_pointer().on_click(move |_, _, cx| open.update(cx, |o, cx| {
                *o = !*o;
                cx.notify();
            }))
        })
        // The chevron keeps its place without rows, faded, so the label never moves.
        .child(ui::icon(if is_open && has_rows { Icon::ChevronDown } else { Icon::ChevronRight }, 12.0, c("dim")).into_any_element())
        .child(div().when(!has_rows, |d| d.opacity(tokens::fade::INACTIVE)).child("Properties"))
        .child(div().flex_1())
        .when_some(header.updated.clone(), |d, updated| d.child(label("Updated")).child(div().font_family(crate::settings::get().font_family.clone()).text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child(updated)));
    div()
        .flex()
        .flex_col()
        .pt(z(16.0))
        .pb(z(8.0))
        .child(properties)
        .when(is_open, |d| d.children(front_matter(&header.rows).map(|t| t.mt(z(4.0)).mb(z(8.0)))))
        .when_some(header.title.clone(), |d, title| {
            let h1 = super::typography::heading_size(1, settings().text_size);
            d.child(div().debug_selector(|| "drive-doc-title".into()).pt(z(8.0)).text_size(h1).font_weight(FontWeight::SEMIBOLD).line_height(relative(super::typography::HEADING_LINE_HEIGHT)).text_color(c("foreground")).child(title))
        })
        .into_any_element()
}

/// The space either side of the text: half of what the pane has beyond the column, at least the
/// reader's margin.
pub fn side_padding(pane: Pixels, column: Pixels, margin: Pixels) -> Pixels {
    ((pane - column) / 2.0).max(margin)
}

/// The document across the whole pane, its text in a centered column `drive.reader.width` wide, so
/// the scrollbar sits at the pane's edge. `pane` holds the pane's width from the last frame, and
/// `column` takes the text's width for the diagram cards, and `full_screen` shows one full screen.
/// Called when a selection in the reader settles, and with `None` when it is cleared.
pub type OnSelect = Rc<dyn Fn(Option<&gpui_base::TextViewSelection>, &mut Window, &mut App)>;

pub fn column(state: &Entity<TextViewState>, pane: Rc<Cell<Pixels>>, column: ColumnWidth, full_screen: Option<OpenFullScreen>, images: Option<super::images::Resolver>, on_select: Option<OnSelect>, links: Option<super::doc_links::Wiring>, cx: &App) -> Div {
    let reader = settings();
    let padding = side_padding(pane.get(), z(reader.width), z(28.0));
    column.set((pane.get() - padding * 2.0).max(px(0.0)));
    // This frame's bounds, for the wheel listener below: events come after the frame that set them.
    let drawn: Rc<Cell<Bounds<Pixels>>> = Rc::default();
    let measure = canvas(
        {
            let drawn = drawn.clone();
            move |bounds, window, _| {
                drawn.set(bounds);
                if pane.replace(bounds.size.width) != bounds.size.width {
                    // A refresh asked for while the frame draws is dropped (`Window::refresh`).
                    window.on_next_frame(|window, _| window.refresh());
                }
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full();
    // The margins are padding on the text view, outside its scrolling list, so a wheel there would
    // reach nothing. The whole pane scrolls the document, as a browser page does. Over the text the
    // list scrolls itself and this listener stays out of it.
    let list = state.read(cx).list_state().clone();
    let on_margin_scroll = move |event: &ScrollEvent, window: &mut Window, _: &mut App| {
        if in_margin(drawn.get(), padding, event.position) {
            list.scroll_by(-event.delta.pixel_delta(window.line_height()).y);
            window.refresh();
        }
    };
    div()
        .relative()
        .size_full()
        .text_size(z(reader.text_size))
        .line_height(relative(reader.line_spacing))
        .on_scroll(on_margin_scroll)
        .child(measure)
        .child(view(state, column, full_screen, images, on_select, links, cx).size_full().px(padding))
}

/// Whether `at` is beside the text column of a reader drawn in `bounds` with `padding` either side.
fn in_margin(bounds: Bounds<Pixels>, padding: Pixels, at: Point<Pixels>) -> bool {
    bounds.contains(&at) && (at.x < bounds.left() + padding || at.x >= bounds.right() - padding)
}

/// The front matter's keys and values as text, `title` left out (the header shows it). A nested
/// map reads as dotted keys (`owner.name`), a list of plain values as its items joined by commas,
/// and anything else as compact JSON. Empty values are left out, and front matter that is not a
/// map (a list, a bare value) gives no rows.
pub fn front_matter_rows(front_matter: Option<&Value>) -> Vec<(String, String)> {
    let Some(Value::Object(map)) = front_matter else { return Vec::new() };
    let mut rows = Vec::new();
    for (key, value) in map.iter().filter(|(k, _)| k.as_str() != "title") {
        push_rows(&mut rows, key.clone(), value);
    }
    rows
}

fn push_rows(rows: &mut Vec<(String, String)>, key: String, value: &Value) {
    let text = match value {
        Value::Null => return,
        Value::String(s) if s.trim().is_empty() => return,
        Value::String(s) => s.clone(),
        Value::Object(map) if !map.is_empty() => {
            for (k, v) in map {
                push_rows(rows, format!("{key}.{k}"), v);
            }
            return;
        }
        Value::Array(items) if items.is_empty() => return,
        Value::Array(items) if items.iter().all(|i| !i.is_object() && !i.is_array()) => {
            items.iter().map(|i| i.as_str().map(str::to_owned).unwrap_or_else(|| i.to_string())).collect::<Vec<_>>().join(", ")
        }
        other => other.to_string(),
    };
    rows.push((key, text));
}

/// The front matter as a small key table.
pub fn front_matter(rows: &[(String, String)]) -> Option<Div> {
    if rows.is_empty() {
        return None;
    }
    let table = div().flex().flex_col().gap(z(4.0)).px(z(12.0)).py(z(8.0)).rounded(z(tokens::radius::LG)).border_1().border_color(c("border")).bg(c("chrome")).text_size(z(tokens::text::BODY)).line_height(relative(1.4));
    Some(table.children(rows.iter().map(|(k, v)| {
        div()
            .flex()
            .gap(z(12.0))
            .child(div().flex_none().w(z(120.0)).truncate().text_color(c("dim")).child(k.clone()))
            .child(div().flex_1().min_w_0().text_color(c("foreground")).child(v.clone()))
    })))
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, point, px, size};
    use serde_json::json;

    #[test]
    fn only_the_space_beside_the_text_column_is_margin() {
        let bounds = Bounds::new(point(px(100.0), px(50.0)), size(px(1000.0), px(600.0)));
        let margin = |x: f32, y: f32| super::in_margin(bounds, px(120.0), point(px(x), px(y)));
        assert!(margin(110.0, 300.0) && margin(1090.0, 300.0), "both sides");
        assert!(margin(219.0, 60.0) && margin(980.0, 640.0), "up to the column's edges, top to bottom");
        assert!(!margin(220.0, 300.0) && !margin(600.0, 300.0) && !margin(979.0, 300.0), "the text column is the list's");
        assert!(!margin(90.0, 300.0) && !margin(1110.0, 300.0) && !margin(150.0, 700.0), "outside the reader");
    }

    #[test]
    fn front_matter_reads_as_text_rows_without_the_title() {
        let rows = super::front_matter_rows(Some(&json!({"title": "T", "status": "draft", "tags": ["drive", "ui"], "hc": null, "n": 3, "empty": "", "none": []})));
        let want: Vec<(String, String)> = [("status", "draft"), ("tags", "drive, ui"), ("n", "3")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let mut got = rows.clone();
        got.sort();
        let mut want = want;
        want.sort();
        assert_eq!(got, want);
        assert!(super::front_matter_rows(Some(&json!("x"))).is_empty());
        assert!(super::front_matter_rows(None).is_empty());
        assert!(super::front_matter_rows(Some(&json!(["a", "b"]))).is_empty());
    }

    #[test]
    fn nested_front_matter_reads_as_dotted_keys() {
        let rows = super::front_matter_rows(Some(&json!({"owner": {"name": "ops", "team": {"lead": "a"}}, "updates": [{"date": "x"}]})));
        assert_eq!(rows, vec![("owner.name".to_owned(), "ops".to_owned()), ("owner.team.lead".to_owned(), "a".to_owned()), ("updates".to_owned(), r#"[{"date":"x"}]"#.to_owned())]);
    }

    #[test]
    fn the_header_block_round_trips_and_text_centers() {
        use gpui::px;
        let header = super::Header { title: Some("A `tick` ```".into()), updated: Some("Dec 5".into()), rows: vec![("k".into(), "v\n```".into())] };
        let doc = super::with_header(&header, "# Body\n");
        let (fence, body) = doc.split_once("\n```\n\n").unwrap();
        assert_eq!(body, "# Body\n");
        let json = fence.strip_prefix(&format!("```{}\n", super::HEADER_LANG)).unwrap();
        assert!(!json.contains('\n'));
        assert_eq!(serde_json::from_str::<super::Header>(json).unwrap(), header);
        assert_eq!(super::side_padding(px(1000.0), px(760.0), px(28.0)), px(120.0));
        assert_eq!(super::side_padding(px(500.0), px(760.0), px(28.0)), px(28.0));
    }
}
