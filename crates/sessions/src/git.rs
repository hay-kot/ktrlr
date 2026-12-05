//! The git work behind sessions, through the `git` command so the user's
//! credentials and config apply. Hive's `platform/git` and recycler do the same.

use std::path::Path;
use std::process::{Command, Stdio};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::SessionError;

/// What recycling runs in a clone, as Hive's `DefaultRecycleCommands`: back to
/// the remote's default branch with nothing left over.
pub fn recycle_commands(default_branch: &str) -> Vec<Vec<String>> {
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect();
    vec![
        args(&["fetch", "origin"]),
        args(&["checkout", "-f", default_branch]),
        args(&["reset", "--hard", &format!("origin/{default_branch}")]),
        args(&["clean", "-fd"]),
    ]
}

pub(crate) fn git(dir: Option<&Path>, args: &[&str]) -> Result<String, SessionError> {
    git_untrimmed(dir, args).map(|out| out.trim().to_owned())
}

/// Like `git`, but keeps the output's leading whitespace, which `status --porcelain` uses.
fn git_untrimmed(dir: Option<&Path>, args: &[&str]) -> Result<String, SessionError> {
    let mut command = Command::new("git");
    if let Some(dir) = dir {
        command.arg("-C").arg(dir);
    }
    // The daemon has no terminal to ask for a password on: fail instead of hanging.
    let out = command
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| SessionError::Git(format!("cannot run git: {e}")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(SessionError::Git(format!("git {}: {err}", args.join(" "))));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn clone(remote: &str, dest: &Path) -> Result<(), SessionError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| SessionError::Git(format!("cannot create {}: {e}", parent.display())))?;
    }
    git(None, &["clone", "--", remote, &dest.to_string_lossy()]).map(drop)
}

pub fn pull(path: &Path) -> Result<(), SessionError> {
    git(Some(path), &["pull", "--ff-only"]).map(drop)
}

pub fn set_remote_url(path: &Path, remote: &str) -> Result<(), SessionError> {
    git(Some(path), &["remote", "set-url", "origin", remote]).map(drop)
}

pub fn is_valid_repo(path: &Path) -> Result<(), SessionError> {
    if !path.is_dir() {
        return Err(SessionError::Git(format!("{} is gone", path.display())));
    }
    git(Some(path), &["rev-parse", "--git-dir"]).map(drop)
}

/// The remote's default branch, or `main` when origin has no HEAD.
pub fn default_branch(path: &Path) -> String {
    git(Some(path), &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .ok()
        .and_then(|r| r.strip_prefix("origin/").map(str::to_owned))
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| "main".into())
}

/// The origin remote of a folder, if it is a git checkout with one.
pub fn origin(path: &Path) -> Option<String> {
    git(Some(path), &["remote", "get-url", "origin"]).ok().filter(|r| !r.is_empty())
}

/// Runs the recycle commands in order and stops at the first failure.
pub fn recycle(path: &Path) -> Result<(), SessionError> {
    let branch = default_branch(path);
    for args in recycle_commands(&branch) {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        git(Some(path), &args)?;
    }
    Ok(())
}

/// The checked-out branch, read from HEAD without running git (views ask often).
/// None for a detached HEAD or a folder that is not a checkout.
pub fn branch(path: &Path) -> Option<String> {
    let dot_git = path.join(".git");
    let git_dir = if dot_git.is_file() {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let dir = text.trim().strip_prefix("gitdir:")?.trim().to_owned();
        let dir = Path::new(&dir);
        if dir.is_absolute() { dir.to_path_buf() } else { path.join(dir) }
    } else {
        dot_git
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    head.trim().strip_prefix("ref: refs/heads/").map(str::to_owned)
}

/// Work in a checkout that deleting or resetting it would lose.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Risk {
    /// The checked-out branch; None for a detached HEAD.
    pub branch: Option<String>,
    /// `git status --porcelain` lines: modified, staged and untracked files.
    pub dirty: Vec<String>,
    /// `git log --oneline` lines of commits that no remote has.
    pub unpushed: Vec<String>,
}

impl Risk {
    pub fn is_empty(&self) -> bool {
        self.dirty.is_empty() && self.unpushed.is_empty()
    }
}

/// What a reset or delete of the checkout at `path` would lose. A folder that is
/// not a git checkout, or one whose git fails, has no risk to report.
pub fn risk(path: &Path) -> Risk {
    if is_valid_repo(path).is_err() {
        return Risk::default();
    }
    let lines = |args: &[&str]| -> Vec<String> {
        git_untrimmed(Some(path), args).map(|out| out.lines().filter(|l| !l.trim().is_empty()).map(str::to_owned).collect()).unwrap_or_default()
    };
    Risk { branch: branch(path), dirty: lines(&["status", "--porcelain"]), unpushed: lines(&["log", "--oneline", "HEAD", "--not", "--remotes"]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        git(Some(dir), args).unwrap();
    }

    /// A bare origin with one commit on main, and a clone of it.
    fn origin_and_clone() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let seed = root.path().join("seed");
        std::fs::create_dir(&seed).unwrap();
        run(&seed, &["init", "-q", "-b", "main"]);
        run(&seed, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
        let bare = root.path().join("origin.git");
        git(None, &["clone", "-q", "--bare", &seed.to_string_lossy(), &bare.to_string_lossy()]).unwrap();
        let checkout = root.path().join("repos/app-1");
        clone(&bare.to_string_lossy(), &checkout).unwrap();
        (root, bare, checkout)
    }

    #[test]
    fn a_clone_reads_its_branch_and_default_branch() {
        let (_root, bare, checkout) = origin_and_clone();
        assert_eq!(branch(&checkout).as_deref(), Some("main"));
        assert_eq!(default_branch(&checkout), "main");
        assert_eq!(origin(&checkout).as_deref(), Some(bare.to_string_lossy().as_ref()));
        is_valid_repo(&checkout).unwrap();
        assert!(is_valid_repo(&checkout.join("nope")).is_err());
    }

    #[test]
    fn recycling_drops_local_work_and_returns_to_the_default_branch() {
        let (_root, _bare, checkout) = origin_and_clone();
        run(&checkout, &["checkout", "-q", "-b", "feature"]);
        std::fs::write(checkout.join("stray.txt"), "x").unwrap();
        recycle(&checkout).unwrap();
        assert_eq!(branch(&checkout).as_deref(), Some("main"));
        assert!(!checkout.join("stray.txt").exists());
        pull(&checkout).unwrap();
    }

    #[test]
    fn risk_lists_dirty_files_and_unpushed_commits() {
        let (_root, _bare, checkout) = origin_and_clone();
        assert_eq!(risk(&checkout), Risk { branch: Some("main".into()), dirty: vec![], unpushed: vec![] });
        assert!(risk(&checkout).is_empty());

        std::fs::write(checkout.join("new.txt"), "x").unwrap();
        let untracked = risk(&checkout);
        assert_eq!(untracked.dirty, ["?? new.txt"]);
        assert!(!untracked.is_empty());
        std::fs::remove_file(checkout.join("new.txt")).unwrap();

        run(&checkout, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "local"]);
        let ahead = risk(&checkout);
        assert!(ahead.dirty.is_empty());
        assert_eq!(ahead.unpushed.len(), 1);
        assert!(ahead.unpushed[0].ends_with("local"), "{:?}", ahead.unpushed);
    }

    #[test]
    fn risk_sees_a_modified_tracked_file_with_its_status_columns() {
        let (_root, _bare, checkout) = origin_and_clone();
        std::fs::write(checkout.join("a.txt"), "one").unwrap();
        run(&checkout, &["add", "a.txt"]);
        run(&checkout, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "add a"]);
        run(&checkout, &["push", "-q", "origin", "main"]);
        assert!(risk(&checkout).is_empty(), "a pushed commit is not at risk");
        std::fs::write(checkout.join("a.txt"), "two").unwrap();
        assert_eq!(risk(&checkout).dirty, [" M a.txt"], "the leading space of the status column stays");
    }

    #[test]
    fn a_folder_outside_git_has_no_risk() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f.txt"), "x").unwrap();
        assert_eq!(risk(dir.path()), Risk::default());
        assert_eq!(risk(&dir.path().join("gone")), Risk::default());
    }
}
