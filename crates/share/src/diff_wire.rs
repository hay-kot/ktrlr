//! The diff of a shared session as it crosses a share: the changed files, the hunks of one file, and the place of a thread on them. The
//! host makes every id. A guest names a file only by such an id and a place only by a side and a line, never by a path, a branch or a commit.

use serde::{Deserialize, Serialize};

use crate::wire::{shown_chars, valid_document_id};

/// The most files of one list. A longer diff says how many it left out.
pub const MAX_DIFF_FILES: usize = 5_000;
/// The most files one `OpenDiffFiles` or `CloseDiffFiles` names.
pub const MAX_DIFF_ASK: usize = 50;
/// The longest path of a changed file, in bytes. A longer one is left out of the list.
pub const MAX_DIFF_PATH_BYTES: usize = 1024;
/// The longest row a guest keeps, in bytes; git's own cut is the same.
pub const MAX_DIFF_ROW_BYTES: usize = 4_000;
/// The longest hunk header a guest keeps, in characters.
const MAX_HUNK_HEADER_CHARS: usize = 200;
/// The most rows one thread on the diff covers.
pub const MAX_DIFF_SPAN_ROWS: usize = 200;

/// One changed file of the list. `id` is the host's for this share; `path` is relative to the checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFileRef {
    pub id: String,
    pub path: String,
    /// The earlier path of a renamed file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: DiffStatus,
    #[serde(default)]
    pub additions: u32,
    #[serde(default)]
    pub deletions: u32,
    #[serde(default)]
    pub binary: bool,
}

impl DiffFileRef {
    /// The entry as both sides keep it. None for an id no host makes or a path that is no plain relative one; an earlier path of that kind
    /// is dropped.
    pub fn cleaned(self) -> Option<DiffFileRef> {
        let path = clean_diff_path(&self.path)?;
        let old_path = self.old_path.as_deref().and_then(clean_diff_path);
        valid_document_id(&self.id).then_some(DiffFileRef { path, old_path, ..self })
    }
}

/// `path` when it is a plain path relative to a checkout: segments of shown characters, none empty, `.` or `..`, no backslash, at most
/// `MAX_DIFF_PATH_BYTES`. Nothing is cut or changed: a path that needs it is not one to show.
pub fn clean_diff_path(path: &str) -> Option<String> {
    let shown = shown_chars(path).filter(|c| !matches!(c, '\n' | '\t')).count() == path.chars().count();
    let plain = path.split('/').all(|segment| !matches!(segment, "" | "." | "..") && !segment.contains('\\'));
    (shown && plain && path.len() <= MAX_DIFF_PATH_BYTES).then(|| path.to_owned())
}

/// How a file changed. An untracked file is `Added`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    TypeChanged,
    #[serde(other)]
    Other,
}

/// What a `DiffFile` holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffFileState {
    /// Hunks follow; none for a pure rename.
    Text,
    Binary,
    /// Past git's limits for one file.
    Truncated,
    /// Past what one frame holds.
    TooBig,
    /// No text to show: a link, a pipe, a nested repository, or a file the host could not read safely.
    Unavailable,
    /// No longer in the diff, or never in this share's: the host does not say which.
    Gone,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffHunk {
    /// The `@@ -a,b +c,d @@` line.
    #[serde(default)]
    pub header: String,
    pub rows: Vec<DiffRow>,
}

/// One line of a hunk. `old` is 0 on an addition and `new` 0 on a deletion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffRow {
    pub kind: DiffRowKind,
    #[serde(default)]
    pub old: u32,
    #[serde(default)]
    pub new: u32,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffRowKind {
    Context,
    Addition,
    Deletion,
    #[serde(other)]
    Other,
}

/// The hunks as a guest keeps them, or None when a host sent rows no diff has: a kind this build does not know, a line number on the wrong
/// side, or numbers that do not count up. Row text loses the characters that could hide or move words and is cut to `MAX_DIFF_ROW_BYTES`.
pub fn clean_diff_hunks(hunks: Vec<DiffHunk>) -> Option<Vec<DiffHunk>> {
    let (mut old, mut new) = (0u32, 0u32);
    let mut kept = Vec::with_capacity(hunks.len());
    for hunk in hunks {
        let header: String = shown_chars(&hunk.header).map(|c| if matches!(c, '\n' | '\t') { ' ' } else { c }).take(MAX_HUNK_HEADER_CHARS).collect();
        let mut rows = Vec::with_capacity(hunk.rows.len());
        for row in hunk.rows {
            let counts = match row.kind {
                DiffRowKind::Context => row.old > old && row.new > new,
                DiffRowKind::Addition => row.old == 0 && row.new > new,
                DiffRowKind::Deletion => row.new == 0 && row.old > old,
                DiffRowKind::Other => false,
            };
            if !counts {
                return None;
            }
            old = old.max(row.old);
            new = new.max(row.new);
            rows.push(DiffRow { text: row_text(&row.text), ..row });
        }
        kept.push(DiffHunk { header, rows });
    }
    Some(kept)
}

fn row_text(text: &str) -> String {
    let mut kept = String::new();
    for c in shown_chars(text).map(|c| if c == '\n' { ' ' } else { c }) {
        if kept.len() + c.len_utf8() > MAX_DIFF_ROW_BYTES {
            break;
        }
        kept.push(c);
    }
    kept
}

/// Which side of the diff a line number counts on: the file as it is now, or as the diff started from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffSide {
    New,
    Old,
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffPoint {
    pub side: DiffSide,
    /// From 1.
    pub line: u32,
}

impl DiffPoint {
    pub fn valid(&self) -> bool {
        self.side != DiffSide::Other && self.line > 0
    }
}

/// Where a thread on the diff is: from one row to another of the same hunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffSpan {
    pub start: DiffPoint,
    pub end: DiffPoint,
}

impl DiffSpan {
    pub fn valid(&self) -> bool {
        self.start.valid() && self.end.valid()
    }
}

/// A version of a file's diff as gitdiff names it: the hex sha256 of its patch.
pub fn valid_diff_version(version: &str) -> bool {
    version.len() == 64 && version.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: DiffRowKind, old: u32, new: u32, text: &str) -> DiffRow {
        DiffRow { kind, old, new, text: text.into() }
    }

    #[test]
    fn only_plain_relative_paths_are_kept() {
        for good in ["src/a.rs", "a b/c.md", ".env", "dir/.hidden", "日本/語.rs"] {
            assert_eq!(clean_diff_path(good).as_deref(), Some(good), "{good:?}");
        }
        let long = "a".repeat(MAX_DIFF_PATH_BYTES + 1);
        for bad in ["", "/etc/passwd", "../a", "a/../b", "a//b", "./a", "a/", "a\\b", "a\nb", "a\tb", "a\u{202e}b", "a\u{200b}b", "a\u{1b}b", long.as_str()] {
            assert_eq!(clean_diff_path(bad), None, "{bad:?}");
        }
        let entry = |id: &str, path: &str, old: Option<&str>| {
            DiffFileRef { id: id.into(), path: path.into(), old_path: old.map(Into::into), status: DiffStatus::Renamed, additions: 1, deletions: 0, binary: false }.cleaned()
        };
        assert!(entry("f-1", "a.rs", Some("b.rs")).is_some_and(|f| f.old_path.as_deref() == Some("b.rs")));
        assert!(entry("f-1", "a.rs", Some("../b.rs")).is_some_and(|f| f.old_path.is_none()), "a bad earlier path is dropped");
        assert!(entry("f/1", "a.rs", None).is_none(), "an id no host makes");
        assert!(entry("f-1", "../a.rs", None).is_none());
    }

    #[test]
    fn a_guest_keeps_only_rows_a_diff_can_have() {
        let hunk = |rows: Vec<DiffRow>| vec![DiffHunk { header: "@@ -1,2 +1,2 @@\u{1b}[31m\nx".into(), rows }];
        let honest = hunk(vec![row(DiffRowKind::Context, 1, 1, "a"), row(DiffRowKind::Deletion, 2, 0, "b"), row(DiffRowKind::Addition, 0, 2, "c\u{202e}")]);
        let kept = clean_diff_hunks(honest).unwrap();
        assert_eq!(kept[0].header, "@@ -1,2 +1,2 @@[31m x");
        assert_eq!(kept[0].rows[2].text, "c");
        for bad in [
            vec![row(DiffRowKind::Addition, 3, 1, "x")],
            vec![row(DiffRowKind::Deletion, 1, 4, "x")],
            vec![row(DiffRowKind::Context, 2, 2, "x"), row(DiffRowKind::Context, 1, 3, "x")],
            vec![row(DiffRowKind::Context, 0, 1, "x")],
            vec![row(DiffRowKind::Other, 1, 1, "x")],
        ] {
            assert_eq!(clean_diff_hunks(hunk(bad.clone())), None, "{bad:?}");
        }
        let long = clean_diff_hunks(hunk(vec![row(DiffRowKind::Addition, 0, 1, &format!("{}\n", "é".repeat(MAX_DIFF_ROW_BYTES)))])).unwrap();
        assert!(long[0].rows[0].text.len() <= MAX_DIFF_ROW_BYTES && !long[0].rows[0].text.contains('\n'));
    }

    #[test]
    fn a_place_on_the_diff_names_a_side_and_a_line_from_one() {
        let at = |side, line| DiffPoint { side, line };
        assert!(DiffSpan { start: at(DiffSide::Old, 1), end: at(DiffSide::New, 9) }.valid());
        assert!(!DiffSpan { start: at(DiffSide::Old, 0), end: at(DiffSide::New, 9) }.valid());
        assert!(!DiffSpan { start: at(DiffSide::Other, 1), end: at(DiffSide::New, 9) }.valid());
        assert_eq!(serde_json::from_str::<DiffSide>("\"base\"").unwrap(), DiffSide::Other);
        assert!(valid_diff_version(&"ab12".repeat(16)));
        for bad in ["", "AB12", &"g".repeat(64), &"a".repeat(63)] {
            assert!(!valid_diff_version(bad), "{bad:?}");
        }
    }
}
