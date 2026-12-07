//! The diff as the list draws it: every file's header, hunks and rows flattened into one stream
//! of items, the rail's rows, and syntax colors split per row. Pure, so tests need no window.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

use gpui::HighlightStyle;

use super::data::{ChangedFile, FileDiff, Hunk, Row, RowKind, Side};

/// Files `diff.files` reads at once, as Hive's `READ_WINDOW` (the op's own limit).
pub const WINDOW: usize = 200;
/// A file with more rows is drawn without syntax colors: highlighting it would hold the
/// background executor for seconds and the diff reads fine plain.
const HIGHLIGHT_ROWS: usize = 20_000;
const TAB: &str = "    ";
/// Lines one click shows after a file's last hunk, where the end of the file is unknown.
pub const MORE_LINES: u32 = 20;

/// One line of the stream. Files are indexes into `Changes.files`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// An agent comment's card: file, and its place in the view's cards.
    Card(usize, usize),
    /// A person's draft comment: file, and its place in the view's drafts.
    Draft(usize, usize),
    /// The open comment box of a new lines or file comment, in this file.
    Composer(usize),
    Header(usize),
    Hunk(usize, usize),
    /// File, hunk, row in hunk.
    Row(usize, usize, usize),
    /// A split row: file, hunk, and the rows shown on the old and new side.
    Pair(usize, usize, Option<usize>, Option<usize>),
    Note(usize, Note),
    /// Unchanged lines that are not shown: file, gap. Gap k sits before hunk k; gap `hunks.len()` follows the last.
    Expand(usize, usize),
    /// An unchanged line opened in a gap: file, gap, line in it.
    Opened(usize, usize, usize),
    /// Space after a file, before the next one's header.
    Gap(usize),
}

impl Item {
    pub fn file(&self) -> usize {
        match self {
            Item::Card(f, _)
            | Item::Draft(f, _)
            | Item::Composer(f)
            | Item::Header(f)
            | Item::Hunk(f, _)
            | Item::Row(f, ..)
            | Item::Pair(f, ..)
            | Item::Note(f, _)
            | Item::Expand(f, _)
            | Item::Opened(f, ..)
            | Item::Gap(f) => *f,
        }
    }

    /// Whether two items show the same line, so a switch between one column and two keeps the place.
    pub fn same_line(&self, other: &Item) -> bool {
        let shows = |item: &Item, f: usize, h: usize, r: usize| match *item {
            Item::Row(g, i, s) => (g, i, s) == (f, h, r),
            Item::Pair(g, i, old, new) => (g, i) == (f, h) && (old == Some(r) || new == Some(r)),
            _ => false,
        };
        match *self {
            Item::Row(f, h, r) => shows(other, f, h, r),
            Item::Pair(f, h, old, new) => [old, new]
                .into_iter()
                .flatten()
                .any(|r| shows(other, f, h, r)),
            _ => self == other,
        }
    }
}

/// A hunk's rows as side-by-side pairs, by row index: a context row on both sides, and each run
/// of deletions beside the additions that follow it, the shorter side padded with nothing.
pub fn pairs(rows: &[Row]) -> Vec<(Option<usize>, Option<usize>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        if rows[i].kind == RowKind::Context {
            out.push((Some(i), Some(i)));
            i += 1;
            continue;
        }
        let removed: Vec<usize> = (i..rows.len())
            .take_while(|&j| rows[j].kind == RowKind::Deletion)
            .collect();
        let from = i + removed.len();
        let added: Vec<usize> = (from..rows.len())
            .take_while(|&j| rows[j].kind == RowKind::Addition)
            .collect();
        for k in 0..removed.len().max(added.len()) {
            out.push((removed.get(k).copied(), added.get(k).copied()));
        }
        i = from + added.len();
    }
    out
}

/// What a file shows instead of rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    Loading,
    NoLines,
    Binary,
    Truncated,
    Unavailable,
    Gone,
    Error(String),
}

impl Note {
    pub fn text(&self) -> String {
        match self {
            Note::Loading => "Loading\u{2026}".into(),
            Note::NoLines => "Renamed, no content changes.".into(),
            Note::Binary => "Binary file, not shown.".into(),
            Note::Truncated => "Too large to show: over 20,000 changed lines.".into(),
            Note::Unavailable => "Nothing to show: not a regular file.".into(),
            Note::Gone => {
                "No longer changed: it went back to the base since the list was read.".into()
            }
            Note::Error(e) => format!("Couldn't read this file: {e}"),
        }
    }
}

fn note_of(diff: &FileDiff) -> Option<Note> {
    match diff.state.as_str() {
        "text" if diff.hunks.is_empty() => Some(Note::NoLines),
        "text" => None,
        "binary" => Some(Note::Binary),
        "truncated" => Some(Note::Truncated),
        "unavailable" => Some(Note::Unavailable),
        "gone" => Some(Note::Gone),
        _ => {
            Some(Note::Error(diff.error.clone().unwrap_or_else(|| {
                format!("unknown state {:?}", diff.state)
            })))
        }
    }
}

/// Unchanged lines a person opened, by path and gap.
pub type Expanded = HashMap<(String, usize), Opened>;

/// The lines of one gap read with `diff.context`, and their syntax colors.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Opened {
    pub rows: Vec<Row>,
    pub spans: Vec<Vec<(Range<usize>, HighlightStyle)>>,
    /// Nothing is left to open: a gap between hunks reads whole, the last gap until a read comes back short.
    pub complete: bool,
}

/// `@@ -a,b +c,d @@`: the newer side's first line and line count.
fn new_side(hunk: &Hunk) -> Option<(u32, u32)> {
    let plus = hunk
        .header
        .split_whitespace()
        .find(|w| w.starts_with('+'))?;
    let mut parts = plus[1..].splitn(2, ',');
    let start = parts.next()?.parse().ok()?;
    let count = parts.next().map_or(Some(1), |c| c.parse().ok())?;
    Some((start, count))
}

/// The newer side's lines in gap `gap` that are not shown yet, first to last. The last gap's
/// end is unknown, so it offers `MORE_LINES` past what is open.
pub fn gap_lines(hunks: &[Hunk], gap: usize, opened: Option<&Opened>) -> Option<(u32, u32)> {
    let end_of = |h: &Hunk| {
        new_side(h).map(|(start, count)| if count == 0 { start } else { start + count - 1 })
    };
    let (from, to) = if gap == hunks.len() {
        let after = opened
            .and_then(|o| o.rows.last())
            .map(|r| r.new_line)
            .or_else(|| end_of(hunks.last()?))?;
        (after + 1, after + MORE_LINES)
    } else {
        let from = if gap == 0 {
            1
        } else {
            end_of(&hunks[gap - 1])? + 1
        };
        let (start, count) = new_side(&hunks[gap])?;
        // A hunk that only removes lines sits after line `start`.
        let to = if count == 0 { start } else { start - 1 };
        (from, to)
    };
    (from <= to && !opened.is_some_and(|o| o.complete)).then_some((from, to))
}

/// The files in the order the rail lists them, open folders or not, so the stream reads top to
/// bottom as the rail does. `hidden` paths (viewed, while viewed files are hidden) are left out.
pub fn file_order(files: &[ChangedFile], tree: bool, hidden: &HashSet<String>) -> Vec<usize> {
    rail_rows(files, tree, &HashSet::new(), hidden)
        .into_iter()
        .filter_map(|row| {
            if let RailRow::File { file, .. } = row {
                Some(file)
            } else {
                None
            }
        })
        .collect()
}

/// Where a card sits in its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// Under the file's header: a file comment, or one whose rows left the diff.
    Header,
    /// Under the row at this line of this side.
    Line(Side, u32),
}

/// A card and where it is drawn: `card` is its place in the view's cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub file: usize,
    pub at: At,
    pub card: usize,
}

/// What the stream holds besides the diff itself.
#[derive(Clone, Debug, Default)]
pub struct Extras {
    pub cards: Vec<Placed>,
    /// A person's draft comments drawn in place, after the agent cards under the same row.
    pub drafts: Vec<Placed>,
    /// Where a new comment's box opens: its file and place.
    pub composer: Option<(usize, At)>,
}

fn on_line(row: &Row, side: Side, line: u32) -> bool {
    match side {
        Side::Additions => row.new_line == line,
        Side::Deletions => row.old_line == line,
    }
}

/// The stream: each shown file's header in `order`, then its hunks' rows unless it is folded.
/// `isolate` shows one file alone; `split` pairs the old and new sides' rows.
#[cfg(test)]
pub fn items(
    files: &[ChangedFile],
    order: &[usize],
    loaded: &HashMap<String, FileDiff>,
    expanded: &Expanded,
    folded: &HashSet<String>,
    isolate: Option<&str>,
    split: bool,
) -> Vec<Item> {
    items_with(
        files,
        order,
        loaded,
        expanded,
        folded,
        isolate,
        split,
        &Extras::default(),
    )
}

/// `items` with the agent cards and the person's drafts.
#[allow(clippy::too_many_arguments)]
pub fn items_with(
    files: &[ChangedFile],
    order: &[usize],
    loaded: &HashMap<String, FileDiff>,
    expanded: &Expanded,
    folded: &HashSet<String>,
    isolate: Option<&str>,
    split: bool,
    extras: &Extras,
) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    for (f, file) in order.iter().filter_map(|&f| Some((f, files.get(f)?))) {
        if isolate.is_some_and(|only| only != file.path) {
            continue;
        }
        items.push(Item::Header(f));
        if !folded.contains(&file.path) {
            items.extend(
                extras
                    .cards
                    .iter()
                    .filter(|p| p.file == f && p.at == At::Header)
                    .map(|p| Item::Card(f, p.card)),
            );
            items.extend(
                extras
                    .drafts
                    .iter()
                    .filter(|p| p.file == f && p.at == At::Header)
                    .map(|p| Item::Draft(f, p.card)),
            );
            items.extend(
                extras
                    .composer
                    .filter(|&(file, at)| file == f && at == At::Header)
                    .map(|_| Item::Composer(f)),
            );
            match loaded.get(&file.path) {
                None => items.push(Item::Note(f, Note::Loading)),
                Some(diff) => match note_of(diff) {
                    Some(note) => items.push(Item::Note(f, note)),
                    None => {
                        // A new or deleted file is all hunk: there is nothing unchanged to open.
                        let opens =
                            !matches!(file.status.as_str(), "added" | "untracked" | "deleted");
                        for gap in 0..=diff.hunks.len() {
                            if opens {
                                let opened = expanded.get(&(file.path.clone(), gap));
                                if gap == diff.hunks.len() {
                                    items.extend(
                                        (0..opened.map_or(0, |o| o.rows.len()))
                                            .map(|i| Item::Opened(f, gap, i)),
                                    );
                                }
                                if gap_lines(&diff.hunks, gap, opened).is_some() {
                                    items.push(Item::Expand(f, gap));
                                }
                                if gap < diff.hunks.len() {
                                    items.extend(
                                        (0..opened.map_or(0, |o| o.rows.len()))
                                            .map(|i| Item::Opened(f, gap, i)),
                                    );
                                }
                            }
                            if let Some(hunk) = diff.hunks.get(gap) {
                                items.push(Item::Hunk(f, gap));
                                // A card sits under the row it ends on; a split row holds two, and a card goes under the pair that has its row.
                                let under = |at: At, rows: &[usize]| matches!(at, At::Line(side, line) if rows.iter().any(|&r| hunk.rows.get(r).is_some_and(|row| on_line(row, side, line))));
                                let cards_under = |rows: &[usize]| {
                                    let mut under_row: Vec<Item> = extras
                                        .cards
                                        .iter()
                                        .filter(|p| p.file == f && under(p.at, rows))
                                        .map(|p| Item::Card(f, p.card))
                                        .collect();
                                    under_row.extend(
                                        extras
                                            .drafts
                                            .iter()
                                            .filter(|p| p.file == f && under(p.at, rows))
                                            .map(|p| Item::Draft(f, p.card)),
                                    );
                                    under_row.extend(
                                        extras
                                            .composer
                                            .filter(|&(file, at)| file == f && under(at, rows))
                                            .map(|_| Item::Composer(f)),
                                    );
                                    under_row
                                };
                                if split {
                                    for (old, new) in pairs(&hunk.rows) {
                                        items.push(Item::Pair(f, gap, old, new));
                                        items.extend(cards_under(
                                            &[old, new].into_iter().flatten().collect::<Vec<_>>(),
                                        ));
                                    }
                                } else {
                                    for r in 0..hunk.rows.len() {
                                        items.push(Item::Row(f, gap, r));
                                        items.extend(cards_under(&[r]));
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
        items.push(Item::Gap(f));
    }
    items
}

/// The windows of `WINDOW` files that the items in `visible` belong to.
pub fn windows_of(items: &[Item], visible: Range<usize>) -> Vec<usize> {
    let end = visible.end.min(items.len());
    let mut windows: Vec<usize> = items
        .get(visible.start.min(end)..end)
        .unwrap_or_default()
        .iter()
        .map(|i| i.file() / WINDOW)
        .collect();
    windows.dedup();
    windows
}

/// A line of the changed-files rail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RailRow {
    /// A folder: its path (the fold key) and its label, which joins folders that hold only one folder (`src/diff_view`).
    Dir {
        key: String,
        label: String,
        depth: usize,
        open: bool,
    },
    File {
        file: usize,
        depth: usize,
    },
}

#[derive(Default)]
struct Folder {
    folders: BTreeMap<String, Folder>,
    files: Vec<usize>,
}

/// The rail as a tree (folders first, then files, by name) or flat (every path, in the list's
/// order), without the `hidden` paths. A folder whose files are all hidden goes too.
pub fn rail_rows(
    files: &[ChangedFile],
    tree: bool,
    closed: &HashSet<String>,
    hidden: &HashSet<String>,
) -> Vec<RailRow> {
    let shown = files
        .iter()
        .enumerate()
        .filter(|(_, f)| !hidden.contains(&f.path));
    if !tree {
        return shown
            .map(|(file, _)| RailRow::File { file, depth: 0 })
            .collect();
    }
    let mut root = Folder::default();
    for (i, file) in shown {
        let mut folder = &mut root;
        let mut parts: Vec<&str> = file.path.split('/').collect();
        parts.pop();
        for part in parts {
            folder = folder.folders.entry(part.to_owned()).or_default();
        }
        folder.files.push(i);
    }
    let mut rows = Vec::new();
    emit(&root, "", 0, closed, &mut rows);
    rows
}

fn emit(
    folder: &Folder,
    prefix: &str,
    depth: usize,
    closed: &HashSet<String>,
    rows: &mut Vec<RailRow>,
) {
    for (name, mut inner) in &folder.folders {
        let mut label = name.clone();
        while inner.files.is_empty() && inner.folders.len() == 1 {
            let (next, deeper) = inner.folders.iter().next().expect("one folder");
            label = format!("{label}/{next}");
            inner = deeper;
        }
        let key = format!("{prefix}{label}");
        let open = !closed.contains(&key);
        rows.push(RailRow::Dir {
            key: key.clone(),
            label,
            depth,
            open,
        });
        if open {
            emit(inner, &format!("{key}/"), depth + 1, closed, rows);
        }
    }
    rows.extend(
        folder
            .files
            .iter()
            .map(|&file| RailRow::File { file, depth }),
    );
}

/// The text a row draws: tabs as spaces, so the gutter columns line up and highlight ranges match.
pub fn shown_text(text: &str) -> String {
    text.replace('\t', TAB)
}

/// Syntax colors for each row of each hunk, as byte ranges of `shown_text`. A file's old side
/// (context and deletions) and new side (context and additions) are highlighted as two texts,
/// so a string or comment that spans lines colors right.
pub type Spans = Vec<Vec<Vec<(Range<usize>, HighlightStyle)>>>;

pub fn highlight(diff: &FileDiff, styles: &ktrlr_shell::SyntaxStyles) -> Option<Spans> {
    let rows: usize = diff.hunks.iter().map(|h| h.rows.len()).sum();
    if rows == 0 || rows > HIGHLIGHT_ROWS {
        return None;
    }
    let language = crate::markdown::highlight::language_of(&diff.path);
    let side = |keep: RowKind| -> (Vec<String>, Vec<(Range<usize>, HighlightStyle)>) {
        let lines: Vec<String> = diff
            .hunks
            .iter()
            .flat_map(|h| h.rows.iter())
            .filter(|r| r.kind != keep)
            .map(|r| shown_text(&r.text))
            .collect();
        let spans = ktrlr_shell::highlight_code(&language, &lines.join("\n"), styles);
        (lines, spans)
    };
    let (old_lines, old_spans) = side(RowKind::Addition);
    let (new_lines, new_spans) = side(RowKind::Deletion);
    if old_spans.is_empty() && new_spans.is_empty() {
        return None;
    }
    let mut old = per_line(&old_lines, &old_spans).into_iter();
    let mut new = per_line(&new_lines, &new_spans).into_iter();
    let spans = diff
        .hunks
        .iter()
        .map(|h| {
            h.rows
                .iter()
                .map(|r| {
                    // A context row is on both sides: take the new side's colors and step past the old side's.
                    let from_old = match r.kind {
                        RowKind::Deletion => return old.next().unwrap_or_default(),
                        RowKind::Context => old.next(),
                        RowKind::Addition => None,
                    };
                    new.next().or(from_old).unwrap_or_default()
                })
                .collect()
        })
        .collect();
    Some(spans)
}

/// Syntax colors for opened lines, highlighted as one text.
pub fn highlight_rows(
    path: &str,
    rows: &[Row],
    styles: &ktrlr_shell::SyntaxStyles,
) -> Vec<Vec<(Range<usize>, HighlightStyle)>> {
    let lines: Vec<String> = rows.iter().map(|r| shown_text(&r.text)).collect();
    let spans = ktrlr_shell::highlight_code(
        &crate::markdown::highlight::language_of(path),
        &lines.join("\n"),
        styles,
    );
    per_line(&lines, &spans)
}

/// Splits ranges over `lines.join("\n")` into ranges over each line.
fn per_line(
    lines: &[String],
    spans: &[(Range<usize>, HighlightStyle)],
) -> Vec<Vec<(Range<usize>, HighlightStyle)>> {
    let mut out = Vec::with_capacity(lines.len());
    let mut start = 0;
    let mut first = 0;
    for line in lines {
        let end = start + line.len();
        while first < spans.len() && spans[first].0.end <= start {
            first += 1;
        }
        let mut own = Vec::new();
        for (range, style) in spans[first..].iter().take_while(|(r, _)| r.start < end) {
            let (from, to) = (range.start.max(start), range.end.min(end));
            if from < to {
                own.push((from - start..to - start, *style));
            }
        }
        out.push(own);
        start = end + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff_view::data::{Hunk, Row};

    fn file(path: &str) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            status: "modified".into(),
            ..ChangedFile::default()
        }
    }

    fn row(kind: RowKind, text: &str) -> Row {
        Row {
            kind,
            text: text.into(),
            ..Row::default()
        }
    }

    fn text_diff(path: &str, hunks: Vec<Vec<Row>>) -> FileDiff {
        FileDiff {
            path: path.into(),
            state: "text".into(),
            version: "v".into(),
            hunks: hunks
                .into_iter()
                .map(|rows| Hunk {
                    header: "@@".into(),
                    rows,
                })
                .collect(),
            error: None,
        }
    }

    #[test]
    fn the_stream_holds_each_files_header_hunks_and_rows_and_a_note_for_the_rest() {
        let files = [file("a.rs"), file("b.png"), file("c.rs")];
        let loaded = HashMap::from([
            (
                "a.rs".to_owned(),
                text_diff(
                    "a.rs",
                    vec![vec![
                        row(RowKind::Context, "x"),
                        row(RowKind::Addition, "y"),
                    ]],
                ),
            ),
            (
                "b.png".to_owned(),
                FileDiff {
                    path: "b.png".into(),
                    state: "binary".into(),
                    ..FileDiff::default()
                },
            ),
        ]);
        let items = items(
            &files,
            &(0..files.len()).collect::<Vec<_>>(),
            &loaded,
            &Expanded::new(),
            &HashSet::new(),
            None,
            false,
        );
        assert_eq!(
            items,
            [
                Item::Header(0),
                Item::Hunk(0, 0),
                Item::Row(0, 0, 0),
                Item::Row(0, 0, 1),
                Item::Gap(0),
                Item::Header(1),
                Item::Note(1, Note::Binary),
                Item::Gap(1),
                Item::Header(2),
                Item::Note(2, Note::Loading),
                Item::Gap(2)
            ]
        );
    }

    #[test]
    fn a_folded_file_keeps_its_header_and_isolate_shows_one_file() {
        let files = [file("a.rs"), file("c.rs")];
        let loaded = HashMap::from([(
            "a.rs".to_owned(),
            text_diff("a.rs", vec![vec![row(RowKind::Context, "x")]]),
        )]);
        let folded = HashSet::from(["a.rs".to_owned()]);
        assert_eq!(
            items(
                &files,
                &(0..files.len()).collect::<Vec<_>>(),
                &loaded,
                &Expanded::new(),
                &folded,
                None,
                false
            ),
            [
                Item::Header(0),
                Item::Gap(0),
                Item::Header(1),
                Item::Note(1, Note::Loading),
                Item::Gap(1)
            ]
        );
        assert_eq!(
            items(
                &files,
                &(0..files.len()).collect::<Vec<_>>(),
                &loaded,
                &Expanded::new(),
                &HashSet::new(),
                Some("c.rs"),
                false
            ),
            [Item::Header(1), Item::Note(1, Note::Loading), Item::Gap(1)]
        );
    }

    fn hunk(header: &str) -> Hunk {
        Hunk {
            header: header.into(),
            rows: vec![row(RowKind::Addition, "x")],
        }
    }

    #[test]
    fn gaps_lie_between_the_newer_sides_hunks_and_the_last_one_reads_on_in_steps() {
        let hunks = [
            hunk("@@ -1,3 +5,4 @@ fn a()"),
            hunk("@@ -20,2 +30,3 @@"),
            hunk("@@ -40,2 +50,0 @@"),
        ];
        assert_eq!(
            gap_lines(&hunks, 0, None),
            Some((1, 4)),
            "before the first hunk"
        );
        assert_eq!(gap_lines(&hunks, 1, None), Some((9, 29)));
        assert_eq!(
            gap_lines(&hunks, 2, None),
            Some((33, 50)),
            "a hunk that only removes sits after its line"
        );
        assert_eq!(
            gap_lines(&hunks, 3, None),
            Some((51, 50 + MORE_LINES)),
            "after the last, a step at a time"
        );
        let read = Opened {
            rows: vec![Row {
                new_line: 70,
                ..Row::default()
            }],
            ..Opened::default()
        };
        assert_eq!(
            gap_lines(&hunks, 3, Some(&read)),
            Some((71, 70 + MORE_LINES)),
            "the next step starts after what is open"
        );
        assert_eq!(
            gap_lines(
                &hunks,
                1,
                Some(&Opened {
                    complete: true,
                    ..Opened::default()
                })
            ),
            None
        );
        assert_eq!(
            gap_lines(&[hunk("@@ -1 +1 @@")], 0, None),
            None,
            "a hunk on line 1 has nothing above it"
        );
    }

    #[test]
    fn opened_lines_sit_in_their_gap_and_new_files_have_no_gaps() {
        let mut files = [
            file("a.rs"),
            ChangedFile {
                status: "added".into(),
                ..file("n.rs")
            },
        ];
        let diff = FileDiff {
            hunks: vec![hunk("@@ -3 +3 @@")],
            ..text_diff("a.rs", vec![])
        };
        let new = FileDiff {
            hunks: vec![hunk("@@ -0,0 +1 @@")],
            ..text_diff("n.rs", vec![])
        };
        let loaded = HashMap::from([("a.rs".to_owned(), diff), ("n.rs".to_owned(), new)]);
        let opened = Opened {
            rows: vec![Row::default(), Row::default()],
            complete: true,
            ..Opened::default()
        };
        let expanded = Expanded::from([(("a.rs".to_owned(), 0), opened)]);
        let items = items(
            &files,
            &(0..files.len()).collect::<Vec<_>>(),
            &loaded,
            &expanded,
            &HashSet::new(),
            None,
            false,
        );
        assert_eq!(
            items,
            [
                Item::Header(0),
                Item::Opened(0, 0, 0),
                Item::Opened(0, 0, 1),
                Item::Hunk(0, 0),
                Item::Row(0, 0, 0),
                Item::Expand(0, 1),
                Item::Gap(0),
                Item::Header(1),
                Item::Hunk(1, 0),
                Item::Row(1, 0, 0),
                Item::Gap(1)
            ]
        );
        files[1].status = "modified".into();
        assert!(
            super::items(
                &files,
                &(0..files.len()).collect::<Vec<_>>(),
                &loaded,
                &Expanded::new(),
                &HashSet::new(),
                None,
                false
            )
            .contains(&Item::Expand(1, 1))
        );
    }

    #[test]
    fn the_stream_follows_the_rails_order() {
        let files = [file("README.md"), file("src/b.rs"), file("src/a/x.rs")];
        assert_eq!(
            file_order(&files, true, &HashSet::new()),
            [2, 1, 0],
            "folders first, as the tree lists them"
        );
        assert_eq!(file_order(&files, false, &HashSet::new()), [0, 1, 2]);
        let headers: Vec<Item> = items(
            &files,
            &file_order(&files, true, &HashSet::new()),
            &HashMap::new(),
            &Expanded::new(),
            &HashSet::new(),
            None,
            false,
        )
        .into_iter()
        .filter(|i| matches!(i, Item::Header(_)))
        .collect();
        assert_eq!(headers, [Item::Header(2), Item::Header(1), Item::Header(0)]);
        let hidden = HashSet::from(["src/a/x.rs".to_owned()]);
        assert_eq!(
            file_order(&files, true, &hidden),
            [1, 0],
            "a hidden file leaves the order"
        );
        assert_eq!(
            rail_rows(&files, true, &HashSet::new(), &hidden),
            [
                RailRow::Dir {
                    key: "src".into(),
                    label: "src".into(),
                    depth: 0,
                    open: true
                },
                RailRow::File { file: 1, depth: 1 },
                RailRow::File { file: 0, depth: 0 }
            ],
            "and its folder with it"
        );
    }

    #[test]
    fn split_pairs_each_run_of_deletions_with_the_additions_after_it() {
        use RowKind::{Addition as A, Context as C, Deletion as D};
        let rows: Vec<Row> = [C, D, D, A, C, A, D]
            .into_iter()
            .map(|k| row(k, ""))
            .collect();
        assert_eq!(
            pairs(&rows),
            [
                (Some(0), Some(0)),
                (Some(1), Some(3)),
                (Some(2), None),
                (Some(4), Some(4)),
                (None, Some(5)),
                (Some(6), None)
            ]
        );
        let files = [file("a.rs")];
        let loaded = HashMap::from([(
            "a.rs".to_owned(),
            text_diff("a.rs", vec![vec![row(D, "x"), row(A, "y")]]),
        )]);
        let split = items(
            &files,
            &(0..files.len()).collect::<Vec<_>>(),
            &loaded,
            &Expanded::new(),
            &HashSet::new(),
            None,
            true,
        );
        assert_eq!(
            split,
            [
                Item::Header(0),
                Item::Hunk(0, 0),
                Item::Pair(0, 0, Some(0), Some(1)),
                Item::Gap(0)
            ]
        );
        assert!(
            Item::Row(0, 0, 1).same_line(&split[2]) && split[2].same_line(&Item::Row(0, 0, 0)),
            "a pair is at the place of either of its rows"
        );
        assert!(!Item::Row(0, 0, 2).same_line(&split[2]));
    }

    #[test]
    fn the_visible_items_name_their_read_windows() {
        let items = [
            Item::Header(0),
            Item::Gap(199),
            Item::Header(200),
            Item::Header(450),
        ];
        assert_eq!(windows_of(&items, 0..2), [0]);
        assert_eq!(windows_of(&items, 1..4), [0, 1, 2]);
        assert_eq!(
            windows_of(&items, 3..9),
            [2],
            "a range past the end stops at the end"
        );
    }

    #[test]
    fn the_rail_tree_joins_single_folders_and_puts_folders_first() {
        let files = [
            file("README.md"),
            file("src/diff_view/data.rs"),
            file("src/diff_view/mod.rs"),
            file("src/main.rs"),
        ];
        let rows = rail_rows(&files, true, &HashSet::new(), &HashSet::new());
        let dir = |key: &str, label: &str, depth| RailRow::Dir {
            key: key.into(),
            label: label.into(),
            depth,
            open: true,
        };
        assert_eq!(
            rows,
            [
                dir("src", "src", 0),
                dir("src/diff_view", "diff_view", 1),
                RailRow::File { file: 1, depth: 2 },
                RailRow::File { file: 2, depth: 2 },
                RailRow::File { file: 3, depth: 1 },
                RailRow::File { file: 0, depth: 0 }
            ]
        );
        let only = [file("crates/gitdiff/src/lib.rs")];
        assert_eq!(
            rail_rows(&only, true, &HashSet::new(), &HashSet::new())[0],
            dir("crates/gitdiff/src", "crates/gitdiff/src", 0)
        );
        let closed = HashSet::from(["src/diff_view".to_owned()]);
        assert_eq!(
            rail_rows(&files, true, &closed, &HashSet::new()).len(),
            4,
            "a closed folder hides its files"
        );
        assert_eq!(
            rail_rows(&files, false, &HashSet::new(), &HashSet::new()).len(),
            4
        );
    }

    #[test]
    fn spans_split_per_line_and_clip_at_line_ends() {
        let style = HighlightStyle::default();
        let lines = [
            "ab".to_owned(),
            "cde".to_owned(),
            String::new(),
            "f".to_owned(),
        ];
        let spans = [(1..5, style), (8..9, style)];
        assert_eq!(
            per_line(&lines, &spans),
            [
                vec![(1..2, style)],
                vec![(0..2, style)],
                vec![],
                vec![(0..1, style)]
            ]
        );
    }

    #[test]
    fn each_row_gets_its_own_sides_colors() {
        let styles = ktrlr_shell::SyntaxStyles(HashMap::from([
            ("keyword".to_owned(), gpui::red()),
            ("string".to_owned(), gpui::green()),
        ]));
        let diff = text_diff(
            "a.rs",
            vec![vec![
                row(RowKind::Deletion, "let a = \"x\";"),
                row(RowKind::Addition, "fn b() {}"),
                row(RowKind::Context, "\tlet c = 1;"),
            ]],
        );
        let spans = highlight(&diff, &styles).expect("rust highlights");
        let colored = |r: usize| spans[0][r].iter().any(|(_, s)| s.color.is_some());
        assert!(colored(0) && colored(1) && colored(2));
        let context = &spans[0][2];
        assert!(
            context
                .iter()
                .all(|(r, _)| r.end <= shown_text("\tlet c = 1;").len()),
            "ranges count the tab as spaces: {context:?}"
        );
    }
}
