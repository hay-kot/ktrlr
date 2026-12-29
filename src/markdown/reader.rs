//! The reader: a document's Markdown in one text view, in a centred column with the reader's
//! typography (settings.json `drive.reader`), the header block, fences, diagrams, highlighted code,
//! links and images. Drive is its caller today; `Options` says what a caller wires in.

use crate::ui::tokens;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Mutex;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::{TextView, TextViewState};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::mermaid::card::{ColumnWidth, OpenFullScreen};
use crate::settings::{Conversation, MarkdownSizes, Reader, color as c, z};
use crate::ui::{self, Icon};

// settings.json's `drive.reader` and `markdown`, for every view that renders Markdown, which must
// not read the file on each render.
static SETTINGS: Mutex<Option<(Reader, MarkdownSizes, Conversation)>> = Mutex::new(None);

pub fn publish(reader: Reader, sizes: MarkdownSizes, conversation: Conversation) {
    *SETTINGS.lock().unwrap_or_else(|e| e.into_inner()) = Some((reader, sizes, conversation));
}

fn published() -> (Reader, MarkdownSizes, Conversation) {
    SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or_default()
}

/// The conversation view's settings (`conversation` in settings.json).
pub fn conversation_settings() -> Conversation {
    published().2
}

/// The Drive reader's settings.
pub fn settings() -> Reader {
    published().0
}

/// A view other than the Drive reader that renders Markdown long-form, each with its own text size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Inbox,
    Memories,
    Conversation,
    Tasks,
}

/// The reader settings for `surface`: the Drive reader's, at the surface's text size.
pub fn settings_for(surface: Surface) -> Reader {
    let (reader, sizes, _) = published();
    let text_size = match surface {
        Surface::Inbox => sizes.inbox,
        Surface::Memories => sizes.memories,
        Surface::Conversation => sizes.conversation,
        Surface::Tasks => sizes.tasks,
    };
    Reader { text_size, ..reader }
}

/// The state for a document's Markdown.
pub fn state(markdown: &str, cx: &mut App) -> Entity<TextViewState> {
    cx.new(|cx| TextViewState::markdown(markdown, cx))
}

/// Called when a selection in the reader settles, and with `None` when it is cleared.
pub type OnSelect = Rc<dyn Fn(Option<&gpui_base::TextViewSelection>, &mut Window, &mut App)>;

/// What a caller wires into the reader. `column` takes the text's width for the diagram cards;
/// the rest is optional: `full_screen` shows a diagram full screen (without it the control is
/// disabled), `images` reads relative images, `on_select` hears the selection, `links` resolves
/// and opens document links.
#[derive(Clone, Default)]
pub struct Options {
    pub column: ColumnWidth,
    pub full_screen: Option<OpenFullScreen>,
    pub images: Option<super::ImageResolver>,
    pub on_select: Option<OnSelect>,
    pub links: Option<super::doc_links::Wiring>,
    /// The terms the document's `use:` glossary fences list.
    pub terms: Option<super::glossary::Known>,
}

/// The document as the reader draws it: selectable, and it scrolls on its own.
pub fn view(state: &Entity<TextViewState>, options: Options, cx: &App) -> TextView {
    let style = super::typography::style(crate::mods::text_view_style(&gpui_base::Theme::global(cx)), &settings());
    let view = TextView::new(state).style(style);
    let view = match options.images {
        Some(images) => view.image_source(move |uri| images(uri)),
        None => view,
    };
    let view = match options.on_select {
        Some(on_select) => view.on_selection_change(move |selection, window, cx| on_select(selection, window, cx)),
        None => view,
    };
    let machine = options.links.as_ref().and_then(|wiring| wiring.machine.clone());
    let view = match options.links {
        Some(wiring) => {
            let (tips, terms) = (wiring.links.clone(), wiring.terms.clone());
            view.link(super::doc_links::hook(wiring.links.clone())).on_link_click(wiring.on_click()).link_tooltip(move |url, _, cx| {
                let text = terms.get(url).unwrap_or_else(|| super::doc_links::tooltip_text(&tips, url));
                cx.new(|_| ui::Tip(text.into())).into()
            })
        }
        None => view,
    };
    super::code_header::with_headers(
        view.scrollable(true)
            .selectable(true)
            .markdown_extensions(super::fences::extensions_with(options.column, options.full_screen, super::fences::Density::Full, options.terms.unwrap_or_default(), machine))
            .shared_code_block_highlighter(super::highlight::fences()),
    )
}

/// The fence language of the reader's header block. The header is part of the document's
/// Markdown, so it scrolls away with the text and the long view stays virtualized.
pub const HEADER_LANG: &str = "ktrlr-doc-header";

/// The fence language of the reader's end block (`document`): room after the last line, so the end of a document
/// scrolls up off the pane's bottom edge (Hayden, t-habmgjjo), as an editor's scroll-past-end does.
/// It is part of the Markdown for the same reason as the header: the list scrolls it with the text.
pub const END_LANG: &str = "ktrlr-doc-end";

/// How much room the end block leaves, in lines of body text.
const END_LINES: f32 = 10.0;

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

/// The whole document the reader shows: the header block, `body` at `with_header(header, "").len()`, then the
/// end block.
pub fn document(header: &Header, body: &str) -> String {
    let close = open_fence(body).map(|fence| format!("\n{fence}")).unwrap_or_default();
    format!("{}{close}\n\n```{END_LANG}\n```\n", with_header(header, body))
}

/// The fence that closes a code block `body` leaves open, if it does. An open block runs to the end of
/// the document, so closing it after the body reads the same and keeps the end block out of it.
fn open_fence(body: &str) -> Option<String> {
    let mut open: Option<(char, usize)> = None;
    for line in body.lines() {
        let trimmed = line.trim_start_matches(' ');
        if line.len() - trimmed.len() > 3 {
            continue;
        }
        let Some(mark) = trimmed.chars().next().filter(|c| *c == '`' || *c == '~') else { continue };
        let run = trimmed.chars().take_while(|c| *c == mark).count();
        if run < 3 {
            continue;
        }
        match open {
            None if mark == '~' || !trimmed[run..].contains('`') => open = Some((mark, run)),
            Some((open_mark, open_run)) if mark == open_mark && run >= open_run && trimmed[run..].trim().is_empty() => open = None,
            _ => {}
        }
    }
    open.map(|(mark, run)| mark.to_string().repeat(run))
}

/// The empty room the end block draws.
pub fn render_end() -> AnyElement {
    let reader = settings();
    div().debug_selector(|| "drive-doc-end".into()).h(z(reader.text_size * reader.line_spacing * END_LINES)).into_any_element()
}

/// `column` is the width of the text it stands over.
pub fn render_header(header: &Header, column: Pixels, window: &mut Window, cx: &mut App) -> AnyElement {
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
            d.cursor_pointer().on_click(move |_, _, cx| {
                open.update(cx, |o, cx| {
                    *o = !*o;
                    cx.notify();
                })
            })
        })
        // The chevron keeps its place without rows, faded, so the label never moves.
        .child(ui::icon(if is_open && has_rows { Icon::ChevronDown } else { Icon::ChevronRight }, 12.0, c("dim")).into_any_element())
        .child(div().when(!has_rows, |d| d.opacity(tokens::fade::INACTIVE)).child("Properties"))
        .child(div().flex_1())
        .when_some(header.updated.clone(), |d, updated| {
            d.child(label("Updated")).child(div().font_family(crate::settings::get().font_family.clone()).text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child(updated))
        });
    div()
        .flex()
        .flex_col()
        .pt(z(16.0))
        .pb(z(8.0))
        .child(properties)
        .when(is_open, |d| d.children(front_matter(&header.rows, column, window).map(|t| t.mt(z(4.0)).mb(z(8.0)))))
        .when_some(header.title.clone(), |d, title| {
            let h1 = super::typography::heading_size(1, settings().text_size);
            d.child(
                div()
                    .debug_selector(|| "drive-doc-title".into())
                    .pt(z(8.0))
                    .text_size(h1)
                    .font_weight(super::typography::heading_weight(1))
                    .line_height(relative(super::typography::HEADING_LINE_HEIGHT))
                    .text_color(c("foreground"))
                    .child(title),
            )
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
pub fn column(state: &Entity<TextViewState>, pane: Rc<Cell<Pixels>>, options: Options, cx: &App) -> Div {
    let reader = settings();
    let padding = side_padding(pane.get(), z(reader.width), z(28.0));
    options.column.set((pane.get() - padding * 2.0).max(px(0.0)));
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
        .child(view(state, options, cx).size_full().px(padding))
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

const LONGEST_WORD: usize = 512;
const KEY_WIDTH: f32 = 120.0;
const KEY_GAP: f32 = 12.0;
const TABLE_PADDING: f32 = 12.0;

/// The front matter as a small key table. In a column narrower than the reader's own, a value goes under its key when
/// a word of it would break beside the key and has room on a line of its own.
pub fn front_matter(rows: &[(String, String)], column: Pixels, window: &Window) -> Option<Div> {
    if rows.is_empty() {
        return None;
    }
    let stacked = column < z(settings().width) && breaks_a_word_that_fits(rows, column, window);
    let table = div()
        .flex()
        .flex_col()
        .gap(z(if stacked { 8.0 } else { 4.0 }))
        .px(z(TABLE_PADDING))
        .py(z(8.0))
        .rounded(z(tokens::radius::LG))
        .border_1()
        .border_color(c("border"))
        .bg(c("chrome"))
        .text_size(z(tokens::text::BODY))
        .line_height(relative(1.4));
    Some(table.children(rows.iter().map(|(k, v)| {
        let key = div().debug_selector(|| format!("drive-property-key-{k}")).flex_none().truncate().text_color(c("dim")).child(k.clone());
        let value = div().debug_selector(|| format!("drive-property-value-{k}")).min_w_0().text_color(c("foreground")).child(v.clone());
        if stacked { div().flex().flex_col().child(key.w_full()).child(value.w_full()) } else { div().flex().gap(z(KEY_GAP)).child(key.w(z(KEY_WIDTH))).child(value.flex_1()) }
    })))
}

fn breaks_a_word_that_fits(rows: &[(String, String)], column: Pixels, window: &Window) -> bool {
    let line = column - z(TABLE_PADDING) * 2.0 - px(2.0);
    let beside_the_key = line - z(KEY_WIDTH + KEY_GAP);
    let font = window.text_style().font();
    rows.iter().flat_map(|(_, value)| value.split_whitespace()).any(|word| {
        // A longer word fits no line, and front matter can hold a whole file in one.
        if word.len() > LONGEST_WORD {
            return false;
        }
        let run = gpui::TextRun { len: word.len(), font: font.clone(), color: c("foreground"), background_color: None, underline: None, strikethrough: None };
        let width = window.text_system().shape_line(word.to_owned().into(), z(tokens::text::BODY), &[run], None).width();
        width > beside_the_key && width <= line
    })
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
    fn an_open_code_block_is_closed_before_the_end_block() {
        assert_eq!(super::open_fence("text\n\n```mermaid\ngraph TD\n"), Some("```".into()));
        assert_eq!(super::open_fence("````md\n```\nstill code\n"), Some("````".into()), "a shorter fence does not close it");
        assert_eq!(super::open_fence("~~~\n```\n"), Some("~~~".into()));
        assert_eq!(super::open_fence("```rust\nfn a() {}\n```\n"), None);
        assert_eq!(super::open_fence("    ```\nindented is code, not a fence\n"), None);
        let doc = super::document(&super::Header::default(), "```\nopen");
        assert!(doc.ends_with(&format!("```\nopen\n```\n\n```{}\n```\n", super::END_LANG)), "{doc:?}");
    }

    #[test]
    fn the_header_block_round_trips_and_text_centers() {
        use gpui::px;
        let header = super::Header { title: Some("A `tick` ```".into()), updated: Some("Dec 5".into()), rows: vec![("k".into(), "v\n```".into())] };
        let doc = super::with_header(&header, "# Body\n");
        let (fence, body) = doc.split_once("\n```\n\n").unwrap();
        assert_eq!(body, "# Body\n");
        let whole = super::document(&header, "# Body\n");
        assert_eq!(whole.strip_prefix(&doc), Some(format!("\n\n```{}\n```\n", super::END_LANG).as_str()), "the end block follows the body");
        let json = fence.strip_prefix(&format!("```{}\n", super::HEADER_LANG)).unwrap();
        assert!(!json.contains('\n'));
        assert_eq!(serde_json::from_str::<super::Header>(json).unwrap(), header);
        assert_eq!(super::side_padding(px(1000.0), px(760.0), px(28.0)), px(120.0));
        assert_eq!(super::side_padding(px(500.0), px(760.0), px(28.0)), px(28.0));
    }

    struct Table {
        width: f32,
        long_word: String,
    }

    impl gpui::Render for Table {
        fn render(&mut self, window: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            let rows = [("status".to_owned(), "draft".to_owned()), ("owner".to_owned(), "a documentation-maintainers team".to_owned()), ("id".to_owned(), self.long_word.clone())];
            gpui::div().w(px(self.width)).children(super::front_matter(&rows, px(self.width), window))
        }
    }

    #[gpui::test]
    fn a_value_goes_under_its_key_only_where_a_word_would_break_beside_it(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_base::init);
        let (table, cx) = cx.add_window_view(|_, _| Table { width: 1000.0, long_word: String::new() });
        let word = cx.update(|window, _| {
            let word = "documentation-maintainers";
            let run = gpui::TextRun { len: word.len(), font: window.text_style().font(), color: gpui::Hsla::default(), background_color: None, underline: None, strikethrough: None };
            f32::from(window.text_system().shape_line(word.into(), crate::settings::z(crate::ui::tokens::text::BODY), &[run], None).width())
        });
        // Too wide beside the key at the reader's full width, where nothing may move.
        table.update(cx, |table, _| table.long_word = "documentation-maintainers".repeat((920.0 / word) as usize));
        let mut stacked_at = Vec::new();
        for width in [1000.0, word + 200.0, word + 100.0, word + 40.0, word - 20.0] {
            table.update(cx, |table, cx| {
                table.width = width;
                cx.notify();
            });
            cx.run_until_parked();
            let bounds = |cx: &mut gpui::VisualTestContext, selector| cx.debug_bounds(selector).unwrap();
            let (key, value) = (bounds(cx, "drive-property-key-owner"), bounds(cx, "drive-property-value-owner"));
            let stacked = value.top() >= key.bottom();
            assert_eq!(bounds(cx, "drive-property-value-status").top() >= bounds(cx, "drive-property-key-status").bottom(), stacked, "every row alike at {width}");
            if !stacked {
                assert_eq!(f32::from(key.size.width), f32::from(crate::settings::z(super::KEY_WIDTH)), "at {width}");
            }
            let fits = f32::from(value.size.width) >= word;
            assert!(fits || width < word, "the word breaks at {width}");
            stacked_at.push(stacked);
        }
        assert_eq!(stacked_at, [false, false, true, true, true]);
    }
}
