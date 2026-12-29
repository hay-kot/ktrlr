//! Where each agent CLI keeps its conversations on disk, behind one trait, so the views that resume, guess, carry and
//! read back a conversation do not name the agent.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::history::{Scope, Summary};

/// What an agent's own record says its conversation was last set to. A terminal's `/model` or Shift+Tab changes these
/// without telling us.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct HistoryMeta {
    pub mode: Option<String>,
    /// Where the record line that names `mode` ends, in bytes, for a record that only grows (claude's transcript).
    pub mode_end: Option<u64>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// One agent's conversation files under one config folder. `cwd` is a session's working folder as text.
/// The text of a transcript file for a history read. A file that cannot be read logs why, with its path; the text never
/// reaches the log, because it is the conversation.
pub(crate) fn read_transcript(session: &str, agent: &str, file: &std::path::Path) -> Option<String> {
    match std::fs::read_to_string(file) {
        Ok(text) => Some(text),
        Err(e) => {
            tracing::warn!(session, agent, file = %file.display(), "cannot read the agent's transcript: {e}");
            None
        }
    }
}

/// The JSON records of a JSONL transcript, and the number of lines that do not parse (blank lines aside). The count is for
/// the log; the lines never are, because they hold the conversation.
pub(crate) fn json_lines(text: &str) -> (Vec<serde_json::Value>, usize) {
    let mut dropped = 0;
    let records = text.lines().filter(|line| !line.trim().is_empty()).filter_map(|line| serde_json::from_str(line).map_err(|_| dropped += 1).ok()).collect();
    (records, dropped)
}

/// The first `len` bytes of transcript `file`, cut back to the last whole line: the transcript as it was when a hosted
/// process started. A line the agent was still writing at that mark belongs to the process's replay.
pub(crate) fn read_prefix(file: &Path, len: u64) -> Result<String, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(file).and_then(|f| f.take(len).read_to_end(&mut bytes)).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    bytes.truncate(bytes.iter().rposition(|b| *b == b'\n').map_or(0, |end| end + 1));
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Logs a history read that dropped lines, by count. A line still being written when the read ran also counts.
pub(crate) fn log_dropped(session: &str, agent: &str, file: &std::path::Path, dropped: usize) {
    if dropped > 0 {
        tracing::info!(session, agent, file = %file.display(), dropped, "transcript lines that do not parse were left out of the history");
    }
}

/// `Sync`: `conversation.history` summarises records on several threads.
pub(crate) trait TranscriptStore: Sync {
    /// Whether the agent keeps conversation `id`, so a new process can resume it. Without a `cwd` the whole store is
    /// probed. True where the store cannot tell, since a wrong "absent" abandons a real conversation without a word.
    fn has(&self, cwd: Option<&str>, id: &str) -> bool;

    /// The newest conversation of `cwd` that changed at or after `since` and is not in `exclude`: the agent of a session
    /// started without an id. Older ones belong to whoever used the folder before the session, and `exclude` holds the
    /// ones the session's other agents hold.
    fn newest(&self, cwd: &str, since: SystemTime, exclude: &[String]) -> Option<String>;

    /// The file of conversation `id`: under `cwd`'s own folder first, else the copy written last in any folder.
    fn file(&self, cwd: &str, id: &str) -> Option<PathBuf>;

    /// The folder the agent files conversations under for working folder `cwd`, for the agents that key them by folder.
    fn folder(&self, _cwd: &Path) -> Option<PathBuf> {
        None
    }

    /// The bytes of a transcript as the agent must find them to run in working folder `cwd`. They change only for an agent that takes its
    /// working folder from the file.
    fn refiled(&self, transcript: Vec<u8>, _cwd: &Path) -> Vec<u8> {
        transcript
    }

    /// What conversation `id`'s file last set, read in one pass.
    fn history(&self, cwd: &str, id: &str) -> HistoryMeta;

    /// Whether `conversation.history` lists this agent's conversations (`candidates` and `summary`).
    fn lists(&self) -> bool {
        false
    }

    /// The record files of the conversations run in `scope`'s folders, unsorted.
    fn candidates(&self, _scope: &Scope) -> Vec<PathBuf> {
        Vec::new()
    }

    /// One conversation's row from its record `text` (the whole file when `whole`, else its start). None for a record
    /// with nothing the person said, which has nothing to resume.
    fn summary(&self, _path: &Path, _text: &str, _whole: bool) -> Option<Summary> {
        None
    }
}

/// The first of `files` named `<prefix>-<id>.jsonl`.
pub(super) fn find_by_suffix(mut files: impl Iterator<Item = PathBuf>, id: &str) -> Option<PathBuf> {
    let suffix = format!("-{id}.jsonl");
    files.find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(&suffix)))
}

/// The file of `files` that was written last.
pub(super) fn written_last(files: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    files.max_by_key(|path| std::fs::metadata(path).and_then(|meta| meta.modified()).ok())
}

/// Files a copy of transcript `file` at `target` for an agent that runs in `cwd`, with the original's last write, which the history
/// shows. A `target` that exists is an error and stays as it is.
pub(super) fn file_copy(store: &dyn TranscriptStore, file: &Path, target: &Path, cwd: &Path) -> std::io::Result<()> {
    let meta = std::fs::metadata(file)?;
    let mut transcript = std::fs::read(file)?;
    // The agent of the other folder may be writing: the part of a record it has written so far is not one.
    let complete = transcript.iter().rposition(|b| *b == b'\n').map_or(0, |end| end + 1);
    if serde_json::from_slice::<serde_json::Value>(&transcript[complete..]).is_err() {
        transcript.truncate(complete);
    }
    if let Some(folder) = target.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let temporary = crate::paths::temporary_beside(target);
    let filed = std::fs::write(&temporary, store.refiled(transcript, cwd))
        .and_then(|()| std::fs::File::options().write(true).open(&temporary)?.set_modified(meta.modified()?))
        .and_then(|()| std::fs::set_permissions(&temporary, meta.permissions()))
        // A rename would replace a file that came meanwhile; a link refuses.
        .and_then(|()| std::fs::hard_link(&temporary, target));
    let _ = std::fs::remove_file(&temporary);
    filed
}

#[cfg(test)]
mod tests {
    use super::json_lines;

    #[test]
    fn a_transcript_line_that_does_not_parse_is_counted_and_left_out() {
        let (records, dropped) = json_lines("{\"type\":\"user\"}\n\n{\"type\":\"assist\n{\"type\":\"assistant\"}\n");
        assert_eq!(records.len(), 2);
        assert_eq!(dropped, 1, "a blank line is not a dropped one");
    }
}
