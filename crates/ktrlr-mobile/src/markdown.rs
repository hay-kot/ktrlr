//! Agent Markdown as a block tree the phone draws. The parse is the desktop's: markdown-rs with the GFM constructs, so a reply
//! reads the same on both. Swift holds no Markdown rules; it maps these blocks to views.
//!
//! A text past the parser's limits, which are the desktop reader's, or past what the phone draws well is shown as the text it is.

use std::{cell::Cell, collections::HashMap};

use markdown::{
    ParseOptions,
    mdast::{AlignKind, Node},
};

// The desktop reader's file, so both have one set of limits. The HTML ones in it have no use here.
#[cfg(test)]
#[path = "../../../src/markdown/depth_sources.rs"]
mod depth_sources;
// `rustfmt::skip`: vendor/ keeps its own format.
#[allow(dead_code)]
#[rustfmt::skip]
#[path = "../../../vendor/gpui-kit/crates/base/src/text/format/markdown_limits.rs"]
mod limits;

/// Quotes and lists in each other. Each takes from the width: twelve lists leave about 40 points on the narrowest phone.
const MAX_LEVELS: usize = 12;
/// Blocks, list items and table cells in one text. Each is a view, and the transcript lays out all of them, not only those in sight.
const MAX_PARTS: usize = 1500;
/// Bytes in one paragraph, heading or cell. The time to lay one out grows faster than its length.
const MAX_PARAGRAPH: usize = 32 * 1024;
/// Stretches with a style of their own in one text. Each takes its time to lay out, however short it is.
const MAX_RUNS: usize = 10_000;
/// Bytes of link targets in all runs together. Each run has its own copy, so one long target can be in a text thousands of times.
const MAX_LINKS: usize = 1024 * 1024;
/// Bytes of a text with formatting. The estimate of the parse leaves out what deep indentation costs.
const MAX_FORMATTED: usize = 128 * 1024;
/// What a line break inside a paragraph counts as: a styled line takes about as long to lay out as three blocks.
const BREAK_PARTS: usize = 3;
/// Bytes of a line without formatting that cost about what a line of its own does.
const LONG_LINE: usize = 1024;
/// The parser recurses with the nesting, and the views call it on the main thread, whose stack is 1 MiB.
const PARSER_STACK: usize = 64 * 1024 * 1024;

/// A stretch of inline text with one style. A hard line break is a "\n" in the text. An image the phone does not load is a run with
/// the image's alt text and its url as the link.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct MdRun {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum MdAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MdCell {
    pub runs: Vec<MdRun>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MdRow {
    pub cells: Vec<MdCell>,
}

/// One list item. `checked` is set for a task list item (GFM `[ ]` and `[x]`).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MdItem {
    pub checked: Option<bool>,
    pub blocks: Vec<MdBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum MdBlock {
    Paragraph {
        runs: Vec<MdRun>,
    },
    Heading {
        level: u8,
        runs: Vec<MdRun>,
    },
    Code {
        language: Option<String>,
        text: String,
    },
    Quote {
        blocks: Vec<MdBlock>,
    },
    /// `start` is the first item's own number, as written (`3.` starts at 3); it is 1 for a bullet list.
    List {
        ordered: bool,
        start: u32,
        items: Vec<MdItem>,
    },
    /// `aligns` has one entry per column and None where the delimiter row says nothing. Rows are padded or cut to the header's width.
    Table {
        aligns: Vec<Option<MdAlign>>,
        header: MdRow,
        rows: Vec<MdRow>,
    },
    Rule,
    /// The whole text, when it is past a limit: shown as it is, a page at a time.
    Plain {
        text: String,
    },
}

/// Parses `text` into blocks. A fence or a table the agent has not finished yet (the reply is still streaming) is read as far as it
/// goes: an open fence is code to the end, and a header row with no delimiter row yet is a paragraph.
#[uniffi::export]
pub fn parse_markdown(text: String) -> Vec<MdBlock> {
    formatted(&text).unwrap_or_else(|| vec![MdBlock::Plain { text }])
}

/// The start of a text that is shown without formatting.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PlainPage {
    /// The text in pieces that each lay out quickly.
    pub pieces: Vec<String>,
    /// Lines after it, for the row that shows more. A line cut in its middle counts.
    pub hidden_lines: u32,
}

/// The characters SwiftUI's `Text` starts a new line at.
fn is_line_end(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// Each line with its end.
fn lines_of(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let at = rest.find(is_line_end).unwrap_or(rest.len());
        let end = if rest[at..].starts_with("\r\n") { at + 2 } else { at + rest[at..].chars().next().map_or(0, char::len_utf8) };
        let (line, after) = rest.split_at(end);
        rest = after;
        (!line.is_empty()).then_some(line)
    })
}

/// The first `lines` lines of `text`. A very long line counts as the lines it wraps to, about.
#[uniffi::export]
pub fn plain_page(text: String, lines: u32) -> PlainPage {
    let mut room = lines as usize;
    let mut end = 0;
    for line in lines_of(&text) {
        let rows = 1 + line.len() / LONG_LINE;
        if rows > room {
            end = text.floor_char_boundary(end + room * LONG_LINE).min(end + line.len());
            break;
        }
        room -= rows;
        end += line.len();
    }
    let (shown, rest) = text.split_at(end);
    PlainPage {
        pieces: limits::plain_pieces(shown).into_iter().map(|(_, piece)| piece.strip_suffix('\r').unwrap_or(piece).to_owned()).filter(|piece| !piece.is_empty()).collect(),
        hidden_lines: u32::try_from(lines_of(rest).count()).unwrap_or(u32::MAX),
    }
}

/// None when the text is past a limit or the parser cannot read it. The parser panics on some texts (wooorm/markdown-rs#275), which the
/// thread keeps from the app.
fn formatted(text: &str) -> Option<Vec<MdBlock>> {
    if text.len() > MAX_FORMATTED || !limits::within_budget(text, limits::MarkdownBudget::RENDER) {
        return None;
    }
    std::thread::scope(|scope| std::thread::Builder::new().stack_size(PARSER_STACK).spawn_scoped(scope, || parse(text)).ok()?.join().ok()?)
}

fn parse(text: &str) -> Option<Vec<MdBlock>> {
    let root = markdown::to_mdast(text, &ParseOptions::gfm()).ok()?;
    if limits::too_deep(&root) {
        limits::dismantle(root);
        return None;
    }
    let mut definitions = HashMap::new();
    collect_definitions(&root, &mut definitions);
    let cx = Cx { definitions, cells: Cell::new(0), link_bytes: Cell::new(0), runs: Cell::new(0) };
    let blocks = blocks(&cx, root.children().map(Vec::as_slice).unwrap_or_default());
    (cx.is_whole() && draws_well(&blocks, MAX_LEVELS, &mut 0)).then_some(blocks)
}

fn draws_well(blocks: &[MdBlock], levels: usize, parts: &mut usize) -> bool {
    let fits = |runs: &[MdRun], parts: &mut usize| {
        *parts += BREAK_PARTS * runs.iter().map(|run| run.text.matches(is_line_end).count()).sum::<usize>();
        *parts <= MAX_PARTS && runs.iter().map(|run| run.text.len()).sum::<usize>() <= MAX_PARAGRAPH
    };
    *parts += blocks.len();
    *parts <= MAX_PARTS
        && blocks.iter().all(|block| match block {
            MdBlock::Paragraph { runs } | MdBlock::Heading { runs, .. } => fits(runs, parts),
            MdBlock::Quote { blocks } => levels > 0 && draws_well(blocks, levels - 1, parts),
            MdBlock::List { items, .. } => {
                *parts += items.len();
                levels > 0 && items.iter().all(|item| draws_well(&item.blocks, levels - 1, parts))
            }
            MdBlock::Table { header, rows, .. } => std::iter::once(header).chain(rows).all(|row| {
                *parts += row.cells.len();
                *parts <= MAX_PARTS && row.cells.iter().all(|cell| fits(&cell.runs, parts))
            }),
            MdBlock::Code { .. } | MdBlock::Rule | MdBlock::Plain { .. } => true,
        })
}

struct Cx {
    definitions: HashMap<String, String>,
    /// Table cells so far, and bytes of link targets. The blocks can be far larger than the text here: a short row gets all its columns, and a
    /// target is copied to each run. So these stop while the blocks are built, and what is past them is left out.
    cells: Cell<usize>,
    link_bytes: Cell<usize>,
    runs: Cell<usize>,
}

impl Cx {
    fn has_room_for_cells(&self, count: usize) -> bool {
        self.cells.set(self.cells.get().saturating_add(count));
        self.cells.get() <= MAX_PARTS
    }

    fn has_room_for_link(&self, link: &str) -> bool {
        self.link_bytes.set(self.link_bytes.get() + link.len());
        self.link_bytes.get() <= MAX_LINKS
    }

    fn is_whole(&self) -> bool {
        self.cells.get() <= MAX_PARTS && self.link_bytes.get() <= MAX_LINKS && self.runs.get() <= MAX_RUNS
    }
}

fn collect_definitions(node: &Node, out: &mut HashMap<String, String>) {
    if let Node::Definition(def) = node {
        out.entry(def.identifier.clone()).or_insert_with(|| def.url.clone());
    }
    for child in node.children().into_iter().flatten() {
        collect_definitions(child, out);
    }
}

fn blocks(cx: &Cx, nodes: &[Node]) -> Vec<MdBlock> {
    nodes.iter().flat_map(|node| block(cx, node)).collect()
}

fn block(cx: &Cx, node: &Node) -> Vec<MdBlock> {
    match node {
        Node::Paragraph(p) => vec![MdBlock::Paragraph { runs: inline(cx, &p.children) }],
        Node::Heading(h) => vec![MdBlock::Heading { level: h.depth.clamp(1, 6), runs: inline(cx, &h.children) }],
        Node::Code(c) => vec![MdBlock::Code { language: c.lang.clone().filter(|l| !l.is_empty()), text: c.value.clone() }],
        Node::Blockquote(q) => vec![MdBlock::Quote { blocks: blocks(cx, &q.children) }],
        Node::List(list) => vec![MdBlock::List {
            ordered: list.ordered,
            start: list.start.unwrap_or(1),
            items: list
                .children
                .iter()
                .filter_map(|child| match child {
                    Node::ListItem(item) => Some(MdItem { checked: item.checked, blocks: blocks(cx, &item.children) }),
                    _ => None,
                })
                .collect(),
        }],
        Node::Table(table) => {
            let width = table.align.len();
            if !cx.has_room_for_cells(width.saturating_mul(table.children.len())) {
                return Vec::new();
            }
            let mut rows = table.children.iter().filter_map(|row| match row {
                Node::TableRow(row) => Some(MdRow {
                    cells: (0..width).map(|i| MdCell { runs: row.children.get(i).map(|cell| inline(cx, cell.children().map(Vec::as_slice).unwrap_or_default())).unwrap_or_default() }).collect(),
                }),
                _ => None,
            });
            let Some(header) = rows.next() else { return Vec::new() };
            vec![MdBlock::Table {
                aligns: table
                    .align
                    .iter()
                    .map(|a| match a {
                        AlignKind::Left => Some(MdAlign::Left),
                        AlignKind::Center => Some(MdAlign::Center),
                        AlignKind::Right => Some(MdAlign::Right),
                        AlignKind::None => None,
                    })
                    .collect(),
                header,
                rows: rows.collect(),
            }]
        }
        Node::ThematicBreak(_) => vec![MdBlock::Rule],
        // Raw HTML shows as the text the agent wrote: the phone has no HTML renderer and a tag is better seen than dropped.
        Node::Html(h) => vec![MdBlock::Paragraph { runs: vec![MdRun { text: h.value.clone(), ..MdRun::default() }] }],
        Node::Definition(_) | Node::Yaml(_) | Node::Toml(_) => Vec::new(),
        other => other.children().map(|children| blocks(cx, children)).unwrap_or_default(),
    }
}

#[derive(Clone, Copy, Default)]
struct Style<'a> {
    bold: bool,
    italic: bool,
    strike: bool,
    link: Option<&'a str>,
}

fn inline(cx: &Cx, nodes: &[Node]) -> Vec<MdRun> {
    let mut runs = Vec::new();
    for node in nodes {
        inline_node(cx, node, Style::default(), &mut runs);
    }
    runs
}

fn push(cx: &Cx, runs: &mut Vec<MdRun>, text: &str, style: Style, code: bool) {
    if text.is_empty() {
        return;
    }
    match runs.last_mut() {
        Some(last) if (last.bold, last.italic, last.strike, last.code, last.link.as_deref()) == (style.bold, style.italic, style.strike, code, style.link) => last.text.push_str(text),
        _ => {
            cx.runs.set(cx.runs.get() + 1);
            let link = style.link.filter(|link| cx.has_room_for_link(link)).map(str::to_owned);
            runs.push(MdRun { text: text.to_owned(), bold: style.bold, italic: style.italic, strike: style.strike, code, link });
        }
    }
}

fn inline_node<'a>(cx: &'a Cx, node: &'a Node, style: Style<'a>, runs: &mut Vec<MdRun>) {
    match node {
        Node::Text(t) => push(cx, runs, &t.value, style, false),
        Node::InlineCode(c) => push(cx, runs, &c.value, style, true),
        Node::Break(_) => push(cx, runs, "\n", style, false),
        Node::Html(h) => push(cx, runs, &h.value, style, false),
        Node::Strong(n) => children(cx, &n.children, Style { bold: true, ..style }, runs),
        Node::Emphasis(n) => children(cx, &n.children, Style { italic: true, ..style }, runs),
        Node::Delete(n) => children(cx, &n.children, Style { strike: true, ..style }, runs),
        Node::Link(n) => children(cx, &n.children, Style { link: Some(n.url.as_str()), ..style }, runs),
        Node::LinkReference(n) => {
            let link = cx.definitions.get(&n.identifier).map(String::as_str).or(style.link);
            children(cx, &n.children, Style { link, ..style }, runs)
        }
        Node::Image(n) => {
            let label = if n.alt.is_empty() { &n.url } else { &n.alt };
            push(cx, runs, label, Style { link: Some(n.url.as_str()), ..style }, false)
        }
        Node::ImageReference(n) => {
            let link = cx.definitions.get(&n.identifier).map(String::as_str);
            let label = if n.alt.is_empty() { &n.identifier } else { &n.alt };
            push(cx, runs, label, Style { link, ..style }, false)
        }
        Node::FootnoteReference(n) => push(cx, runs, &format!("[{}]", n.label.as_deref().unwrap_or(&n.identifier)), style, false),
        other => children(cx, other.children().map(Vec::as_slice).unwrap_or_default(), style, runs),
    }
}

fn children<'a>(cx: &'a Cx, nodes: &'a [Node], style: Style<'a>, runs: &mut Vec<MdRun>) {
    for node in nodes {
        inline_node(cx, node, style, runs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> MdRun {
        MdRun { text: text.to_owned(), ..MdRun::default() }
    }

    fn paragraph(text: &str) -> MdBlock {
        MdBlock::Paragraph { runs: vec![plain(text)] }
    }

    fn row(cells: &[&str]) -> MdRow {
        MdRow { cells: cells.iter().map(|c| MdCell { runs: if c.is_empty() { Vec::new() } else { vec![plain(c)] } }).collect() }
    }

    #[test]
    fn a_reply_with_every_element_becomes_blocks() {
        let text = "# Title\n\nSome **bold**, *italic*, ~~gone~~ and `code` with a [link](https://example.com).\n\n\
            1. one\n2. two\n   - nested\n\n\
            - [x] done\n- [ ] todo\n\n\
            > quoted\n> > deeper\n\n\
            | Name | Qty | Note |\n|:-----|----:|:----:|\n| a | 1 | x |\n| b | 2 |\n\n\
            ---\n\n\
            ```rust\nfn main() {}\n```\n";
        let blocks = parse_markdown(text.to_owned());
        assert_eq!(blocks.len(), 8, "{blocks:#?}");
        assert_eq!(blocks[0], MdBlock::Heading { level: 1, runs: vec![plain("Title")] });
        let MdBlock::Paragraph { runs } = &blocks[1] else { panic!("{:?}", blocks[1]) };
        assert_eq!(runs[1], MdRun { text: "bold".into(), bold: true, ..MdRun::default() });
        assert_eq!(runs[3], MdRun { text: "italic".into(), italic: true, ..MdRun::default() });
        assert_eq!(runs[5], MdRun { text: "gone".into(), strike: true, ..MdRun::default() });
        assert_eq!(runs[7], MdRun { text: "code".into(), code: true, ..MdRun::default() });
        assert_eq!(runs[9], MdRun { text: "link".into(), link: Some("https://example.com".into()), ..MdRun::default() });
        let MdBlock::List { ordered: true, start: 1, items } = &blocks[2] else { panic!("{:?}", blocks[2]) };
        assert_eq!(items.len(), 2);
        assert!(matches!(items[1].blocks[1], MdBlock::List { ordered: false, .. }), "a nested list stays inside its item");
        let MdBlock::List { ordered: false, items, .. } = &blocks[3] else { panic!("{:?}", blocks[3]) };
        assert_eq!(items.iter().map(|i| i.checked).collect::<Vec<_>>(), [Some(true), Some(false)]);
        let MdBlock::Quote { blocks: quoted } = &blocks[4] else { panic!("{:?}", blocks[4]) };
        assert!(matches!(quoted[1], MdBlock::Quote { .. }));
        assert_eq!(
            blocks[5],
            MdBlock::Table {
                aligns: vec![Some(MdAlign::Left), Some(MdAlign::Right), Some(MdAlign::Center)],
                header: row(&["Name", "Qty", "Note"]),
                rows: vec![row(&["a", "1", "x"]), row(&["b", "2", ""])],
            }
        );
        assert_eq!(blocks[6], MdBlock::Rule);
        assert_eq!(blocks[7], MdBlock::Code { language: Some("rust".into()), text: "fn main() {}".into() });
    }

    #[test]
    fn an_ordered_list_keeps_its_start_number() {
        let blocks = parse_markdown("3. c\n4. d".to_owned());
        assert!(matches!(&blocks[0], MdBlock::List { ordered: true, start: 3, items } if items.len() == 2));
    }

    #[test]
    fn a_fence_still_streaming_is_code_to_the_end() {
        assert_eq!(parse_markdown("Look:\n```\nlet x = 1\nlet y".to_owned()), [paragraph("Look:"), MdBlock::Code { language: None, text: "let x = 1\nlet y".into() }]);
    }

    #[test]
    fn a_table_without_its_delimiter_row_is_a_paragraph_and_a_cut_row_is_padded() {
        assert!(matches!(parse_markdown("| a | b |".to_owned())[0], MdBlock::Paragraph { .. }));
        let blocks = parse_markdown("| a | b |\n|---|---|\n| 1".to_owned());
        let MdBlock::Table { rows, aligns, .. } = &blocks[0] else { panic!("{blocks:?}") };
        assert_eq!(aligns, &[None, None]);
        assert_eq!(rows[0], row(&["1", ""]));
    }

    #[test]
    fn images_become_links_and_hard_breaks_stay_as_newlines() {
        let blocks = parse_markdown("![diagram](https://x.test/a.png)\n\nline one  \nline two".to_owned());
        let MdBlock::Paragraph { runs } = &blocks[0] else { panic!() };
        assert_eq!(runs, &[MdRun { text: "diagram".into(), link: Some("https://x.test/a.png".into()), ..MdRun::default() }]);
        assert_eq!(blocks[1], paragraph("line one\nline two"));
    }

    #[test]
    fn a_reference_link_takes_its_definition_url() {
        let blocks = parse_markdown("see [docs][d]\n\n[d]: https://example.com/docs".to_owned());
        let MdBlock::Paragraph { runs } = &blocks[0] else { panic!() };
        assert_eq!(runs[1].link.as_deref(), Some("https://example.com/docs"));
        assert_eq!(blocks.len(), 1);
    }

    /// Each text through the call Swift makes, on the stack of an iPhone's main thread. It runs in a child process, so a text that ends the
    /// process fails this test alone and by name.
    #[test]
    fn nested_and_large_texts_parse_on_the_main_threads_stack() {
        const CHILD: &str = "KTRLR_TEST_NESTED_MARKDOWN";
        if std::env::var_os(CHILD).is_some() {
            for bytes in [4 * 1024, 32 * 1024, 1024 * 1024] {
                for (kind, source) in depth_sources::sources(bytes) {
                    println!("{kind}, {bytes} bytes");
                    let call = move || {
                        let blocks = parse_markdown(source);
                        assert!(draws_well(&blocks, MAX_LEVELS, &mut 0), "past what the phone draws well");
                        <Vec<MdBlock> as uniffi::Lower<crate::UniFfiTag>>::lower_into_rust_buffer(blocks).destroy();
                    };
                    let (done, ended) = std::sync::mpsc::channel();
                    let thread = std::thread::Builder::new().stack_size(1024 * 1024).spawn(move || {
                        call();
                        done.send(()).unwrap();
                    });
                    ended.recv_timeout(std::time::Duration::from_secs(30)).unwrap_or_else(|error| panic!("{kind}, {bytes} bytes: {error}"));
                    thread.unwrap().join().unwrap();
                }
            }
            println!("all done");
            return;
        }
        let test = "markdown::tests::nested_and_large_texts_parse_on_the_main_threads_stack";
        let child = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", test, "--nocapture"]).env(CHILD, "1").output().unwrap();
        let text = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success() && text.contains("all done"), "{}: {text}{}", child.status, String::from_utf8_lossy(&child.stderr));
    }

    #[test]
    fn a_text_past_a_limit_is_shown_as_it_is() {
        let lists = |levels: usize| (0..levels).map(|level| format!("{}- **a**\n", "  ".repeat(level))).collect::<String>();
        let table = |rows: usize| format!("|a|b|\n|-|-|\n{}", "|**x**|y|\n".repeat(rows));
        let code = |bytes: usize| format!("```\n{}\n```", "x".repeat(bytes));
        let limits = [
            ("levels", lists(MAX_LEVELS), lists(MAX_LEVELS + 1)),
            ("quotes", "> ".repeat(MAX_LEVELS) + "**a**", "> ".repeat(MAX_LEVELS + 1) + "**a**"),
            ("items", "- **a**\n".repeat(MAX_PARTS / 2 - 1), "- **a**\n".repeat(MAX_PARTS / 2)),
            ("blocks", "**a**\n\n".repeat(MAX_PARTS), "**a**\n\n".repeat(MAX_PARTS + 1)),
            ("cells", table(MAX_PARTS / 2 - 2), table(MAX_PARTS / 2)),
            ("lines", "**a**\n".repeat(MAX_PARTS / BREAK_PARTS), "**a**\n".repeat(MAX_PARTS / BREAK_PARTS + 2)),
            ("runs", ("`a` b ".repeat(1000) + "\n\n").repeat(MAX_RUNS / 2000), ("`a` b ".repeat(1000) + "\n\n").repeat(MAX_RUNS / 2000 + 1)),
            ("a paragraph", format!("**{}**", "a".repeat(MAX_PARAGRAPH)), format!("**{}**", "a".repeat(MAX_PARAGRAPH + 1))),
            ("all of it", code(MAX_FORMATTED - 8), code(MAX_FORMATTED)),
        ];
        for (kind, within, past) in limits {
            assert!(!matches!(parse_markdown(within)[0], MdBlock::Plain { .. }), "{kind}: still formatted");
            assert_eq!(parse_markdown(past.clone()), [MdBlock::Plain { text: past }], "{kind}");
        }
    }

    /// The blocks of these are far larger than the text: they must not be built first and refused after.
    #[test]
    fn a_text_whose_blocks_would_be_far_larger_is_shown_as_it_is() {
        let short_rows = format!("{}\n{}\n{}", "a|".repeat(4000), "-|".repeat(4000), "x\n".repeat(5000));
        let one_target = format!("{}\n\n[a]: http://x/{}", "[a] ".repeat(7000), "u".repeat(32 * 1024));
        let one_link = format!("[{}](http://x/{})", "*a* b ".repeat(200), "u".repeat(32 * 1024));
        for text in [short_rows, one_target, one_link] {
            let root = markdown::to_mdast(&text, &ParseOptions::gfm()).unwrap();
            let mut definitions = HashMap::new();
            collect_definitions(&root, &mut definitions);
            let cx = Cx { definitions, cells: Cell::new(0), link_bytes: Cell::new(0), runs: Cell::new(0) };
            let mut buffer = Vec::new();
            <Vec<MdBlock> as uniffi::Lower<crate::UniFfiTag>>::write(blocks(&cx, root.children().unwrap()), &mut buffer);
            assert!(buffer.len() < 2 * MAX_LINKS, "{} bytes", buffer.len());
            assert_eq!(parse_markdown(text.clone()), [MdBlock::Plain { text }]);
        }
    }

    #[test]
    fn a_text_the_parser_is_slow_on_or_panics_on_is_shown_as_it_is() {
        for text in ["a ".to_owned() + &"|".repeat(20_000), "a\n===\n---\nb\n===".to_owned()] {
            assert_eq!(parse_markdown(text.clone()), [MdBlock::Plain { text }]);
        }
    }

    #[test]
    fn every_line_end_that_the_phone_draws_counts() {
        for end in ["\n", "\r", "\r\n", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}"] {
            let page = plain_page(format!("a{end}").repeat(30), 10);
            assert_eq!((page.pieces.concat().trim_end(), page.hidden_lines), (format!("a{end}").repeat(10).trim_end(), 20), "{end:?}");
            let pieces = plain_page(format!("a{end}").repeat(3000), 3000).pieces;
            assert!(pieces.len() > 1 && pieces.iter().all(|piece| !piece.ends_with('\r')), "{end:?}: no empty line where two pieces meet");
        }
    }

    #[test]
    fn a_plain_text_comes_a_page_at_a_time_and_says_what_is_left() {
        let page = |text: &str, lines| plain_page(text.to_owned(), lines);
        assert_eq!(page("  a\nb", 2), PlainPage { pieces: vec!["  a\nb".into()], hidden_lines: 0 });
        assert_eq!(page("a\nb\nc\n", 2).hidden_lines, 1);
        let line = "\u{20ac}".repeat(10 * LONG_LINE);
        let cut = page(&line, 5);
        assert!(line.starts_with(&cut.pieces.concat()) && cut.hidden_lines == 1, "a long line is cut between two characters");
        assert_eq!(page(&line, 100).pieces.concat(), line);
    }

    #[test]
    fn plain_text_and_empty_text_survive() {
        assert_eq!(parse_markdown("#hashtag\n2024 was a year".to_owned()), [paragraph("#hashtag\n2024 was a year")]);
        assert!(parse_markdown(String::new()).is_empty());
    }
}
