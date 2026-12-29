//! The Diff part of a share: the session's diff, which the host reads as its own and a guest through its daemon, by the ids the host gave
//! the files. The pane is the Code page's `DiffView` in share mode.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::diff_view::data::{
    ChangedFile, Changes, CommentWrite, DiffSource, Dismiss, FileDiff, Hunk, PublishError, PublishRequest, Published, ReadFailure, ReviewState, Row, RowKind, SendError, SendRequest, SendTargets,
    Sent, SessionPull, Target, ViewedMarks,
};

pub const VIEW: &str = "share-diff";

/// Files a guest's pane asks for at once. The guest's daemon holds the 16 read last, and each pane reads the windows it shows again on
/// every news: windows of more would push out files still on screen, which the host would then send again, round and round.
pub const GUEST_WINDOW: usize = 4;
/// The files a guest's daemon holds at once (`share.joined_diff_files`).
pub const GUEST_FILES: usize = 16;

type Call = Arc<dyn Fn(&str, Value) -> Result<Value, String> + Send + Sync>;

/// The diff a joined share shows, read through `share.joined_diff` and `share.joined_diff_files`. It writes nothing: a guest's comments
/// are share threads, not review drafts.
pub struct SharedDiffSource {
    joined: String,
    call: Call,
    /// The host's id of each listed file, by path, as the last list said.
    ids: Mutex<HashMap<String, String>>,
}

impl SharedDiffSource {
    pub fn new(joined: String, calls: Arc<dyn crate::sessions::calls::SessionCalls>) -> Self {
        Self::with_calls(joined, Arc::new(move |method: &str, params: Value| calls.lifecycle(method, params).map_err(|e| e.message)))
    }

    pub fn with_calls(joined: String, call: Call) -> Self {
        SharedDiffSource { joined, call, ids: Mutex::default() }
    }

    /// The host's id of the file at `path`, for a thread a guest starts on it.
    pub fn id_of(&self, path: &str) -> Option<String> {
        self.ids.lock().ok()?.get(path).cloned()
    }

    /// Every listed file's path by its id.
    pub fn paths(&self) -> HashMap<String, String> {
        self.ids.lock().map(|ids| ids.iter().map(|(path, id)| (id.clone(), path.clone())).collect()).unwrap_or_default()
    }
}

const NOTHING_TO_WRITE: &str = "A guest only reads the diff";

fn status_word(status: &str) -> &'static str {
    match status {
        "added" => "added",
        "deleted" => "deleted",
        "renamed" => "renamed",
        "type_changed" => "type_changed",
        _ => "modified",
    }
}

/// The view's file states, from the guest daemon's words.
fn state_word(state: &str) -> &'static str {
    match state {
        "loading" => "loading",
        "text" => "text",
        "binary" => "binary",
        "truncated" => "truncated",
        "too_big" => "too_big",
        "unavailable" => "unavailable",
        "gone" => "gone",
        _ => "error",
    }
}

fn row_of(row: &Value) -> Row {
    let kind = match row["kind"].as_str() {
        Some("addition") => RowKind::Addition,
        Some("deletion") => RowKind::Deletion,
        _ => RowKind::Context,
    };
    let line = |key: &str| row[key].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
    Row { kind, old_line: line("old"), new_line: line("new"), text: row["text"].as_str().unwrap_or_default().to_owned() }
}

fn changes_of(answer: &Value) -> (Changes, HashMap<String, String>) {
    let mut ids = HashMap::new();
    let files: Vec<ChangedFile> = answer["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| {
            let (id, path) = (file["id"].as_str()?, file["path"].as_str()?);
            ids.insert(path.to_owned(), id.to_owned());
            let count = |key: &str| file[key].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
            Some(ChangedFile {
                path: path.to_owned(),
                old_path: file["old_path"].as_str().map(str::to_owned),
                status: status_word(file["status"].as_str().unwrap_or_default()).to_owned(),
                additions: count("additions"),
                deletions: count("deletions"),
                binary: file["binary"].as_bool().unwrap_or(false),
            })
        })
        .collect();
    let unavailable = (answer["listed"] != true).then(|| "Waiting for the host's list of changes".to_owned());
    (Changes { unavailable, files, ..Changes::default() }, ids)
}

fn file_of(path: &str, read: &Value) -> FileDiff {
    let hunks = read["hunks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|hunk| Hunk { header: hunk["header"].as_str().unwrap_or_default().to_owned(), rows: hunk["rows"].as_array().into_iter().flatten().map(row_of).collect() })
        .collect();
    let state = state_word(read["state"].as_str().unwrap_or_default());
    let error = (state == "error").then(|| "the host sent something this app cannot show".to_owned());
    FileDiff { path: path.to_owned(), state: state.to_owned(), version: read["version"].as_str().unwrap_or_default().to_owned(), hunks, error }
}

impl DiffSource for SharedDiffSource {
    fn changes(&self, _: &str, _: &Target) -> Result<Changes, String> {
        let answer = (self.call)("share.joined_diff", json!({ "joined": self.joined }))?;
        let (changes, ids) = changes_of(&answer);
        if let Ok(mut held) = self.ids.lock() {
            *held = ids;
        }
        Ok(changes)
    }

    fn files(&self, _: &str, _: &Target, paths: &[String]) -> Result<Vec<FileDiff>, String> {
        let ids: Vec<(String, Option<String>)> = paths.iter().map(|path| (path.clone(), self.id_of(path))).collect();
        let asked: Vec<&String> = ids.iter().filter_map(|(_, id)| id.as_ref()).collect();
        let answer = if asked.is_empty() { json!({ "files": [] }) } else { (self.call)("share.joined_diff_files", json!({ "joined": self.joined, "files": asked }))? };
        let reads: HashMap<&str, &Value> = answer["files"].as_array().into_iter().flatten().filter_map(|read| Some((read["id"].as_str()?, read))).collect();
        let gone = |path: &str| FileDiff { path: path.to_owned(), state: "gone".to_owned(), ..FileDiff::default() };
        Ok(ids.iter().map(|(path, id)| id.as_deref().and_then(|id| reads.get(id)).map_or_else(|| gone(path), |read| file_of(path, read))).collect())
    }

    fn window(&self) -> usize {
        GUEST_WINDOW
    }

    fn news(&self, _: &str) -> u64 {
        crate::daemon::with_joined(|joined| joined.diff_news(&self.joined))
    }

    fn context(&self, _: &str, _: &Target, _: &str, _: u32, _: u32) -> Result<Vec<Row>, String> {
        Err("A guest sees only the changed lines".into())
    }

    fn branches(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    fn viewed(&self, _: &str) -> Result<ViewedMarks, String> {
        Ok(ViewedMarks::new())
    }

    fn set_viewed(&self, _: &str, _: &str, _: &str, _: bool) -> Result<ViewedMarks, String> {
        Err(NOTHING_TO_WRITE.into())
    }

    fn state(&self, _: &str) -> Result<ReviewState, ReadFailure> {
        Ok(ReviewState::default())
    }

    fn dismiss(&self, _: &str, _: Dismiss) -> Result<ReviewState, String> {
        Err(NOTHING_TO_WRITE.into())
    }

    fn clear_description(&self, _: &str) -> Result<ReviewState, String> {
        Err(NOTHING_TO_WRITE.into())
    }

    fn seen(&self, _: &str) -> Result<ReviewState, String> {
        Ok(ReviewState::default())
    }

    fn comment(&self, _: &str, _: &Target, _: CommentWrite) -> Result<ReviewState, String> {
        Err(NOTHING_TO_WRITE.into())
    }

    fn uncomment(&self, _: &str, _: &str) -> Result<ReviewState, String> {
        Err(NOTHING_TO_WRITE.into())
    }

    fn send(&self, _: &str, _: SendRequest) -> Result<Sent, SendError> {
        Err(NOTHING_TO_WRITE.to_owned().into())
    }

    fn send_targets(&self, _: &str) -> SendTargets {
        SendTargets::default()
    }

    fn pull(&self, _: &str) -> Option<SessionPull> {
        None
    }

    fn publish(&self, _: &str, _: PublishRequest) -> Result<Published, PublishError> {
        Err(PublishError::from(NOTHING_TO_WRITE.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(answers: Vec<(&'static str, Value)>) -> (SharedDiffSource, Arc<Mutex<Vec<(String, Value)>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let call: Call = Arc::new(move |method: &str, params: Value| {
            seen.lock().unwrap().push((method.to_owned(), params));
            answers.iter().find(|(name, _)| *name == method).map(|(_, answer)| answer.clone()).ok_or_else(|| format!("no answer for {method}"))
        });
        (SharedDiffSource::with_calls("local/sj-1".into(), call), calls)
    }

    #[test]
    fn the_list_names_files_by_path_and_the_rows_are_asked_for_by_the_hosts_ids() {
        let list = json!({ "listed": true, "files": [
            { "id": "f1", "path": "src/form.rs", "status": "modified", "additions": 2, "deletions": 1 },
            { "id": "f2", "path": "logo.png", "status": "added", "additions": 0, "deletions": 0, "binary": true },
        ] });
        let files = json!({ "files": [
            { "id": "f1", "state": "text", "version": "v1", "hunks": [{ "header": "@@ -1,2 +1,3 @@", "rows": [
                { "kind": "context", "old": 1, "new": 1, "text": "fn a() {" },
                { "kind": "deletion", "old": 2, "new": 0, "text": "  old" },
                { "kind": "addition", "old": 0, "new": 2, "text": "  new" },
            ] }], "revision": 1 },
            { "id": "f2", "state": "loading", "revision": 0 },
        ] });
        let (source, calls) = source(vec![("share.joined_diff", list), ("share.joined_diff_files", files)]);
        let changes = source.changes("", &Target::default()).unwrap();
        assert_eq!(changes.files.iter().map(|f| (f.path.as_str(), f.status.as_str(), f.binary)).collect::<Vec<_>>(), [("src/form.rs", "modified", false), ("logo.png", "added", true)]);
        assert_eq!(changes.unavailable, None);
        let read = source.files("", &Target::default(), &["src/form.rs".into(), "logo.png".into(), "not/listed.rs".into()]).unwrap();
        assert_eq!(calls.lock().unwrap().last().unwrap().1, json!({ "joined": "local/sj-1", "files": ["f1", "f2"] }), "only listed files are asked for, by id");
        assert_eq!((read[0].state.as_str(), read[0].version.as_str()), ("text", "v1"));
        assert_eq!(read[0].hunks[0].rows[1], Row { kind: RowKind::Deletion, old_line: 2, new_line: 0, text: "  old".into() });
        assert_eq!(read[1].state, "loading", "the host has not sent it yet");
        assert_eq!(read[2].state, "gone", "a path the list does not have is no longer in the diff");
        assert_eq!(source.id_of("src/form.rs").as_deref(), Some("f1"));
        assert_eq!(source.paths().get("f2").map(String::as_str), Some("logo.png"));
    }

    #[test]
    fn before_the_hosts_list_comes_the_pane_says_it_waits() {
        let (source, _) = source(vec![("share.joined_diff", json!({ "listed": false, "files": [] }))]);
        assert!(source.changes("", &Target::default()).unwrap().unavailable.is_some());
    }

    #[test]
    fn a_guest_writes_nothing_into_the_hosts_review() {
        let (source, calls) = source(vec![]);
        let write = CommentWrite::Reply { parent: "c1".into(), text: "hi".into() };
        assert!(source.comment("", &Target::default(), write).is_err());
        assert!(source.context("", &Target::default(), "src/form.rs", 1, 20).is_err(), "no more lines than the hunks");
        assert!(calls.lock().unwrap().is_empty(), "nothing reaches the daemon");
    }
}
