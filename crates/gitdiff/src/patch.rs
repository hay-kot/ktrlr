//! Patch text to rows, and rows back to a quote.

use crate::model::{Hunk, Row, RowKind, Side};

/// Reads one file's patch text into hunks. Lines before the first hunk header (the file header) are skipped.
pub fn parse_patch(text: &str) -> Vec<Hunk> {
    let mut hunks: Vec<Hunk> = Vec::new();
    let (mut old_line, mut new_line) = (0u32, 0u32);
    let mut in_hunk = false;
    for line in text.split('\n') {
        if let Some((old, new)) = hunk_start(line) {
            (old_line, new_line) = (old, new);
            in_hunk = true;
            hunks.push(Hunk { header: line.to_owned(), rows: Vec::new() });
            continue;
        }
        // A type change holds two file sections; the second one's "--- a/x" must not read as a deletion.
        if line.starts_with("diff --git ") || line.starts_with("diff --cc ") {
            in_hunk = false;
        }
        if !in_hunk {
            continue;
        }
        let Some(hunk) = hunks.last_mut() else { continue };
        let row = match line.as_bytes().first() {
            Some(b'+') => {
                new_line += 1;
                Row { kind: RowKind::Addition, old_line: 0, new_line: new_line - 1, text: line[1..].to_owned() }
            }
            Some(b'-') => {
                old_line += 1;
                Row { kind: RowKind::Deletion, old_line: old_line - 1, new_line: 0, text: line[1..].to_owned() }
            }
            Some(b' ') => {
                old_line += 1;
                new_line += 1;
                Row { kind: RowKind::Context, old_line: old_line - 1, new_line: new_line - 1, text: line[1..].to_owned() }
            }
            _ => continue,
        };
        hunk.rows.push(row);
    }
    hunks
}

/// `@@ -a[,b] +c[,d] @@` to (a, c).
fn hunk_start(line: &str) -> Option<(u32, u32)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(' ')?;
    let new = rest.strip_prefix('+')?.split_once(" @@")?.0;
    let start = |range: &str| range.split(',').next()?.parse().ok();
    Some((start(old)?, start(new)?))
}

fn row_index(rows: &[Row], line: u32, side: Side) -> Option<usize> {
    rows.iter().position(|row| match side {
        Side::Additions => row.new_line == line,
        Side::Deletions => row.old_line == line,
    })
}

/// The rows from one line to another as patch text, or None when either line is not a row or the span runs backwards.
/// Matches Hive's `DiffSpanQuote`, so a quote reads the same in both.
pub fn span_quote(rows: &[Row], start: (Side, u32), end: (Side, u32)) -> Option<String> {
    let from = row_index(rows, start.1, start.0)?;
    let to = row_index(rows, end.1, end.0)?;
    if to < from {
        return None;
    }
    let lines: Vec<String> = rows[from..=to]
        .iter()
        .map(|row| {
            let marker = match row.kind {
                RowKind::Addition => '+',
                RowKind::Deletion => '-',
                RowKind::Context => ' ',
            };
            format!("{marker}{}", row.text)
        })
        .collect();
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@ fn x\n one\n-two\n+TWO\n three\n\\ No newline at end of file\n@@ -10 +10,2 @@\n ten\n+eleven\n";

    #[test]
    fn rows_carry_both_line_numbers() {
        let hunks = parse_patch(PATCH);
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].header, "@@ -1,3 +1,3 @@ fn x");
        let lines: Vec<_> = hunks[0].rows.iter().map(|r| (r.kind, r.old_line, r.new_line, r.text.as_str())).collect();
        assert_eq!(
            lines,
            vec![
                (RowKind::Context, 1, 1, "one"),
                (RowKind::Deletion, 2, 0, "two"),
                (RowKind::Addition, 0, 2, "TWO"),
                (RowKind::Context, 3, 3, "three"),
            ]
        );
        assert_eq!((hunks[1].rows[0].old_line, hunks[1].rows[1].new_line), (10, 11));
    }

    #[test]
    fn a_second_file_section_does_not_read_as_rows() {
        let patch = "diff --git a/l b/l\ndeleted file mode 120000\n--- a/l\n+++ /dev/null\n@@ -1 +0,0 @@\n-target\n\\ No newline at end of file\ndiff --git a/l b/l\nnew file mode 100644\n--- /dev/null\n+++ b/l\n@@ -0,0 +1 @@\n+text\n";
        let rows: Vec<_> = parse_patch(patch).into_iter().flat_map(|h| h.rows).map(|r| r.text).collect();
        assert_eq!(rows, vec!["target", "text"]);
    }

    #[test]
    fn text_without_a_hunk_has_no_hunks() {
        assert!(parse_patch("").is_empty());
        assert!(parse_patch("diff --git a/x b/x\nold mode 100644\nnew mode 100755\n").is_empty());
    }

    #[test]
    fn a_span_quotes_its_rows_and_refuses_bad_ends() {
        let rows: Vec<Row> = parse_patch(PATCH).into_iter().flat_map(|h| h.rows).collect();
        assert_eq!(span_quote(&rows, (Side::Deletions, 2), (Side::Additions, 2)).as_deref(), Some("-two\n+TWO"));
        assert_eq!(span_quote(&rows, (Side::Additions, 1), (Side::Additions, 3)).as_deref(), Some(" one\n-two\n+TWO\n three"));
        assert_eq!(span_quote(&rows, (Side::Additions, 3), (Side::Additions, 1)), None);
        assert_eq!(span_quote(&rows, (Side::Additions, 99), (Side::Additions, 99)), None);
    }
}
