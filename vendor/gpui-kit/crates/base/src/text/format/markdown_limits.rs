//! HERDR (B44): what the reader takes on of a Markdown source.
//!
//! The `markdown` crate has no limits of its own: its work grows with the
//! square of what one block holds, and everything after it walks the tree by
//! recursion. A source past these limits is shown as the text it is. Past the
//! depth of `<details>` or of inline HTML marks only the innermost ones go.

use markdown::mdast::Node;

/// Nodes from the root to the deepest leaf. A nested list takes two per
/// level. Sized for the smallest stack the reader parses on, the 512 KiB of a
/// macOS dispatch worker, in a debug build.
pub(super) const MAX_DEPTH: usize = 64;
/// Elements from the document to the deepest one of an HTML block.
pub(super) const MAX_HTML_DEPTH: usize = 48;
/// Nodes the HTML parser may make of one HTML block.
pub(super) const MAX_HTML_NODES: usize = 50_000;
/// `<details>` in `<details>`, counted through the blocks between them.
pub(super) const MAX_DETAILS_DEPTH: usize = 16;
/// Inline HTML marks in inline HTML marks, such as `<b><i>`.
pub(super) const MAX_INLINE_HTML_DEPTH: usize = 32;

/// Bytes in one paragraph. A paragraph is shaped whole each time it is laid
/// out, also when a list view shows one line of it.
const MAX_PARAGRAPH: usize = 128 * 1024;

/// How much parsing a caller waits for, in estimated nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkdownBudget(u64);

impl MarkdownBudget {
    /// For a parse on a background thread.
    pub const BACKGROUND: Self = Self(10_000_000_000);
    /// For a parse while a view renders.
    pub const RENDER: Self = Self(250_000_000);
}

pub(super) fn within_budget(source: &str, budget: MarkdownBudget) -> bool {
    Estimate::default().run(source, budget.0)
}

/// Whether `source` holds too few delimiters to nest past a small stack.
pub(super) fn fits_any_stack(source: &str) -> bool {
    source.len() <= 4 * 1024
        && source.bytes().filter(|byte| matches!(byte, b'*' | b'_' | b'~')).count() <= 256
}

/// The weights are measured, in nanoseconds per pair, and rounded up.
#[derive(Default)]
struct Estimate {
    cost: u64,
    doc_lines: u64,
    doc_markup: u64,
    list_markers: u64,
    definitions: u64,
    block: Block,
}

/// The lines between two blank ones.
#[derive(Default)]
struct Block {
    bytes: usize,
    lines: u64,
    markup: u64,
    pipes: u64,
    images: u64,
    delimiter_runs: u64,
    /// Delimiters that may still open emphasis, by kind. A run that can open
    /// and close pairs for sure only with one of its own length, so where the
    /// lengths differ it lasts to the end of the block.
    openers: [u64; 4],
    lasting_openers: [u64; 4],
    run_len: [u64; 4],
    mixed_runs: [bool; 4],
}

impl Estimate {
    fn run(mut self, source: &str, budget: u64) -> bool {
        let mut fences = Fences::default();
        // The parser ends a line at a lone carriage return too.
        let lines = source.trim_start_matches('\u{feff}').lines();
        for line in lines.flat_map(|line| line.split('\r')) {
            self.doc_lines += 1;
            self.cost += self.doc_lines;
            if self.cost > budget {
                return false;
            }
            if fences.holds(line) {
                self.block = Block::default();
                continue;
            }
            if ends_a_block(line) {
                self.block = Block::default();
                continue;
            }
            let Some(text) = self.containers(line) else {
                return false;
            };
            self.block.bytes += text.len();
            if self.block.bytes > MAX_PARAGRAPH {
                return false;
            }
            self.block.lines += 1;
            self.cost += 2 * self.block.lines;
            if text.starts_with('[') && text.contains("]:") {
                self.definitions += 1;
                self.cost += 20 * self.definitions;
            }
            if !self.text(text, budget) {
                return false;
            }
        }
        self.cost <= budget
    }

    /// The line past its quote and list markers. `None` when they nest deeper
    /// than the reader draws.
    fn containers<'a>(&mut self, line: &'a str) -> Option<&'a str> {
        let mut rest = line.trim_start();
        let mut depth = 0;
        loop {
            if let Some(after) = rest.strip_prefix('>') {
                rest = after.trim_start();
            } else if let Some(after) = after_list_marker(rest) {
                self.list_markers += 1;
                self.cost += 3 * self.list_markers;
                rest = after.trim_start();
            } else {
                return Some(rest);
            }
            depth += 1;
            if depth > MAX_DEPTH {
                return None;
            }
        }
    }

    fn text(&mut self, text: &str, budget: u64) -> bool {
        let mut chars = text.chars().peekable();
        let mut before = ' ';
        while let Some(c) = chars.next() {
            match c {
                '*' | '_' | '~' => {
                    let mut len = 1;
                    while chars.next_if_eq(&c).is_some() {
                        len += 1;
                    }
                    self.delimiters(c, before, len, chars.peek().copied().unwrap_or(' '));
                }
                '|' => {
                    self.block.pipes += 1;
                    self.markup(self.block.pipes);
                }
                '!' if chars.peek() == Some(&'[') => {
                    self.block.images += 1;
                    self.markup(35 * self.block.images);
                }
                '[' | ']' | '<' | '`' | '$' | '&' | '\\' => self.markup(0),
                _ => {}
            }
            before = c;
            if self.cost > budget {
                return false;
            }
        }
        true
    }

    fn markup(&mut self, extra: u64) {
        self.doc_markup += 1;
        self.block.markup += 1;
        self.cost += extra + self.block.markup / 2 + self.doc_markup / 6;
    }

    fn delimiters(&mut self, mark: char, before: char, len: u64, after: char) {
        let edge = |c: char| c.is_whitespace() || c.is_ascii_punctuation();
        let opens = !after.is_whitespace() && (!after.is_ascii_punctuation() || edge(before));
        let closes = !before.is_whitespace() && (!before.is_ascii_punctuation() || edge(after));
        let kind = match (mark, len) {
            ('*', _) => 0,
            ('_', _) => 1,
            (_, 1) => 2,
            _ => 3,
        };
        let block = &mut self.block;
        block.delimiter_runs += 1;
        let runs = block.delimiter_runs;
        let nested = block.openers.iter().chain(&block.lasting_openers).sum::<u64>();
        let own = block.openers[kind] + block.lasting_openers[kind];
        let before_len = std::mem::replace(&mut block.run_len[kind], len);
        block.mixed_runs[kind] |= before_len != 0 && before_len != len;
        let is_sure = !block.mixed_runs[kind];
        let mut pairs = 0;
        if closes && own > 0 {
            pairs = own.min(len);
            if is_sure || !opens {
                let left = pairs.saturating_sub(block.openers[kind]);
                block.openers[kind] = block.openers[kind].saturating_sub(pairs);
                if is_sure {
                    block.lasting_openers[kind] -= left;
                }
            } else {
                block.lasting_openers[kind] += len;
            }
        } else if opens && closes {
            block.lasting_openers[kind] += len;
        } else if opens {
            block.openers[kind] += len;
        }
        self.markup(4 * runs + 230 * pairs * nested);
    }
}

/// Whether `line` ends the block before it, whatever that is: a blank line, a
/// line of a quote without text, or a thematic break.
fn ends_a_block(line: &str) -> bool {
    let is_space = |c: char| matches!(c, ' ' | '\t');
    if line.chars().all(is_space) {
        return true;
    }
    // Four columns in, a mark is the text of the paragraph it is in.
    let Some(text) = less_than_four_columns_in(line) else {
        return false;
    };
    let marks = text.chars().filter(|c| !is_space(*c)).count();
    if marks >= 3
        && text.starts_with(['-', '*', '_'])
        && text.chars().all(|c| is_space(c) || text.starts_with(c))
    {
        return true;
    }
    let mut rest = text;
    while let Some(after) = rest.strip_prefix('>') {
        if after.chars().all(is_space) {
            return true;
        }
        match less_than_four_columns_in(after.strip_prefix(' ').unwrap_or(after)) {
            Some(text) => rest = text,
            None => return false,
        }
    }
    false
}

fn less_than_four_columns_in(line: &str) -> Option<&str> {
    let text = line.trim_start_matches(' ');
    (line.len() - text.len() < 4).then_some(text)
}

fn after_list_marker(text: &str) -> Option<&str> {
    let rest = match text.strip_prefix(['-', '+', '*']) {
        Some(rest) => rest,
        None => text
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .strip_prefix(['.', ')'])
            .filter(|_| text.starts_with(|c: char| c.is_ascii_digit()))?,
    };
    (rest.is_empty() || rest.starts_with([' ', '\t'])).then_some(rest)
}

/// The fenced code at the left edge, whose text costs the parser nothing but
/// its lines. A fence this can't be sure of counts as text, so the estimate
/// holds where the parser reads the line another way.
#[derive(Default)]
struct Fences {
    open: Option<(char, usize)>,
    unsure: bool,
    past_first_line: bool,
}

impl Fences {
    fn holds(&mut self, line: &str) -> bool {
        let is_first_line = !std::mem::replace(&mut self.past_first_line, true);
        if let Some((mark, len)) = self.open {
            let text = line.trim_start_matches(' ');
            let closing = text.len() - text.trim_start_matches(mark).len();
            if line.len() - text.len() <= 3
                && closing >= len
                && text[closing..].trim_matches([' ', '\t']).is_empty()
            {
                self.open = None;
            }
            return true;
        }
        let text = line.trim_start();
        // Raw HTML, display math and front matter can hold a fence as text, and
        // where an indented fence ends depends on what it is in.
        self.unsure |= text.starts_with(['<', '$'])
            || (is_first_line && (text.starts_with("---") || text.starts_with("+++")))
            || (text.len() < line.len() && (text.starts_with("```") || text.starts_with("~~~")));
        let Some(mark) = line.chars().next().filter(|c| matches!(c, '`' | '~')) else {
            return false;
        };
        let len = line.len() - line.trim_start_matches(mark).len();
        if self.unsure || len < 3 || (mark == '`' && line[len..].contains('`')) {
            return false;
        }
        self.open = Some((mark, len));
        true
    }
}

/// Words an HTML source may hold. The HTML parser compares each attribute of a
/// tag with all before it, and what is an attribute only the parser knows.
const MAX_HTML_WORDS: usize = 60_000;

pub(super) fn html_words_within_limit(source: &str) -> bool {
    source
        .split(|c: char| c.is_whitespace() || matches!(c, '/' | '"' | '\''))
        .filter(|word| !word.is_empty())
        .nth(MAX_HTML_WORDS)
        .is_none()
}

/// Whether `root` nests deeper than [`MAX_DEPTH`].
pub(super) fn too_deep(root: &Node) -> bool {
    let mut open = vec![(root, 1)];
    while let Some((node, depth)) = open.pop() {
        if depth > MAX_DEPTH {
            return true;
        }
        open.extend(node.children().into_iter().flatten().map(|child| (child, depth + 1)));
    }
    false
}

/// Drops a tree of any depth. The drop the compiler writes recurses.
pub(super) fn dismantle(root: Node) {
    let mut nodes = vec![root];
    while let Some(mut node) = nodes.pop() {
        if let Some(children) = node.children_mut() {
            nodes.append(children);
        }
    }
}

/// About how much of a plain source one paragraph holds, so that a list view
/// lays out the paragraphs in sight and not the whole source.
const PLAIN_PARAGRAPH: usize = 4 * 1024;

/// `source` in pieces for plain paragraphs, with their offsets. A piece ends
/// at a line end where there is one.
pub(super) fn plain_pieces(source: &str) -> Vec<(usize, &str)> {
    let mut pieces = Vec::new();
    let mut start = 0;
    while source.len() - start > PLAIN_PARAGRAPH {
        let limit = source.floor_char_boundary(start + PLAIN_PARAGRAPH);
        match source[start..limit].rfind('\n') {
            Some(end) => {
                pieces.push((start, &source[start..start + end]));
                start += end + 1;
            }
            None => {
                pieces.push((start, &source[start..limit]));
                start = limit;
            }
        }
    }
    pieces.push((start, &source[start..]));
    pieces
}
