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

/// Runs `git` for the functions below. The system runner is a plain process;
/// the daemon's runs git through a run step so its output reaches the step's log.
pub trait GitRunner {
    /// Runs `git <args>` in `dir` (`git -C dir`) when given, and answers its stdout untouched.
    /// A failure answers `SessionError::Git` with git's own message.
    fn run(&self, dir: Option<&Path>, args: &[&str]) -> Result<String, SessionError>;
}

/// The environment every git call gets. The daemon has no terminal to ask for
/// a password on: git must fail instead of hanging.
pub const GIT_ENV: [(&str, &str); 1] = [("GIT_TERMINAL_PROMPT", "0")];

/// The argv of `git <args>` in `dir`.
pub fn git_argv(dir: Option<&Path>, args: &[&str]) -> Vec<String> {
    let mut argv = vec!["git".to_owned()];
    if let Some(dir) = dir {
        argv.push("-C".to_owned());
        argv.push(dir.to_string_lossy().into_owned());
    }
    argv.extend(args.iter().map(|a| (*a).to_owned()));
    argv
}

/// The error for a git call that exited non-zero.
pub fn git_failure(args: &[&str], stderr: &str) -> SessionError {
    SessionError::Git(format!("git {}: {}", args.join(" "), stderr.trim()))
}

/// Git as a child process of the caller.
pub struct SystemGit;

/// The runner for callers that have no log to write to.
pub const SYSTEM: SystemGit = SystemGit;

impl GitRunner for SystemGit {
    fn run(&self, dir: Option<&Path>, args: &[&str]) -> Result<String, SessionError> {
        let argv = git_argv(dir, args);
        let out = spawn::output(
            Command::new(&argv[0]).args(&argv[1..]).envs(GIT_ENV).stdin(Stdio::null()),
        )
            .map_err(|e| SessionError::Git(format!("cannot run git: {e}")))?;
        if !out.status.success() {
            return Err(git_failure(args, &String::from_utf8_lossy(&out.stderr)));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// Runs git and trims the output.
pub(crate) fn git(runner: &dyn GitRunner, dir: Option<&Path>, args: &[&str]) -> Result<String, SessionError> {
    runner.run(dir, args).map(|out| out.trim().to_owned())
}

pub fn clone(runner: &dyn GitRunner, remote: &str, dest: &Path) -> Result<(), SessionError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| SessionError::Git(format!("cannot create {}: {e}", parent.display())))?;
    }
    git(runner, None, &["clone", "--", remote, &dest.to_string_lossy()]).map(drop)
}

pub fn pull(runner: &dyn GitRunner, path: &Path) -> Result<(), SessionError> {
    git(runner, Some(path), &["pull", "--ff-only"]).map(drop)
}

pub fn set_remote_url(runner: &dyn GitRunner, path: &Path, remote: &str) -> Result<(), SessionError> {
    git(runner, Some(path), &["remote", "set-url", "origin", remote]).map(drop)
}

pub fn is_valid_repo(path: &Path) -> Result<(), SessionError> {
    if !path.is_dir() {
        return Err(SessionError::Git(format!("{} is gone", path.display())));
    }
    git(&SYSTEM, Some(path), &["rev-parse", "--git-dir"]).map(drop)
}

/// Whether `path` is a checkout with at least one commit: a clone that was cut short is not.
pub fn has_commits(path: &Path) -> bool {
    is_valid_repo(path).is_ok() && git(&SYSTEM, Some(path), &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok()
}

/// The remote's default branch, or `main` when origin has no HEAD.
pub fn default_branch(runner: &dyn GitRunner, path: &Path) -> String {
    git(runner, Some(path), &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .ok()
        .and_then(|r| r.strip_prefix("origin/").map(str::to_owned))
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| "main".into())
}

/// The origin remote of a folder, if it is a git checkout with one.
pub fn origin(runner: &dyn GitRunner, path: &Path) -> Option<String> {
    git(runner, Some(path), &["remote", "get-url", "origin"]).ok().filter(|r| !r.is_empty())
}

/// Runs the recycle commands in order and stops at the first failure.
pub fn recycle(runner: &dyn GitRunner, path: &Path) -> Result<(), SessionError> {
    let branch = default_branch(runner, path);
    for args in recycle_commands(&branch) {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        git(runner, Some(path), &args)?;
    }
    Ok(())
}

/// A checkout's uncommitted work and its place against its upstream.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GitStatus {
    /// Changed, staged and untracked entries.
    pub dirty: u32,
    /// Commits the branch has that its upstream lacks; None without an upstream.
    pub ahead: Option<u32>,
    /// Commits the upstream has that the branch lacks; None without an upstream.
    pub behind: Option<u32>,
}

/// The status of the checkout at `path`, or None when git fails or `path` is no repository.
/// Never takes `index.lock`: the daemon polls this while an agent runs its own git commands in the same folder.
pub fn status(path: &Path) -> Option<GitStatus> {
    let out = spawn::output(
        Command::new("git")
            .args(["-C"])
            .arg(path)
            .args(["--no-optional-locks", "status", "--porcelain=v2", "--branch", "--untracked-files=normal"])
            .envs(GIT_ENV)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .stdin(Stdio::null()),
    )
    .ok()?;
    out.status.success().then(|| parse_status(&String::from_utf8_lossy(&out.stdout)))
}

fn parse_status(porcelain: &str) -> GitStatus {
    let mut status = GitStatus::default();
    for line in porcelain.lines() {
        match line.strip_prefix("# branch.ab ") {
            Some(counts) => {
                let mut parts = counts.split_whitespace();
                status.ahead = parts.next().and_then(|a| a.strip_prefix('+')).and_then(|a| a.parse().ok());
                status.behind = parts.next().and_then(|b| b.strip_prefix('-')).and_then(|b| b.parse().ok());
            }
            None if line.starts_with('#') || line.is_empty() => {}
            None => status.dirty += 1,
        }
    }
    status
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
        SYSTEM.run(Some(path), args).map(|out| out.lines().filter(|l| !l.trim().is_empty()).map(str::to_owned).collect()).unwrap_or_default()
    };
    Risk { branch: branch(path), dirty: lines(&["status", "--porcelain"]), unpushed: lines(&["log", "--oneline", "HEAD", "--not", "--remotes"]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        git(&SYSTEM, Some(dir), args).unwrap();
    }

    /// A bare origin with one commit on main, and a clone of it.
    fn origin_and_clone() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let seed = root.path().join("seed");
        std::fs::create_dir(&seed).unwrap();
        run(&seed, &["init", "-q", "-b", "main"]);
        run(&seed, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
        let bare = root.path().join("origin.git");
        git(&SYSTEM, None, &["clone", "-q", "--bare", &seed.to_string_lossy(), &bare.to_string_lossy()]).unwrap();
        let checkout = root.path().join("repos/app-1");
        clone(&SYSTEM, &bare.to_string_lossy(), &checkout).unwrap();
        (root, bare, checkout)
    }

    #[test]
    fn a_clone_reads_its_branch_and_default_branch() {
        let (_root, bare, checkout) = origin_and_clone();
        assert_eq!(branch(&checkout).as_deref(), Some("main"));
        assert_eq!(default_branch(&SYSTEM, &checkout), "main");
        assert_eq!(origin(&SYSTEM, &checkout).as_deref(), Some(bare.to_string_lossy().as_ref()));
        is_valid_repo(&checkout).unwrap();
        assert!(is_valid_repo(&checkout.join("nope")).is_err());
    }

    #[test]
    fn recycling_drops_local_work_and_returns_to_the_default_branch() {
        let (_root, _bare, checkout) = origin_and_clone();
        run(&checkout, &["checkout", "-q", "-b", "feature"]);
        std::fs::write(checkout.join("stray.txt"), "x").unwrap();
        recycle(&SYSTEM, &checkout).unwrap();
        assert_eq!(branch(&checkout).as_deref(), Some("main"));
        assert!(!checkout.join("stray.txt").exists());
        pull(&SYSTEM, &checkout).unwrap();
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

    const HEADER: &str = "# branch.oid 0123456789abcdef\n# branch.head main\n";

    #[test]
    fn status_of_a_clean_checkout_with_an_upstream() {
        let out = format!("{HEADER}# branch.upstream origin/main\n# branch.ab +0 -0\n");
        assert_eq!(parse_status(&out), GitStatus { dirty: 0, ahead: Some(0), behind: Some(0) });
    }

    #[test]
    fn status_counts_changed_and_untracked_entries() {
        let out = format!("{HEADER}1 .M N... 100644 100644 100644 aaaa bbbb a.txt\n2 R. N... 100644 100644 100644 aaaa bbbb R100 new.txt\told.txt\n? scratch.txt\nu UU N... 1 2 3 4 aaaa bbbb cccc c.txt\n");
        assert_eq!(parse_status(&out), GitStatus { dirty: 4, ahead: None, behind: None });
    }

    #[test]
    fn status_reads_ahead_and_behind() {
        let out = format!("{HEADER}# branch.upstream origin/main\n# branch.ab +3 -12\n? x\n");
        assert_eq!(parse_status(&out), GitStatus { dirty: 1, ahead: Some(3), behind: Some(12) });
    }

    #[test]
    fn status_without_an_upstream_has_no_ahead_or_behind() {
        assert_eq!(parse_status(HEADER), GitStatus::default());
    }

    #[test]
    fn status_of_a_real_checkout_and_of_a_folder_outside_git() {
        let (_root, _bare, checkout) = origin_and_clone();
        std::fs::write(checkout.join("new.txt"), "x").unwrap();
        assert_eq!(status(&checkout).map(|s| s.dirty), Some(1));
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(status(dir.path()), None);
    }
}
