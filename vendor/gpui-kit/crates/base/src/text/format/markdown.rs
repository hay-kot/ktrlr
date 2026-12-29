use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    sync::Arc,
};

use gpui::SharedString;
use markdown::{
    ParseOptions,
    mdast::{self, Node},
    unist::Point,
};

use super::markdown_limits::{self, MarkdownBudget};
use crate::text::{
    document::ParsedDocument,
    markdown_ext::MarkdownParseContext,
    node::{
        self, BlockNode, CodeBlock, ImageNode, InlineNode, LinkMark, NodeContext, Paragraph,
        SourceSegment, Span, Table, TableRow, TextMark,
    },
};

/// Run the `markdown` parser on a source within `budget`, catching a panic
/// inside it.
///
/// `markdown` 1.0.0 panics on some inputs (wooorm/markdown-rs#275), and the
/// text being parsed often comes from outside the app, so the panic must not
/// take the app down. Nothing the parser holds outlives the call. Returns
/// `None` when the parser panicked, and when the source or its tree is past
/// what the reader takes on (`markdown_limits`).
fn to_mdast(
    source: &str,
    options: &ParseOptions,
    budget: MarkdownBudget,
) -> Option<Result<Node, SharedString>> {
    if !markdown_limits::within_budget(source, budget) {
        return None;
    }
    let parse = |options: &ParseOptions| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            markdown::to_mdast(source, options).map_err(|e| e.to_string())
        }))
        .ok()
    };
    let root = if markdown_limits::fits_any_stack(source) {
        parse(options)
    } else {
        // The options hold functions that can't cross threads. None are set here.
        let constructs = options.constructs.clone();
        let single_tilde = options.gfm_strikethrough_single_tilde;
        let single_dollar = options.math_text_single_dollar;
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(PARSER_STACK)
                .spawn_scoped(scope, move || {
                    parse(&ParseOptions {
                        constructs,
                        gfm_strikethrough_single_tilde: single_tilde,
                        math_text_single_dollar: single_dollar,
                        ..ParseOptions::default()
                    })
                })
                .ok()?
                .join()
                .ok()?
        })
    };
    match root? {
        Ok(root) => within_depth(root).map(Ok),
        Err(e) => Some(Err(SharedString::from(e))),
    }
}

/// HERDR (B44): the parser reads the text of a link or image label by
/// recursion before anyone can see how deep it nests. The budget keeps that to
/// some ten thousand levels. A system commits only what is used of it.
const PARSER_STACK: usize = 64 * 1024 * 1024;

fn within_depth(root: Node) -> Option<Node> {
    if markdown_limits::too_deep(&root) {
        markdown_limits::dismantle(root);
        return None;
    }
    Some(root)
}

/// HERDR (B44): the tree the reader draws `source` from, for a caller that
/// reads it too. `None` when the reader would show the source as plain text.
pub fn markdown_tree(source: &str, options: &ParseOptions, budget: MarkdownBudget) -> Option<Node> {
    to_mdast(source, options, budget)?.ok()
}

/// A tree that shows `source` as plain text, keeping its line breaks, for a
/// source the parser can't handle. Fenced code that opens the source, and an
/// empty fence that ends it, stay code: a host puts its own blocks there.
fn plain_text_root(source: &str) -> Node {
    let head = leading_fence(source);
    let tail = trailing_empty_fence(&source[head..]).map_or(source.len(), |at| head + at);
    let mut children = Vec::new();
    let mut lines = LineCount::default();
    if head > 0 {
        children.push(fence_node(source, 0..head, &mut lines));
    }
    for (offset, piece) in markdown_limits::plain_pieces(&source[head..tail]) {
        let start = head + offset;
        if !piece.trim().is_empty() {
            children.push(plain_paragraph(source, start..start + piece.len(), &mut lines));
        }
    }
    if tail < source.len() {
        children.push(fence_node(source, tail..source.len(), &mut lines));
    }
    Node::Root(mdast::Root {
        children,
        position: Some(markdown::unist::Position::new(1, 1, 0, 1, 1, source.len())),
    })
}

/// The line numbers of offsets asked for in ascending order.
#[derive(Default)]
struct LineCount {
    offset: usize,
    newlines: usize,
    column: usize,
}

impl LineCount {
    fn position(&mut self, source: &str, range: Range<usize>) -> markdown::unist::Position {
        let (start, start_column) = self.at(source, range.start);
        let (end, end_column) = self.at(source, range.end);
        markdown::unist::Position::new(
            start,
            start_column,
            range.start,
            end,
            end_column,
            range.end,
        )
    }

    fn at(&mut self, source: &str, offset: usize) -> (usize, usize) {
        let passed = &source[self.offset..offset];
        self.offset = offset;
        self.newlines += passed.matches('\n').count();
        match passed.rfind('\n') {
            Some(at) => self.column = passed[at + 1..].chars().count(),
            None => self.column += passed.chars().count(),
        }
        (self.newlines + 1, self.column + 1)
    }
}

fn plain_paragraph(source: &str, range: Range<usize>, lines: &mut LineCount) -> Node {
    let mut children = Vec::new();
    let mut offset = range.start;
    for (index, line) in source[range.clone()].split('\n').enumerate() {
        if index > 0 {
            children.push(Node::Break(mdast::Break {
                position: Some(lines.position(source, offset - 1..offset)),
            }));
        }
        let end = offset + line.len();
        if !line.is_empty() {
            children.push(Node::Text(mdast::Text {
                value: line.to_string(),
                position: Some(lines.position(source, offset..end)),
            }));
        }
        offset = end + 1;
    }
    let position = match (
        children.first().and_then(|node| node.position()),
        children.last().and_then(|node| node.position()),
    ) {
        (Some(first), Some(last)) => Some(markdown::unist::Position {
            start: first.start.clone(),
            end: last.end.clone(),
        }),
        _ => None,
    };
    Node::Paragraph(mdast::Paragraph { children, position })
}

/// The length of the fenced code `source` opens with, 0 when there is none.
fn leading_fence(source: &str) -> usize {
    let ticks = source.len() - source.trim_start_matches('`').len();
    if ticks < 3 {
        return 0;
    }
    let mut end = 0;
    for (index, line) in source.split_inclusive('\n').enumerate() {
        end += line.len();
        let line = line.trim();
        if index > 0 && line.len() >= ticks && line.bytes().all(|byte| byte == b'`') {
            return end;
        }
    }
    0
}

/// Where an empty fence with a language that ends `source` starts.
fn trailing_empty_fence(source: &str) -> Option<usize> {
    let body = source.trim_end().strip_suffix("\n```")?;
    let start = body.rfind('\n').map_or(0, |at| at + 1);
    let lang = body[start..].strip_prefix("```")?;
    (!lang.is_empty() && !lang.contains(['`', ' '])).then_some(start)
}

fn fence_node(source: &str, range: Range<usize>, lines: &mut LineCount) -> Node {
    let fence = source[range.clone()].trim_end();
    let (open, rest) = fence.split_once('\n').unwrap_or((fence, ""));
    let info = open.trim_start_matches('`').trim();
    let (lang, meta) = info.split_once(' ').unwrap_or((info, ""));
    let end = range.start + fence.len();
    Node::Code(mdast::Code {
        value: rest.rsplit_once('\n').map_or("", |(value, _)| value).to_string(),
        lang: (!lang.is_empty()).then(|| lang.to_string()),
        meta: (!meta.is_empty()).then(|| meta.to_string()),
        position: Some(lines.position(source, range.start..end)),
    })
}

/// Parse Markdown into a tree of nodes.
pub(crate) fn parse(source: &str, cx: &mut NodeContext) -> Result<ParsedDocument, SharedString> {
    // HERDR (B45): a memo holds values of one parse only.
    cx.parse_memo = Default::default();
    let options = cx.markdown_extensions.parse_options();
    let mut root = match to_mdast(source, &options, MarkdownBudget::BACKGROUND) {
        Some(result) => result?,
        None => {
            cx.shows_plain_text = true;
            return Ok(ast_to_document(source, plain_text_root(source), cx));
        }
    };
    let mut prose = options;
    prose.constructs.math_text = false;
    prose.constructs.math_flow = false;
    flatten_unclaimed_math(&mut root, source, &prose, cx);
    let root = within_depth(root).unwrap_or_else(|| {
        cx.shows_plain_text = true;
        plain_text_root(source)
    });
    Ok(ast_to_document(source, root, cx))
}

/// Math parsing is on by default, so prose that merely contains two dollar
/// signs ("$5 and $10") parses as an inline math node. When no plugin claims
/// such a node, the text between the dollars must stay ordinary Markdown:
/// emphasis, inline HTML and links inside it render as they would anywhere
/// else, and inline HTML tags may pair with tags outside the span. Re-parse
/// the node's source without the math constructs and, when it holds any
/// markup, splice the result into its parent with positions shifted back into
/// the document. Plain prose keeps the literal node, whose atomic source
/// mapping the selection tests rely on.
fn flatten_unclaimed_math(node: &mut Node, source: &str, options: &ParseOptions, cx: &NodeContext) {
    let Some(children) = node.children_mut() else {
        return;
    };
    let mut ix = 0;
    while ix < children.len() {
        let prose = match &children[ix] {
            Node::InlineMath(_) => {
                let parse_cx = MarkdownParseContext::new(source, cx.offset, &cx.parse_memo);
                if cx
                    .markdown_extensions
                    .parse_inline(&children[ix], &parse_cx)
                    .is_some()
                {
                    None
                } else {
                    reparse_as_prose(&children[ix], source, options)
                }
            }
            _ => None,
        };
        if let Some(prose) = prose {
            let count = prose.len();
            children.splice(ix..=ix, prose);
            ix += count;
            continue;
        }
        flatten_unclaimed_math(&mut children[ix], source, options, cx);
        ix += 1;
    }
}

fn reparse_as_prose(node: &Node, source: &str, options: &ParseOptions) -> Option<Vec<Node>> {
    let position = node.position()?.clone();
    let literal = source.get(position.start.offset..position.end.offset)?;
    if !may_hold_inline_markup(literal) {
        return None;
    }
    let Some(Ok(Node::Root(mut root))) = to_mdast(literal, options, MarkdownBudget::BACKGROUND)
    else {
        return None;
    };
    let [Node::Paragraph(paragraph)] = root.children.as_mut_slice() else {
        return None;
    };
    if paragraph
        .children
        .iter()
        .all(|child| matches!(child, Node::Text(_)))
    {
        return None;
    }
    let mut children = std::mem::take(&mut paragraph.children);
    for child in &mut children {
        shift_positions(child, &position.start);
    }
    Some(children)
}

/// A cheap gate before re-parsing: every inline construct starts with one of
/// these bytes (tags, emphasis, code, links, images, escapes, entities,
/// strikethrough) or is a GFM autolink literal.
fn may_hold_inline_markup(literal: &str) -> bool {
    literal.bytes().any(|byte| {
        matches!(
            byte,
            b'<' | b'*' | b'_' | b'[' | b'`' | b'~' | b'\\' | b'!' | b'&'
        )
    }) || literal.contains("://")
        || literal.contains("www.")
}

fn shift_positions(node: &mut Node, origin: &Point) {
    if let Some(position) = node.position_mut() {
        for point in [&mut position.start, &mut position.end] {
            let first_line = point.line == 1;
            point.offset += origin.offset;
            point.line += origin.line - 1;
            if first_line {
                point.column += origin.column - 1;
            }
        }
    }
    if let Some(children) = node.children_mut() {
        for child in children {
            shift_positions(child, origin);
        }
    }
}

enum InlineGroup<'a> {
    Node(&'a Node),
    Marked(TextMark, &'a [Node]),
}

/// CommonMark hands each raw inline tag over as its own `Html` node, so
/// `<strong>x</strong>` arrives as three siblings and the tags alone carry no
/// text. Pair the formatting tags this renderer knows with their closing tag
/// among the siblings and treat what lies between as a marked run, the same
/// way `**x**` is handled.
fn inline_groups(children: &[Node], render_html: bool) -> Vec<InlineGroup<'_>> {
    let mut groups = Vec::with_capacity(children.len());
    let closes = if render_html {
        matching_close_tags(children)
    } else {
        Vec::new()
    };
    let mut ix = 0;
    while ix < children.len() {
        // HERDR: do not pair inline HTML tags when raw HTML rendering is disabled.
        if render_html
            && let Some((false, name, attrs)) = inline_html_tag(&children[ix])
            && let Some(mark) = inline_html_mark(&name, attrs)
            && let Some(close) = closes[ix]
        {
            groups.push(InlineGroup::Marked(mark, &children[ix + 1..close]));
            ix = close + 1;
            continue;
        }
        groups.push(InlineGroup::Node(&children[ix]));
        ix += 1;
    }
    groups
}

fn inline_html_tag(node: &Node) -> Option<(bool, String, &str)> {
    let Node::Html(html) = node else {
        return None;
    };
    let inner = html.value.trim().strip_prefix('<')?.strip_suffix('>')?;
    if inner.ends_with('/') {
        return None;
    }
    let (closing, rest) = match inner.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, inner),
    };
    let name_len = rest.chars().take_while(char::is_ascii_alphanumeric).count();
    let name = rest[..name_len].to_ascii_lowercase();
    let attrs = rest[name_len..].trim();
    (!name.is_empty()).then_some((closing, name, attrs))
}

fn inline_html_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = attrs;
    while !rest.is_empty() {
        rest = rest.trim_start();
        let key_len = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '=' | '/' | '>'))
            .unwrap_or(rest.len());
        if key_len == 0 {
            break;
        }
        let key = &rest[..key_len];
        rest = rest[key_len..].trim_start();
        let value = if let Some(after_eq) = rest.strip_prefix('=') {
            rest = after_eq.trim_start();
            if let Some(quote) = rest
                .as_bytes()
                .first()
                .copied()
                .filter(|b| *b == b'"' || *b == b'\'')
            {
                rest = &rest[1..];
                let end = rest.find(quote as char)?;
                let value = &rest[..end];
                rest = &rest[end + 1..];
                value
            } else {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                let value = &rest[..end];
                rest = &rest[end..];
                value
            }
        } else {
            ""
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(value);
        }
    }
    None
}

fn inline_html_mark(name: &str, attrs: &str) -> Option<TextMark> {
    Some(match name {
        "strong" | "b" => TextMark::default().bold(),
        "em" | "i" => TextMark::default().italic(),
        "u" => TextMark::default().underline(),
        "s" | "del" | "strike" => TextMark::default().strikethrough(),
        // HERDR (B37): GitHub draws inline `<code>` and `<kbd>` as code.
        "code" | "kbd" => TextMark::default().code(),
        "mark" => {
            let color = super::html::mark_color_from_values(
                inline_html_attr(attrs, "color"),
                inline_html_attr(attrs, "style"),
            )
            .unwrap_or_else(super::html::default_mark_color);
            TextMark::default().highlight(color)
        }
        _ => return None,
    })
}

/// For each child that opens an inline HTML tag, the child that closes it.
fn matching_close_tags(children: &[Node]) -> Vec<Option<usize>> {
    let mut closes = vec![None; children.len()];
    let mut open: HashMap<String, Vec<usize>> = HashMap::new();
    for (ix, child) in children.iter().enumerate() {
        match inline_html_tag(child) {
            Some((false, name, _)) => open.entry(name).or_default().push(ix),
            Some((true, name, _)) => {
                if let Some(start) = open.get_mut(&name).and_then(Vec::pop) {
                    closes[start] = Some(ix);
                }
            }
            None => {}
        }
    }
    closes
}

/// Whether inline HTML tags still pair into marks at this depth.
fn pairs_inline_html(cx: &NodeContext) -> bool {
    cx.markdown_extensions.renders_raw_html()
        && cx.inline_html_depth < markdown_limits::MAX_INLINE_HTML_DEPTH
}

fn parse_inline_children(
    source: &str,
    paragraph: &mut Paragraph,
    children: &[Node],
    cx: &mut NodeContext,
) -> String {
    // HERDR: keep markdown whitespace unfolded (matching 1ccf011) instead of
    // running upstream #3949/#3962 inline-boundary whitespace trimming.
    let mut text = String::new();
    for group in inline_groups(children, pairs_inline_html(cx)) {
        match group {
            InlineGroup::Node(child) => {
                text.push_str(&parse_paragraph(source, paragraph, child, cx));
            }
            InlineGroup::Marked(mark, nodes) => {
                cx.inline_html_depth += 1;
                text.push_str(&merge_children_with_mark(
                    source, paragraph, nodes, mark, cx,
                ));
                cx.inline_html_depth -= 1;
            }
        }
    }
    text
}

/// Drops a text node's leading white space when the previous rendered
/// character is white space or a line break, so a run folded inside its node
/// stays one space across a dropped HTML comment, and nothing follows a
/// `<br>` or a hard break indented by the space the line ending became
/// (#3710). Returns the paragraph's rendered text.
///
/// The source mapping shifts with the trim: the removed white space's
/// segments and marks drop or shrink with it, so selection and copy still
/// land on the source the surviving characters were drawn from.
#[allow(dead_code)]
fn normalize_inline_boundaries(paragraph: &mut Paragraph) -> String {
    let mut at_line_start = true;
    let mut previous_white_space = false;
    let mut text = String::new();

    for node in &mut paragraph.children {
        if node.custom.is_some() || node.image.is_some() {
            // Unknown rendered width: keep the white space around it.
            at_line_start = false;
            previous_white_space = false;
            continue;
        }
        if node.text == "\n" && node.marks.is_empty() {
            // A rendered line break, from `<br>` or a hard break. White
            // space held before it is trailing and goes with the line.
            at_line_start = true;
            previous_white_space = false;
            text.push('\n');
            continue;
        }
        let leading = node.text.len() - node.text.trim_start_matches([' ', '\t']).len();
        // Inline code keeps its white space, so the fold stops where a code
        // mark begins: `` x `  y` `` keeps the span's leading spaces even
        // though the run before it ends with one (#3710 review).
        let code_start = node
            .marks
            .iter()
            .filter(|(range, mark)| mark.code && range.end > 0)
            .map(|(range, _)| range.start)
            .min();
        let leading = leading.min(code_start.unwrap_or(leading));
        if leading > 0 && (at_line_start || previous_white_space) {
            trim_leading_white_space(node, leading);
        }
        if node.text.is_empty() {
            continue;
        }
        at_line_start = false;
        previous_white_space = node.text.ends_with([' ', '\t']);
        text.push_str(&node.text);
    }

    paragraph
        .children
        .retain(|node| node.custom.is_some() || node.image.is_some() || !node.text.is_empty());
    text
}

/// Removes the first `count` bytes of white space from the node's text,
/// shifting its marks and source segments over the removed range.
#[allow(dead_code)]
fn trim_leading_white_space(node: &mut InlineNode, count: usize) {
    let old_text = std::mem::take(&mut node.text);
    node.text = old_text[count..].into();

    for (range, _) in &mut node.marks {
        let start = range.start.saturating_sub(count).min(node.text.len());
        let end = range.end.saturating_sub(count).min(node.text.len());
        *range = start..end.max(start);
    }
    node.marks.retain(|(range, _)| range.start < range.end);

    for segment in &mut node.source_segments {
        if segment.rendered.end <= count {
            // Wholly inside the dropped white space.
            segment.rendered = 0..0;
            continue;
        }
        let rendered_end = segment.rendered.end - count;
        if segment.rendered.start >= count {
            // Wholly after it: the source stays, the bytes shift.
            segment.rendered = (segment.rendered.start - count)..rendered_end;
        } else if segment.linear {
            // Straddling the cut. Linear segments map byte for byte, so the
            // dropped bytes also drop from the source; a merged run keeps
            // drawing the survivors from the bytes they came from.
            segment.source.start += count;
            segment.rendered = 0..rendered_end;
        } else {
            // A non-linear segment straddling the cut has no exact mapping
            // for its survivors; drop it rather than guess.
            segment.rendered = 0..0;
        }
    }
    node.source_segments.retain(|segment| {
        segment.rendered.start < segment.rendered.end && segment.source.start < segment.source.end
    });
}

/// Folds each run of spaces and tabs in drawn text to a single space, the
/// way `white-space: normal` renders it (#3710). Line endings have already
/// become spaces here; white space inside inline code never reaches this
/// path, and runs at a line break are dropped by
/// `normalize_inline_boundaries`.
#[allow(dead_code)]
fn collapse_white_space(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    let mut in_white_space = false;
    for ch in text.chars() {
        if matches!(ch, ' ' | '\t') {
            if !in_white_space {
                collapsed.push(' ');
                in_white_space = true;
            }
        } else {
            collapsed.push(ch);
            in_white_space = false;
        }
    }
    collapsed
}

fn parse_table_row(source: &str, table: &mut Table, node: &mdast::TableRow, cx: &mut NodeContext) {
    let mut row = TableRow::default();
    node.children.iter().for_each(|c| {
        match c {
            Node::TableCell(cell) => {
                parse_table_cell(source, &mut row, cell, cx);
            }
            _ => {}
        };
    });
    // GFM fixes the column count with the header/delimiter. Leave missing
    // cells implicit; the renderer places them on the shared column grid.
    row.children.truncate(table.column_aligns.len());
    table.children.push(row);
}

fn parse_table_cell(
    source: &str,
    row: &mut node::TableRow,
    node: &mdast::TableCell,
    cx: &mut NodeContext,
) {
    let mut paragraph = Paragraph::default();
    parse_inline_children(source, &mut paragraph, &node.children, cx);
    let table_cell = node::TableCell {
        children: paragraph,
        ..Default::default()
    };
    row.children.push(table_cell);
}

/// Push a text run with its existing `marks` plus `new_mark` across the full
/// run.
///
/// If the last mark already covers the full run, merge into it. Otherwise add a
/// new full-run mark. Empty runs are skipped so callers can flush freely.
fn push_merged(
    paragraph: &mut Paragraph,
    text: String,
    marks: Vec<(Range<usize>, TextMark)>,
    source_segments: Vec<SourceSegment>,
    new_mark: TextMark,
) {
    if text.is_empty() {
        return;
    }

    let mut node = InlineNode::new(text)
        .marks(marks)
        .source_segments(source_segments);
    let len = node.text.len();
    if let Some(last) = node.marks.last_mut()
        && last.0.start == 0
        && last.0.end == len
    {
        last.1.merge(new_mark);
    } else {
        node.marks.push((0..len, new_mark));
    }
    paragraph.push(node);
}

/// Parse `children` and apply `mark` across each emitted text run.
///
/// Nested child marks are kept and shifted to match the combined text for the
/// current run, which lets nested emphasis like `**_x_**` render as both bold
/// and italic. Inline images split the run and are emitted as sibling image
/// nodes. The return value is the plain text from all children, for callers that
/// need to pass text back to their parent node.
fn merge_children_with_mark(
    source: &str,
    paragraph: &mut Paragraph,
    children: &[mdast::Node],
    mark: TextMark,
    cx: &mut NodeContext,
) -> String {
    let mut text = String::new();
    let mut merged_text = String::new();
    let mut merged_marks = Vec::new();
    let mut merged_source_segments = Vec::new();

    for group in inline_groups(children, pairs_inline_html(cx)) {
        let mut child_paragraph = Paragraph::default();
        let child_text = match group {
            InlineGroup::Node(child) => parse_paragraph(source, &mut child_paragraph, child, cx),
            InlineGroup::Marked(child_mark, nodes) => {
                cx.inline_html_depth += 1;
                let text =
                    merge_children_with_mark(source, &mut child_paragraph, nodes, child_mark, cx);
                cx.inline_html_depth -= 1;
                text
            }
        };
        text.push_str(&child_text);

        for mut node in child_paragraph.children {
            if node.custom.is_some() {
                push_merged(
                    paragraph,
                    std::mem::take(&mut merged_text),
                    std::mem::take(&mut merged_marks),
                    std::mem::take(&mut merged_source_segments),
                    mark.clone(),
                );
                if let Some((_, existing)) = node.marks.first_mut() {
                    existing.merge(mark.clone());
                } else {
                    node.marks.push((0..node.text.len(), mark.clone()));
                }
                paragraph.push(node);
                continue;
            }
            let merged_offset = merged_text.len();
            merged_text.push_str(&node.text);
            merged_source_segments.extend(node.source_segments.drain(..).map(|mut segment| {
                segment.rendered.start += merged_offset;
                segment.rendered.end += merged_offset;
                segment
            }));

            for (range, child_mark) in node.marks {
                merged_marks.push((
                    range.start + merged_offset..range.end + merged_offset,
                    child_mark,
                ));
            }

            if let Some(mut image) = node.image {
                if let Some(link_mark) = mark.link.clone() {
                    image.link = Some(link_mark);
                }

                // GPUI InteractiveText does not support inline images, so
                // flush the accumulated text run and emit the image as its
                // own sibling InlineNode.
                push_merged(
                    paragraph,
                    std::mem::take(&mut merged_text),
                    std::mem::take(&mut merged_marks),
                    std::mem::take(&mut merged_source_segments),
                    mark.clone(),
                );
                paragraph.push(InlineNode::image(image));
            }
        }
    }

    push_merged(
        paragraph,
        merged_text,
        merged_marks,
        merged_source_segments,
        mark,
    );
    text
}

fn source_segments(
    source: &str,
    rendered: &str,
    span: Option<Span>,
    source_offset: usize,
    node: &Node,
) -> Vec<SourceSegment> {
    let Some(span) = span else {
        return Vec::new();
    };
    let local_start = span.start.saturating_sub(source_offset);
    let local_end = span.end.saturating_sub(source_offset);
    let Some(raw) = source.get(local_start..local_end) else {
        return Vec::new();
    };

    // HERDR: literal HTML nodes are not entity- or escape-decoded.
    let decode_markdown = !matches!(node, Node::Html(_));
    let mut segments =
        aligned_source_segments(raw, rendered, span.start, decode_markdown, decode_markdown);

    // The text node of an escaped character starts after its backslash. The
    // backslash and the character map as a whole; the rest of the run stays
    // linear.
    if matches!(node, Node::Text(_))
        && let Some(previous) = local_start.checked_sub(1)
        && source.as_bytes().get(previous) == Some(&b'\\')
        && let Some(first) = segments.first_mut()
    {
        let first_char_len = rendered[first.rendered.start..]
            .chars()
            .next()
            .map_or(0, char::len_utf8);
        if first.linear && first.rendered.len() > first_char_len {
            let rest = SourceSegment {
                rendered: first.rendered.start + first_char_len..first.rendered.end,
                source: first.source.start + first_char_len..first.source.end,
                linear: true,
            };
            first.rendered.end = rest.rendered.start;
            first.source.end = rest.source.start;
            segments.insert(1, rest);
        }
        let first = &mut segments[0];
        first.source.start -= 1;
        first.linear = false;
    }
    segments
}

fn aligned_source_segments(
    raw: &str,
    rendered: &str,
    source_offset: usize,
    decode_entities: bool,
    decode_escapes: bool,
) -> Vec<SourceSegment> {
    let mut segments = Vec::new();
    let mut raw_cursor = 0;
    let mut rendered_start = 0;
    let mut whitespace_end = 0;
    let mut source_positions = None;
    let mut entity_cursor = None;
    let mut entity = None;
    // Only the final LF may absorb source-only text before it. Find the
    // preceding line boundary once instead of recounting the suffix per LF.
    let final_line_start = raw
        .strip_suffix('\n')
        .and_then(|prefix| prefix.rfind('\n'))
        .map_or(0, |newline| newline + 1);

    while rendered_start < rendered.len() {
        if decode_entities && entity_cursor != Some(raw_cursor) {
            entity = decoded_entity(&raw[raw_cursor..]);
            entity_cursor = Some(raw_cursor);
        }
        if let Some((decoded, source_len)) = &entity
            && rendered[rendered_start..].starts_with(decoded.as_str())
        {
            let rendered_end = rendered_start + decoded.len();
            push_source_segment(
                &mut segments,
                SourceSegment {
                    rendered: rendered_start..rendered_end,
                    source: (source_offset + raw_cursor)
                        ..(source_offset + raw_cursor + *source_len),
                    // Even when the decoded characters take as many bytes as the
                    // entity, as `∾̳` and `&acE;` do, they are not one for one.
                    linear: false,
                },
            );
            rendered_start = rendered_end;
            raw_cursor += *source_len;
            continue;
        }

        let rendered_char = rendered[rendered_start..]
            .chars()
            .next()
            .expect("rendered cursor must be on a character boundary");
        let rendered_end = rendered_start + rendered_char.len_utf8();
        let remainder = &raw[raw_cursor..];
        if rendered_char == ' ' && raw_cursor >= whitespace_end {
            // Reuse this boundary while consuming a run of literal spaces.
            // Otherwise a long horizontal-whitespace run also costs O(n^2).
            whitespace_end = raw_cursor
                + remainder
                    .bytes()
                    .position(|byte| !matches!(byte, b' ' | b'\t'))
                    .unwrap_or(remainder.len());
        }
        let (relative_start, source_len) = if rendered_char == ' '
            && matches!(raw.as_bytes().get(whitespace_end), Some(b'\n' | b'\r'))
        {
            let newline_len = if raw[whitespace_end..].starts_with("\r\n") {
                2
            } else {
                1
            };
            (whitespace_end - raw_cursor, newline_len)
        } else if rendered_char == '\n'
            && remainder.ends_with('\n')
            && raw_cursor >= final_line_start
        {
            (0, remainder.len())
        } else if decode_escapes
            && let Some(escaped) = remainder.strip_prefix('\\')
            && escaped.starts_with(rendered_char)
        {
            (0, 1 + rendered_char.len_utf8())
        } else if remainder.starts_with(rendered_char) {
            (0, rendered_char.len_utf8())
        } else if let Some(source_start) =
            source_char_offset(raw, raw_cursor, rendered_char, &mut source_positions)
        {
            (source_start - raw_cursor, rendered_char.len_utf8())
        } else {
            // Decoded entities and other source-only syntax have no exact
            // rendered-byte mapping. Leave a rendered gap for this
            // character, but keep aligning later characters in the node.
            rendered_start = rendered_end;
            continue;
        };
        let source_start = raw_cursor + relative_start;
        let source_end = source_start + source_len;
        push_source_segment(
            &mut segments,
            SourceSegment {
                rendered: rendered_start..rendered_end,
                source: (source_offset + source_start)..(source_offset + source_end),
                linear: source_len == rendered_char.len_utf8(),
            },
        );
        raw_cursor = source_end;
        rendered_start = rendered_end;
    }
    segments
}

fn source_char_offset(
    raw: &str,
    raw_cursor: usize,
    character: char,
    positions: &mut Option<BTreeMap<char, Vec<usize>>>,
) -> Option<usize> {
    if let Some(positions) = positions.as_ref() {
        let offsets = positions.get(&character)?;
        return offsets
            .get(offsets.partition_point(|&offset| offset < raw_cursor))
            .copied();
    }
    if let Some(offset) = raw[raw_cursor..].find(character) {
        return Some(raw_cursor + offset);
    }

    // Successful searches advance raw_cursor, so their scans do not overlap.
    // A missing character does not advance it. Index the remaining source only
    // after the first miss so later gaps cannot repeatedly scan that suffix.
    let mut indexed = BTreeMap::<char, Vec<usize>>::new();
    for (offset, character) in raw[raw_cursor..].char_indices() {
        indexed
            .entry(character)
            .or_default()
            .push(raw_cursor + offset);
    }
    *positions = Some(indexed);
    None
}

/// Pushes `segment`, merging it into the previous one when both are linear and
/// adjacent, so that a merged run still maps byte for byte. Any other segment
/// is kept whole on its own.
fn push_source_segment(segments: &mut Vec<SourceSegment>, segment: SourceSegment) {
    if let Some(previous) = segments.last_mut()
        && previous.linear
        && segment.linear
        && previous.rendered.end == segment.rendered.start
        && previous.source.end == segment.source.start
    {
        previous.rendered.end = segment.rendered.end;
        previous.source.end = segment.source.end;
    } else {
        segments.push(segment);
    }
}

fn decoded_entity(source: &str) -> Option<(String, usize)> {
    let candidate = source.strip_prefix('&')?;
    let candidate_end = candidate
        .bytes()
        .position(|byte| byte == b';' || !(byte.is_ascii_alphanumeric() || byte == b'#'))?;
    if candidate.as_bytes()[candidate_end] != b';' {
        return None;
    }
    let semicolon = candidate_end + 1;
    let name = &source[1..=semicolon];
    let decoded = if let Some(number) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X"))
    {
        char::from_u32(u32::from_str_radix(number.strip_suffix(';')?, 16).ok()?)?.to_string()
    } else if let Some(number) = name.strip_prefix('#') {
        char::from_u32(number.strip_suffix(';')?.parse().ok()?)?.to_string()
    } else {
        let &(first, second) = html5ever::data::NAMED_ENTITIES.get(name)?;
        let mut decoded = char::from_u32(first)?.to_string();
        if second != 0 {
            decoded.push(char::from_u32(second)?);
        }
        decoded
    };
    Some((decoded, semicolon + 1))
}

fn code_source_segments(
    source: &str,
    code: &str,
    span: Option<Span>,
    source_offset: usize,
) -> Vec<SourceSegment> {
    let Some(span) = span else {
        return Vec::new();
    };
    let Some(raw) = source
        .get(span.start.saturating_sub(source_offset)..span.end.saturating_sub(source_offset))
    else {
        return Vec::new();
    };
    let trimmed = raw.trim_start();
    let fence = trimmed
        .chars()
        .next()
        .filter(|character| matches!(character, '`' | '~'))
        .map(|character| {
            let len = trimmed
                .chars()
                .take_while(|candidate| candidate == &character)
                .count();
            (character, len)
        })
        .filter(|(_, len)| *len >= 3);
    let (body_start, body_end) = if let Some((fence, fence_len)) = fence {
        let start = raw.find('\n').map_or(raw.len(), |newline| newline + 1);
        let last_line = raw.rfind('\n').map_or(start, |newline| newline + 1);
        let closing = raw[last_line..].trim();
        let is_closing = closing.chars().count() >= fence_len
            && closing.chars().all(|character| character == fence);
        (start, if is_closing { last_line } else { raw.len() })
    } else {
        (0, raw.len())
    };

    aligned_source_segments(
        &raw[body_start..body_end],
        code,
        span.start + body_start,
        false,
        false,
    )
}

fn mapped_inline(
    source: &str,
    text: impl Into<SharedString>,
    node: &mdast::Node,
    cx: &NodeContext,
) -> InlineNode {
    let text = text.into();
    let span = node.position().map(|position| Span {
        start: cx.offset + position.start.offset,
        end: cx.offset + position.end.offset,
    });
    let segments = source_segments(source, &text, span, cx.offset, node);
    InlineNode::new(text).source_segments(segments)
}

fn append_inline_html_blocks(paragraph: &mut Paragraph, blocks: Vec<BlockNode>) -> Option<String> {
    let mut text = String::new();

    for block in blocks {
        match block {
            BlockNode::Root { children, .. } => {
                text.push_str(&append_inline_html_blocks(paragraph, children)?);
            }
            BlockNode::Paragraph(html_paragraph) => {
                text.push_str(&html_paragraph.text());
                for child in html_paragraph.children {
                    paragraph.push(child);
                }
            }
            BlockNode::Break { .. } => {
                text.push('\n');
                paragraph.push(InlineNode::new("\n"));
            }
            _ => return None,
        }
    }

    Some(text)
}

/// A `[[target]]` or `[[target|label]]` found in a text node's value; every
/// range is in bytes of the value as mdast gave it.
struct Wikilink {
    open: usize,
    close_end: usize,
    target: Range<usize>,
    shown: Range<usize>,
}

fn trimmed_range(base: usize, text: &str) -> Range<usize> {
    let start = base + (text.len() - text.trim_start().len());
    start..start + text.trim().len()
}

fn find_wikilinks(value: &str) -> Vec<Wikilink> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(relative) = value[from..].find("[[") {
        let open = from + relative;
        let inner_start = open + 2;
        let Some(relative_close) = value[inner_start..].find("]]") else {
            break;
        };
        let inner_end = inner_start + relative_close;
        let inner = &value[inner_start..inner_end];
        // Restarting one byte on lets `[[[a]]` find the link at its second `[`.
        if inner.contains(['[', ']', '\n', '\r']) {
            from = open + 1;
            continue;
        }
        let (target_part, label_part) = match inner.split_once('|') {
            Some((target, label)) => (target, Some(label)),
            None => (inner, None),
        };
        let target = trimmed_range(inner_start, target_part);
        if target.is_empty() {
            from = open + 1;
            continue;
        }
        let shown = label_part
            .map(|label| trimmed_range(inner_start + target_part.len() + 1, label))
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| target.clone());
        found.push(Wikilink {
            open,
            close_end: inner_end + 2,
            target,
            shown,
        });
        from = inner_end + 2;
    }
    found
}

fn collapse_line_endings(value: &str) -> String {
    value.replace("\r\n", " ").replace(['\n', '\r'], " ")
}

/// The part of `segments` that lies in `range` of the rendered text, moved so
/// the range starts at zero. Segments that are not linear never straddle
/// `range`: the caller keeps wikilink delimiters out of them.
fn slice_source_segments(segments: &[SourceSegment], range: &Range<usize>) -> Vec<SourceSegment> {
    segments
        .iter()
        .filter_map(|segment| {
            let start = segment.rendered.start.max(range.start);
            let end = segment.rendered.end.min(range.end);
            if start >= end {
                return None;
            }
            let lead = start - segment.rendered.start;
            let source_start = segment.source.start + lead;
            let source = if segment.linear {
                source_start..source_start + (end - start)
            } else {
                segment.source.clone()
            };
            Some(SourceSegment {
                rendered: start - range.start..end - range.start,
                source,
                linear: segment.linear,
            })
        })
        .collect()
}

/// Splits a text node around its wikilinks. The shown text maps to the source
/// bytes it was written with, and the text between links keeps its own exact
/// mapping, so a selection still lands on the right source. `None` when the
/// node has no wikilink, or when a delimiter sits inside an escape or entity
/// that cannot be mapped byte for byte.
fn wikilink_inlines(
    source: &str,
    value: &str,
    collapsed: &str,
    node: &mdast::Node,
    cx: &NodeContext,
) -> Option<Vec<InlineNode>> {
    let links = find_wikilinks(value);
    if links.is_empty() {
        return None;
    }
    let collapsed_at = |at: usize| collapse_line_endings(&value[..at]).len();

    let span = node.position().map(|position| Span {
        start: cx.offset + position.start.offset,
        end: cx.offset + position.end.offset,
    });
    let segments = source_segments(source, collapsed, span, cx.offset, node);

    let mut delimiters = Vec::new();
    let mut pieces: Vec<(Range<usize>, Option<SharedString>)> = Vec::new();
    let mut previous_end = 0;
    for link in &links {
        let open = collapsed_at(link.open);
        let shown = collapsed_at(link.shown.start)..collapsed_at(link.shown.end);
        let close_end = collapsed_at(link.close_end);
        pieces.push((previous_end..open, None));
        pieces.push((
            shown.clone(),
            Some(format!("wiki:{}", &value[link.target.clone()]).into()),
        ));
        delimiters.push(open..shown.start);
        delimiters.push(shown.end..close_end);
        previous_end = close_end;
    }
    pieces.push((previous_end..collapsed.len(), None));

    let delimiter_in_unmappable_segment = segments.iter().any(|segment| {
        !segment.linear
            && delimiters.iter().any(|delimiter| {
                segment.rendered.start < delimiter.end && delimiter.start < segment.rendered.end
            })
    });
    if delimiter_in_unmappable_segment {
        return None;
    }

    Some(
        pieces
            .into_iter()
            .filter(|(range, _)| !range.is_empty())
            .map(|(range, url)| {
                let mut inline = InlineNode::new(collapsed[range.clone()].to_string())
                    .source_segments(slice_source_segments(&segments, &range));
                if let Some(url) = url {
                    let len = inline.text.len();
                    inline = inline.marks(vec![(
                        0..len,
                        TextMark::default().link(LinkMark {
                            url,
                            ..Default::default()
                        }),
                    )]);
                }
                inline
            })
            .collect(),
    )
}

fn parse_paragraph(
    source: &str,
    paragraph: &mut Paragraph,
    node: &mdast::Node,
    cx: &mut NodeContext,
) -> String {
    let span = node.position().map(|pos| Span {
        start: cx.offset + pos.start.offset,
        end: cx.offset + pos.end.offset,
    });
    if let Some(span) = span {
        paragraph.set_span(span);
    }

    let parse_cx = MarkdownParseContext::new(source, cx.offset, &cx.parse_memo);
    if let Some(mut custom) = cx.markdown_extensions.parse_inline(node, &parse_cx) {
        custom.set_span(span);
        let custom = custom.with_inline_source(parse_cx.node_source(node).unwrap_or_default());
        let text = custom.as_text().to_string();
        paragraph.push(InlineNode::custom(custom));
        return text;
    }

    let mut text = String::new();

    match node {
        Node::Paragraph(val) => {
            text.push_str(&parse_inline_children(source, paragraph, &val.children, cx));
        }
        Node::Text(val) => {
            // A CommonMark *soft* break lives inside this value as a plain
            // line ending. The renderer treats a newline in a text run as a
            // line break, so a paragraph hard-wrapped in the source would
            // render one visual line per source line instead of reflowing to
            // the available width. Collapse soft breaks to spaces; *hard*
            // breaks never reach here, they arrive as their own Node::Break.
            //
            // mdast hands the line ending over exactly as the source wrote it,
            // so a CRLF document still carries its carriage return here. Take
            // the CR with the newline: dropping only the newline would strand
            // the CR in the middle of the reflowed line.
            //
            // HERDR (B16): preserve repeated spaces and tabs in Markdown text
            // (matching 1ccf011) instead of collapsing runs or stripping spaces
            // after breaks/comments.
            text = collapse_line_endings(&val.value);
            // HERDR (B35): opt-in wikilinks split this node into text and link runs.
            match cx
                .markdown_extensions
                .parses_wikilinks()
                .then(|| wikilink_inlines(source, &val.value, &text, node, cx))
                .flatten()
            {
                Some(inlines) => {
                    text = inlines.iter().map(|inline| inline.text.as_ref()).collect();
                    for inline in inlines {
                        paragraph.push(inline);
                    }
                }
                None => paragraph.push(mapped_inline(source, text.clone(), node, cx)),
            }
        }
        Node::Emphasis(val) => {
            text = merge_children_with_mark(
                source,
                paragraph,
                &val.children,
                TextMark::default().italic(),
                cx,
            );
        }
        Node::Strong(val) => {
            text = merge_children_with_mark(
                source,
                paragraph,
                &val.children,
                TextMark::default().bold(),
                cx,
            );
        }
        Node::Delete(val) => {
            text = merge_children_with_mark(
                source,
                paragraph,
                &val.children,
                TextMark::default().strikethrough(),
                cx,
            );
        }
        Node::InlineCode(val) => {
            text = val.value.clone();
            let span = node.position().map(|position| Span {
                start: cx.offset + position.start.offset,
                end: cx.offset + position.end.offset,
            });
            paragraph.push(
                InlineNode::new(text.clone())
                    .source_segments(code_source_segments(source, &text, span, cx.offset))
                    .marks(vec![(0..text.len(), TextMark::default().code())]),
            );
        }
        Node::Link(val) => {
            let link_mark = Some(LinkMark {
                url: val.url.clone().into(),
                title: val.title.clone().map(|s| s.into()),
                ..Default::default()
            });

            text = merge_children_with_mark(
                source,
                paragraph,
                &val.children,
                TextMark {
                    link: link_mark,
                    ..Default::default()
                },
                cx,
            );
        }
        Node::Image(raw) => {
            paragraph.push_image(ImageNode {
                url: raw.url.clone().into(),
                title: raw.title.clone().map(|t| t.into()),
                alt: Some(raw.alt.clone().into()),
                span: raw.position.as_ref().map(|position| Span {
                    start: cx.offset + position.start.offset,
                    end: cx.offset + position.end.offset,
                }),
                ..Default::default()
            });
        }
        Node::ImageReference(raw) => {
            if let Some(definition) = cx.link_refs.get(raw.identifier.as_str()) {
                paragraph.push_image(ImageNode {
                    url: definition.url.clone().into(),
                    title: definition.title.clone(),
                    alt: Some(raw.alt.clone().into()),
                    span,
                    ..Default::default()
                });
            }
        }
        Node::Break(_) => {
            // Hard line break (trailing two spaces / backslash). Mirror the
            // inline-HTML <br> path: emit a newline inline node so the break
            // renders instead of silently concatenating adjacent lines.
            text.push('\n');
            paragraph.push(mapped_inline(source, "\n", node, cx));
        }
        Node::InlineMath(raw) => {
            // Math parsing is on by default, so ordinary prose that merely
            // contains dollar signs ("spent $5 and $10") arrives here as a
            // math node whenever no inline plugin claimed it. Emitting
            // `raw.value` would drop the delimiters and restyle the run as
            // code, silently rewriting what the author typed. Fall back to the
            // original source so unclaimed math stays literal.
            text = parse_cx
                .node_source(node)
                .map(str::to_string)
                .unwrap_or_else(|| raw.value.clone());
            paragraph.push(mapped_inline(source, text.clone(), node, cx));
        }
        Node::MdxTextExpression(raw) => {
            text = raw.value.clone();
            let span = node.position().map(|position| Span {
                start: cx.offset + position.start.offset,
                end: cx.offset + position.end.offset,
            });
            paragraph.push(
                InlineNode::new(text.clone())
                    .source_segments(code_source_segments(source, &text, span, cx.offset))
                    .marks(vec![(0..text.len(), TextMark::default())]),
            );
        }
        // HERDR: render inline HTML tags as literal text when raw_html is false.
        Node::Html(val) if !cx.markdown_extensions.renders_raw_html() => {
            text = val.value.clone();
            paragraph.push(mapped_inline(source, text.clone(), node, cx));
        }
        Node::Html(val) => match super::html::parse(&val.value, cx) {
            Ok(el) => {
                if let Some(inline_text) =
                    append_inline_html_blocks(paragraph, Arc::unwrap_or_clone(el.blocks))
                {
                    text = inline_text;
                } else {
                    if cfg!(debug_assertions) {
                        tracing::warn!("unsupported inline html tag: {:#?}", val.value);
                    }
                }
            }
            Err(err) => {
                if cfg!(debug_assertions) {
                    tracing::warn!("failed parsing html: {:#?}", err);
                }

                text.push_str(&val.value);
            }
        },
        Node::FootnoteReference(foot) => {
            let prefix = format!("[{}]", foot.identifier);
            paragraph.push(mapped_inline(source, prefix.clone(), node, cx).marks(vec![(
                0..prefix.len(),
                TextMark {
                    italic: true,
                    ..Default::default()
                },
            )]));
        }
        Node::LinkReference(link) => {
            let link_mark = LinkMark {
                url: "".into(),
                title: link.label.clone().map(Into::into),
                identifier: Some(link.identifier.clone().into()),
                highlight: None,
            };

            text = merge_children_with_mark(
                source,
                paragraph,
                &link.children,
                TextMark {
                    link: Some(link_mark),
                    ..Default::default()
                },
                cx,
            );
        }
        _ => {
            if cfg!(debug_assertions) {
                tracing::warn!("unsupported inline node: {:#?}", node);
            }
        }
    }

    text
}

/// Definitions may follow their references or live inside a container. The
/// parser normalizes identifiers; CommonMark uses the first definition.
fn collect_definitions(node: &Node, definitions: &mut BTreeMap<String, LinkMark>) {
    if let Node::Definition(def) = node {
        definitions
            .entry(def.identifier.clone())
            .or_insert_with(|| LinkMark {
                url: def.url.clone().into(),
                identifier: Some(def.identifier.clone().into()),
                title: def.title.clone().map(Into::into),
                highlight: None,
            });
    }
    if let Some(children) = node.children() {
        for child in children {
            collect_definitions(child, definitions);
        }
    }
}

fn ast_to_document(source: &str, root: mdast::Node, cx: &mut NodeContext) -> ParsedDocument {
    let mut definitions = BTreeMap::new();
    collect_definitions(&root, &mut definitions);
    for (identifier, definition) in definitions {
        cx.add_ref(identifier.into(), definition);
    }

    let root = match root {
        Node::Root(r) => r,
        _ => panic!("expected root node"),
    };

    let blocks = nodes_to_blocks(source, root.children, cx, true);
    ParsedDocument {
        source: source.to_string().into(),
        blocks: Arc::new(blocks),
    }
}

/// A top-level blockquote, which is a block surface when it opens with the
/// marker of a registered one.
fn blockquote_to_node(
    source: &str,
    mut quote: mdast::Blockquote,
    cx: &mut NodeContext,
) -> BlockNode {
    let Some(name) = take_surface_marker(source, &mut quote, cx) else {
        return ast_to_node(source, Node::Blockquote(quote), cx);
    };
    let children = nodes_to_blocks(source, quote.children, cx, false);
    BlockNode::Surface {
        name,
        children,
        span: new_span(quote.position, cx),
    }
}

/// Removes the marker line that names a registered block surface from the
/// start of `quote`, and returns that name.
///
/// As in a GitHub alert, the marker `[!name]` is alone on the first line of
/// the first paragraph, and the lines after it are that paragraph's text. The
/// name matches ASCII-case-insensitively.
fn take_surface_marker(
    source: &str,
    quote: &mut mdast::Blockquote,
    cx: &NodeContext,
) -> Option<SharedString> {
    let Some(Node::Paragraph(paragraph)) = quote.children.first_mut() else {
        return None;
    };
    let Some(Node::Text(text)) = paragraph.children.first_mut() else {
        return None;
    };
    let (line, rest) = match text.value.split_once('\n') {
        Some((line, rest)) => (line.strip_suffix('\r').unwrap_or(line), Some(rest)),
        None => (text.value.as_str(), None),
    };
    // An escaped `\[` or a character reference reads as the same text, but
    // writes a literal, so the marker must appear as is in the source. The
    // text of an escape starts after its backslash.
    let start = text.position.as_ref()?.start.offset;
    if source.get(..start)?.ends_with('\\') || !source.get(start..)?.starts_with(line) {
        return None;
    }
    // HERDR: text after the marker on its line (`> [!NOTE] Renovate's note`)
    // is the alert's first line of body. Upstream leaves such a quote a
    // blockquote, to reserve the text for a title (Obsidian); ktrlr's alerts
    // have no title of their own, and GitHub bodies from bots write them so.
    let (name, after) = line.strip_prefix("[!")?.split_once(']')?;
    let name = cx.markdown_extensions.block_surface_name(name)?;
    let trailing = after.trim_start_matches([' ', '\t']);
    let blank_after = !after.is_empty();
    if blank_after && trailing.len() == after.len() {
        return None;
    }
    if !trailing.is_empty() {
        let skipped = line.len() - trailing.len();
        let mut value = trailing.to_string();
        if let Some(rest) = rest {
            value.push('\n');
            value.push_str(rest);
        }
        let position = text.position.as_mut()?;
        position.start = Point::new(
            position.start.line,
            position.start.column + skipped,
            position.start.offset + skipped,
        );
        text.value = value;
    } else {
        match rest {
            // The next line goes on in this text, which starts after the line's
            // blockquote marker in the source.
            Some(rest) => {
                let rest = rest.to_string();
                let position = text.position.as_mut()?;
                let line_start =
                    source[position.start.offset..].find('\n')? + position.start.offset + 1;
                let content = source[line_start..].trim_start_matches([' ', '\t']);
                let content = content.strip_prefix('>').unwrap_or(content);
                let content = content.trim_start_matches([' ', '\t']);
                let offset = source.len() - content.len();
                position.start =
                    Point::new(position.start.line + 1, offset - line_start + 1, offset);
                text.value = rest;
                if text.value.is_empty() {
                    paragraph.children.remove(0);
                }
            }
            // The marker ends the paragraph or a hard break ends its line.
            None => match paragraph.children.get(1) {
                None => {
                    paragraph.children.clear();
                }
                Some(Node::Break(_)) => {
                    paragraph.children.drain(..2);
                }
                // HERDR: blank after the marker, then inline markup on the same line.
                Some(_) if blank_after => {
                    paragraph.children.remove(0);
                }
                Some(_) => return None,
            },
        }
    }
    // The paragraph starts where its first remaining child does.
    match paragraph.children.first() {
        Some(first) => {
            if let Some(start) = first.position().map(|first| first.start.clone())
                && let Some(position) = paragraph.position.as_mut()
            {
                position.start = start;
            }
        }
        None => {
            quote.children.remove(0);
        }
    }
    Some(name)
}

fn new_span(pos: Option<markdown::unist::Position>, cx: &NodeContext) -> Option<Span> {
    let pos = pos?;

    Some(Span {
        start: cx.offset + pos.start.offset,
        end: cx.offset + pos.end.offset,
    })
}

/// The `[ ]` / `[x]` marker of a task list item, which mdast does not keep.
///
/// The marker opens the item's first paragraph. Before it in the item come
/// only the list marker, whitespace, line prefixes and link reference
/// definitions, so it is the first `[` after the definitions.
fn task_marker_span(source: &str, item: &mdast::ListItem, cx: &NodeContext) -> Option<Span> {
    item.checked?;
    let mut from = item.position.as_ref()?.start.offset;
    for definition in item
        .children
        .iter()
        .take_while(|child| !matches!(child, Node::Paragraph(_)))
    {
        from = definition.position()?.end.offset;
    }
    let bytes = source.as_bytes();
    let open = from + bytes.get(from..)?.iter().position(|&byte| byte == b'[')?;
    let close = open + bytes[open..].iter().position(|&byte| byte == b']')?;
    Some(Span {
        start: cx.offset + open,
        end: cx.offset + close + 1,
    })
}

fn custom_block(
    source: &str,
    value: &mdast::Node,
    span: Option<Span>,
    cx: &NodeContext,
) -> Option<BlockNode> {
    let parse_cx = MarkdownParseContext::new(source, cx.offset, &cx.parse_memo);
    let mut node = cx.markdown_extensions.parse_block(value, &parse_cx)?;
    node.set_span(span);
    Some(BlockNode::Custom {
        node,
        state: Default::default(),
    })
}

/// A `<details>` whose closing tag has not been read yet.
struct OpenDetails {
    summary: Option<String>,
    open: bool,
    children: Vec<BlockNode>,
    start: Option<usize>,
}

impl OpenDetails {
    fn finish(self, end: usize, cx: &NodeContext) -> BlockNode {
        let summary = self
            .summary
            .filter(|summary| !summary.trim().is_empty())
            .unwrap_or_else(|| "Details".to_string());
        BlockNode::Details {
            summary: Paragraph::new(summary),
            open: self.open,
            children: self.children,
            span: self.start.map(|start| Span {
                start: cx.offset + start,
                end: cx.offset + end.max(start),
            }),
        }
    }
}

/// One tag-level piece of an HTML block that holds `<details>` markup.
enum DetailsPiece<'a> {
    Open { open: bool },
    Summary(String),
    Close,
    Other(&'a str),
}

fn starts_with_tag(text: &str, name: &str) -> bool {
    let Some(head) = text.get(..name.len()) else {
        return false;
    };
    head.eq_ignore_ascii_case(name)
        && text[name.len()..]
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || c == '>' || c == '/')
}

fn find_ignore_case(text: &str, needle: &str) -> Option<usize> {
    text.to_ascii_lowercase().find(needle)
}

fn mentions_details(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    lower.contains("<details") || lower.contains("</details")
}

fn summary_text(html: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
        .trim()
        .to_string()
}

/// Splits an HTML block into `<details>`, `<summary>` and `</details>` tags
/// and the markup between them.
fn split_details_html(value: &str) -> Vec<DetailsPiece<'_>> {
    let mut pieces = Vec::new();
    let mut rest = value;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if starts_with_tag(rest, "<details") {
            let Some(end) = rest.find('>') else {
                pieces.push(DetailsPiece::Open { open: false });
                break;
            };
            let open = rest["<details".len()..end]
                .split(|c: char| c.is_whitespace() || c == '=' || c == '"' || c == '\'')
                .any(|word| word.eq_ignore_ascii_case("open"));
            pieces.push(DetailsPiece::Open { open });
            rest = &rest[end + 1..];
        } else if starts_with_tag(rest, "</details") {
            pieces.push(DetailsPiece::Close);
            rest = rest.find('>').map_or("", |end| &rest[end + 1..]);
        } else if starts_with_tag(rest, "<summary") {
            let Some(end) = rest.find('>') else {
                break;
            };
            let inner = &rest[end + 1..];
            let (content, after) = match find_ignore_case(inner, "</summary>") {
                Some(close) => (&inner[..close], &inner[close + "</summary>".len()..]),
                None => (inner, ""),
            };
            pieces.push(DetailsPiece::Summary(summary_text(content)));
            rest = after;
        } else {
            let next = [
                find_ignore_case(&rest[1..], "<details"),
                find_ignore_case(&rest[1..], "</details"),
                find_ignore_case(&rest[1..], "<summary"),
            ]
            .into_iter()
            .flatten()
            .min()
            .map_or(rest.len(), |at| at + 1);
            let next = (0..=next)
                .rev()
                .find(|&at| rest.is_char_boundary(at))
                .unwrap_or(rest.len());
            pieces.push(DetailsPiece::Other(&rest[..next.max(1)]));
            rest = &rest[next.max(1)..];
        }
    }
    pieces
}

/// Maps sibling nodes to blocks. HTML blocks from `<details>` to the matching
/// `</details>` become one [`BlockNode::Details`], because markdown-rs hands
/// the tags and the content between them over as unrelated siblings. An
/// unclosed `<details>` runs to the end of the siblings, as it does while its
/// text is still streaming in.
///
/// HERDR (B39): without raw HTML the tags are literal text, so nothing groups.
fn nodes_to_blocks(
    source: &str,
    nodes: Vec<Node>,
    cx: &mut NodeContext,
    top_level: bool,
) -> Vec<BlockNode> {
    let surfaces = top_level && cx.markdown_extensions.has_block_surfaces();
    let groups = cx.markdown_extensions.renders_raw_html();
    let mut blocks = Vec::new();
    let mut open: Vec<OpenDetails> = Vec::new();
    let mut undrawn = 0;
    let mut last_end = 0;

    for node in nodes {
        let position = node.position().cloned();
        if let Some(position) = &position {
            last_end = position.end.offset;
        }
        let block = match node {
            Node::Html(html)
                if groups
                    && (mentions_details(&html.value)
                        || open.last().is_some_and(|details| {
                            details.summary.is_none()
                                && details.children.is_empty()
                                && starts_with_tag(html.value.trim_start(), "<summary")
                        })) =>
            {
                let node = Node::Html(html);
                let span = new_span(position.clone(), cx);
                if let Some(custom) = custom_block(source, &node, span, cx) {
                    custom
                } else {
                    let Node::Html(html) = node else {
                        unreachable!()
                    };
                    group_details_html(
                        source,
                        &html.value,
                        position,
                        cx,
                        &mut open,
                        &mut undrawn,
                        &mut blocks,
                    );
                    continue;
                }
            }
            node => {
                cx.details_depth += open.len();
                let block = match node {
                    Node::Blockquote(quote) if surfaces => blockquote_to_node(source, quote, cx),
                    node => ast_to_node(source, node, cx),
                };
                cx.details_depth -= open.len();
                block
            }
        };
        open.last_mut()
            .map_or(&mut blocks, |details| &mut details.children)
            .push(block);
    }

    while let Some(details) = open.pop() {
        let block = details.finish(last_end, cx);
        open.last_mut()
            .map_or(&mut blocks, |details| &mut details.children)
            .push(block);
    }
    blocks
}

/// `undrawn` counts the `<details>` open past the depth the reader draws, whose
/// content shows in the one around them.
fn group_details_html(
    source: &str,
    html: &str,
    position: Option<markdown::unist::Position>,
    cx: &mut NodeContext,
    open: &mut Vec<OpenDetails>,
    undrawn: &mut usize,
    blocks: &mut Vec<BlockNode>,
) {
    let end = position.as_ref().map_or(0, |position| position.end.offset);
    for piece in split_details_html(html) {
        match piece {
            DetailsPiece::Open { .. }
                if cx.details_depth + open.len() >= markdown_limits::MAX_DETAILS_DEPTH =>
            {
                *undrawn += 1;
            }
            DetailsPiece::Open { open: is_open } => open.push(OpenDetails {
                summary: None,
                open: is_open,
                children: Vec::new(),
                start: position.as_ref().map(|position| position.start.offset),
            }),
            DetailsPiece::Summary(text) => {
                if let Some(details) = open.last_mut()
                    && details.summary.is_none()
                    && details.children.is_empty()
                {
                    details.summary = Some(text);
                }
            }
            DetailsPiece::Close if *undrawn > 0 => *undrawn -= 1,
            DetailsPiece::Close => {
                if let Some(details) = open.pop() {
                    let block = details.finish(end, cx);
                    open.last_mut()
                        .map_or(&mut *blocks, |details| &mut details.children)
                        .push(block);
                }
            }
            DetailsPiece::Other(markup) => {
                let node = Node::Html(mdast::Html {
                    value: markup.to_string(),
                    position: None,
                });
                let block = ast_to_node(source, node, cx);
                open.last_mut()
                    .map_or(&mut *blocks, |details| &mut details.children)
                    .push(block);
            }
        }
    }
}

fn ast_to_node(source: &str, value: mdast::Node, cx: &mut NodeContext) -> BlockNode {
    let span = new_span(value.position().cloned(), cx);
    if let Some(custom) = custom_block(source, &value, span, cx) {
        return custom;
    }

    match value {
        Node::Root(_) => unreachable!("node::Root should be handled separately"),
        Node::Paragraph(val) => {
            let mut paragraph = Paragraph::default();
            parse_inline_children(source, &mut paragraph, &val.children, cx);
            paragraph.span = new_span(val.position, cx);
            BlockNode::Paragraph(paragraph)
        }
        Node::Blockquote(val) => {
            let children = nodes_to_blocks(source, val.children, cx, false);
            BlockNode::Blockquote {
                children,
                span: new_span(val.position, cx),
            }
        }
        Node::List(list) => {
            let children = list
                .children
                .into_iter()
                .map(|c| ast_to_node(source, c, cx))
                .collect();
            BlockNode::List {
                ordered: list.ordered,
                start: list.start,
                children,
                span: new_span(list.position, cx),
            }
        }
        Node::ListItem(val) => {
            let task_marker = task_marker_span(source, &val, cx);
            let children = nodes_to_blocks(source, val.children, cx, false);
            BlockNode::ListItem {
                children,
                spread: val.spread,
                checked: val.checked,
                task_marker,
                span: new_span(val.position, cx),
            }
        }
        Node::Break(val) => BlockNode::Break {
            html: false,
            span: new_span(val.position, cx),
        },
        Node::Code(raw) => {
            let span = new_span(raw.position, cx);
            let segments = code_source_segments(source, &raw.value, span, cx.offset);
            BlockNode::CodeBlock(
                CodeBlock::new(raw.value.into(), raw.lang.map(Into::into), span)
                    .with_meta(raw.meta.map(Into::into))
                    .source_segments(segments),
            )
        }
        Node::Heading(val) => {
            let mut paragraph = Paragraph::default();
            parse_inline_children(source, &mut paragraph, &val.children, cx);

            BlockNode::Heading {
                level: val.depth,
                children: paragraph,
                span: new_span(val.position, cx),
            }
        }
        Node::Math(val) => {
            let span = new_span(val.position, cx);
            let segments = code_source_segments(source, &val.value, span, cx.offset);
            BlockNode::CodeBlock(
                CodeBlock::new(val.value.into(), None, span).source_segments(segments),
            )
        }
        // HERDR: render HTML blocks as literal text when raw_html is false.
        Node::Html(ref val) if !cx.markdown_extensions.renders_raw_html() => {
            let span = new_span(val.position.clone(), cx);
            let mut paragraph = Paragraph::default();
            paragraph.push(mapped_inline(source, val.value.as_str(), &value, cx));
            paragraph.span = span;
            BlockNode::Paragraph(paragraph)
        }
        Node::Html(val) => match super::html::parse(&val.value, cx) {
            Ok(el) => BlockNode::Root {
                children: Arc::unwrap_or_clone(el.blocks),
                span: new_span(val.position, cx),
            },
            Err(err) => {
                if cfg!(debug_assertions) {
                    tracing::warn!("error parsing html: {:#?}", err);
                }

                BlockNode::Root {
                    children: markdown_limits::plain_pieces(&val.value)
                        .into_iter()
                        .map(|(_, piece)| BlockNode::Paragraph(Paragraph::new(piece.to_string())))
                        .collect(),
                    span: new_span(val.position, cx),
                }
            }
        },
        Node::MdxFlowExpression(val) => {
            let span = new_span(val.position, cx);
            let segments = code_source_segments(source, &val.value, span, cx.offset);
            BlockNode::CodeBlock(
                CodeBlock::new(val.value.into(), Some("mdx".into()), span)
                    .source_segments(segments),
            )
        }
        Node::Yaml(val) => BlockNode::CodeBlock(CodeBlock::new(
            val.value.into(),
            Some("yml".into()),
            new_span(val.position, cx),
        )),
        Node::Toml(val) => BlockNode::CodeBlock(CodeBlock::new(
            val.value.into(),
            Some("toml".into()),
            new_span(val.position, cx),
        )),
        Node::MdxJsxTextElement(val) => {
            let mut paragraph = Paragraph::default();
            parse_inline_children(source, &mut paragraph, &val.children, cx);
            paragraph.span = new_span(val.position, cx);
            BlockNode::Paragraph(paragraph)
        }
        Node::MdxJsxFlowElement(val) => {
            let mut paragraph = Paragraph::default();
            parse_inline_children(source, &mut paragraph, &val.children, cx);
            paragraph.span = new_span(val.position, cx);
            BlockNode::Paragraph(paragraph)
        }
        Node::ThematicBreak(val) => BlockNode::HorizontalRule {
            span: new_span(val.position, cx),
        },
        Node::Table(val) => {
            let mut table = Table::default();
            table.column_aligns = val
                .align
                .clone()
                .into_iter()
                .map(|align| align.into())
                .collect();
            val.children.iter().for_each(|c| {
                if let Node::TableRow(row) = c {
                    parse_table_row(source, &mut table, row, cx);
                }
            });
            table.span = new_span(val.position, cx);

            BlockNode::Table(table)
        }
        Node::FootnoteDefinition(def) => {
            let mut paragraph = Paragraph::default();
            let prefix = format!("[{}]: ", def.identifier);
            paragraph.push(InlineNode::new(&prefix).marks(vec![(
                0..prefix.len(),
                TextMark {
                    italic: true,
                    ..Default::default()
                },
            )]));

            parse_inline_children(source, &mut paragraph, &def.children, cx);
            paragraph.span = new_span(def.position, cx);
            BlockNode::Paragraph(paragraph)
        }
        Node::Definition(def) => BlockNode::Definition {
            identifier: def.identifier.clone().into(),
            url: def.url.clone().into(),
            title: def.title.clone().map(|s| s.into()),
            span: new_span(def.position, cx),
        },
        _ => {
            if cfg!(debug_assertions) {
                tracing::warn!("unsupported node: {:#?}", value);
            }
            BlockNode::Unknown
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::ParentElement;

    #[test]
    fn parser_panic_falls_back_to_plain_text() {
        // markdown 1.0.0 panics on this input (wooorm/markdown-rs#275).
        let source = "a\n===\n---\nb\n===";
        let document = parse(source, &mut NodeContext::default()).expect("parse");
        assert_eq!(document.source.as_ref(), source);
        let [BlockNode::Paragraph(paragraph)] = document.blocks.as_slice() else {
            panic!("expected one paragraph, got {:?}", document.blocks);
        };
        let text: String = paragraph.children.iter().map(|c| c.text.as_ref()).collect();
        assert_eq!(text, "a\n===\n---\nb\n===");
    }

    use crate::text::{MarkdownExtensions, MarkdownNode, MarkdownPlugin};

    fn first_paragraph(block: &BlockNode) -> Option<&Paragraph> {
        match block {
            BlockNode::Paragraph(paragraph)
            | BlockNode::Heading {
                children: paragraph,
                ..
            } => Some(paragraph),
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::List { children, .. }
            | BlockNode::ListItem { children, .. } => children.iter().find_map(first_paragraph),
            _ => None,
        }
    }

    fn details_of(source: &str) -> Vec<BlockNode> {
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        Arc::unwrap_or_clone(document.blocks)
    }

    fn summary_of(block: &BlockNode) -> String {
        let BlockNode::Details { summary, .. } = block else {
            panic!("expected details, got {block:?}");
        };
        summary.text()
    }

    #[test]
    fn details_group_their_siblings_into_one_block() {
        let blocks = details_of(
            "<details>\n<summary>Release notes</summary>\n\nbody *one*\n\n- item\n\n</details>\n\nafter",
        );
        let [details, BlockNode::Paragraph(_)] = blocks.as_slice() else {
            panic!("got {blocks:?}");
        };
        let BlockNode::Details { open, children, .. } = details else {
            panic!("got {details:?}");
        };
        assert_eq!(summary_of(details), "Release notes");
        assert!(!open);
        assert!(matches!(
            children.as_slice(),
            [BlockNode::Paragraph(_), BlockNode::List { .. }]
        ));
    }

    #[test]
    fn details_read_the_open_attribute_and_a_one_line_form() {
        let blocks = details_of("<details open><summary>S</summary>text</details>");
        let [BlockNode::Details { open, children, .. }] = blocks.as_slice() else {
            panic!("got {blocks:?}");
        };
        assert!(open);
        assert_eq!(children.len(), 1);
    }

    #[test]
    fn details_without_a_summary_are_titled_details() {
        let blocks = details_of("<details>\n\nbody\n\n</details>");
        assert_eq!(summary_of(&blocks[0]), "Details");
    }

    #[test]
    fn details_nest_and_an_unclosed_one_runs_to_the_end() {
        let blocks = details_of(
            "<details>\n<summary>outer</summary>\n\n<details>\n<summary>inner</summary>\n\nx\n\n</details>\n\ny",
        );
        let [BlockNode::Details { children, .. }] = blocks.as_slice() else {
            panic!("got {blocks:?}");
        };
        assert!(matches!(
            children.as_slice(),
            [BlockNode::Details { .. }, BlockNode::Paragraph(_)]
        ));
        assert_eq!(summary_of(&children[0]), "inner");
    }

    #[test]
    fn details_split_across_summary_html_blocks_still_group() {
        let blocks = details_of("<details>\n\n<summary>S</summary>\n\nbody\n\n</details>");
        assert_eq!(summary_of(&blocks[0]), "S");
    }

    fn first_code_block(block: &BlockNode) -> Option<&CodeBlock> {
        match block {
            BlockNode::CodeBlock(code) => Some(code),
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::List { children, .. }
            | BlockNode::ListItem { children, .. } => children.iter().find_map(first_code_block),
            _ => None,
        }
    }

    fn selected_rendered_range(source: &str, selection: Range<usize>) -> Option<Range<usize>> {
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let paragraph = document
            .blocks
            .iter()
            .find_map(first_paragraph)
            .expect("expected paragraph");
        let rendered = paragraph.text();
        let mut state = paragraph.state.lock().unwrap();
        state.set_text(rendered.into());
        state.selection = Some(selection.into());
        drop(state);
        document.selected_source_range()
    }

    fn select_rendered_range(source: &str, selection: Range<usize>) -> Range<usize> {
        selected_rendered_range(source, selection).expect("source range")
    }

    fn selected_code_range(source: &str, selection: Range<usize>) -> Option<Range<usize>> {
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let code = document
            .blocks
            .iter()
            .find_map(first_code_block)
            .expect("expected code block");
        code.set_selection(selection);
        document.selected_source_range()
    }

    fn selected_mdx_rendered_range(source: &str, selection: Range<usize>) -> Option<Range<usize>> {
        let mut cx = NodeContext {
            markdown_extensions: Arc::new(MarkdownExtensions::default().mdx()),
            ..Default::default()
        };
        let document = parse(source, &mut cx).unwrap();
        let paragraph = document
            .blocks
            .iter()
            .find_map(first_paragraph)
            .expect("expected MDX paragraph");
        let rendered = paragraph.text();
        let mut state = paragraph.state.lock().unwrap();
        state.set_text(rendered.into());
        state.selection = Some(selection.into());
        drop(state);
        document.selected_source_range()
    }

    fn selected_mdx_code(source: &str, selected_text: &str) -> Option<Range<usize>> {
        let mut cx = NodeContext {
            markdown_extensions: Arc::new(MarkdownExtensions::default().mdx()),
            ..Default::default()
        };
        let document = parse(source, &mut cx).unwrap();
        let code = document
            .blocks
            .iter()
            .find_map(first_code_block)
            .expect("expected MDX code block");
        let code_text = code.code();
        let start = code_text.find(selected_text).expect("selected MDX code");
        code.set_selection(start..start + selected_text.len());
        document.selected_source_range()
    }

    #[test]
    fn table_rows_keep_missing_cells_implicit() {
        let mut cx = NodeContext::default();
        let document = parse(
            "| A | B | C |\n| --- | --- | --- |\n| one |\n| two | three | four | ignored |\n| five | | six |\n",
            &mut cx,
        )
        .unwrap();
        let BlockNode::Table(table) = &document.blocks[0] else {
            panic!("expected table");
        };
        assert_eq!(table.column_aligns.len(), 3);
        assert_eq!(
            table
                .children
                .iter()
                .map(|row| row.children.len())
                .collect::<Vec<_>>(),
            [3, 1, 3, 3]
        );
        assert_eq!(table.children[1].children[0].children.text(), "one");
        assert_eq!(table.children[2].children[2].children.text(), "four");
        assert!(table.children[3].children[1].children.text().is_empty());
        assert_eq!(table.children[3].children[2].children.text(), "six");
    }

    #[test]
    fn sparse_table_cell_count_tracks_source_cells() {
        for (columns, rows) in [(32, 64), (64, 128)] {
            let source = format!(
                "{}|\n{}|\n{}",
                "|h".repeat(columns),
                "|---".repeat(columns),
                "|x|\n".repeat(rows),
            );
            let mut cx = NodeContext::default();
            let document = parse(&source, &mut cx).unwrap();
            let BlockNode::Table(table) = &document.blocks[0] else {
                panic!("expected table");
            };
            assert_eq!(table.column_aligns.len(), columns);
            assert_eq!(table.children.len(), rows + 1);
            assert_eq!(table.children[0].children.len(), columns);
            assert!(
                table.children[1..]
                    .iter()
                    .all(|row| row.children.len() == 1)
            );
            assert_eq!(
                table
                    .children
                    .iter()
                    .map(|row| row.children.len())
                    .sum::<usize>(),
                columns + rows
            );
        }
    }

    #[test]
    fn selected_source_range_uses_the_selected_identical_styled_occurrence() {
        let source = "**same** then **same**";
        assert_eq!(select_rendered_range(source, 10..14), 16..20);
    }

    #[test]
    fn selected_source_range_maps_partial_styled_text() {
        let source = "**same** then **same**";
        assert_eq!(select_rendered_range(source, 11..13), 17..19);
    }

    #[test]
    fn source_segments_compact_contiguous_one_to_one_mappings() {
        let source = "plain text";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let paragraph = first_paragraph(&document.blocks[0]).unwrap();
        assert_eq!(
            paragraph.children[0].source_segments,
            vec![SourceSegment {
                rendered: 0..source.len(),
                source: 0..source.len(),
                linear: true,
            }]
        );

        assert_eq!(select_rendered_range(source, 2..7), 2..7);
    }

    #[test]
    fn source_alignment_compacts_long_whitespace_runs() {
        for raw in [
            "a ".repeat(16_384),
            format!("a{}b", " ".repeat(32_768)),
            format!("a{}b\n", " \t".repeat(16_384)),
        ] {
            let segments = aligned_source_segments(&raw, &raw, 7, true, true);
            assert_eq!(
                segments,
                vec![SourceSegment {
                    rendered: 0..raw.len(),
                    source: 7..7 + raw.len(),
                    linear: true,
                }]
            );
            assert!(
                segments.capacity() < 64,
                "compaction must not retain a per-character allocation"
            );
        }
    }

    #[test]
    fn source_alignment_preserves_multiline_code_and_final_newline() {
        let raw = "x\n".repeat(16_384);
        let rendered = &raw[..raw.len() - 1];
        assert_eq!(
            aligned_source_segments(&raw, rendered, 4, false, false),
            vec![SourceSegment {
                rendered: 0..rendered.len(),
                source: 4..4 + rendered.len(),
                linear: true,
            }]
        );
        assert_eq!(
            aligned_source_segments("a\n> \n", "a\n\n", 0, false, false),
            vec![
                SourceSegment {
                    rendered: 0..2,
                    source: 0..2,
                    linear: true,
                },
                SourceSegment {
                    rendered: 2..3,
                    source: 2..5,
                    linear: false,
                },
            ]
        );
    }

    #[test]
    fn source_alignment_keeps_soft_breaks_and_entities_atomic() {
        assert_eq!(
            aligned_source_segments("a \r\nb", "a b", 9, true, true),
            vec![
                SourceSegment {
                    rendered: 0..1,
                    source: 9..10,
                    linear: true,
                },
                SourceSegment {
                    rendered: 1..2,
                    source: 11..13,
                    linear: false,
                },
                SourceSegment {
                    rendered: 2..3,
                    source: 13..14,
                    linear: true,
                },
            ]
        );
        let entity = "&NotEqualTilde;";
        let decoded = "\u{2242}\u{338}";
        assert_eq!(
            aligned_source_segments(entity, decoded, 3, true, true),
            vec![SourceSegment {
                rendered: 0..decoded.len(),
                source: 3..3 + entity.len(),
                linear: false,
            }]
        );
    }

    #[test]
    fn source_alignment_resumes_after_unmapped_characters() {
        let raw = "abc".repeat(4_096);
        let mut positions = None;
        assert_eq!(source_char_offset(&raw, 0, 'b', &mut positions), Some(1));
        assert!(positions.is_none(), "successful scans need no index");
        assert_eq!(
            source_char_offset(&raw, 0, '\u{fffd}', &mut positions),
            None
        );
        assert!(positions.is_some(), "failed scans must not be repeated");
        assert_eq!(source_char_offset(&raw, 2, 'b', &mut positions), Some(4));
        assert_eq!(
            source_char_offset(&raw, raw.len(), 'a', &mut positions),
            None
        );

        let missing = "\u{fffd}".repeat(4_096);
        assert_eq!(
            aligned_source_segments(&raw, &format!("{missing}abc"), 5, true, true),
            vec![SourceSegment {
                rendered: missing.len()..missing.len() + 3,
                source: 5..8,
                linear: true,
            }]
        );
        assert_eq!(
            aligned_source_segments("&amp;z", &format!("{missing}&z"), 0, true, true),
            vec![
                SourceSegment {
                    rendered: missing.len()..missing.len() + 1,
                    source: 0..5,
                    linear: false,
                },
                SourceSegment {
                    rendered: missing.len() + 1..missing.len() + 2,
                    source: 5..6,
                    linear: true,
                },
            ]
        );
    }

    #[test]
    fn source_alignment_parses_long_text_and_code_without_selection() {
        let source = format!("{}end", "a ".repeat(4_096));
        let mut cx = NodeContext::default();
        let document = parse(&source, &mut cx).unwrap();
        let paragraph = first_paragraph(&document.blocks[0]).unwrap();
        assert_eq!(paragraph.text(), source);
        let segments = &paragraph.children[0].source_segments;
        assert_eq!(segments.len(), 1);
        assert!(segments.capacity() < 64);
        assert_eq!(segments[0].source, 0..source.len());
        assert_eq!(
            selected_rendered_range(&source, source.len() - 3..source.len()),
            Some(source.len() - 3..source.len())
        );

        let body = "x\n".repeat(4_096);
        let source = format!("```\n{body}```");
        let document = parse(&source, &mut cx).unwrap();
        assert!(first_code_block(&document.blocks[0]).is_some());
        assert_eq!(
            selected_code_range(&source, body.len() - 2..body.len() - 1),
            Some(body.len() + 2..body.len() + 3)
        );
    }

    #[test]
    fn source_segments_keep_non_linear_mappings_atomic() {
        let source = r"a\* &amp; b";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let paragraph = first_paragraph(&document.blocks[0]).unwrap();
        let segments = &paragraph.children[0].source_segments;

        assert!(
            segments.len() < paragraph.children[0].text.chars().count(),
            "ordinary characters should be compacted into runs"
        );
        assert!(segments.contains(&SourceSegment {
            rendered: 1..2,
            source: 1..3,
            linear: false,
        }));
        assert!(segments.contains(&SourceSegment {
            rendered: 3..4,
            source: 4..9,
            linear: false,
        }));

        assert_eq!(select_rendered_range(source, 1..2), 1..3);
        assert_eq!(select_rendered_range(source, 3..4), 4..9);
    }

    #[test]
    fn source_segments_keep_an_entity_as_long_as_its_characters_atomic() {
        // `&acE;` decodes to `∾̳`: five bytes each, but not one for one.
        let source = "a &acE; b";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let paragraph = first_paragraph(&document.blocks[0]).unwrap();
        assert_eq!(paragraph.children[0].text.as_ref(), "a ∾̳ b");
        assert_eq!(
            paragraph.children[0].source_segments,
            vec![
                SourceSegment {
                    rendered: 0..2,
                    source: 0..2,
                    linear: true,
                },
                SourceSegment {
                    rendered: 2..7,
                    source: 2..7,
                    linear: false,
                },
                SourceSegment {
                    rendered: 7..9,
                    source: 7..9,
                    linear: true,
                },
            ]
        );
        // Selecting the combining mark alone reports the whole entity.
        assert_eq!(select_rendered_range(source, 5..7), 2..7);
    }

    #[test]
    fn selected_source_range_crosses_style_boundaries() {
        let source = "left **bold** right";
        assert_eq!(select_rendered_range(source, 2..12), 2..16);
    }

    #[test]
    fn selected_source_range_maps_inline_code_in_merged_styled_node() {
        let source = "**left `code` right**";
        assert_eq!(selected_rendered_range(source, 5..9), Some(8..12));
    }

    #[test]
    fn selected_source_range_maps_inline_code_delimiters_and_boundaries() {
        let source = "`code` x";
        assert_eq!(selected_rendered_range(source, 0..4), Some(1..5));
        assert_eq!(selected_rendered_range(source, 5..6), Some(7..8));
        assert_eq!(selected_rendered_range(source, 3..6), Some(4..8));

        let padded = "`` code ` value ``";
        assert_eq!(selected_rendered_range(padded, 0..4), Some(3..7));
        assert_eq!(selected_rendered_range(padded, 5..6), Some(8..9));

        let literal_entity = "`&amp;`";
        assert_eq!(selected_rendered_range(literal_entity, 0..5), Some(1..6));
    }

    #[test]
    fn selected_source_range_keeps_inline_code_escapes_literal() {
        assert_eq!(select_rendered_range("`a\\\\b`", 1..2), 2..3);
        assert_eq!(select_rendered_range("`a\\\\b`", 2..3), 3..4);
        assert_eq!(select_rendered_range(r"`a\*b`", 1..2), 2..3);
        assert_eq!(select_rendered_range(r"`a\*b`", 2..3), 3..4);
        // The same punctuation is still an escape outside code.
        assert_eq!(select_rendered_range(r"a\*b", 1..2), 1..3);
    }

    #[test]
    fn selected_source_range_maps_footnote_reference_syntax() {
        let source = "before[^note] after\n\n[^note]: body";
        assert_eq!(selected_rendered_range(source, 0..6), Some(0..6));
        assert_eq!(selected_rendered_range(source, 6..12), Some(6..13));
        assert_eq!(selected_rendered_range(source, 13..18), Some(14..19));
        assert_eq!(selected_rendered_range(source, 4..15), Some(4..16));
    }

    #[test]
    fn selected_source_range_maps_mdx_text_expression_body() {
        let source = "before {value + 1} after";
        assert_eq!(selected_mdx_rendered_range(source, 7..16), Some(8..17));
        assert_eq!(selected_mdx_rendered_range(source, 4..19), Some(4..21));
    }

    #[test]
    fn selected_source_range_maps_mdx_flow_expression_body() {
        let source = "{\n  value + 1\n}";
        assert_eq!(selected_mdx_code(source, "value + 1"), Some(4..13));
        assert_eq!(selected_mdx_code(source, "lue +"), Some(6..11));
    }

    #[test]
    fn selected_source_range_maps_math_block_body() {
        let source = "$$\nx + y\n$$";
        assert_eq!(selected_code_range(source, 0..5), Some(3..8));
        assert_eq!(selected_code_range(source, 2..3), Some(5..6));
    }

    #[test]
    fn selected_source_range_rejects_mapped_block_plus_unmappable_entity() {
        let source = "mapped\n\nA &amp; B";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let [BlockNode::Paragraph(mapped), BlockNode::Paragraph(entity)] =
            document.blocks.as_slice()
        else {
            panic!("expected two paragraphs");
        };
        mapped.state.lock().unwrap().selection = Some((0..6).into());

        entity.state.lock().unwrap().selection = Some((2..2).into());
        assert_eq!(document.selected_source_range(), Some(0..6));

        entity.state.lock().unwrap().selection = Some((2..3).into());
        assert_eq!(document.selected_source_range(), Some(0..15));
    }

    #[test]
    fn selected_source_range_maps_fenced_code_body_after_matching_info_string() {
        let source = "```rust\nrust\n```";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::CodeBlock(code) = &document.blocks[0] else {
            panic!("expected code block");
        };
        code.set_selection(0..4);

        assert_eq!(document.selected_source_range(), Some(8..12));
    }

    #[test]
    fn selected_source_range_maps_each_literal_backslash_in_fenced_code() {
        let source = "```\na\\\\b\n```";
        assert_eq!(selected_code_range(source, 1..2), Some(5..6));
        assert_eq!(selected_code_range(source, 2..3), Some(6..7));
        assert_eq!(selected_code_range(source, 1..3), Some(5..7));
        let punctuation = "```\na\\*b\n```";
        assert_eq!(selected_code_range(punctuation, 1..2), Some(5..6));
        assert_eq!(selected_code_range(punctuation, 2..3), Some(6..7));
        assert_eq!(selected_code_range("```\na\\\\b\r\n```", 1..3), Some(5..7));
        let multiline = "```\na\\\\\nb\n```";
        assert_eq!(selected_code_range(multiline, 1..2), Some(5..6));
        assert_eq!(selected_code_range(multiline, 2..3), Some(6..7));
        assert_eq!(selected_code_range(multiline, 3..4), Some(7..8));
        assert_eq!(selected_code_range(multiline, 4..5), Some(8..9));
    }

    #[test]
    fn selected_source_range_excludes_closing_fence_candidate() {
        let source = "````text\n```\n````";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::CodeBlock(code) = &document.blocks[0] else {
            panic!("expected code block");
        };
        code.set_selection(0..3);

        assert_eq!(document.selected_source_range(), Some(9..12));
    }

    #[test]
    fn selected_source_range_maps_indented_code_content() {
        let source = "    rust";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::CodeBlock(code) = &document.blocks[0] else {
            panic!("expected code block");
        };
        code.set_selection(0..4);

        assert_eq!(document.selected_source_range(), Some(4..8));
    }

    #[test]
    fn selected_source_range_maps_multiline_indented_code() {
        let source = "    one\n    two\n    three";
        assert_eq!(selected_code_range(source, 0..3), Some(4..7));
        assert_eq!(selected_code_range(source, 4..7), Some(12..15));
        assert_eq!(selected_code_range(source, 0..13), Some(4..25));
    }

    #[test]
    fn selected_source_range_maps_literal_backslashes_in_indented_code() {
        let source = "    one\n    a\\\\b";
        assert_eq!(selected_code_range(source, 5..6), Some(13..14));
        assert_eq!(selected_code_range(source, 6..7), Some(14..15));
        assert_eq!(selected_code_range(source, 5..7), Some(13..15));
    }

    #[test]
    fn selected_source_range_maps_fenced_code_nested_in_a_list() {
        let source = "- ```rust\n  one\n  two\n  ```";
        assert_eq!(selected_code_range(source, 0..3), Some(12..15));
        assert_eq!(selected_code_range(source, 4..7), Some(18..21));
        assert_eq!(selected_code_range(source, 0..7), Some(12..21));
    }

    #[test]
    fn selected_source_range_maps_literal_backslashes_in_nested_fences() {
        for source in ["- ```\n  a\\\\b\n  ```", "> ```\n> a\\\\b\n> ```"] {
            assert_eq!(selected_code_range(source, 1..2), Some(9..10));
            assert_eq!(selected_code_range(source, 2..3), Some(10..11));
        }
    }

    fn task_markers(block: &BlockNode, markers: &mut Vec<Range<usize>>) {
        match block {
            BlockNode::ListItem {
                children,
                task_marker,
                ..
            } => {
                markers.extend(task_marker.map(|span| span.start..span.end));
                children
                    .iter()
                    .for_each(|child| task_markers(child, markers));
            }
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::List { children, .. } => children
                .iter()
                .for_each(|child| task_markers(child, markers)),
            _ => {}
        }
    }

    #[test]
    fn task_marker_is_the_bracketed_check_wherever_the_item_text_starts() {
        for (source, marker) in [
            // The item text opens with a `[` of its own.
            ("- [ ] [link](https://example.com)", "[ ]"),
            ("> - [x] quoted", "[x]"),
            ("- [X]\n  on the next line", "[X]"),
            (
                "- [a]: https://example.com\n  [ ] after a definition",
                "[ ]",
            ),
        ] {
            let document = parse(source, &mut NodeContext::default()).unwrap();
            let mut markers = Vec::new();
            for block in document.blocks.iter() {
                task_markers(block, &mut markers);
            }
            let start = source.rfind(marker).unwrap();
            assert_eq!(markers, vec![start..start + marker.len()], "{source:?}");
        }
    }

    #[test]
    fn selected_source_range_maps_fenced_code_nested_in_a_blockquote() {
        let source = "> ```\n> one\n> two\n> ```";
        assert_eq!(selected_code_range(source, 0..3), Some(8..11));
        assert_eq!(selected_code_range(source, 4..7), Some(14..17));
        assert_eq!(selected_code_range(source, 0..7), Some(8..17));
    }

    #[test]
    fn selected_source_range_maps_fenced_code_with_blank_lines_and_repeated_text() {
        let source = "```\nsame\n\nsame\n```";
        assert_eq!(selected_code_range(source, 0..4), Some(4..8));
        assert_eq!(selected_code_range(source, 6..10), Some(10..14));
        assert_eq!(selected_code_range(source, 0..10), Some(4..14));
    }

    #[test]
    fn selected_source_range_maps_the_whole_markdown_escape() {
        assert_eq!(selected_rendered_range(r"\*", 0..1), Some(0..2));
    }

    #[test]
    fn selected_source_range_maps_text_after_an_escape_character_for_character() {
        let source = r"\*abc";
        assert_eq!(select_rendered_range(source, 0..1), 0..2);
        assert_eq!(select_rendered_range(source, 2..3), 3..4);
        assert_eq!(select_rendered_range(source, 0..2), 0..3);
        // Only punctuation escapes, so a backslash before a letter is text.
        let source = r"\été";
        assert_eq!(select_rendered_range(source, 0..1), 0..1);
        assert_eq!(select_rendered_range(source, 1..3), 1..3);
    }

    #[test]
    fn selected_source_range_maps_after_an_escaped_backslash() {
        let source = r"a\\b";
        assert_eq!(select_rendered_range(source, 1..2), 1..3);
        assert_eq!(select_rendered_range(source, 2..3), 3..4);
        assert_eq!(select_rendered_range(source, 1..3), 1..4);

        let repeated = r"\\\\b";
        assert_eq!(select_rendered_range(repeated, 2..3), 4..5);
    }

    #[test]
    fn selected_source_range_does_not_borrow_an_escape_from_the_previous_node() {
        let source = r"a\\$x$";
        assert_eq!(select_rendered_range(source, 2..3), 3..4);
        assert_eq!(select_rendered_range(source, 1..3), 1..4);
    }

    #[test]
    fn selected_source_range_does_not_shift_a_hard_break_after_an_escape() {
        let source = "a\\\\  \nb";
        assert_eq!(select_rendered_range(source, 2..3), 3..6);
        assert_eq!(select_rendered_range(source, 1..3), 1..6);
    }

    /// HERDR (B16): Markdown text keeps repeated spaces, tabs, spaces across a
    /// dropped HTML comment, and the space produced by a line ending after `<br>`
    /// (matching 1ccf011).
    #[test]
    fn markdown_preserves_whitespace_across_runs_comments_and_breaks() {
        let mut cx = NodeContext::default();
        let document = parse(
            "left    right\n\na\t\tb\n\ntwo  spaces\n\nText <!-- note --> after.\n\nline one<br>\nline two",
            &mut cx,
        )
        .unwrap();
        let paragraphs: Vec<String> = document
            .blocks
            .iter()
            .filter_map(|block| match block {
                BlockNode::Paragraph(paragraph) => Some(
                    paragraph
                        .children
                        .iter()
                        .map(|node| node.text.as_ref())
                        .collect(),
                ),
                _ => None,
            })
            .collect();
        assert_eq!(
            paragraphs,
            [
                "left    right",
                "a\t\tb",
                "two  spaces",
                "Text  after.",
                "line one\n line two",
            ]
        );
    }

    /// A code span keeps its white space alongside unfolded surrounding text.
    #[test]
    fn white_space_in_code_spans_stays_intact() {
        for (source, expected) in [
            ("x `  y`", "x   y"),
            ("`  y` x", "  y x"),
            ("x *`  y`*", "x   y"),
        ] {
            let mut cx = NodeContext::default();
            let document = parse(source, &mut cx).unwrap();
            let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
                panic!("expected paragraph");
            };
            let text: String = paragraph
                .children
                .iter()
                .map(|node| node.text.as_ref())
                .collect();
            assert_eq!(text, expected, "source {source:?}");
        }
    }

    #[test]
    fn selected_source_range_maps_unfolded_space_runs() {
        let source = "two  spaces";
        // Rendered "two  spaces" maps 1:1 with source bytes.
        assert_eq!(select_rendered_range(source, 0..5), 0..5);
        assert_eq!(select_rendered_range(source, 3..5), 3..5);
        assert_eq!(select_rendered_range(source, 5..11), 5..11);
    }

    #[test]
    fn selected_source_range_maps_across_a_dropped_comment() {
        let source = "Text <!-- note --> after.";
        // Rendered "Text  after." keeps both spaces around the dropped comment.
        assert_eq!(select_rendered_range(source, 0..4), 0..4);
        assert_eq!(select_rendered_range(source, 6..12), 19..25);
    }

    #[test]
    fn selected_source_range_maps_after_a_br_newline() {
        let source = "line one<br>\nline two";
        // Rendered "line one\n line two" (18 bytes): "line two" starts at 10,
        // mapping to source bytes 13..21 ("line one<br>\n" is 13 bytes).
        assert_eq!(selected_rendered_range(source, 10..18), Some(13..21));
    }

    #[test]
    fn selected_source_range_includes_a_trailing_inline_image() {
        let source = "before ![alt](image.png)";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let image = paragraph
            .children
            .iter()
            .find(|child| child.image.is_some())
            .expect("expected image");
        let mut state = image.state.lock().unwrap();
        state.set_text("before ".into());
        state.selection = Some((0..7).into());
        drop(state);

        assert_eq!(document.selected_source_range(), Some(0..source.len()));
    }

    #[test]
    fn selected_source_range_includes_a_leading_inline_image() {
        let source = "![alt](image.png) after";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let mut state = paragraph.state.lock().unwrap();
        state.set_text(" after".into());
        state.selection = Some((0..6).into());
        drop(state);

        assert_eq!(document.selected_source_range(), Some(0..source.len()));
    }

    #[test]
    fn selected_source_range_includes_an_enclosed_inline_image() {
        let source = "before ![alt](image.png) after";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let image = paragraph
            .children
            .iter()
            .find(|child| child.image.is_some())
            .expect("expected image");
        let mut before = image.state.lock().unwrap();
        before.set_text("before ".into());
        before.selection = Some((0..7).into());
        drop(before);
        let mut after = paragraph.state.lock().unwrap();
        after.set_text(" after".into());
        after.selection = Some((0..6).into());
        drop(after);

        assert_eq!(document.selected_source_range(), Some(0..source.len()));
    }

    #[test]
    fn selected_source_range_excludes_an_unreached_inline_image() {
        let source = "before ![alt](image.png) after";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let image = paragraph
            .children
            .iter()
            .find(|child| child.image.is_some())
            .expect("expected image");
        let mut before = image.state.lock().unwrap();
        before.set_text("before ".into());
        before.selection = Some((0..3).into());
        drop(before);

        assert_eq!(document.selected_source_range(), Some(0..3));

        image.state.lock().unwrap().selection = None;
        let after_start = source.find("after").unwrap();
        let mut after = paragraph.state.lock().unwrap();
        after.set_text(" after".into());
        after.selection = Some((2..6).into());
        drop(after);

        assert_eq!(
            document.selected_source_range(),
            Some(after_start + 1..source.len())
        );
    }

    #[test]
    fn selected_source_range_includes_consecutive_inline_images() {
        let source = "![first](one.png)![second](two.png) after";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let mut state = paragraph.state.lock().unwrap();
        state.set_text(" after".into());
        state.selection = Some((0..6).into());
        drop(state);

        assert_eq!(document.selected_source_range(), Some(0..source.len()));
    }

    #[test]
    fn selected_source_range_maps_decoded_entity_to_its_source_syntax() {
        let source = "A &amp; B";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        assert_eq!(paragraph.text(), "A & B");

        assert_eq!(selected_rendered_range(source, 2..3), Some(2..7));
    }

    #[test]
    fn selected_source_range_maps_around_named_and_numeric_entities() {
        let source = "Copyright &copy; &#x1F600; &#169; 2024";
        assert_eq!(selected_rendered_range(source, 0..9), Some(0..9));
        assert_eq!(selected_rendered_range(source, 10..12), Some(10..16));
        assert_eq!(selected_rendered_range(source, 13..17), Some(17..26));
        assert_eq!(selected_rendered_range(source, 18..20), Some(27..33));
        assert_eq!(selected_rendered_range(source, 21..25), Some(34..38));
        assert_eq!(selected_rendered_range(source, 8..22), Some(8..35));
    }

    #[test]
    fn selected_source_range_maps_soft_breaks_with_source_prefixes() {
        assert_eq!(selected_rendered_range("a\n   b", 0..1), Some(0..1));
        assert_eq!(selected_rendered_range("a\n   b", 2..3), Some(5..6));
        assert_eq!(selected_rendered_range("a\n   b", 0..3), Some(0..6));

        assert_eq!(selected_rendered_range("> a\n> b", 0..1), Some(2..3));
        assert_eq!(selected_rendered_range("> a\n> b", 2..3), Some(6..7));
        assert_eq!(selected_rendered_range("> a\n> b", 0..3), Some(2..7));

        assert_eq!(selected_rendered_range("- a\n  b", 0..1), Some(2..3));
        assert_eq!(selected_rendered_range("- a\n  b", 2..3), Some(6..7));
        assert_eq!(selected_rendered_range("- a\n  b", 0..3), Some(2..7));
    }

    #[test]
    fn selected_source_range_maps_soft_breaks_with_trailing_spaces_and_crlf() {
        assert_eq!(selected_rendered_range("a \nb", 0..1), Some(0..1));
        assert_eq!(selected_rendered_range("a \nb", 1..2), Some(2..3));
        assert_eq!(selected_rendered_range("a \nb", 2..3), Some(3..4));
        assert_eq!(selected_rendered_range("a \nb", 0..3), Some(0..4));

        assert_eq!(selected_rendered_range("a \r\nb", 1..2), Some(2..4));
        assert_eq!(selected_rendered_range("a \r\nb", 2..3), Some(4..5));

        assert_eq!(selected_rendered_range("a\r\nb", 0..1), Some(0..1));
        assert_eq!(selected_rendered_range("a\r\nb", 2..3), Some(3..4));
        assert_eq!(selected_rendered_range("a\r\nb", 0..3), Some(0..4));
    }

    #[test]
    fn test_nested_emphasis_merges_text_marks() {
        let mut cx = NodeContext::default();
        let document = parse("This has **_bold and italic_** text.", &mut cx).unwrap();

        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };

        let bold_italic = paragraph
            .children
            .iter()
            .find(|child| child.text.as_ref() == "bold and italic")
            .expect("expected emphasized text");

        assert!(
            bold_italic
                .marks
                .iter()
                .any(|(_, mark)| mark.bold && mark.italic),
            "nested emphasis should produce a bold and italic mark"
        );
    }

    #[test]
    fn test_reference_images() {
        for (reference, alt) in [
            ("![Alt &amp; text][PiCtUrE]", "Alt & text"),
            ("![picture][]", "picture"),
            ("![picture]", "picture"),
        ] {
            for destination in [
                "https://example.com/image.png",
                "./image.png",
                "file:///image.png",
                "data:image/png;base64,iVBORw0KGgo=",
            ] {
                let source =
                    format!("Before {reference} after.\n\n[picture]: {destination} \"Title\"\n");
                let mut cx = NodeContext {
                    offset: 17,
                    ..Default::default()
                };
                let document = parse(&source, &mut cx).unwrap();
                let paragraph = document.blocks.iter().find_map(first_paragraph).unwrap();
                assert_eq!(paragraph.children.len(), 3, "{source}");
                assert_eq!(paragraph.children[0].text.as_ref(), "Before ");
                assert_eq!(paragraph.children[2].text.as_ref(), " after.");
                let image = paragraph.children[1].as_image().expect("reference image");
                assert_eq!(image.url.as_ref(), destination);
                assert_eq!(image.alt.as_deref(), Some(alt));
                assert_eq!(image.title.as_deref(), Some("Title"));
                assert_eq!(
                    image.span,
                    Some(Span {
                        start: 24,
                        end: 24 + reference.len()
                    })
                );
                assert_eq!(image.width, None);
                assert_eq!(image.height, None);
                match image.source() {
                    gpui::ImageSource::Image(_) => assert!(destination.starts_with("data:")),
                    gpui::ImageSource::Resource(gpui::Resource::Uri(uri)) => {
                        assert!(!destination.starts_with("data:"));
                        assert_eq!(uri.as_ref(), destination);
                    }
                    _ => panic!("unexpected image source"),
                }
            }
        }
    }

    #[test]
    fn test_reference_image_definition_lookup() {
        let source = "![alt][Some   LABEL]\n\n> [some label]: first.png\n\n[some label]: second.png \"Ignored\"\n";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        let paragraph = document.blocks.iter().find_map(first_paragraph).unwrap();
        let image = paragraph.children[0].as_image().expect("reference image");
        assert_eq!(image.url.as_ref(), "first.png");
        assert_eq!(image.title, None);
        assert_eq!(image.alt.as_deref(), Some("alt"));

        let source = "[picture]: image.png\n\n[![alt][picture]](https://example.com)";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        let paragraph = document.blocks.iter().find_map(first_paragraph).unwrap();
        let image = paragraph.children[0]
            .as_image()
            .expect("linked reference image");
        assert_eq!(image.url.as_ref(), "image.png");
        assert_eq!(
            image.link.as_ref().unwrap().url.as_ref(),
            "https://example.com"
        );

        let source = "![missing][unknown] ![collapsed][] ![shortcut]";
        let document = parse(source, &mut NodeContext::default()).unwrap();
        let paragraph = document.blocks.iter().find_map(first_paragraph).unwrap();
        assert_eq!(paragraph.text(), source);
        assert!(
            paragraph
                .children
                .iter()
                .all(|child| child.as_image().is_none())
        );
    }

    #[test]
    fn test_inline_html_image_stays_in_markdown_paragraph() {
        let mut cx = NodeContext::default();
        let document = parse(
            r#"Before <img src="https://example.com/avatar.png" alt="Avatar" width="32" height="32" /> after."#,
            &mut cx,
        )
        .unwrap();

        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };

        assert_eq!(paragraph.children.len(), 3);
        assert_eq!(paragraph.children[0].text.as_ref(), "Before ");
        assert_eq!(paragraph.children[2].text.as_ref(), " after.");

        let image = paragraph.children[1]
            .image
            .as_ref()
            .expect("expected inline html image");
        assert_eq!(image.url.as_ref(), "https://example.com/avatar.png");
        assert_eq!(image.width, Some(gpui::px(32.).into()));
        assert_eq!(image.height, Some(gpui::px(32.).into()));
    }

    #[test]
    fn test_inline_html_image_without_size_stays_in_markdown_paragraph() {
        let mut cx = NodeContext::default();
        let document = parse(
            r#"Before <img src="https://avatars.githubusercontent.com/u/5518"> after."#,
            &mut cx,
        )
        .unwrap();

        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };

        assert_eq!(paragraph.children.len(), 3);
        assert_eq!(paragraph.children[0].text.as_ref(), "Before ");
        assert_eq!(paragraph.children[2].text.as_ref(), " after.");

        let image = paragraph.children[1]
            .image
            .as_ref()
            .expect("expected inline html image");
        assert_eq!(
            image.url.as_ref(),
            "https://avatars.githubusercontent.com/u/5518"
        );
        assert_eq!(image.width, None);
        assert_eq!(image.height, None);
    }

    /// A CommonMark soft break — a bare line ending inside a paragraph —
    /// reflows to a space, so prose hard-wrapped in the source fills the
    /// available width instead of keeping the source's line structure.
    ///
    /// Every line ending CommonMark recognises has to collapse, not just LF:
    /// mdast passes the source's bytes through, so a CRLF document would
    /// otherwise strand its carriage return in the middle of the line.
    #[test]
    fn test_soft_break_reflows_to_space() {
        for source in [
            "this sentence\ncontinues as a soft wrap",
            "this sentence\r\ncontinues as a soft wrap",
            "this sentence\rcontinues as a soft wrap",
        ] {
            let mut cx = NodeContext::default();
            let document = parse(source, &mut cx).unwrap();

            let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
                panic!("expected paragraph");
            };

            assert_eq!(paragraph.children.len(), 1, "source: {source:?}");
            assert_eq!(
                paragraph.children[0].text.as_ref(),
                "this sentence continues as a soft wrap",
                "source: {source:?}"
            );
        }
    }

    /// The two breaks stay distinguishable in one paragraph: the soft one
    /// reflows into the run, the hard one keeps its own newline node.
    ///
    /// This is the invariant the soft-break collapse rests on — a hard break
    /// arrives as `Node::Break` and never as a newline inside `Node::Text`.
    #[test]
    fn test_soft_break_reflows_while_hard_break_survives() {
        let mut cx = NodeContext::default();
        let document = parse("a\nb  \nc", &mut cx).unwrap();

        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };

        let texts: Vec<_> = paragraph
            .children
            .iter()
            .map(|child| child.text.as_ref())
            .collect();
        assert_eq!(texts, ["a b", "\n", "c"]);
    }

    /// A CommonMark hard break — two trailing spaces or a trailing backslash —
    /// renders as a newline, instead of joining the two lines.
    #[test]
    fn test_hard_break_renders_newline() {
        for source in [
            "Owner: Jane  \nPersona: assistant",
            "Owner: Jane\\\nPersona: assistant",
        ] {
            let mut cx = NodeContext::default();
            let document = parse(source, &mut cx).unwrap();

            let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
                panic!("expected paragraph");
            };

            assert_eq!(paragraph.children.len(), 3, "source: {source:?}");
            assert_eq!(paragraph.children[0].text.as_ref(), "Owner: Jane");
            assert_eq!(paragraph.children[1].text.as_ref(), "\n");
            assert_eq!(paragraph.children[2].text.as_ref(), "Persona: assistant");
        }
    }

    #[test]
    fn yaml_frontmatter_is_disabled_by_default() {
        let source = "---\nSome text\n---";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();

        assert!(matches!(
            document.blocks[0],
            BlockNode::HorizontalRule { .. }
        ));
        let BlockNode::Heading {
            level, children, ..
        } = &document.blocks[1]
        else {
            panic!("expected setext heading");
        };
        assert_eq!(*level, 2);
        assert_eq!(children.text(), "Some text");
    }

    #[test]
    fn non_mapping_yaml_frontmatter_falls_back_to_code_block() {
        let extensions = MarkdownExtensions::default().frontmatter();
        let mut cx = NodeContext {
            markdown_extensions: extensions.into(),
            ..NodeContext::default()
        };
        let document = parse("---\n- name: example\n---", &mut cx).unwrap();

        let BlockNode::CodeBlock(code_block) = &document.blocks[0] else {
            panic!("expected YAML code block fallback");
        };
        assert_eq!(code_block.lang().as_deref(), Some("yml"));
        assert_eq!(code_block.code().as_ref(), "- name: example");
    }

    #[test]
    fn fenced_yaml_remains_a_code_block() {
        let mut cx = NodeContext::default();
        let document = parse("```yaml\nname: example\n```", &mut cx).unwrap();

        let BlockNode::CodeBlock(code_block) = &document.blocks[0] else {
            panic!("expected fenced YAML code block");
        };
        assert_eq!(code_block.lang().as_deref(), Some("yaml"));
        assert_eq!(code_block.code().as_ref(), "name: example");
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Ticker {
        symbol: String,
    }

    fn parse_ticker_block(node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Paragraph(paragraph) = node else {
            return None;
        };
        let [Node::Text(text)] = paragraph.children.as_slice() else {
            return None;
        };
        let symbol = text.value.strip_prefix('$')?.to_string();
        let node_text = format!("${symbol}");

        Some(
            MarkdownNode::new("ticker", Ticker { symbol })
                .text(node_text)
                .markdown(cx.node_source(node).unwrap_or_default()),
        )
    }

    #[test]
    fn custom_block_parser_converts_ticker_syntax_to_custom_node() {
        let extensions = MarkdownExtensions::default().block_parser(parse_ticker_block);

        let mut cx = NodeContext {
            markdown_extensions: extensions.into(),
            ..NodeContext::default()
        };
        let document = parse("$TSLA.US", &mut cx).unwrap();

        let BlockNode::Custom { node, .. } = &document.blocks[0] else {
            panic!("expected custom markdown node");
        };
        assert_eq!(node.name(), "ticker");
        assert_eq!(node.as_text(), "$TSLA.US");
        assert_eq!(node.as_markdown(), "$TSLA.US");
        assert_eq!(
            node.data::<Ticker>(),
            Some(&Ticker {
                symbol: "TSLA.US".to_string()
            })
        );
        assert_eq!(document.text(), "$TSLA.US\n");
        assert_eq!(document.to_markdown(), "$TSLA.US");
    }

    struct TickerPlugin {
        name: &'static str,
    }

    #[test]
    fn inline_math_is_enabled_by_default_and_respects_code_and_escapes() {
        let extensions = MarkdownExtensions::default().plugin(
            crate::text::markdown_ext::TestInlinePlugin::new("formula").parse_with(|node, _| {
                let Node::InlineMath(math) = node else {
                    return None;
                };
                assert_eq!(math.value, "x");
                Some(MarkdownNode::new("formula", ()).text("formula"))
            }),
        );
        let mut cx = NodeContext {
            markdown_extensions: extensions.into(),
            ..Default::default()
        };
        let document = parse(r"$x$ `$code$` \$escaped\$", &mut cx).unwrap();
        assert_eq!(document.text(), "formula $code$ $escaped$\n");
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        assert_eq!(
            paragraph
                .children
                .iter()
                .filter(|node| node.custom.is_some())
                .count(),
            1
        );
    }

    #[test]
    fn inline_extensions_preserve_nodes_inside_marks_and_global_source_ranges() {
        let source = "中文 **before $x^2$ after** and `$ignored$`";
        let extensions = MarkdownExtensions::default().plugin(
            crate::text::markdown_ext::TestInlinePlugin::new("test").parse_with(|node, cx| {
                let Node::InlineMath(math) = node else {
                    return None;
                };
                assert_eq!(cx.node_source(node), Some("$x^2$"));
                Some(MarkdownNode::new("formula", math.value.clone()).text("x²"))
            }),
        );
        let mut cx = NodeContext {
            offset: 50,
            markdown_extensions: extensions.into(),
            ..Default::default()
        };
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        let objects: Vec<_> = paragraph
            .children
            .iter()
            .filter_map(|node| node.custom.as_ref())
            .collect();
        assert_eq!(objects.len(), 1);
        let object = objects[0];
        let start = source.find("$x^2$").unwrap() + 50;
        assert_eq!(object.source_range(), Some(start..start + 5));
        assert_eq!(object.as_text(), "x²");
        assert_eq!(object.as_markdown(), "$x^2$");
        assert_eq!(object.accessibility_name(), "x²");
        assert_eq!(document.text(), "中文 before x² after and $ignored$\n");
        assert!(document.to_markdown().contains("**before $x^2$ after**"));
    }

    #[test]
    fn block_math_parses_as_a_block_and_falls_back_to_a_code_block() {
        // `$$` is a block fence. With only the inline construct enabled it was
        // swallowed as one long inline formula, so a block plugin matching
        // `Node::Math` never fired.
        let source = "$$\n\\sum_{i=1}^{n} i\n$$";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        let BlockNode::CodeBlock(code) = &document.blocks[0] else {
            panic!("expected a code block fallback")
        };
        assert_eq!(code.code(), "\\sum_{i=1}^{n} i");
        assert!(document.to_markdown().contains("\\sum_{i=1}^{n} i"));
    }

    fn bold_runs(paragraph: &Paragraph) -> Vec<String> {
        paragraph
            .children
            .iter()
            .flat_map(|node| {
                node.marks
                    .iter()
                    .filter(|(_, mark)| mark.bold)
                    .map(|(range, _)| node.text[range.clone()].to_string())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn unclaimed_inline_math_parses_its_span_as_prose() {
        // Two dollar amounts pair up into an unclaimed math span. What lies
        // between them is ordinary prose: inline HTML there must still pair
        // with the tags outside the span, and emphasis inside it must render.
        let source =
            "EPS of <strong>$1.56</strong> beat the <strong>$1.50</strong> consensus, *up $2*";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        assert_eq!(
            document.text(),
            "EPS of $1.56 beat the $1.50 consensus, up $2\n"
        );
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        assert_eq!(bold_runs(paragraph), ["$1.56", "$1.50"]);
        assert!(paragraph.children.iter().any(|node| {
            node.marks
                .iter()
                .any(|(range, mark)| mark.italic && node.text[range.clone()] == *"up $2")
        }));
        assert!(document.to_markdown().contains("$1.56"));
    }

    #[test]
    fn claimed_inline_math_survives_prose_flattening() {
        let extensions = MarkdownExtensions::default().plugin(
            crate::text::markdown_ext::TestInlinePlugin::new("formula").parse_with(|node, _| {
                let Node::InlineMath(math) = node else {
                    return None;
                };
                Some(MarkdownNode::new("formula", ()).text(format!("[{}]", math.value)))
            }),
        );
        let mut cx = NodeContext {
            markdown_extensions: extensions.into(),
            ..Default::default()
        };
        let document = parse("area $x^2$ costs $5 and $10", &mut cx).unwrap();
        assert_eq!(document.text(), "area [x^2] costs [5 and ]10\n");
    }

    #[test]
    fn raw_html_off_keeps_html_as_text() {
        // HERDR: content inside raw HTML blocks and tag attributes stays literal
        // rather than being parsed as Markdown emphasis, entities, or images.
        let block = "<div>\n*literal* &amp;\n![image](https://example.com/x.png)\n</div>";
        let source = format!(
            "a <b>bold</b> <img src=\"https://example.com/x.png\" alt=\"*literal* &amp;\"> <https://example.com>\n\n{block}"
        );

        let mut cx = NodeContext::default();
        let document = parse(&source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        assert_eq!(bold_runs(paragraph), ["bold"]);

        let mut cx = NodeContext {
            markdown_extensions: Arc::new(MarkdownExtensions::default().raw_html(false)),
            ..Default::default()
        };
        let document = parse(&source, &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!("expected paragraph");
        };
        let text = paragraph.text();
        assert!(
            text.starts_with(
                r#"a <b>bold</b> <img src="https://example.com/x.png" alt="*literal* &amp;"> "#
            ),
            "{text}"
        );
        assert!(bold_runs(paragraph).is_empty());
        assert!(paragraph.children.iter().all(|child| child.image.is_none()));
        assert!(
            paragraph
                .children
                .iter()
                .any(|child| child.marks.iter().any(|(_, mark)| mark.link.is_some())),
            "an autolink is not HTML and stays a link"
        );
        let BlockNode::Paragraph(literal_block) = &document.blocks[1] else {
            panic!("expected the HTML block as a paragraph");
        };
        assert_eq!(literal_block.text(), block);
        assert!(
            literal_block
                .children
                .iter()
                .all(|child| child.image.is_none())
        );
    }

    #[test]
    fn inline_html_formatting_tags_pair_across_siblings() {
        let source = "a <strong>b *c* <em>d</em></strong> e <b>f</b> <i>g</i> <del>h</del> <br> <strong>unclosed";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        // HERDR (B16): whitespace after <br> stays unfolded.
        assert_eq!(document.text(), "a b c d e f g h \n unclosed\n");
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        assert_eq!(bold_runs(paragraph), ["b c d", "f"]);
        let marked = |predicate: fn(&TextMark) -> bool| -> Vec<String> {
            paragraph
                .children
                .iter()
                .flat_map(|node| {
                    node.marks
                        .iter()
                        .filter(|(_, mark)| predicate(mark))
                        .map(|(range, _)| node.text[range.clone()].to_string())
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        assert_eq!(marked(|mark| mark.italic), ["c", "d", "g"]);
        assert_eq!(marked(|mark| mark.strikethrough), ["h"]);
    }

    fn highlight_runs(paragraph: &Paragraph) -> Vec<(String, gpui::Hsla)> {
        paragraph
            .children
            .iter()
            .flat_map(|node| {
                node.marks
                    .iter()
                    .filter_map(|(range, mark)| {
                        mark.highlight
                            .map(|color| (node.text[range.clone()].to_string(), color))
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Inline `<mark>` is paired like `<strong>` and keeps the same color
    /// rules as the block HTML path: default yellow, `color`, then
    /// `style="background-color"`.
    #[test]
    fn inline_html_mark_applies_highlight_colors() {
        let source = concat!(
            r#"Plain <mark>highlighted</mark> text and "#,
            r##"<mark data_id="1" color="#ff000059">red</mark> and "##,
            r#"<mark style="background-color: #336699">hex</mark>."#
        );
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        assert_eq!(document.text(), "Plain highlighted text and red and hex.\n");
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        assert_eq!(
            highlight_runs(paragraph),
            [
                ("highlighted".into(), gpui::rgb(0xfef08a).into()),
                (
                    "red".into(),
                    gpui::Rgba::try_from("#ff000059").unwrap().into()
                ),
                (
                    "hex".into(),
                    gpui::Rgba::try_from("#336699").unwrap().into()
                ),
            ]
        );
    }

    /// HERDR (B37): inline `<kbd>` and `<code>` carry the code mark.
    #[test]
    fn inline_kbd_and_code_tags_draw_as_code() {
        let mut cx = NodeContext::default();
        let document = parse("Press <kbd>Cmd</kbd> and <code>x</code>.", &mut cx).unwrap();
        assert_eq!(document.text(), "Press Cmd and x.\n");
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        let code: Vec<String> = paragraph
            .children
            .iter()
            .flat_map(|node| {
                node.marks
                    .iter()
                    .filter(|(_, mark)| mark.code)
                    .map(|(range, _)| node.text[range.clone()].to_string())
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(code, ["Cmd", "x"]);
    }

    #[test]
    fn unclaimed_inline_math_keeps_its_literal_source() {
        // Math parsing is on by default, so prose that merely contains dollar
        // signs parses as a math node. With no plugin to render it, the text
        // must survive display and a Markdown round trip untouched.
        let source = "spent $5 and $10 today";
        let mut cx = NodeContext::default();
        let document = parse(source, &mut cx).unwrap();
        assert_eq!(document.text(), "spent $5 and $10 today\n");
        assert!(document.to_markdown().contains("spent $5 and $10 today"));
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        assert!(paragraph.children.iter().all(|node| node.custom.is_none()));
    }

    #[test]
    fn inline_object_markdown_roundtrip_preserves_nested_emphasis() {
        for source in [
            "*before $x$ after*",
            "*before **$x$** after*",
            "**before *$x$* after**",
        ] {
            let mut cx = NodeContext {
                markdown_extensions: MarkdownExtensions::default()
                    .plugin(
                        crate::text::markdown_ext::TestInlinePlugin::new("test").parse_with(
                            |node, _| match node {
                                Node::InlineMath(math) => {
                                    Some(MarkdownNode::new("math", ()).text(math.value.clone()))
                                }
                                _ => None,
                            },
                        ),
                    )
                    .into(),
                ..Default::default()
            };
            let original = parse(source, &mut cx).unwrap();
            let markdown = original.to_markdown();
            let reparsed = parse(&markdown, &mut cx).unwrap();
            let BlockNode::Paragraph(before) = &original.blocks[0] else {
                panic!()
            };
            let BlockNode::Paragraph(after) = &reparsed.blocks[0] else {
                panic!()
            };
            let before_object = before
                .children
                .iter()
                .find(|node| node.custom.is_some())
                .unwrap();
            let after_object = after
                .children
                .iter()
                .find(|node| node.custom.is_some())
                .unwrap();
            assert_eq!(before.text(), after.text(), "{source} -> {markdown}");
            assert_eq!(
                before_object.marks, after_object.marks,
                "{source} -> {markdown}"
            );
        }
    }

    #[test]
    fn inline_parser_without_metadata_falls_back_to_original_source() {
        let mut cx = NodeContext {
            markdown_extensions: MarkdownExtensions::default()
                .plugin(
                    crate::text::markdown_ext::TestInlinePlugin::new("test").parse_with(
                        |node, _| {
                            matches!(node, Node::InlineCode(_))
                                .then(|| MarkdownNode::new("opaque", ()))
                        },
                    ),
                )
                .into(),
            ..Default::default()
        };
        let document = parse("`原子`", &mut cx).unwrap();
        let BlockNode::Paragraph(paragraph) = &document.blocks[0] else {
            panic!()
        };
        let node = paragraph.children[0].custom.as_ref().unwrap();
        assert_eq!(node.as_text(), "`原子`");
        assert_eq!(node.as_markdown(), "`原子`");
        assert_eq!(node.accessibility_name(), "`原子`");
    }

    impl TickerPlugin {
        fn new(name: &'static str) -> Self {
            Self { name }
        }
    }

    impl MarkdownPlugin for TickerPlugin {
        fn is_block(&self) -> bool {
            true
        }

        fn name(&self) -> &str {
            self.name
        }

        fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
            parse_ticker_block(node, cx)
        }

        fn render(
            &self,
            node: &MarkdownNode,
            _window: &mut gpui::Window,
            _cx: &mut gpui::App,
        ) -> impl gpui::IntoElement {
            gpui::div().child(node.as_text().to_string())
        }
    }

    #[test]
    fn custom_block_plugin_registers_parser_and_renderer() {
        let extensions = MarkdownExtensions::default().plugin(TickerPlugin::new("ticker"));

        let mut cx = NodeContext {
            markdown_extensions: extensions.into(),
            ..NodeContext::default()
        };
        let document = parse("$TSLA.US", &mut cx).unwrap();

        let BlockNode::Custom { node, .. } = &document.blocks[0] else {
            panic!("expected custom markdown node");
        };
        assert_eq!(node.name(), "ticker");
        assert_eq!(
            node.data::<Ticker>(),
            Some(&Ticker {
                symbol: "TSLA.US".to_string()
            })
        );
    }

    fn wikilink_cx() -> NodeContext {
        NodeContext {
            markdown_extensions: Arc::new(MarkdownExtensions::default().wikilinks(true)),
            ..Default::default()
        }
    }

    /// The text and link URL of each inline run of the first paragraph.
    fn runs(source: &str, mut cx: NodeContext) -> Vec<(String, Option<String>)> {
        let document = parse(source, &mut cx).unwrap();
        let paragraph = document
            .blocks
            .iter()
            .find_map(first_paragraph)
            .expect("expected paragraph");
        paragraph
            .children
            .iter()
            .map(|node| {
                let url = node
                    .marks
                    .iter()
                    .find_map(|(_, mark)| mark.link.as_ref())
                    .map(|link| link.url.to_string());
                (node.text.to_string(), url)
            })
            .collect()
    }

    fn run(text: &str, url: Option<&str>) -> (String, Option<String>) {
        (text.to_string(), url.map(str::to_string))
    }

    fn selected_wikilink_range(source: &str, selection: Range<usize>) -> Option<Range<usize>> {
        let mut cx = wikilink_cx();
        let document = parse(source, &mut cx).unwrap();
        let paragraph = document
            .blocks
            .iter()
            .find_map(first_paragraph)
            .expect("expected paragraph");
        let rendered = paragraph.text();
        let mut state = paragraph.state.lock().unwrap();
        state.set_text(rendered.into());
        state.selection = Some(selection.into());
        drop(state);
        document.selected_source_range()
    }

    #[test]
    fn markdown_rs_keeps_a_wikilink_in_one_text_node() {
        let source = "See [[design-docs/a]] and [[b|the B doc]].";
        let root =
            markdown::to_mdast(source, &MarkdownExtensions::default().parse_options()).unwrap();
        let Node::Paragraph(paragraph) = &root.children().unwrap()[0] else {
            panic!("expected paragraph");
        };
        let [Node::Text(text)] = paragraph.children.as_slice() else {
            panic!("expected one text node, got {:?}", paragraph.children);
        };
        assert_eq!(text.value, source);
    }

    #[test]
    fn wikilinks_become_links_to_wiki_urls() {
        assert_eq!(
            runs("See [[design-docs/a]] and [[b|the B doc]].", wikilink_cx()),
            [
                run("See ", None),
                run("design-docs/a", Some("wiki:design-docs/a")),
                run(" and ", None),
                run("the B doc", Some("wiki:b")),
                run(".", None),
            ]
        );
    }

    #[test]
    fn wikilinks_are_literal_text_unless_enabled() {
        assert_eq!(
            runs("See [[a]] and [[b|B]].", NodeContext::default()),
            [run("See [[a]] and [[b|B]].", None)]
        );
    }

    #[test]
    fn adjacent_wikilinks_are_two_links() {
        assert_eq!(
            runs("[[a]][[b]]", wikilink_cx()),
            [run("a", Some("wiki:a")), run("b", Some("wiki:b"))]
        );
    }

    #[test]
    fn wikilink_target_and_label_are_trimmed() {
        assert_eq!(
            runs("[[ a b | the label ]]", wikilink_cx()),
            [run("the label", Some("wiki:a b"))]
        );
        assert_eq!(
            runs("[[ a b ]]", wikilink_cx()),
            [run("a b", Some("wiki:a b"))]
        );
    }

    #[test]
    fn malformed_wikilinks_stay_text() {
        for source in [
            "[[]]",
            "[[ ]]",
            "[[ | label]]",
            "[[x",
            "[[a\nb]]",
            "[[a]b]]",
        ] {
            let found = runs(source, wikilink_cx());
            assert!(
                found.iter().all(|(_, url)| url.is_none()),
                "{source:?} became a link: {found:?}"
            );
            let text: String = found.iter().map(|(text, _)| text.as_str()).collect();
            assert_eq!(text, source.replace('\n', " "));
        }
        assert_eq!(
            runs("[[[a]]", wikilink_cx()),
            [run("[", None), run("a", Some("wiki:a"))]
        );
    }

    #[test]
    fn wikilinks_in_code_are_not_links() {
        assert_eq!(
            runs("`[[a]]` and [[b]]", wikilink_cx())
                .iter()
                .filter(|(_, url)| url.is_some())
                .count(),
            1
        );
    }

    #[test]
    fn wikilinks_inside_emphasis_keep_the_emphasis() {
        let mut cx = wikilink_cx();
        let document = parse("*see [[a]]*", &mut cx).unwrap();
        let paragraph = document.blocks.iter().find_map(first_paragraph).unwrap();
        let (range, mark) = paragraph
            .children
            .iter()
            .flat_map(|node| node.marks.iter())
            .find(|(_, mark)| mark.link.is_some())
            .expect("link mark");
        assert_eq!(paragraph.text(), "see a");
        assert_eq!(range, &(4..5));
        assert_eq!(mark.link.as_ref().unwrap().url.as_ref(), "wiki:a");
        assert!(
            paragraph
                .children
                .iter()
                .flat_map(|node| node.marks.iter())
                .any(|(italic_range, mark)| mark.italic
                    && italic_range.start <= range.start
                    && range.end <= italic_range.end)
        );
    }

    #[test]
    fn selecting_a_wikilinks_text_maps_into_its_brackets() {
        let source = "See [[a]] then [[b|B]] end";
        let rendered = "See a then B end";
        let at = |needle: &str| rendered.find(needle).unwrap();

        // Text before, between and after the links maps as plain text does.
        assert_eq!(selected_wikilink_range(source, 0..3), Some(0..3));
        let then = at("then");
        let source_then = source.find("then").unwrap();
        assert_eq!(
            selected_wikilink_range(source, then..then + 4),
            Some(source_then..source_then + 4)
        );
        let end = at("end");
        let source_end = source.find("end").unwrap();
        assert_eq!(
            selected_wikilink_range(source, end..end + 3),
            Some(source_end..source_end + 3)
        );

        // The shown text maps to the target or label bytes.
        let target = source.find("a]]").unwrap();
        assert_eq!(
            selected_wikilink_range(source, at("a")..at("a") + 1),
            Some(target..target + 1)
        );
        let label = source.find("|B").unwrap() + 1;
        assert_eq!(
            selected_wikilink_range(source, at("B")..at("B") + 1),
            Some(label..label + 1)
        );
    }
}
