//! Where a comment thread's lines are after a push. A ported copy of Hive's drive-server `core/anchor.go`: a range
//! whose lines all survived unchanged moves with them; otherwise the thread's quote is searched for in the new text,
//! nearest the old place, whole words first; with no match the thread is outdated and keeps its old lines, and every
//! later push searches for it again.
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

/// Moves each anchor from `prev` to `next`. `prev` is the version the anchors were placed on; `None` when that
/// version is gone, so only the quote can find them.
pub fn reanchor(prev: Option<&str>, next: &str, anchors: &[Anchor]) -> Vec<Anchor> {
    if anchors.is_empty() {
        return Vec::new();
    }
    let lines = prev
        .map(|prev| LineMap::new(prev, next))
        .unwrap_or_default();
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
            let source = source.get_or_insert_with(|| normalize_source(next));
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

/// How many lines the reader numbers in `text`.
pub fn line_count(text: &str) -> u32 {
    text.split_inclusive('\n').count() as u32
}

/// Maps a 1-based line of the old text to its line in the new text, or 0 when it changed or went.
#[derive(Default)]
struct LineMap(Vec<u32>);

impl LineMap {
    fn new(prev: &str, next: &str) -> Self {
        let old: Vec<&str> = prev.split_inclusive('\n').collect();
        let new: Vec<&str> = next.split_inclusive('\n').collect();
        let mut map = vec![0; old.len() + 1];
        for (o, n) in matched_lines(&old, &new) {
            map[o + 1] = n as u32 + 1;
        }
        LineMap(map)
    }

    fn at(&self, line: u32) -> u32 {
        self.0
            .get(line as usize)
            .copied()
            .filter(|_| line >= 1)
            .unwrap_or(0)
    }

    /// The range's new lines, when every line survived unchanged and stayed together.
    fn move_range(&self, start: u32, end: u32) -> Option<(u32, u32)> {
        let first = self.at(start);
        if first == 0 {
            return None;
        }
        (start + 1..=end)
            .all(|l| self.at(l) == first + (l - start))
            .then_some((first, first + (end - start)))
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
/// first, so a typical edit leaves Myers a small middle.
fn matched_lines(old: &[&str], new: &[&str]) -> Vec<(usize, usize)> {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut pairs: Vec<(usize, usize)> = (0..head).map(|i| (i, i)).collect();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    pairs.extend(myers(a, b).into_iter().map(|(i, j)| (i + head, j + head)));
    pairs.extend((0..tail).map(|k| (old.len() - tail + k, new.len() - tail + k)));
    pairs
}

/// Myers' O(ND) diff: the matched pairs of one shortest edit script between `a` and `b`.
fn myers(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    if n == 0 || m == 0 {
        return Vec::new();
    }
    let max = (n + m) as usize;
    let offset = max as isize;
    let mut v = vec![0isize; 2 * max + 2];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    'outer: for d in 0..=max as isize {
        trace.push(v.clone());
        for k in (-d..=d).step_by(2) {
            let idx = (k + offset) as usize;
            let mut x = if k == -d || (k != d && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                break 'outer;
            }
        }
    }
    // Walk the trace back from the end, collecting the diagonal moves.
    let mut pairs = Vec::new();
    let (mut x, mut y) = (n, m);
    for (d, v) in trace.iter().enumerate().rev() {
        let d = d as isize;
        let k = x - y;
        let prev_k =
            if k == -d || (k != d && v[(k - 1 + offset) as usize] < v[(k + 1 + offset) as usize]) {
                k + 1
            } else {
                k - 1
            };
        let prev_x = if d == 0 {
            0
        } else {
            v[(prev_k + offset) as usize]
        };
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            pairs.push((x as usize, y as usize));
        }
        if d > 0 {
            x = prev_x;
            y = prev_y;
        }
    }
    pairs.reverse();
    pairs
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

/// The markup that starts a rendered block but is not its text: quote markers, a bullet or number, a heading's
/// hashes and a task box. A selection across list items carries no "1." or "-". Hive matched it with
/// `^[ \t]*(?:>[ \t]*)*(?:[-*+][ \t]+|\d+[.)][ \t]+|#{1,6}[ \t]+)?(?:\[[ xX]\][ \t]+)?`.
fn block_prefix_len(line: &str) -> usize {
    let b = line.as_bytes();
    let blanks = |at: usize| {
        b[at..]
            .iter()
            .take_while(|c| matches!(c, b' ' | b'\t'))
            .count()
    };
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
    if b.len() >= at + 3
        && b[at] == b'['
        && matches!(b[at + 1], b' ' | b'x' | b'X')
        && b[at + 2] == b']'
    {
        let gap = blanks(at + 3);
        if gap > 0 {
            at += 3 + gap;
        }
    }
    at
}

impl Normalized {
    /// The lines of the match of `quote` nearest `hint`. Whole-word matches win over matches inside a word, so
    /// "one" does not land in "someone" when the word itself is there.
    fn find(&self, quote: &str, hint: u32) -> Option<(u32, u32)> {
        if quote.is_empty() {
            return None;
        }
        let edge = |i: isize| {
            i < 0 || i as usize >= self.text.len() || self.text.as_bytes()[i as usize] == b' '
        };
        for whole_words in [true, false] {
            let mut best: Option<(u32, u32, u32)> = None;
            let mut from = 0;
            while let Some(found) = self.text[from..].find(quote) {
                let at = from + found;
                from = at + self.text[at..].chars().next().map_or(1, char::len_utf8);
                if whole_words && (!edge(at as isize - 1) || !edge((at + quote.len()) as isize)) {
                    continue;
                }
                let (start, end) = (self.line_of[at], self.line_of[at + quote.len() - 1]);
                let distance = start.abs_diff(hint);
                if best.is_none_or(|(d, _, _)| distance < d) {
                    best = Some((distance, start, end));
                }
            }
            if let Some((_, start, end)) = best {
                return Some((start, end));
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
        Anchor {
            thread_id: "t".into(),
            start_line: start,
            end_line: end,
            quote: quote.into(),
            outdated: false,
        }
    }

    fn outdated(start: u32, end: u32, quote: &str) -> Anchor {
        Anchor {
            outdated: true,
            ..anchor(start, end, quote)
        }
    }

    /// Hive's `TestReanchor`, case for case.
    #[test]
    fn reanchor_cases_ported_from_hive() {
        let after_intro = format!(
            "# Plan\n\nIntro line.\nAnother.\n{}",
            &PLAN_V1["# Plan\n".len()..]
        );
        let cases: Vec<(&str, &str, &str, Anchor, Anchor)> = vec![
            (
                "unchanged lines move down with an insert above",
                PLAN_V1,
                &after_intro,
                anchor(
                    5,
                    6,
                    "We rotate every API token in one release. Keep the old ones valid",
                ),
                anchor(
                    8,
                    9,
                    "We rotate every API token in one release. Keep the old ones valid",
                ),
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
            (
                "of two matches the one nearer the old place wins",
                "a\nb\nTarget text\nc\n",
                "Target text\na\nb\nTarget text!\nc\n",
                anchor(3, 3, "Target text"),
                anchor(4, 4, "Target text"),
            ),
            (
                "a whole-word match beats a match inside a word",
                "x\none\n",
                "x\nsomeone\ny\nz\none!\n",
                anchor(2, 2, "one"),
                anchor(5, 5, "one"),
            ),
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
            (
                "an unchanged document keeps every anchor",
                PLAN_V1,
                PLAN_V1,
                anchor(10, 10, "Clean up the flags."),
                anchor(10, 10, "Clean up the flags."),
            ),
        ];
        for (name, prev, next, input, want) in cases {
            assert_eq!(reanchor(Some(prev), next, &[input]), vec![want], "{name}");
        }
    }

    #[test]
    fn reanchor_without_anchors_is_empty() {
        assert!(reanchor(Some("a"), "b", &[]).is_empty());
    }

    #[test]
    fn normalize_quote_ported_from_hive() {
        assert_eq!(
            normalize_quote("  Keep the **old** ones! "),
            "keep the old ones"
        );
        assert_eq!(normalize_quote("Ünïcode — 42"), "ünïcode 42");
        assert_eq!(normalize_quote("** -- **"), "");
    }

    #[test]
    fn a_gone_version_is_found_by_its_quote_not_its_stale_lines() {
        let next = "# Plan\n\nIntro.\n\nShip it on Friday.\n";
        assert_eq!(
            reanchor(None, next, &[anchor(2, 2, "Ship it on Friday")]),
            vec![anchor(5, 5, "Ship it on Friday")]
        );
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
        assert_eq!(
            matched_lines(&old, &old),
            vec![(0, 0), (1, 1), (2, 2), (3, 3)]
        );
        assert!(matched_lines(&old, &[]).is_empty());
        assert_eq!(line_count("a\nb"), 2);
        assert_eq!(line_count("a\nb\n"), 2);
        assert_eq!(line_count(""), 0);
    }
}
