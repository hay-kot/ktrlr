//! Where a thread sits on the diff: the rows a span names, checked before any of them is quoted, and the same rows found again after the
//! diff changed.
//!
//! A span comes from a guest, so every rule is checked here: `gitdiff::span_quote` does not look at the sides or the hunks.

use ::share::wire::{DiffPoint, DiffSide, DiffSpan, MAX_DIFF_SPAN_ROWS, MAX_QUOTE_CHARS, ThreadRefused};
use gitdiff::{Hunk, Row, RowKind};

use super::threads::Place;

/// Whether `row` is the row `point` names: a new line is an addition or a context row, an old line a deletion or a context row.
fn is_at(row: &Row, point: DiffPoint) -> bool {
    match point.side {
        DiffSide::New => row.kind != RowKind::Deletion && row.new_line == point.line,
        DiffSide::Old => row.kind != RowKind::Addition && row.old_line == point.line,
        DiffSide::Other => false,
    }
}

fn quote_of(rows: &[Row]) -> String {
    rows.iter().map(|row| row.text.as_str()).collect::<Vec<_>>().join("\n")
}

/// The thread's place for `span` in `hunks`: both ends rows of one hunk, the start not after the end, at most
/// `MAX_DIFF_SPAN_ROWS` rows and `MAX_QUOTE_CHARS` characters. The quote is the host's rows, never words of the guest.
pub(super) fn span_place(hunks: &[Hunk], span: DiffSpan) -> Result<Place, ThreadRefused> {
    if !span.valid() {
        return Err(ThreadRefused::DocumentChanged);
    }
    for hunk in hunks {
        let (Some(start), Some(end)) = (hunk.rows.iter().position(|row| is_at(row, span.start)), hunk.rows.iter().position(|row| is_at(row, span.end))) else { continue };
        if start > end {
            return Err(ThreadRefused::DocumentChanged);
        }
        let rows = &hunk.rows[start..=end];
        let quote = quote_of(rows);
        if rows.len() > MAX_DIFF_SPAN_ROWS || quote.chars().count() > MAX_QUOTE_CHARS {
            return Err(ThreadRefused::TooLong);
        }
        return Ok(Place { quote, line: span.start.line, span: Some(span), kinds: rows.iter().map(|row| row.kind).collect() });
    }
    Err(ThreadRefused::DocumentChanged)
}

/// The side a row's line counts on: its own for an addition or a deletion, `was` for a context row, which has both.
fn point_of(row: &Row, was: DiffSide) -> DiffPoint {
    match (row.kind, was) {
        (RowKind::Addition, _) | (RowKind::Context, DiffSide::New | DiffSide::Other) => DiffPoint { side: DiffSide::New, line: row.new_line },
        (RowKind::Deletion, _) | (RowKind::Context, DiffSide::Old) => DiffPoint { side: DiffSide::Old, line: row.old_line },
    }
}

/// The rows that hold `quote` in `hunks` now, the run nearest to where `near` started, and the kind of each row there. Only the text
/// has to match: a row can be a context row now that was added before. None when no run of one hunk holds it.
pub(super) fn find_rows(hunks: &[Hunk], quote: &str, near: DiffSpan) -> Option<(DiffSpan, Vec<RowKind>)> {
    let lines: Vec<&str> = quote.split('\n').collect();
    let mut best: Option<(u32, DiffSpan, Vec<RowKind>)> = None;
    for hunk in hunks {
        for (at, run) in hunk.rows.windows(lines.len()).enumerate() {
            if run.iter().zip(&lines).any(|(row, line)| row.text != *line) {
                continue;
            }
            let span = DiffSpan { start: point_of(&hunk.rows[at], near.start.side), end: point_of(&hunk.rows[at + lines.len() - 1], near.end.side) };
            let distance = span.start.line.abs_diff(near.start.line);
            if best.as_ref().is_none_or(|(closest, ..)| distance < *closest) {
                best = Some((distance, span, run.iter().map(|row| row.kind).collect()));
            }
        }
    }
    best.map(|(_, span, kinds)| (span, kinds))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: RowKind, old: u32, new: u32, text: &str) -> Row {
        Row { kind, old_line: old, new_line: new, text: text.into() }
    }

    fn at(side: DiffSide, line: u32) -> DiffPoint {
        DiffPoint { side, line }
    }

    fn span(start: DiffPoint, end: DiffPoint) -> DiffSpan {
        DiffSpan { start, end }
    }

    /// Two hunks: lines 1-3 of the new file with line 2 changed, and lines 20-21 with one added.
    fn hunks() -> Vec<Hunk> {
        vec![
            Hunk {
                header: "@@ -1,3 +1,3 @@".into(),
                rows: vec![row(RowKind::Context, 1, 1, "fn main() {"), row(RowKind::Deletion, 2, 0, "    old();"), row(RowKind::Addition, 0, 2, "    new();"), row(RowKind::Context, 3, 3, "}")],
            },
            Hunk { header: "@@ -20 +20,2 @@".into(), rows: vec![row(RowKind::Context, 20, 20, "// end"), row(RowKind::Addition, 0, 21, "// more")] },
        ]
    }

    #[test]
    fn a_span_quotes_the_hosts_rows_from_its_start_to_its_end() {
        let place = span_place(&hunks(), span(at(DiffSide::New, 1), at(DiffSide::New, 2))).unwrap();
        assert_eq!(place.quote, "fn main() {\n    old();\n    new();");
        assert_eq!(place.line, 1);
        assert_eq!(place.kinds, [RowKind::Context, RowKind::Deletion, RowKind::Addition]);
        assert_eq!(span_place(&hunks(), span(at(DiffSide::Old, 2), at(DiffSide::Old, 2))).unwrap().quote, "    old();");
    }

    #[test]
    fn a_span_outside_the_rules_is_refused() {
        let refused = |start, end| span_place(&hunks(), span(start, end)).unwrap_err();
        assert_eq!(refused(at(DiffSide::New, 1), at(DiffSide::New, 21)), ThreadRefused::DocumentChanged, "two hunks");
        assert_eq!(refused(at(DiffSide::New, 3), at(DiffSide::New, 1)), ThreadRefused::DocumentChanged, "the start after the end");
        assert_eq!(refused(at(DiffSide::Old, 21), at(DiffSide::Old, 21)), ThreadRefused::DocumentChanged, "an added row has no old line");
        assert_eq!(refused(at(DiffSide::New, 0), at(DiffSide::New, 2)), ThreadRefused::DocumentChanged, "line 0");
        assert_eq!(refused(at(DiffSide::Other, 1), at(DiffSide::New, 2)), ThreadRefused::DocumentChanged, "a side this host does not know");
        assert_eq!(refused(at(DiffSide::New, 7), at(DiffSide::New, 7)), ThreadRefused::DocumentChanged, "no such row");
        let long = Hunk { header: "@@".into(), rows: (1..=201).map(|n| row(RowKind::Addition, 0, n, "x")).collect() };
        assert_eq!(span_place(&[long], span(at(DiffSide::New, 1), at(DiffSide::New, 201))).unwrap_err(), ThreadRefused::TooLong, "201 rows");
        let wide = Hunk { header: "@@".into(), rows: vec![row(RowKind::Addition, 0, 1, &"x".repeat(MAX_QUOTE_CHARS + 1))] };
        assert_eq!(span_place(&[wide], span(at(DiffSide::New, 1), at(DiffSide::New, 1))).unwrap_err(), ThreadRefused::TooLong);
    }

    #[test]
    fn the_rows_are_found_again_nearest_to_where_they_were() {
        let was = span(at(DiffSide::New, 2), at(DiffSide::New, 3));
        let mut moved = hunks();
        for row in &mut moved[0].rows {
            row.new_line += if row.new_line > 0 { 10 } else { 0 };
        }
        assert_eq!(find_rows(&moved, "    new();\n}", was), Some((span(at(DiffSide::New, 12), at(DiffSide::New, 13)), vec![RowKind::Addition, RowKind::Context])));
        assert_eq!(find_rows(&moved, "    gone();", was), None);
        let twice = vec![hunks()[1].clone(), Hunk { header: "@@".into(), rows: vec![row(RowKind::Context, 2, 2, "// end")] }];
        assert_eq!(find_rows(&twice, "// end", span(at(DiffSide::Old, 3), at(DiffSide::Old, 3))).map(|(found, _)| found.start), Some(at(DiffSide::Old, 2)), "the nearest of two");
    }
}
