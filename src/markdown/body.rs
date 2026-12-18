//! Markdown inside a view (a task's description and comments, an inbox item, a diff comment):
//! the reader's fences, diagrams, highlighted code and copy buttons, in whatever width the view
//! gives it. It does not scroll on its own. A short body (a comment, a task description) is
//! compact, at the text size of the element around it; a long-form one (an inbox item, which reads
//! like a PR body) takes the Drive reader's typography and full fences (Hayden, t-b90rbfo3).

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::TextView;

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
}

impl Body {
    /// `id` keys the text view's state, so it stays the same while the text is the same item.
    pub fn new(id: impl Into<SharedString>, source: impl Into<String>) -> Self {
        Body { id: id.into(), source: source.into(), hard_breaks: false, long_form: None, machine: None, open_drive: None, on_select: None }
    }

    /// The machine whose output the text is (`None` or `local`: this computer): a loopback link in it names that
    /// machine's port, so a click forwards it here first (`links::open_url_from`).
    pub fn from_machine(mut self, machine: Option<String>) -> Self {
        self.machine = machine;
        self
    }

    /// Keeps the line breaks the text was typed with (a comment), as `hard_breaks` does.
    pub fn hard_breaks(mut self, on: bool) -> Self {
        self.hard_breaks = on;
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
        let view = TextView::markdown(self.id, source).selectable(true).markdown_extensions(fences::extensions(column, None, density)).shared_code_block_highlighter(super::highlight::fences());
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
            .relative()
            .w_full()
            .when_some(reader, |d, reader| d.max_w(crate::settings::z(reader.width)).text_size(crate::settings::z(reader.text_size)).line_height(relative(reader.line_spacing)))
            .child(measure)
            .child(view)
    }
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
    use super::hard_breaks;

    #[test]
    fn line_breaks_hold_outside_fences_only() {
        assert_eq!(hard_breaks("a\nb\n\nc"), "a  \nb\n\nc");
        assert_eq!(hard_breaks("```\nx\ny\n```\nz"), "```\nx\ny\n```  \nz");
        assert_eq!(hard_breaks("one line"), "one line");
    }
}
