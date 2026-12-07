//! `conversation.files`: the files and folders under a session's folder for the composer's `@`, best match first.
//! It runs on the session's machine, so the list is that machine's checkout.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ktrlr_ops::agent::conversation::ConversationFile;

use crate::repo_changes::READ_FLAGS;
use crate::repo_info::{GIT_TIMEOUT, git_capped};

/// A listing stays this long, so each typed letter does not run git again.
const FRESH: Duration = Duration::from_secs(5);
/// The most entries a folder lists; a bigger checkout is cut, which only hides deep matches.
const MAX_LISTED: usize = 100_000;
/// git's output for that many paths.
const MAX_GIT_BYTES: usize = 16 * 1024 * 1024;
/// A folder that is no repository is walked this deep.
const MAX_DEPTH: usize = 8;
/// Folders a walk never enters: build output and dependencies, which drown the files people mean.
const SKIPPED: &[&str] = &["node_modules", "target", "dist", "build", "vendor", "__pycache__"];

type Listing = Arc<Vec<ConversationFile>>;

static CACHE: Mutex<Option<HashMap<String, (Instant, Listing)>>> = Mutex::new(None);

/// The entries under `folder` that match `query`, best first, at most `limit`, and whether more matched.
pub(crate) fn find(folder: &str, query: &str, limit: usize) -> (Vec<ConversationFile>, bool) {
    rank(&listing(folder), query, limit)
}

fn listing(folder: &str) -> Listing {
    let mut cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let cache = cache.get_or_insert_with(HashMap::new);
    cache.retain(|_, (at, _)| at.elapsed() < FRESH);
    if let Some((_, listing)) = cache.get(folder) {
        return Arc::clone(listing);
    }
    let listing: Listing = Arc::new(git_listing(folder).unwrap_or_else(|| walk(Path::new(folder))));
    cache.insert(folder.to_owned(), (Instant::now(), Arc::clone(&listing)));
    listing
}

fn read_git(folder: &str, args: &[&str]) -> Option<String> {
    let mut full: Vec<&str> = READ_FLAGS.to_vec();
    full.extend_from_slice(args);
    match git_capped(folder, &full, GIT_TIMEOUT, MAX_GIT_BYTES) {
        Some((true, out, _)) => Some(out),
        _ => None,
    }
}

/// git's tracked and untracked files under `folder` (ignored ones left out), relative to it, and the folders that
/// hold them. None when `folder` is no repository.
fn git_listing(folder: &str) -> Option<Vec<ConversationFile>> {
    let files = read_git(folder, &["ls-files", "--cached", "--others", "--exclude-standard", "-z"])?;
    let prefix = read_git(folder, &["rev-parse", "--show-prefix"]).map(|p| p.trim().to_owned()).unwrap_or_default();
    let status = read_git(folder, &["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all", "--", "."]).unwrap_or_default();
    let changed: HashSet<String> = status.split('\0').filter(|e| e.len() > 3).filter_map(|e| e[3..].strip_prefix(prefix.as_str()).map(str::to_owned)).collect();
    let mut seen = HashSet::new();
    let paths: Vec<&str> = files.split('\0').filter(|p| !p.is_empty() && seen.insert(*p)).take(MAX_LISTED).collect();
    Some(with_folders(&paths, &changed))
}

/// The files and folders `paths` name, each folder once and marked changed when a changed file is under it.
fn with_folders(paths: &[&str], changed: &HashSet<String>) -> Vec<ConversationFile> {
    let mut folders = BTreeSet::new();
    let mut changed_folders = HashSet::new();
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let is_changed = changed.contains(*path);
        let mut at = 0;
        while let Some(slash) = path[at..].find('/') {
            let folder = &path[..at + slash + 1];
            folders.insert(folder.to_owned());
            if is_changed {
                changed_folders.insert(folder.to_owned());
            }
            at += slash + 1;
        }
        out.push(ConversationFile { path: (*path).to_owned(), dir: false, changed: is_changed });
    }
    out.extend(folders.into_iter().map(|path| ConversationFile { changed: changed_folders.contains(&path), path, dir: true }));
    out
}

/// A folder that is no repository: a bounded walk that skips hidden folders and build output.
fn walk(root: &Path) -> Vec<ConversationFile> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new(), 0)];
    while let Some((dir, rel, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if out.len() >= MAX_LISTED {
                return out;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            let path = format!("{rel}{name}{}", if is_dir { "/" } else { "" });
            if is_dir {
                if SKIPPED.contains(&name.as_str()) {
                    continue;
                }
                if depth + 1 < MAX_DEPTH {
                    stack.push((entry.path(), path.clone(), depth + 1));
                }
            }
            out.push(ConversationFile { path, dir: is_dir, changed: false });
        }
    }
    out
}

/// The best `limit` entries for `query`. An empty query answers changed files, then the rest by path, files before
/// folders. Otherwise every word of the query must match each entry (letters in order) and the score orders them.
fn rank(entries: &[ConversationFile], query: &str, limit: usize) -> (Vec<ConversationFile>, bool) {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut scored: Vec<(i64, &ConversationFile)> = if words.is_empty() {
        entries.iter().map(|e| (i64::from(e.changed) * 2 + i64::from(!e.dir), e)).collect()
    } else {
        entries
            .iter()
            .filter_map(|e| {
                let lower = e.path.to_lowercase();
                let mut total = 0;
                for word in &words {
                    total += score(&lower, word)?;
                }
                Some((total + if e.changed { 30 } else { 0 } - (e.path.len() as i64) / 4, e))
            })
            .collect()
    };
    let truncated = scored.len() > limit;
    scored.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.path.cmp(&y.path)));
    (scored.into_iter().take(limit).map(|(_, e)| e.clone()).collect(), truncated)
}

/// How well `word` matches `path` (both lower case): its letters in order, more for a match in the file name, a run
/// of letters, or a word start. None when it does not match.
fn score(path: &str, word: &str) -> Option<i64> {
    let trimmed = path.trim_end_matches('/');
    let name_at = trimmed.rfind('/').map_or(0, |i| i + 1);
    if let Some(in_name) = subsequence(&trimmed[name_at..], word) {
        let exact_start = trimmed[name_at..].starts_with(word);
        return Some(in_name + 100 + if exact_start { 50 } else { 0 });
    }
    subsequence(path, word)
}

fn subsequence(text: &str, word: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let mut score = 0;
    let mut from = 0;
    let mut last: Option<usize> = None;
    for c in word.chars() {
        let at = from + text[from..].find(c)?;
        score += 10;
        if last.is_some_and(|l| l + 1 == at) {
            score += 15;
        }
        if at == 0 || matches!(bytes[at - 1], b'/' | b'_' | b'-' | b'.' | b' ') {
            score += 20;
        }
        if let Some(l) = last {
            score -= (at - l - 1).min(10) as i64;
        }
        last = Some(at);
        from = at + c.len_utf8();
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(paths: &[(&str, bool)]) -> Vec<ConversationFile> {
        let changed: HashSet<String> = paths.iter().filter(|(_, c)| *c).map(|(p, _)| (*p).to_owned()).collect();
        let names: Vec<&str> = paths.iter().map(|(p, _)| *p).collect();
        with_folders(&names, &changed)
    }

    fn paths(found: &[ConversationFile]) -> Vec<&str> {
        found.iter().map(|f| f.path.as_str()).collect()
    }

    #[test]
    fn folders_come_from_the_files_and_carry_their_changes() {
        let all = entries(&[("src/a/x.rs", true), ("src/b.rs", false), ("README.md", false)]);
        let folders: Vec<(&str, bool)> = all.iter().filter(|e| e.dir).map(|e| (e.path.as_str(), e.changed)).collect();
        assert_eq!(folders, vec![("src/", true), ("src/a/", true)]);
    }

    #[test]
    fn an_empty_query_puts_changed_files_first() {
        let all = entries(&[("a.rs", false), ("z.rs", true), ("docs/b.md", false)]);
        let (found, truncated) = rank(&all, "", 3);
        assert_eq!(paths(&found), vec!["z.rs", "a.rs", "docs/b.md"]);
        assert!(truncated, "the folder docs/ is a fourth entry");
    }

    #[test]
    fn a_file_name_match_beats_a_scattered_path_match_and_every_word_must_match() {
        let all = entries(&[("src/conversation_view.rs", false), ("crates/convert/src/view.rs", false), ("src/view_model.rs", false), ("other.txt", false)]);
        let (found, _) = rank(&all, "convview", 10);
        assert_eq!(found[0].path, "src/conversation_view.rs", "{:?}", paths(&found));
        let (found, _) = rank(&all, "view", 10);
        assert_eq!(found[0].path, "src/view_model.rs", "a name that starts with the word first: {:?}", paths(&found));
        let (found, _) = rank(&all, "src view", 10);
        assert!(found.iter().all(|f| f.path.contains("src")), "{:?}", paths(&found));
        assert!(rank(&all, "qqq", 10).0.is_empty());
    }

    #[test]
    fn a_changed_file_ranks_above_an_equal_one() {
        let all = entries(&[("a/main.rs", false), ("b/main.rs", true)]);
        assert_eq!(rank(&all, "main", 1).0[0].path, "b/main.rs");
    }

    #[test]
    fn a_folder_that_is_no_repository_is_walked_without_hidden_folders_or_build_output() {
        let dir = tempfile::tempdir().unwrap();
        for path in ["src/lib.rs", ".git/config", "node_modules/x/index.js", "notes.md"] {
            let full = dir.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, "x").unwrap();
        }
        let mut found: Vec<String> = walk(dir.path()).into_iter().map(|f| f.path).collect();
        found.sort();
        assert_eq!(found, vec!["notes.md", "src/", "src/lib.rs"]);
    }
}
