//! Where each agent CLI keeps its conversations on disk, behind one trait, so the views that resume, guess, carry and
//! read back a conversation do not name the agent.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What an agent's own record says its conversation was last set to. A terminal's `/model` or Shift+Tab changes these
/// without telling us.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct HistoryMeta {
    pub mode: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// One agent's conversation files under one config folder. `cwd` is a session's working folder as text.
pub(crate) trait TranscriptStore {
    /// Whether the agent keeps conversation `id`, so a new process can resume it. Without a `cwd` the whole store is
    /// probed. True where the store cannot tell, since a wrong "absent" abandons a real conversation without a word.
    fn has(&self, cwd: Option<&str>, id: &str) -> bool;

    /// The newest conversation of `cwd` that changed at or after `since` and is not in `exclude`: the agent of a session
    /// started without an id. Older ones belong to whoever used the folder before the session, and `exclude` holds the
    /// ones the session's other agents hold.
    fn newest(&self, cwd: &str, since: SystemTime, exclude: &[String]) -> Option<String>;

    /// The file of conversation `id`, wherever the agent filed it.
    fn file(&self, cwd: &str, id: &str) -> Option<PathBuf>;

    /// The folder the agent files conversations under for working folder `cwd`, for the agents that key them by folder.
    fn folder(&self, _cwd: &Path) -> Option<PathBuf> {
        None
    }

    /// What conversation `id`'s file last set, read in one pass.
    fn history(&self, cwd: &str, id: &str) -> HistoryMeta;
}

/// The first of `files` named `<prefix>-<id>.jsonl`.
pub(super) fn find_by_suffix(mut files: impl Iterator<Item = PathBuf>, id: &str) -> Option<PathBuf> {
    let suffix = format!("-{id}.jsonl");
    files.find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(&suffix)))
}
