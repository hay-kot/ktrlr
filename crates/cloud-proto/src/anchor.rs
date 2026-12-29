//! Where a comment thread's lines are after a push. A ported copy of Hive's drive-server `core/anchor.go`: a range
//! whose lines all survived unchanged moves with them; otherwise the thread's quote is searched for in the new text,
//! nearest the old place, whole words first; with no match the thread is outdated and keeps its old lines, and every
//! later push searches for it again.
//!
//! It is in this crate because the ktrl daemon places the threads of a live share by the same rule (`Passages`).
//!
//! Lines are 1-based and count the front matter, as the reader numbers them. A final line without a newline counts.

/// A thread's place in one version of a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub thread_id: String,
    pub start_line: u32,
    pub end_line: u32,
    /// The rendered text the reader selected, as it was then.
    pub quote: String,
    pub outdated: bool,
}

/// Moves each anchor to `next`. `lines` maps the version the anchors were placed on to `next`; `None` when that
/// version is gone, so only the quote can find them.
pub fn reanchor(lines: Option<&LineMap>, next: &str, anchors: &[Anchor], html: bool) -> Vec<Anchor> {
    if anchors.is_empty() {
        return Vec::new();
    }
    let none = LineMap::default();
    let lines = lines.unwrap_or(&none);
    let mut source: Option<Normalized> = None;
    anchors
        .iter()
        .map(|a| {
            let mut a = a.clone();
            let mut hint = a.start_line;
            if !a.outdated {
                if let Some((start, end)) = lines.move_range(a.start_line, a.end_line) {
                    a.start_line = start;
                    a.end_line = end;
                    return a;
                }
                if let Some(mapped) = lines.first_mapped(a.start_line, a.end_line) {
                    hint = mapped;
                }
            }
            let source = source.get_or_insert_with(|| if html { normalize_html(next) } else { normalize_source(next) });
            match source.find(&normalize_quote(&a.quote), hint) {
                Some((start, end)) => {
                    a.start_line = start;
                    a.end_line = end;
                    a.outdated = false;
                }
                None => a.outdated = true,
            }
            a
        })
        .collect()
}

/// The lines of an HTML document's source that hold the text a reader selected in the rendered page: `quote`, with
/// the page text on each side of it (up to 32 characters, as `comments.js` sends) to tell repeated quotes apart. None
/// when the source does not hold the text: a script wrote it.
pub fn locate_html(content: &str, quote: &str, prefix: &str, suffix: &str) -> Option<(u32, u32)> {
    normalize_html(content).find_in_context(&normalize_quote(quote), &normalize_quote(prefix), &normalize_quote(suffix))
}

/// Where a Markdown document has a quote: the line it starts on, and the document's own words for it, without the marks that start a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    pub line: u32,
    pub text: String,
}

/// The words of a Markdown document, to find quotes in.
pub struct Passages<'a> {
    source: &'a str,
    plain: Words,
    /// Read when a quote is not in `plain`: the words without where the links point.
    without_targets: std::cell::OnceCell<Words>,
}

struct Words {
    normalized: Normalized,
    kept: Vec<(char, u32)>,
    /// For each byte of the normalized text, the character of `kept` it came from.
    from: Vec<usize>,
}

impl<'a> Passages<'a> {
    pub fn new(source: &'a str) -> Self {
        Passages { source, plain: Words::new(source, false), without_targets: std::cell::OnceCell::new() }
    }

    /// Finds `quote`, rendered text, nearest line `hint`. A quote across a link is found too: where the link points is no part of what a
    /// reader selects.
    pub fn find(&self, quote: &str, hint: u32) -> Option<Passage> {
        let quote = normalize_quote(quote);
        self.plain.find(&quote, hint).or_else(|| self.without_targets.get_or_init(|| Words::new(self.source, true)).find(&quote, hint))
    }
}

impl Words {
    fn new(source: &str, without_targets: bool) -> Self {
        let kept = kept_chars(source, without_targets);
        let mut normalized = Normalized { text: String::new(), line_of: Vec::new() };
        let mut from = Vec::new();
        for (at, (c, line)) in kept.iter().enumerate() {
            append_normalized(&mut normalized.text, c.encode_utf8(&mut [0; 4]), Some((&mut normalized.line_of, *line)));
            from.resize(normalized.text.len(), at);
        }
        Words { normalized, kept, from }
    }

    fn find(&self, quote: &str, hint: u32) -> Option<Passage> {
        let start = self.normalized.find_at(quote, hint)?;
        let (first, last) = (self.from[start], self.from[start + quote.len() - 1]);
        Some(Passage { line: self.normalized.line_of[start], text: self.kept[first..=last].iter().map(|(c, _)| c).collect() })
    }
}

/// The characters of `source` with their lines, without the marks that start a line and, when asked, without where its links point.
fn kept_chars(source: &str, without_targets: bool) -> Vec<(char, u32)> {
    let mut kept = Vec::with_capacity(source.len());
    for (i, line) in source.split('\n').enumerate() {
        let number = i as u32 + 1;
        let mut rest = &line[block_prefix_len(line)..];
        while let Some(c) = rest.chars().next() {
            let target = rest.strip_prefix("](").filter(|_| without_targets).and_then(|after| after.find(')').map(|end| &after[end + 1..]));
            rest = match target {
                Some(after) => after,
                None => {
                    if !(without_targets && c == '[') {
                        kept.push((c, number));
                    }
                    &rest[c.len_utf8()..]
                }
            };
        }
        kept.push(('\n', number));
    }
    kept
}

/// How many lines the reader numbers in `text`.
pub fn line_count(text: &str) -> u32 {
    text.split_inclusive('\n').count() as u32
}

/// The most lines the diff takes on, old and new together, once the common head and tail are matched.
pub const MAX_DIFF_LINES: usize = 100_000;
/// The most line inserts and deletes the diff searches before it gives up. The trace it keeps grows with the square
/// of this (about 16 MB at 2,000), and its time with this times the lines.
pub const MAX_DIFF_EDITS: usize = 2_000;

/// Maps a 1-based line of the old text to its line in the new text, or 0 when it changed or went. A push too big or
/// too different to diff within [`MAX_DIFF_LINES`] and [`MAX_DIFF_EDITS`] maps only its common head and tail, and
/// threads in the middle fall back to the quote search.
#[derive(Default)]
pub struct LineMap(Vec<u32>);

impl LineMap {
    pub fn new(prev: &str, next: &str) -> Self {
        let old: Vec<&str> = prev.split_inclusive('\n').collect();
        let new: Vec<&str> = next.split_inclusive('\n').collect();
        let mut map = vec![0; old.len() + 1];
        for (o, n) in matched_lines(&old, &new) {
            map[o + 1] = n as u32 + 1;
        }
        LineMap(map)
    }

    fn at(&self, line: u32) -> u32 {
        self.0.get(line as usize).copied().filter(|_| line >= 1).unwrap_or(0)
    }

    /// The range's new lines, when every line survived unchanged and stayed together.
    fn move_range(&self, start: u32, end: u32) -> Option<(u32, u32)> {
        let first = self.at(start);
        if first == 0 {
            return None;
        }
        (start + 1..=end).all(|l| self.at(l) == first + (l - start)).then_some((first, first + (end - start)))
    }

    /// Where the range would start, from its first line that survived.
    fn first_mapped(&self, start: u32, end: u32) -> Option<u32> {
        (start..=end).find_map(|l| {
            let to = self.at(l);
            (to != 0).then(|| to.saturating_sub(l - start).max(1))
        })
    }
}

/// The pairs (old index, new index) of lines a shortest edit script keeps. The common head and tail are matched
/// first, so a typical edit leaves Myers a small middle. A middle over the ceilings keeps only the head and tail.
fn matched_lines(old: &[&str], new: &[&str]) -> Vec<(usize, usize)> {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    let mut pairs: Vec<(usize, usize)> = (0..head).map(|i| (i, i)).collect();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    if a.len() + b.len() <= MAX_DIFF_LINES {
        let (a, b) = intern(a, b);
        if let Some(middle) = myers(&a, &b, MAX_DIFF_EDITS) {
            pairs.extend(middle.into_iter().map(|(i, j)| (i + head, j + head)));
        }
    }
    pairs.extend((0..tail).map(|k| (old.len() - tail + k, new.len() - tail + k)));
    pairs
}

/// The lines as small numbers, equal lines the same number, so the diff compares integers.
fn intern<'a>(a: &[&'a str], b: &[&'a str]) -> (Vec<u32>, Vec<u32>) {
    let mut ids: std::collections::HashMap<&'a str, u32> = std::collections::HashMap::new();
    let mut ids_of = |lines: &[&'a str]| -> Vec<u32> {
        lines
            .iter()
            .map(|line| {
                let next = ids.len() as u32;
                *ids.entry(line).or_insert(next)
            })
            .collect()
    };
    let a = ids_of(a);
    let b = ids_of(b);
    (a, b)
}

/// Myers' O(ND) diff: the matched pairs of one shortest edit script between `a` and `b`, or None when it needs more
/// than `max_edits` inserts and deletes. Each step keeps only its own frontier (diagonals -d..=d), so the trace is
/// O(D²), not O(D(N+M)).
fn myers(a: &[u32], b: &[u32], max_edits: usize) -> Option<Vec<(usize, usize)>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    if n == 0 || m == 0 {
        return Some(Vec::new());
    }
    let max = (n + m).min(isize::try_from(max_edits).unwrap_or(isize::MAX));
    let offset = max + 1;
    let mut v = vec![0isize; 2 * offset as usize + 1];
    let mut fronts: Vec<Vec<u32>> = Vec::new();
    let mut end = None;
    'outer: for d in 0..=max {
        for k in (-d..=d).step_by(2) {
            let idx = (k + offset) as usize;
            let mut x = if k == -d || (k != d && v[idx - 1] < v[idx + 1]) { v[idx + 1] } else { v[idx - 1] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                end = Some(d);
                break 'outer;
            }
        }
        fronts.push(v[(offset - d) as usize..=(offset + d) as usize].iter().map(|&x| x as u32).collect());
    }
    let end = end?;
    let mut pairs = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..=end).rev() {
        let prev = &fronts[d as usize - 1];
        let at = |k: isize| prev[(k + d - 1) as usize] as isize;
        let k = x - y;
        let down = k == -d || (k != d && at(k - 1) < at(k + 1));
        let prev_k = if down { k + 1 } else { k - 1 };
        let prev_x = at(prev_k);
        let snake_start = if down { prev_x } else { prev_x + 1 };
        while x > snake_start {
            x -= 1;
            y -= 1;
            pairs.push((x as usize, y as usize));
        }
        x = prev_x;
        y = prev_x - prev_k;
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        pairs.push((x as usize, y as usize));
    }
    pairs.reverse();
    Some(pairs)
}

/// Lowercases `s` and keeps its letters and digits, every run of anything else one space. A quote is rendered text
/// and the body is Markdown source, so "keep the **old** ones" must match "keep the old ones".
pub fn normalize_quote(s: &str) -> String {
    let mut out = String::new();
    append_normalized(&mut out, s, None);
    out.trim().to_owned()
}

/// Markdown source under the [`normalize_quote`] rule, with the 1-based source line of every byte.
struct Normalized {
    text: String,
    line_of: Vec<u32>,
}

fn normalize_source(src: &str) -> Normalized {
    let mut text = String::new();
    let mut line_of = Vec::new();
    for (i, line) in src.split('\n').enumerate() {
        let line_no = i as u32 + 1;
        let body = &line[block_prefix_len(line)..];
        append_normalized(&mut text, body, Some((&mut line_of, line_no)));
        if !text.is_empty() && !text.ends_with(' ') {
            text.push(' ');
            line_of.push(line_no);
        }
    }
    Normalized { text, line_of }
}

fn append_normalized(out: &mut String, s: &str, mut lines: Option<(&mut Vec<u32>, u32)>) {
    for c in s.chars() {
        let before = out.len();
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
        if let Some((line_of, line)) = lines.as_mut() {
            line_of.extend(std::iter::repeat_n(*line, out.len() - before));
        }
    }
}

/// The elements whose content a page does not show as text, as `comments.js` skips them.
const HIDDEN: [&str; 5] = ["script", "style", "noscript", "template", "textarea"];
/// Inline elements: a tag of one of these does not break the text around it, as a block's tag does.
const INLINE: [&str; 26] =
    ["a", "abbr", "b", "bdi", "bdo", "cite", "code", "data", "dfn", "em", "i", "kbd", "mark", "q", "s", "samp", "small", "span", "strong", "sub", "sup", "time", "u", "var", "label", "font"];

/// HTML source under the [`normalize_quote`] rule, as its page reads: tags, comments and hidden elements' content
/// dropped, a block tag counted as a break between words, character references decoded.
fn normalize_html(src: &str) -> Normalized {
    let mut out = Normalized { text: String::new(), line_of: Vec::new() };
    let mut line: u32 = 1;
    let mut rest = src;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            out.push_text(rest, &mut line);
            break;
        };
        out.push_text(&rest[..lt], &mut line);
        rest = &rest[lt..];
        let skipped = if rest.starts_with("<!--") {
            rest.find("-->").map_or(rest.len(), |end| end + 3)
        } else {
            let end = rest.find('>').map_or(rest.len(), |end| end + 1);
            let name = rest[1..end].trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>().to_ascii_lowercase();
            if !INLINE.contains(&name.as_str()) {
                out.word_break(line);
            }
            let opening = rest.as_bytes().get(1) != Some(&b'/');
            if opening && HIDDEN.contains(&name.as_str()) {
                // ASCII lowercasing keeps every byte offset, so `at` indexes `rest` too.
                let close = format!("</{name}");
                rest[end..].to_ascii_lowercase().find(&close).map_or(rest.len(), |at| {
                    let after = end + at;
                    rest[after..].find('>').map_or(rest.len(), |gt| after + gt + 1)
                })
            } else {
                end
            }
        };
        line += rest[..skipped].matches('\n').count() as u32;
        rest = &rest[skipped..];
    }
    out
}

impl Normalized {
    /// A run of text between tags, with its character references decoded, line by line.
    fn push_text(&mut self, run: &str, line: &mut u32) {
        for (i, part) in run.split('\n').enumerate() {
            if i > 0 {
                *line += 1;
                self.word_break(*line);
            }
            append_normalized(&mut self.text, &decode_references(part), Some((&mut self.line_of, *line)));
        }
    }

    fn word_break(&mut self, line: u32) {
        if !self.text.is_empty() && !self.text.ends_with(' ') {
            self.text.push(' ');
            self.line_of.push(line);
        }
    }
}

/// `&amp;`, `&#39;` and the like, as the page shows them; a soft hyphen shows as nothing. An unknown name stays as
/// it is.
fn decode_references(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('&') {
        return s.into();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest[1..].find(';').map(|e| e + 1).filter(|e| *e <= 32);
        let decoded = end.and_then(|end| {
            let name = &rest[1..end];
            if name == "shy" {
                return Some((None, end + 1));
            }
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                _ => {
                    let code = match name.strip_prefix('#') {
                        Some(hex) if hex.starts_with(['x', 'X']) => u32::from_str_radix(&hex[1..], 16).ok(),
                        Some(dec) => dec.parse().ok(),
                        None => None,
                    }?;
                    char::from_u32(code)?
                }
            };
            Some((Some(c), end + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.extend(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out.into()
}

/// The markup that starts a rendered block but is not its text: quote markers, a bullet or number, a heading's
/// hashes and a task box. A selection across list items carries no "1." or "-". Hive matched it with
/// `^[ \t]*(?:>[ \t]*)*(?:[-*+][ \t]+|\d+[.)][ \t]+|#{1,6}[ \t]+)?(?:\[[ xX]\][ \t]+)?`.
fn block_prefix_len(line: &str) -> usize {
    let b = line.as_bytes();
    let blanks = |at: usize| b[at..].iter().take_while(|c| matches!(c, b' ' | b'\t')).count();
    let mut at = blanks(0);
    while b.get(at) == Some(&b'>') {
        at += 1;
        at += blanks(at);
    }
    let marker = match b.get(at) {
        Some(b'-' | b'*' | b'+') => Some(at + 1),
        Some(c) if c.is_ascii_digit() => {
            let digits = b[at..].iter().take_while(|c| c.is_ascii_digit()).count();
            matches!(b.get(at + digits), Some(b'.' | b')')).then_some(at + digits + 1)
        }
        Some(b'#') => {
            let hashes = b[at..].iter().take_while(|c| **c == b'#').count();
            (hashes <= 6).then_some(at + hashes)
        }
        _ => None,
    };
    if let Some(end) = marker {
        let gap = blanks(end);
        if gap > 0 {
            at = end + gap;
        }
    }
    if b.len() >= at + 3 && b[at] == b'[' && matches!(b[at + 1], b' ' | b'x' | b'X') && b[at + 2] == b']' {
        let gap = blanks(at + 3);
        if gap > 0 {
            at += 3 + gap;
        }
    }
    at
}

impl Normalized {
    /// The lines of the occurrence of `quote` whose surroundings share the most with `before` and `after`; the first
    /// one on a tie. Whole-word occurrences win, as in [`Normalized::find`].
    fn find_in_context(&self, quote: &str, before: &str, after: &str) -> Option<(u32, u32)> {
        if quote.is_empty() {
            return None;
        }
        let bytes = self.text.as_bytes();
        let edge = |i: isize| i < 0 || i as usize >= bytes.len() || bytes[i as usize] == b' ';
        for whole_words in [true, false] {
            let mut best: Option<(usize, u32, u32)> = None;
            let mut from = 0;
            while let Some(found) = self.text[from..].find(quote) {
                let at = from + found;
                let end = at + quote.len();
                from = at + self.text[at..].chars().next().map_or(1, char::len_utf8);
                if whole_words && (!edge(at as isize - 1) || !edge(end as isize)) {
                    continue;
                }
                let tail = self.text[..at].trim_end().bytes().rev().zip(before.bytes().rev()).take_while(|(a, b)| a == b).count();
                let head = self.text[end..].trim_start().bytes().zip(after.bytes()).take_while(|(a, b)| a == b).count();
                let score = tail + head;
                if best.is_none_or(|(s, _, _)| score > s) {
                    best = Some((score, self.line_of[at], self.line_of[end - 1]));
                }
            }
            if let Some((_, start, end)) = best {
                return Some((start, end));
            }
        }
        None
    }

    /// The lines of the match of `quote` nearest `hint`. Whole-word matches win over matches inside a word, so
    /// "one" does not land in "someone" when the word itself is there.
    fn find(&self, quote: &str, hint: u32) -> Option<(u32, u32)> {
        self.find_at(quote, hint).map(|at| (self.line_of[at], self.line_of[at + quote.len() - 1]))
    }

    /// As [`Normalized::find`], but where the match starts in the normalized text.
    fn find_at(&self, quote: &str, hint: u32) -> Option<usize> {
        if quote.is_empty() {
            return None;
        }
        let edge = |i: isize| i < 0 || i as usize >= self.text.len() || self.text.as_bytes()[i as usize] == b' ';
        for whole_words in [true, false] {
            let mut best: Option<(u32, usize)> = None;
            let mut from = 0;
            while let Some(found) = self.text[from..].find(quote) {
                let at = from + found;
                from = at + self.text[at..].chars().next().map_or(1, char::len_utf8);
                if whole_words && (!edge(at as isize - 1) || !edge((at + quote.len()) as isize)) {
                    continue;
                }
                let distance = self.line_of[at].abs_diff(hint);
                if best.is_none_or(|(d, _)| distance < d) {
                    best = Some((distance, at));
                }
            }
            if let Some((_, at)) = best {
                return Some(at);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN_V1: &str = "# Plan\n\n## Phase 1\n\nWe rotate every API token in one release.\nKeep the old ones valid for 7 days.\n\n## Phase 2\n\nClean up the flags.\n";

    fn anchor(start: u32, end: u32, quote: &str) -> Anchor {
        Anchor { thread_id: "t".into(), start_line: start, end_line: end, quote: quote.into(), outdated: false }
    }

    fn outdated(start: u32, end: u32, quote: &str) -> Anchor {
        Anchor { outdated: true, ..anchor(start, end, quote) }
    }

    #[test]
    fn a_passage_is_the_documents_own_words_nearest_the_line() {
        let source = "# Plan\n\nWe rotate **every** token.\n\n1. first step\n2. second step\n\nSee [the plan](plans/a.md) now.\nWe rotate every token.\n";
        let passages = Passages::new(source);
        let at = |quote: &str, hint| passages.find(quote, hint).map(|p| (p.line, p.text));
        assert_eq!(at("rotate every token", 1), Some((3, "rotate **every** token".into())));
        assert_eq!(at("Rotate   EVERY token.", 9), Some((9, "rotate every token".into())), "the copy a guest sent is not what is kept");
        assert_eq!(at("first step second step", 5), Some((5, "first step\nsecond step".into())));
        assert_eq!(at("See the plan now", 8), Some((8, "See the plan now".into())), "a selection does not hold where a link points");
        assert_eq!(at("we rotate nothing", 3), None);
        assert_eq!((at(" ** ", 3), at("", 3)), (None, None), "a quote of no words is nowhere");
        for (line, text) in ["every token", "the plan now"].map(|quote| at(quote, 1).unwrap()) {
            assert_eq!(at(&text, line), Some((line, text)), "what was found is found again");
        }
        assert_eq!(Passages::new("Ünï [ö").find("ünï ö", 1).unwrap().text, "Ünï [ö");
    }

    /// Hive's `TestReanchor`, case for case.
    #[test]
    fn reanchor_cases_ported_from_hive() {
        let after_intro = format!("# Plan\n\nIntro line.\nAnother.\n{}", &PLAN_V1["# Plan\n".len()..]);
        let cases: Vec<(&str, &str, &str, Anchor, Anchor)> = vec![
            (
                "unchanged lines move down with an insert above",
                PLAN_V1,
                &after_intro,
                anchor(5, 6, "We rotate every API token in one release. Keep the old ones valid"),
                anchor(8, 9, "We rotate every API token in one release. Keep the old ones valid"),
            ),
            (
                "an edited line in the range is found by its quote",
                PLAN_V1,
                "# Plan\n\n## Phase 1\n\nWe rotate every API token in two releases.\nKeep the old ones valid for 7 days.\n",
                anchor(5, 6, "Keep the old ones valid for 7 days."),
                anchor(6, 6, "Keep the old ones valid for 7 days."),
            ),
            (
                "markdown formatting in the source still matches the rendered quote",
                PLAN_V1,
                "# Plan\n\nNew intro.\n\n## Phase 1\n\nWe rotate **every** API `token` in one\nrelease, honestly.\n",
                anchor(5, 5, "We rotate every API token in one"),
                anchor(7, 7, "We rotate every API token in one"),
            ),
            ("of two matches the one nearer the old place wins", "a\nb\nTarget text\nc\n", "Target text\na\nb\nTarget text!\nc\n", anchor(3, 3, "Target text"), anchor(4, 4, "Target text")),
            ("a whole-word match beats a match inside a word", "x\none\n", "x\nsomeone\ny\nz\none!\n", anchor(2, 2, "one"), anchor(5, 5, "one")),
            (
                "a quote across list items ignores the bullets and numbers",
                "intro\n\n1. first step\n2. second step\n",
                "intro changed\n\n1. first step\n2. second step!\n",
                anchor(3, 4, "first step\nsecond step"),
                anchor(3, 4, "first step\nsecond step"),
            ),
            (
                "a removed quote goes outdated and keeps its lines",
                PLAN_V1,
                "# Plan\n\n## Phase 1\n\nSomething else entirely.\n",
                anchor(6, 6, "Keep the old ones valid for 7 days."),
                outdated(6, 6, "Keep the old ones valid for 7 days."),
            ),
            (
                "an outdated quote comes back when the text returns",
                "# Plan\n\nSomething else.\n",
                "# Plan\n\nSomething else.\n\nKeep the old ones valid for 7 days.\n",
                outdated(6, 6, "Keep the old ones valid for 7 days."),
                anchor(5, 5, "Keep the old ones valid for 7 days."),
            ),
            ("an unchanged document keeps every anchor", PLAN_V1, PLAN_V1, anchor(10, 10, "Clean up the flags."), anchor(10, 10, "Clean up the flags.")),
        ];
        for (name, prev, next, input, want) in cases {
            assert_eq!(reanchor(Some(&LineMap::new(prev, next)), next, &[input], false), vec![want], "{name}");
        }
    }

    /// The length of the longest common subsequence, the count of pairs every shortest edit script keeps.
    fn lcs(a: &[u32], b: &[u32]) -> usize {
        let mut row = vec![0usize; b.len() + 1];
        for x in a {
            let mut diag = 0;
            for (j, y) in b.iter().enumerate() {
                let up = row[j + 1];
                row[j + 1] = if x == y { diag + 1 } else { up.max(row[j]) };
                diag = up;
            }
        }
        row[b.len()]
    }

    #[test]
    fn myers_keeps_a_longest_common_subsequence() {
        let mut seed = 0x2545_f491_u32;
        let mut next = |bound: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % bound
        };
        for _ in 0..500 {
            let (n, m) = (next(12) as usize, next(12) as usize);
            let a: Vec<u32> = (0..n).map(|_| next(4)).collect();
            let b: Vec<u32> = (0..m).map(|_| next(4)).collect();
            let pairs = myers(&a, &b, usize::MAX).unwrap();
            assert_eq!(pairs.len(), lcs(&a, &b), "{a:?} {b:?}");
            assert!(pairs.iter().all(|&(i, j)| a[i] == b[j]), "{a:?} {b:?}");
            assert!(pairs.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1), "{a:?} {b:?}");
        }
    }

    #[test]
    fn myers_gives_up_past_its_edit_ceiling() {
        let a: Vec<u32> = (0..100).collect();
        let b: Vec<u32> = (100..200).collect();
        assert!(myers(&a, &b, 199).is_none());
        assert_eq!(myers(&a, &b, 200), Some(Vec::new()));
    }

    /// `lines` lines, every other one changed when `changed`.
    fn alternating(lines: usize, changed: bool) -> String {
        (0..lines)
            .map(|i| match (i % 2, changed) {
                (1, true) => format!("changed line {i}\n"),
                _ => format!("line {i}\n"),
            })
            .collect()
    }

    #[test]
    fn a_diff_over_the_ceilings_maps_only_the_head_and_tail_and_quotes_find_the_rest() {
        for lines in [20_000, 200_000] {
            let prev = format!("# Head\n\n{}Keep the old ones.\n", alternating(lines, false));
            let next = format!("# Head\n\n{}Keep the old ones.\n", alternating(lines, true));
            let map = LineMap::new(&prev, &next);
            let last = line_count(&prev);
            assert_eq!(map.at(1), 1, "{lines}");
            assert_eq!(map.at(last), last, "{lines}");
            assert_eq!(map.at(5), 0, "an unchanged middle line goes unmapped past the ceilings ({lines})");
            let moved = reanchor(Some(&map), &next, &[anchor(5, 5, "line 2")], false);
            assert_eq!(moved, vec![anchor(5, 5, "line 2")], "{lines}");
        }
    }

    #[test]
    fn reanchor_without_anchors_is_empty() {
        assert!(reanchor(Some(&LineMap::new("a", "b")), "b", &[], false).is_empty());
    }

    #[test]
    fn normalize_quote_ported_from_hive() {
        assert_eq!(normalize_quote("  Keep the **old** ones! "), "keep the old ones");
        assert_eq!(normalize_quote("Ünïcode — 42"), "ünïcode 42");
        assert_eq!(normalize_quote("** -- **"), "");
    }

    #[test]
    fn a_gone_version_is_found_by_its_quote_not_its_stale_lines() {
        let next = "# Plan\n\nIntro.\n\nShip it on Friday.\n";
        assert_eq!(reanchor(None, next, &[anchor(2, 2, "Ship it on Friday")], false), vec![anchor(5, 5, "Ship it on Friday")]);
    }

    #[test]
    fn block_prefixes_match_hives_pattern() {
        for (line, rest) in [
            ("> > - [x] done", "done"),
            ("  12) item", "item"),
            ("###### six", "six"),
            ("####### seven", "####### seven"),
            ("-no space", "-no space"),
            ("* [ ] open", "open"),
            ("[x] not a list", "not a list"),
            ("", ""),
        ] {
            assert_eq!(&line[block_prefix_len(line)..], rest, "{line:?}");
        }
    }

    #[test]
    fn the_line_diff_keeps_lines_that_did_not_change() {
        let old = ["a\n", "b\n", "c\n", "d\n"];
        let new = ["x\n", "a\n", "c\n", "y\n", "d\n"];
        assert_eq!(matched_lines(&old, &new), vec![(0, 1), (2, 2), (3, 4)]);
        assert_eq!(matched_lines(&old, &old), vec![(0, 0), (1, 1), (2, 2), (3, 3)]);
        assert!(matched_lines(&old, &[]).is_empty());
        assert_eq!(line_count("a\nb"), 2);
        assert_eq!(line_count("a\nb\n"), 2);
        assert_eq!(line_count(""), 0);
    }

    const PAGE: &str = "<!doctype html>\n<html><head><title>Plan</title>\n<style>p { color: red }</style>\n<script>const ship = 'Ship it on Friday';</script></head>\n<body>\n<h1>Plan</h1>\n<p>We <b>ship</b> it on Mon&shy;day &amp; then\nrest.</p><p>Ship it on Friday.</p>\n<!-- Ship it on Friday -->\n<p>Ship it on Friday, again.</p>\n</body></html>\n";

    #[test]
    fn html_quotes_are_found_in_the_text_a_page_shows() {
        // Tags inside the quote, an entity, and a line break between its words.
        assert_eq!(locate_html(PAGE, "ship it on Mon", "We", "day"), Some((7, 7)));
        assert_eq!(locate_html(PAGE, "& then rest.", "", ""), Some((7, 8)));
        // Script, style and comment text is not the page's: a quote only there is not found.
        assert_eq!(locate_html(PAGE, "color red", "", ""), None);
        assert_eq!(locate_html(PAGE, "const ship", "", ""), None);
        // A repeated quote: the context picks which one.
        assert_eq!(locate_html(PAGE, "Ship it on Friday", "then rest.", "."), Some((8, 8)));
        assert_eq!(locate_html(PAGE, "Ship it on Friday", "", ", again."), Some((10, 10)));
        assert_eq!(locate_html(PAGE, "Ship it on Friday", "", ""), Some((8, 8)), "the first on a tie");
        // Block tags break words; inline tags do not.
        assert_eq!(locate_html("<p>a</p><p>b</p>", "a b", "", ""), Some((1, 1)));
        assert_eq!(locate_html("<p>a</p><p>b</p>", "ab", "", ""), None);
        assert_eq!(locate_html("<p>w<b>or</b>d</p>", "word", "", ""), Some((1, 1)));
        assert_eq!(locate_html("<p>&#72;&#x69; &bogus; there</p>", "Hi bogus there", "", ""), Some((1, 1)));
    }

    #[test]
    fn html_threads_follow_their_quote_through_a_push() {
        let next = PAGE.replace("<h1>Plan</h1>", "<h1>Plan</h1>\n<p>New intro.</p>\n<p>More.</p>");
        // The line of the quote changed, so the line map does not hold it; the quote is found in the page text.
        let moved = reanchor(None, &next, &[anchor(8, 8, "Ship it on Friday.")], true);
        assert_eq!(moved, vec![anchor(10, 10, "Ship it on Friday.")]);
        // Markdown rules would look in the script and find a quote only it has; HTML rules do not.
        let gone = reanchor(None, &next, &[anchor(3, 3, "color red")], true);
        assert!(gone[0].outdated);
    }
}
