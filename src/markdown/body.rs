//! Markdown inside a view (a task's description and comments, an inbox item, a diff comment):
//! the reader's fences, diagrams, highlighted code and copy buttons, in whatever width the view
//! gives it. It does not scroll on its own. A short body (a comment, a task description) is
//! compact, at the text size of the element around it; a long-form one (an inbox item, which reads
//! like a PR body) takes the Drive reader's typography and full fences (Hayden, t-b90rbfo3).

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::{RangeHighlight, RenderedText, TextView, TextViewState};

use super::fences::{self, Density};
use super::mermaid::card::ColumnWidth;
use crate::settings::Reader;

/// A diagram's width before the body has been measured once.
const FIRST_WIDTH: f32 = 480.0;
type OpenDrive = Box<dyn Fn(super::doc_links::ContextLink, &mut App) + Send + Sync>;
type OnSelect = std::rc::Rc<dyn Fn(Option<&gpui_base::TextViewSelection>, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Body {
    id: SharedString,
    source: String,
    hard_breaks: bool,
    long_form: Option<Reader>,
    machine: Option<String>,
    open_drive: Option<OpenDrive>,
    on_select: Option<OnSelect>,
    find: Option<Find>,
    images: Option<super::ImageResolver>,
}

/// What a find in the view around a body wants it to show: every occurrence of `query` in the text it shows (not the
/// Markdown source), the `current`th one as the current match, scrolled into view each time `reveal` changes (0 asks
/// for nothing).
#[derive(Clone, Debug, Default)]
pub struct Find {
    pub query: String,
    pub current: Option<usize>,
    pub reveal: u64,
    /// The last `reveal` done. The view owns it: a row scrolled out of the list loses its own state, and would scroll
    /// the match into view again when it comes back.
    pub revealed: std::rc::Rc<std::cell::Cell<u64>>,
}

/// What a searchable body last painted, so a draw that changes nothing sets no highlights.
#[derive(Default)]
struct FindPaint {
    rendered: Option<RenderedText>,
    query: String,
    current: Option<usize>,
}

/// The text a searchable body of `source` shows once parsed, as its `rendered_text` holds it: the same line breaks,
/// glossary marks and fences, so a search of text that is not drawn counts the matches the drawn body paints.
/// Pure, so it runs on the background executor.
pub fn shown_text(source: &str, typed_lines: bool) -> String {
    let source = if typed_lines { hard_breaks(source) } else { source.to_owned() };
    let source = super::glossary::mark(&source).map_or(source, |marked| marked.source);
    // Only the parse reads the extensions; the column width and density are for drawing.
    let extensions = std::sync::Arc::new(fences::extensions(ColumnWidth::default(), None, Density::Compact));
    match gpui_base::text::editor_host::markdown_rendered_text(&source, extensions) {
        Ok(text) => text.to_string(),
        Err(_) => source,
    }
}

impl Body {
    /// `id` keys the text view's state, so it stays the same while the text is the same item.
    pub fn new(id: impl Into<SharedString>, source: impl Into<String>) -> Self {
        Body { id: id.into(), source: source.into(), hard_breaks: false, long_form: None, machine: None, open_drive: None, on_select: None, find: None, images: None }
    }

    /// The machine whose output the text is (`None` or `local`: this computer): a loopback link in it names that
    /// machine's port, so a click forwards it here first (`links::open_url_from`).
    pub fn from_machine(mut self, machine: Option<String>) -> Self {
        self.machine = machine;
        self
    }

    /// Where a picture comes from. Without it the body loads each address as it stands.
    pub fn images(mut self, images: super::ImageResolver) -> Self {
        self.images = Some(images);
        self
    }

    /// Keeps the line breaks the text was typed with (a comment), as `hard_breaks` does.
    pub fn hard_breaks(mut self, on: bool) -> Self {
        self.hard_breaks = on;
        self
    }

    /// Makes the body searchable: it keeps its own text state, so the view around it can find in what it shows. Pass
    /// `Find::default()` while no find is open, so the state stays the same when one opens.
    pub fn find(mut self, find: Find) -> Self {
        self.find = Some(find);
        self
    }

    pub(crate) fn on_drive_link(mut self, open: impl Fn(super::doc_links::ContextLink, &mut App) + Send + Sync + 'static) -> Self {
        self.open_drive = Some(Box::new(open));
        self
    }

    /// Hears each selection the person settles in the text, and `None` when it goes. Its `source_range` is a range
    /// of the source this body was given, or `None` when the drawn text no longer maps onto it.
    pub fn on_selection_change(mut self, handler: impl Fn(Option<&gpui_base::TextViewSelection>, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(std::rc::Rc::new(handler));
        self
    }
}

impl Body {
    /// The Drive reader's look (line and paragraph spacing, ink, code chips, tables) at the text
    /// size `reader` gives (`reader::settings_for` the view), its full fences, at most the
    /// reader's column wide.
    pub fn long_form(mut self, reader: Reader) -> Self {
        self.long_form = Some(reader);
        self
    }
}

impl RenderOnce for Body {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let width = window.use_keyed_state(SharedString::from(format!("{}-width", self.id)), cx, |_, _| {
            let width = ColumnWidth::default();
            width.set(px(FIRST_WIDTH));
            width
        });
        let column = width.read(cx).clone();
        let id = self.id.clone();
        let measure = canvas(
            {
                let column = column.clone();
                move |bounds, window, _| {
                    if column.get() != bounds.size.width {
                        column.set(bounds.size.width);
                        // A refresh asked for while the frame draws is dropped (`Window::refresh`).
                        window.on_next_frame(|window, _| window.refresh());
                    }
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let source = if self.hard_breaks { hard_breaks(&self.source) } else { self.source };
        let reader = self.long_form;
        let density = if reader.is_some() { Density::Full } else { Density::Compact };
        let marked = super::glossary::mark(&source);
        let (source, terms) = match marked {
            Some(marked) => (marked.source, Some(marked.tips)),
            None => (source, None),
        };
        let view = match self.find {
            Some(find) => {
                let state = window.use_keyed_state(SharedString::from(format!("{}/find-state", self.id)), cx, |_, cx| TextViewState::markdown(&source, cx));
                state.update(cx, |state, cx| state.set_text(&source, cx));
                paint_find(&self.id, &state, find, window, cx);
                TextView::new(&state)
            }
            None => TextView::markdown(self.id, source),
        };
        let view = view
            .selectable(true)
            .markdown_extensions(fences::extensions_with(column, None, density, super::glossary::Known::default(), self.machine.clone()))
            .shared_code_block_highlighter(super::highlight::fences());
        let view = match self.images {
            Some(images) => view.image_source(move |uri| images(uri)),
            None => view,
        };
        // Marking glossary terms rewrites the source, so the view's ranges are no longer the caller's.
        let remapped = terms.is_some() || self.hard_breaks;
        let view = match terms {
            Some(tips) => super::glossary::wire(view, tips),
            None => view,
        };
        let view = match self.on_select {
            Some(on_select) => view.on_selection_change(move |selection, window, cx| match selection {
                Some(selection) if remapped => on_select(Some(&gpui_base::TextViewSelection { source_range: None, ..selection.clone() }), window, cx),
                selection => on_select(selection, window, cx),
            }),
            None => view,
        };
        let machine = self.machine;
        let open_drive = self.open_drive;
        let view = view.on_link_click(move |url, _, _, cx| {
            if !super::glossary::is_term_url(url) {
                if let Some(open) = &open_drive
                    && let Some(link) = super::doc_links::contextual(url)
                {
                    open(link, cx);
                } else {
                    crate::links::open_url_from(url, machine.as_deref(), cx);
                }
            }
        });
        let view = super::code_header::with_headers(view).when_some(reader, |view, reader| view.style(super::typography::style(crate::mods::text_view_style(&gpui_base::Theme::global(cx)), &reader)));
        div()
            .debug_selector(move || format!("markdown-{id}"))
            .relative()
            .w_full()
            .when_some(reader, |d, reader| d.max_w(crate::settings::z(reader.width)).text_size(crate::settings::z(reader.text_size)).line_height(relative(reader.line_spacing)))
            .child(measure)
            .child(view)
    }
}

/// Marks `find`'s matches in what `state` shows. The text a parse has not landed yet is searched on a later draw, when it
/// renders, and the current match is revealed once it exists.
fn paint_find(id: &SharedString, state: &Entity<TextViewState>, find: Find, window: &mut Window, cx: &mut App) {
    let painted = window.use_keyed_state(SharedString::from(format!("{id}/find-paint")), cx, |_, _| FindPaint::default());
    let rendered = state.read(cx).rendered_text();
    let last = painted.read(cx);
    let same = last.rendered.as_ref() == Some(&rendered) && last.query == find.query && last.current == find.current;
    let reveal = find.reveal != 0 && find.revealed.get() != find.reveal;
    if same && !reveal {
        return;
    }
    let ranges = crate::text_search::occurrences(rendered.as_str(), &find.query);
    let current = find.current.and_then(|at| ranges.get(at).cloned());
    let revealed = state.update(cx, |state, cx| {
        if !same {
            let marks =
                ranges.iter().enumerate().map(|(at, range)| RangeHighlight::new(range.clone(), crate::settings::color(if Some(at) == find.current { "search_match_current" } else { "search_match" })));
            if ranges.is_empty() {
                state.clear_range_highlights(cx);
            } else if let Err(error) = state.set_range_highlights(marks, cx) {
                tracing::warn!("find highlights rejected: {error:?}");
            }
        }
        reveal && current.is_some_and(|range| state.reveal_range(range, cx).is_ok())
    });
    if revealed {
        find.revealed.set(find.reveal);
    }
    painted.update(cx, |painted, _| {
        painted.rendered = Some(rendered);
        painted.query = find.query;
        painted.current = find.current;
    });
}

/// Finishes a mod's Markdown `TextView` as a compact body: fences, diagrams, highlighted code and
/// copy buttons. The mod lays the view out itself, so nothing here measures its width, and a
/// diagram takes the first width a body has.
pub fn for_mods(view: TextView, _: &mut App) -> TextView {
    let column = ColumnWidth::default();
    column.set(px(FIRST_WIDTH));
    super::code_header::with_headers(view.markdown_extensions(fences::extensions(column, None, Density::Compact)).shared_code_block_highlighter(super::highlight::fences()))
}

/// Markdown joins single newlines into one paragraph. A comment keeps the lines it was typed with,
/// so each line break outside a code fence becomes a hard break.
pub fn hard_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fenced = false;
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        out.push_str(line);
        if let Some(next) = lines.peek() {
            let breaks = !fenced && !line.trim().is_empty() && !next.trim().is_empty() && !line.ends_with("  ");
            out.push_str(if breaks { "  \n" } else { "\n" });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Body, hard_breaks};
    use gpui::{Context, InteractiveElement as _, IntoElement, Modifiers, ParentElement as _, Render, Styled as _, TestAppContext, Window, div, point, px};

    struct Words(&'static str, Option<&'static str>, bool);

    impl Render for Words {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let body = Body::new("words", self.0).from_machine(self.1.map(str::to_owned));
            let reader = crate::markdown::reader::settings_for(crate::markdown::reader::Surface::Conversation);
            div().size_full().child(if self.2 { body.long_form(reader) } else { body })
        }
    }

    /// A reply in a conversation: its text grows while the agent writes.
    struct Growing {
        text: String,
        focus: gpui::FocusHandle,
        shown: std::rc::Rc<std::cell::RefCell<Vec<crate::markdown::mermaid::card::ShowDiagram>>>,
    }

    impl Render for Growing {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let shown = self.shown.clone();
            div()
                .size_full()
                .track_focus(&self.focus)
                .on_action(move |a: &crate::markdown::mermaid::card::ShowDiagram, _, _| shown.borrow_mut().push(a.clone()))
                .child(Body::new("reply", self.text.clone()))
        }
    }

    #[gpui::test]
    fn a_bodys_diagram_opens_full_screen_with_its_text_and_a_growing_reply_opens_nothing_more(cx: &mut TestAppContext) {
        use crate::markdown::mermaid::testing;
        cx.update(ktrlr_shell::init);
        cx.update(|cx| testing::install(cx, |_| testing::tiny()));
        let shown = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let diagram = "flowchart LR\n  A-->B";
        let text = format!("Here is the flow:\n\n```mermaid\n{diagram}\n```\n");
        let (view, cx) = cx.add_window_view(|_, cx| Growing { text, focus: cx.focus_handle(), shown: shown.clone() });
        cx.update(|window, cx| view.read(cx).focus.clone().focus(window, cx));
        let draw = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear(cx));
            }
        };
        draw(cx);
        let button = cx.debug_bounds("mermaid-full-screen").expect("a card in a body has its full-screen button");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
        let asked: Vec<_> = shown.borrow().iter().map(|a| (a.index, a.source.clone())).collect();
        assert_eq!(asked, [(0, diagram.to_owned())], "the window gets the diagram's own text");

        view.update(cx, |reply, cx| {
            reply.text.push_str("\nAnd the agent keeps writing under it.");
            cx.notify();
        });
        draw(cx);
        assert_eq!(shown.borrow().len(), 1, "a new token asks for nothing, so the open diagram stays as it was");
        assert!(cx.debug_bounds("mermaid-full-screen").is_some());
    }

    fn opened_by_a_click(cx: &mut TestAppContext, source: &'static str) -> Option<String> {
        opened_by_a_click_on(cx, None, source)
    }

    fn opened_by_a_click_on(cx: &mut TestAppContext, machine: Option<&'static str>, source: &'static str) -> Option<String> {
        let cx = drawn(cx, Words(source, machine, false));
        cx.simulate_click(point(px(20.0), px(10.0)), Modifiers::none());
        cx.run_until_parked();
        cx.opened_url()
    }

    fn drawn(cx: &mut TestAppContext, words: Words) -> &mut gpui::VisualTestContext {
        cx.update(gpui_base::init);
        let (_, cx) = cx.add_window_view(|_, _| words);
        // The Markdown parses in the background, then the next draw lays it out.
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        cx
    }

    #[gpui::test]
    fn a_click_on_a_web_link_opens_it(cx: &mut TestAppContext) {
        assert_eq!(opened_by_a_click(cx, "[the docs that explain it](https://example.com/docs)").as_deref(), Some("https://example.com/docs"));
    }

    #[gpui::test]
    fn a_click_on_a_link_to_a_file_or_an_app_opens_nothing(cx: &mut TestAppContext) {
        assert_eq!(opened_by_a_click(cx, "[the docs that explain it](file:///System/Applications/Calculator.app)"), None);
    }

    const LOCAL_CARD: &str =
        "```ktrlr-forge\n{\"items\":[{\"kind\":\"pr\",\"ref\":\"a/b#1\",\"title\":\"A title that is long enough to click\",\"state\":\"open\",\"url\":\"http://127.0.0.1:3000/x\"}]}\n```";

    #[gpui::test]
    fn a_forge_card_of_this_computer_opens_its_local_page(cx: &mut TestAppContext) {
        assert_eq!(opened_by_a_click(cx, LOCAL_CARD).as_deref(), Some("http://127.0.0.1:3000/x"));
    }

    #[gpui::test]
    fn a_forge_card_in_a_joined_conversation_opens_no_port_of_this_computer(cx: &mut TestAppContext) {
        assert_eq!(opened_by_a_click_on(cx, Some("joined:local"), LOCAL_CARD), None);
    }

    #[gpui::test]
    fn a_link_in_a_joined_conversation_opens_no_port_of_this_computer(cx: &mut TestAppContext) {
        assert_eq!(opened_by_a_click_on(cx, Some("joined:local"), "[the docs that explain it](http://127.1:3000/x)"), None);
    }

    /// The system reads a backslash in an address another way than a browser, so it must get the address that was checked.
    #[gpui::test]
    fn a_joined_conversation_opens_the_address_that_was_checked(cx: &mut TestAppContext) {
        let opened = opened_by_a_click_on(cx, Some("joined:local"), "<http://example.com\\@localhost:3000/the-preview-that-it-starts>");
        assert_eq!(opened.as_deref(), Some("http://example.com/@localhost:3000/the-preview-that-it-starts"));
    }

    #[gpui::test]
    fn a_reply_card_in_a_joined_conversation_opens_no_port_of_this_computer(cx: &mut TestAppContext) {
        let mut opened = |machine| {
            let cx = drawn(cx, Words(LOCAL_CARD, machine, true));
            let card = cx.debug_bounds("forge-card-0").expect("the card");
            cx.simulate_click(card.center(), Modifiers::none());
            cx.run_until_parked();
            cx.opened_url()
        };
        assert_eq!(opened(Some("joined:local")), None);
        assert_eq!(opened(None).as_deref(), Some("http://127.0.0.1:3000/x"));
    }

    #[gpui::test]
    fn a_chart_link_in_a_joined_conversation_opens_no_port_of_this_computer(cx: &mut TestAppContext) {
        const CHART: &str = "```ktrlr-chart\ntitle: Rate\nstart: 1796744400\nstep: 60\nseries:\n  - name: a\n    values: [1, 2]\nlinks:\n  - label: Grafana\n    url: http://127.0.0.1:3000/x\n```";
        let mut opened = |machine| {
            let cx = drawn(cx, Words(CHART, machine, true));
            let link = cx.debug_bounds("chart-link-0").expect("the link has a button");
            cx.simulate_click(link.center(), Modifiers::none());
            cx.run_until_parked();
            cx.opened_url()
        };
        assert_eq!(opened(Some("joined:local")), None);
        assert_eq!(opened(None).as_deref(), Some("http://127.0.0.1:3000/x"));
    }

    #[gpui::test]
    fn a_web_link_in_a_joined_conversation_still_opens(cx: &mut TestAppContext) {
        assert_eq!(opened_by_a_click_on(cx, Some("joined:local"), "[the docs that explain it](https://example.com/docs)").as_deref(), Some("https://example.com/docs"));
    }

    #[gpui::test]
    fn an_inline_svg_does_not_read_a_local_file(cx: &mut TestAppContext) {
        let dir = crate::test_scratch("inline-svg");
        let path = dir.join("local.svg");
        let red = r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#ff0000"/></svg>"##;
        std::fs::write(&path, red).unwrap();
        let paints = |href: String, cx: &mut TestAppContext| {
            let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><image href="{href}" width="8" height="8"/></svg>"#);
            let image = gpui::Image::from_bytes(gpui::ImageFormat::Svg, svg.into_bytes());
            let drawn = cx.update(|cx| image.to_image_data(cx.svg_renderer())).unwrap();
            drawn.as_bytes(0).unwrap().iter().any(|byte| *byte != 0)
        };
        let inline = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, red);
        assert!(paints(format!("data:image/svg+xml;base64,{inline}"), cx), "an image inside the SVG itself still draws");
        let read = paints(path.display().to_string(), cx);
        std::fs::remove_file(&path).unwrap();
        assert!(!read, "the file was read");
    }

    #[test]
    fn line_breaks_hold_outside_fences_only() {
        assert_eq!(hard_breaks("a\nb\n\nc"), "a  \nb\n\nc");
        assert_eq!(hard_breaks("```\nx\ny\n```\nz"), "```\nx\ny\n```  \nz");
        assert_eq!(hard_breaks("one line"), "one line");
    }
}
