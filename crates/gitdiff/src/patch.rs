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

/// One file of a patch that holds many.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchFile {
    /// The file's path after the change; for a deleted file, the path it had.
    pub path: String,
    /// Empty for a rename with no edit, a binary file and a mode change.
    pub hunks: Vec<Hunk>,
}

/// Reads the text of `git diff` (or a forge's pull request diff) into its files, in order. A section with no readable path is skipped.
pub fn parse_files(text: &str) -> Vec<PatchFile> {
    let mut sections: Vec<Vec<&str>> = Vec::new();
    for line in text.split('\n') {
        if line.starts_with("diff --git ") {
            sections.push(Vec::new());
        }
        if let Some(section) = sections.last_mut() {
            section.push(line);
        }
    }
    sections
        .into_iter()
        .filter_map(|lines| {
            let path = section_path(&lines)?;
            Some(PatchFile { path, hunks: parse_patch(&lines.join("\n")) })
        })
        .collect()
}

/// The path a section names, from its header lines (never from a row, which may read like one).
fn section_path(lines: &[&str]) -> Option<String> {
    let header: Vec<&str> = lines.iter().copied().take_while(|line| !line.starts_with("@@")).collect();
    let named = |prefix: &str| header.iter().find_map(|line| line.strip_prefix(prefix)).map(|rest| unquote(rest.trim_end_matches('\t')));
    let after = named("+++ ").filter(|path| path != "/dev/null").and_then(|path| path.strip_prefix("b/").map(str::to_owned));
    let before = named("--- ").filter(|path| path != "/dev/null").and_then(|path| path.strip_prefix("a/").map(str::to_owned));
    after.or(before).or_else(|| named("rename to ")).or_else(|| {
        // No hunk and no rename: "diff --git a/x b/x" with both paths the same, or a mode change.
        let names = header.first()?.strip_prefix("diff --git ")?;
        let half = names.len() / 2;
        let (old, new) = (names.get(..half)?, names.get(half + 1..)?);
        let same = old.strip_prefix("a/").filter(|old| Some(*old) == new.strip_prefix("b/"))?;
        Some(unquote(same))
    })
}

/// Git writes a path with a quote, a backslash, a control character or a non-ASCII byte in C quotes.
fn unquote(path: &str) -> String {
    let Some(inner) = path.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) else { return path.to_owned() };
    let mut bytes = Vec::with_capacity(inner.len());
    let mut chars = inner.bytes().peekable();
    while let Some(byte) = chars.next() {
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        match chars.next() {
            Some(b'n') => bytes.push(b'\n'),
            Some(b't') => bytes.push(b'\t'),
            Some(digit @ b'0'..=b'7') => {
                let mut value = u32::from(digit - b'0');
                for _ in 0..2 {
                    match chars.peek() {
                        Some(next @ b'0'..=b'7') => {
                            value = value * 8 + u32::from(next - b'0');
                            chars.next();
                        }
                        _ => break,
                    }
                }
                bytes.push(value as u8);
            }
            Some(other) => bytes.push(other),
            None => {}
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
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
        assert_eq!(lines, vec![(RowKind::Context, 1, 1, "one"), (RowKind::Deletion, 2, 0, "two"), (RowKind::Addition, 0, 2, "TWO"), (RowKind::Context, 3, 3, "three"),]);
        assert_eq!((hunks[1].rows[0].old_line, hunks[1].rows[1].new_line), (10, 11));
    }

    #[test]
    fn a_second_file_section_does_not_read_as_rows() {
        let patch = "diff --git a/l b/l\ndeleted file mode 120000\n--- a/l\n+++ /dev/null\n@@ -1 +0,0 @@\n-target\n\\ No newline at end of file\ndiff --git a/l b/l\nnew file mode 100644\n--- /dev/null\n+++ b/l\n@@ -0,0 +1 @@\n+text\n";
        let rows: Vec<_> = parse_patch(patch).into_iter().flat_map(|h| h.rows).map(|r| r.text).collect();
        assert_eq!(rows, vec!["target", "text"]);
    }

    #[test]
    fn a_patch_of_many_files_reads_each_with_its_path() {
        let patch = "diff --git a/src/a.rs b/src/a.rs
index 1..2 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,2 +1,2 @@
 keep
-old
+new
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
diff --git a/old name.txt b/new name.txt
similarity index 100%
rename from old name.txt
rename to new name.txt
diff --git a/img.png b/img.png
Binary files a/img.png and b/img.png differ
diff --git a/\"q\".txt b/\"q\".txt
new file mode 100644
--- /dev/null
+++ \"b/\\\"q\\\".txt\"
@@ -0,0 +1 @@
++++ not a header
";
        let files = parse_files(patch);
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["src/a.rs", "gone.txt", "new name.txt", "img.png", "\"q\".txt"]);
        assert_eq!(files[0].hunks[0].rows.iter().map(|r| (r.kind, r.old_line, r.new_line)).collect::<Vec<_>>(), vec![(RowKind::Context, 1, 1), (RowKind::Deletion, 2, 0), (RowKind::Addition, 0, 2)]);
        assert_eq!(files[1].hunks[0].rows[0].old_line, 1, "a deleted file keeps its old lines");
        assert!(files[2].hunks.is_empty() && files[3].hunks.is_empty(), "a rename and a binary file have no rows");
        assert_eq!(files[4].hunks[0].rows[0].text, "+++ not a header", "a row that reads like a header stays a row");
    }

    #[test]
    fn text_that_is_not_a_patch_has_no_files() {
        assert!(parse_files("").is_empty());
        assert!(parse_files("not a patch\n").is_empty());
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
