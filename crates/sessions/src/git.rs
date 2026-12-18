//! The git work behind sessions, through the `git` command so the user's
//! credentials and config apply. Hive's `platform/git` and recycler do the same.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gitdiff::Git;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::SessionError;

/// What recycling runs in a clone, as Hive's `DefaultRecycleCommands`: back to
/// the remote's default branch with nothing left over.
pub fn recycle_commands(default_branch: &str) -> Vec<Vec<String>> {
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect();
    vec![args(&["fetch", "origin"]), args(&["checkout", "-f", default_branch]), args(&["reset", "--hard", &format!("origin/{default_branch}")]), args(&["clean", "-fd"])]
}

/// Runs `git` for the functions below. The system runner is a plain process;
/// the daemon's runs git through a run step so its output reaches the step's log.
pub trait GitRunner {
    /// Runs `git <args>` in `dir` (`git -C dir`) when given, and answers its stdout untouched.
    /// A failure answers `SessionError::Git` with git's own message.
    fn run(&self, dir: Option<&Path>, args: &[&str]) -> Result<String, SessionError>;
}

pub use gitdiff::GIT_ENV;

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
        let git = dir.map_or_else(Git::new, |dir| Git::new().dir(dir));
        let out = git.run(args).map_err(|e| SessionError::Git(e.to_string()))?;
        if !out.success {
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
    git(runner, None, &["clone", "--", remote, &dest.to_string_lossy()])?;
    refresh_index(runner, dest);
    Ok(())
}

/// Brings a new checkout's index up to date with its files. A checkout writes its files and its index in the same
/// moment, so git must hash every file again on each `git status` until something writes the index back. The status
/// poll never does (`--no-optional-locks`): a ktrlr checkout of 2,473 files took 243 ms per status that way and 7 ms
/// after one refresh. Done once, before the agent starts, when nothing else holds `index.lock`. Best effort: a checkout
/// git cannot refresh still works, only slower.
///
/// It first waits for the next whole second. Git compares a file's mtime with the index's in whole seconds, so an index
/// written in the same second as the files still marks them racily clean: a worktree refreshed at once still took
/// 194 ms per status, and 13 ms when refreshed a second later.
pub(crate) fn refresh_index(runner: &dyn GitRunner, path: &Path) {
    let into_second = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    std::thread::sleep(Duration::from_nanos(u64::from(1_000_000_000 - into_second)) + Duration::from_millis(10));
    let _ = git(runner, Some(path), &["update-index", "-q", "--refresh"]);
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
    // The next session reuses the clone. A branch or stash entry left here would count as that session's risk, refuse its
    // recycle and keep the idle-clone cap from deleting the clone. The risk check, or force, already let them go.
    let heads = git(runner, Some(path), &["for-each-ref", "--format=%(refname)", "refs/heads"])?;
    for name in heads.lines().filter_map(|r| r.trim().strip_prefix("refs/heads/")).filter(|name| *name != branch) {
        git(runner, Some(path), &["branch", "-D", name])?;
    }
    git(runner, Some(path), &["stash", "clear"])?;
    Ok(())
}

/// A checkout's uncommitted work and its place against its upstream.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GitStatus {
    /// Changed, staged and untracked entries. A submodule is one when its commit moved, not for edits inside it.
    pub dirty: u32,
    /// Commits the branch has that its upstream lacks; None without an upstream.
    pub ahead: Option<u32>,
    /// Commits the upstream has that the branch lacks; None without an upstream.
    pub behind: Option<u32>,
    /// Lines added and removed against the default branch (`line_counts`).
    #[serde(default)]
    pub additions: u32,
    #[serde(default)]
    pub deletions: u32,
    /// The default branch whose origin copy the counts below compare with. None without that copy (no origin remote, or
    /// never fetched): then both counts are 0.
    #[serde(default)]
    pub base: Option<String>,
    /// Commits on origin's `base` that HEAD lacks, as of the last fetch: the poll never fetches.
    #[serde(default)]
    pub behind_base: u32,
    /// Commits on HEAD that origin's `base` lacks: what a branch with no upstream has to push.
    #[serde(default)]
    pub ahead_base: u32,
    /// Commits on HEAD that no remote-tracking branch has: what a push sends. None without origin's copy of `base`. `ahead`
    /// is not that count: it also counts commits the branch took in after it was pushed, such as main merged in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpushed: Option<u32>,
    /// The one git step to offer the person now. None from a daemon that predates it: unknown, not up to date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<NextStep>,
}

/// The git step a session's checkout is ready for, in the order `next_step` weighs them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NextStep {
    /// Uncommitted changes.
    Commit,
    /// The branch is behind its upstream or the default branch.
    CatchUp,
    /// Commits the remote does not have.
    Push,
    UpToDate,
}

/// Uncommitted work comes first. A branch behind its own upstream catches up before it pushes, because the push would be
/// rejected. Otherwise what exists is pushed before the default branch's new commits are offered. A detached HEAD has no
/// branch to push.
pub fn next_step(status: &GitStatus, on_branch: bool) -> NextStep {
    let unpushed = on_branch
        && match status.ahead {
            Some(ahead) => ahead > 0,
            None => status.ahead_base > 0,
        };
    if status.dirty > 0 {
        NextStep::Commit
    } else if status.behind.is_some_and(|behind| behind > 0) {
        NextStep::CatchUp
    } else if unpushed {
        NextStep::Push
    } else if status.behind_base > 0 {
        NextStep::CatchUp
    } else {
        NextStep::UpToDate
    }
}

/// The status of the checkout at `path`, or None when git fails or `path` is no repository.
/// Never takes `index.lock`: the daemon polls this while an agent runs its own git commands in the same folder.
pub fn status(path: &Path) -> Option<GitStatus> {
    status_with_fingerprint(path).map(|(status, _)| status)
}

/// `status`, plus a fingerprint that changes whenever the checkout's diff may have: git has no change
/// feed, so the daemon's poll compares it to tell clients a diff changed. It covers HEAD and every
/// entry (the porcelain output), where the branch left the default branch (a rebase moves it),
/// the index (stage and unstage), and each changed file's size and mtime (an edit that keeps
/// the entry and its line counts).
pub fn status_with_fingerprint(path: &Path) -> Option<(GitStatus, String)> {
    read_status(path, None).map(|read| (read.status, read.fingerprint))
}

/// A status read's git command that hangs (a network filesystem, a stuck fsmonitor hook) gives up after this, so one
/// checkout cannot stall the poll for every other one: the poll reads checkouts one after another.
const STATUS_TIMEOUT: Duration = Duration::from_secs(10);

/// The longest a status read trusts its stamps before it reads everything again. The stamps cover what the reads
/// depend on; this bounds the cost of a case they miss.
const FULL_READ_EVERY: Duration = Duration::from_secs(300);

/// The shortest time between two full reads of one checkout. While an agent edits, every pass sees a change, and a full
/// read is 8 git runs: the line counts and base counts may lag this much, while `git status` (dirty entries, upstream
/// counts, the next step) and the diff fingerprint stay live on every pass.
const FULL_READ_GAP: Duration = Duration::from_secs(30);

/// The index copy `read_status` counts lines against, in the checkout's git folder beside its index. Two reads of one
/// checkout must not run at once: they share it.
pub const STATUS_INDEX: &str = "ktrlr-status-index";

/// One read of a checkout's status, and what the next read needs to tell whether anything moved since.
#[derive(Clone, Debug)]
pub struct StatusRead {
    pub status: GitStatus,
    /// As `status_with_fingerprint` gives it.
    pub fingerprint: String,
    /// When `git status` last ran for this read, whether or not the rest ran again.
    pub checked_at: Instant,
    full_at: Instant,
    stamps: u64,
    places: Option<Places>,
    default_branch: String,
    /// The commit the line counts start from, which the fingerprint covers.
    merge_base: String,
    /// The line and base counts are from a full read older than the last change: the next read after `FULL_READ_GAP`
    /// runs a full one even when nothing moved since.
    counts_stale: bool,
}

#[derive(Clone, Debug)]
struct Places {
    index: PathBuf,
    common: PathBuf,
}

impl StatusRead {
    /// Whether this read found what `before` found, and the next one has nothing left to catch up on.
    pub fn same_as(&self, before: &StatusRead) -> bool {
        !self.counts_stale && self.status == before.status && self.fingerprint == before.fingerprint
    }
}

/// `status_with_fingerprint`, reusing `previous` when nothing it depends on moved. `git status` always runs: it is the
/// only way to see an edit to a clean file. The default branch, merge base, line counts and base counts take six more
/// git runs and a copy of the index, and run again only when the status output, a listed file, the index or a ref
/// they read changed (Hayden's daemon ran about 23 git processes a second for 22 checkouts before, t-p0m4rzgi).
pub fn read_status(path: &Path, previous: Option<&StatusRead>) -> Option<StatusRead> {
    read_status_within(path, previous, STATUS_TIMEOUT, FULL_READ_GAP)
}

/// `read_status` with each git command it runs given up after `timeout`, and full reads at least `full_gap` apart.
fn read_status_within(path: &Path, previous: Option<&StatusRead>, timeout: Duration, full_gap: Duration) -> Option<StatusRead> {
    let out = Git::new()
        .dir(path)
        .submodule_commits_only()
        .env("GIT_OPTIONAL_LOCKS", "0")
        .timeout(timeout)
        .run(&["--no-optional-locks", "status", "--porcelain=v2", "--branch", "--untracked-files=normal"])
        .ok()?;
    let porcelain = out.success.then(|| String::from_utf8_lossy(&out.stdout).into_owned())?;
    let now = Instant::now();
    if let Some(previous) = previous
        && let Some(places) = &previous.places
        && now.duration_since(previous.full_at) < FULL_READ_EVERY
    {
        let stamped = stamps(path, &porcelain, places, &previous.default_branch);
        if stamped == previous.stamps && !previous.counts_stale {
            return Some(StatusRead { checked_at: now, ..previous.clone() });
        }
        if now.duration_since(previous.full_at) < full_gap {
            return Some(status_only(path, &porcelain, previous, stamped, now));
        }
    }
    let places = places(path, timeout);
    let repo = gitdiff::Repo::new(path);
    let default = repo.default_branch().unwrap_or_else(|| "main".into());
    // Before the reads below, so a change that lands while they run shows in the next read's stamps.
    let stamped = places.as_ref().map_or(0, |places| stamps(path, &porcelain, places, &default));
    let mut status = parse_status(&porcelain);
    let counted = counts_and_base(path, &repo, &default, places.as_ref().map(|p| p.index.as_path()), timeout);
    if let Some(((additions, deletions), _)) = &counted {
        (status.additions, status.deletions) = (*additions, *deletions);
    }
    if let Some((behind, ahead)) = repo.base_counts(&default) {
        (status.base, status.behind_base, status.ahead_base) = (Some(default.clone()), behind, ahead);
        status.unpushed = unpushed(path, timeout);
    }
    let detached = porcelain.lines().any(|line| line == "# branch.head (detached)");
    status.next = Some(next_step(&status, !detached));
    let base = counted.map(|(_, base)| base).unwrap_or_default();
    let fingerprint = fingerprint(path, &porcelain, &base, places.as_ref().map(|p| p.index.as_path()));
    Some(StatusRead { status, fingerprint, checked_at: now, full_at: now, stamps: stamped, places, default_branch: default, merge_base: base, counts_stale: false })
}

/// A read from `git status` alone: the entries and upstream counts are new, the line and base counts are `previous`'s.
fn status_only(path: &Path, porcelain: &str, previous: &StatusRead, stamped: u64, now: Instant) -> StatusRead {
    let kept = &previous.status;
    let mut status = GitStatus {
        additions: kept.additions,
        deletions: kept.deletions,
        base: kept.base.clone(),
        behind_base: kept.behind_base,
        ahead_base: kept.ahead_base,
        unpushed: kept.unpushed,
        ..parse_status(porcelain)
    };
    let detached = porcelain.lines().any(|line| line == "# branch.head (detached)");
    status.next = Some(next_step(&status, !detached));
    let fingerprint = fingerprint(path, porcelain, &previous.merge_base, previous.places.as_ref().map(|p| p.index.as_path()));
    StatusRead { status, fingerprint, checked_at: now, stamps: stamped, counts_stale: true, ..previous.clone() }
}

/// Where the checkout's index and its repository's shared refs live. A linked worktree keeps its index apart from the
/// main `.git`, which holds the refs.
fn places(path: &Path, timeout: Duration) -> Option<Places> {
    let out = Git::new().dir(path).timeout(timeout).run(&["rev-parse", "--path-format=absolute", "--git-path", "index", "--git-common-dir"]).ok()?;
    let text = out.success.then(|| String::from_utf8_lossy(&out.stdout).into_owned())?;
    let mut lines = text.lines();
    Some(Places { index: PathBuf::from(lines.next()?), common: PathBuf::from(lines.next()?) })
}

/// A hash of everything a full status read depends on beyond `git status` itself: each listed file (an edit that keeps
/// its status line still moves the line counts), the index, and the refs the default branch, merge base and base
/// counts come from. HEAD and the upstream counts are in the porcelain output.
fn stamps(path: &Path, porcelain: &str, places: &Places, default_branch: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    porcelain.hash(&mut hasher);
    let stamp = |file: &Path, hasher: &mut std::collections::hash_map::DefaultHasher| std::fs::metadata(file).ok().map(|meta| (meta.len(), meta.modified().ok())).hash(hasher);
    for entry in porcelain_paths(porcelain) {
        stamp(&path.join(entry), &mut hasher);
    }
    stamp(&places.index, &mut hasher);
    for reference in ["packed-refs".to_owned(), "refs/remotes/origin/HEAD".to_owned(), format!("refs/remotes/origin/{default_branch}"), format!("refs/heads/{default_branch}")] {
        stamp(&places.common.join(reference), &mut hasher);
    }
    hasher.finish()
}

fn fingerprint(path: &Path, porcelain: &str, base: &str, index: Option<&Path>) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    porcelain.hash(&mut hasher);
    base.hash(&mut hasher);
    let stamp = |file: &Path, hasher: &mut std::collections::hash_map::DefaultHasher| {
        if let Ok(meta) = std::fs::metadata(file) {
            meta.len().hash(hasher);
            meta.modified().ok().hash(hasher);
        }
    };
    if let Some(index) = index.map(Path::to_path_buf).or_else(|| gitdiff::Repo::new(path).index_path()) {
        stamp(&index, &mut hasher);
    }
    for entry in porcelain_paths(porcelain) {
        stamp(&path.join(entry), &mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

/// The paths of `status --porcelain=v2` entries: ordinary (`1`, 8 fields before the path), renamed or
/// copied (`2`, 9 fields, then the path and its origin after a tab), unmerged (`u`, 10 fields) and
/// untracked (`?`). Paths may hold spaces, so the fields before them are counted, never split.
fn porcelain_paths(porcelain: &str) -> impl Iterator<Item = &str> {
    porcelain.lines().filter_map(|line| {
        let fields = match line.as_bytes().first()? {
            b'1' => 8,
            b'2' => 9,
            b'u' => 10,
            b'?' => 1,
            _ => return None,
        };
        let path = line.splitn(fields + 1, ' ').nth(fields)?;
        Some(path.split('\t').next().unwrap_or(path))
    })
}

/// Lines added and removed in tracked files, committed or not, since HEAD left the
/// remote's default branch, as Hive's status bar counts them (`DiffStats`). It
/// compares against origin's copy of that branch, because a local one goes stale,
/// else the local branch, else HEAD. Untracked files do not count.
///
/// `git diff` refreshes the index it reads, which takes `index.lock`; it reads a
/// copy here, so an agent's git commands in the same checkout never fail on it.
pub fn line_counts(path: &Path) -> Option<(u32, u32)> {
    let repo = gitdiff::Repo::new(path);
    let branch = repo.default_branch().unwrap_or_else(|| "main".into());
    counts_and_base(path, &repo, &branch, None, STATUS_TIMEOUT).map(|(counts, _)| counts)
}

/// `line_counts` against `branch`, and the commit it counted from.
/// `index` is where the checkout's index file is, when the caller already knows.
fn counts_and_base(path: &Path, repo: &gitdiff::Repo<'_>, branch: &str, index: Option<&Path>, timeout: Duration) -> Option<((u32, u32), String)> {
    let base = repo.merge_base(branch).unwrap_or_else(|| "HEAD".into());
    let shortstat = |index: &Path| {
        let out = Git::new()
            .dir(path)
            .submodule_commits_only()
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_INDEX_FILE", index)
            .timeout(timeout)
            .run(&["--no-optional-locks", "diff", "--no-ext-diff", "--no-textconv", "--no-color", "--shortstat", "--end-of-options", &base, "--"])
            .ok()?;
        out.success.then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    let stat = match index {
        // Beside the index, in the checkout's own git folder: one per checkout and per worktree, gone with the checkout.
        Some(index) => gitdiff::with_index_copy_at(index, &index.with_file_name(STATUS_INDEX), shortstat),
        None => gitdiff::with_scratch_index(path, shortstat),
    }
    .ok()??;
    Some((parse_shortstat(&stat), base))
}

fn unpushed(path: &Path, timeout: Duration) -> Option<u32> {
    let out = Git::new().dir(path).env("GIT_OPTIONAL_LOCKS", "0").timeout(timeout).run(&["rev-list", "--count", "HEAD", "--not", "--remotes"]).ok()?;
    out.success.then(|| String::from_utf8_lossy(&out.stdout).trim().parse().ok()).flatten()
}

/// `git diff --shortstat`: " 3 files changed, 10 insertions(+), 5 deletions(-)".
fn parse_shortstat(stat: &str) -> (u32, u32) {
    let count = |word: &str| stat.split(',').find(|part| part.contains(word)).and_then(|part| part.split_whitespace().next()).and_then(|n| n.parse().ok()).unwrap_or(0);
    (count("insertion"), count("deletion"))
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
    let head = std::fs::read_to_string(git_dir(path)?.join("HEAD")).ok()?;
    head.trim().strip_prefix("ref: refs/heads/").map(str::to_owned)
}

/// The checked-out commit, read from git's files without running git (views ask often, some under a lock): a detached
/// HEAD's id, or the id of the branch HEAD names, from its loose ref or `packed-refs`. None for a folder that is not a
/// checkout and for a branch with no commit yet.
pub fn head_commit(path: &Path) -> Option<String> {
    let git_dir = git_dir(path)?;
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    let Some(name) = head.strip_prefix("ref: ") else {
        return is_commit_id(head).then(|| head.to_owned());
    };
    // A linked worktree keeps its HEAD in its own folder and the branches in the main repository's, which `commondir` names.
    let common = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(text) => {
            let dir = PathBuf::from(text.trim());
            if dir.is_absolute() { dir } else { git_dir.join(dir) }
        }
        Err(_) => git_dir.clone(),
    };
    for dir in [&git_dir, &common] {
        if let Ok(id) = std::fs::read_to_string(dir.join(name))
            && is_commit_id(id.trim())
        {
            return Some(id.trim().to_owned());
        }
    }
    let packed = std::fs::read_to_string(common.join("packed-refs")).ok()?;
    packed.lines().find_map(|line| line.split_once(' ').filter(|(id, reference)| *reference == name && is_commit_id(id)).map(|(id, _)| id.to_owned()))
}

/// A full SHA-1 or SHA-256 commit id.
fn is_commit_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// The checkout's git folder: `.git`, or the folder a worktree's `.git` file points at.
fn git_dir(path: &Path) -> Option<PathBuf> {
    let dot_git = path.join(".git");
    if !dot_git.is_file() {
        return Some(dot_git);
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let dir = text.trim().strip_prefix("gitdir:")?.trim().to_owned();
    let dir = Path::new(&dir);
    Some(if dir.is_absolute() { dir.to_path_buf() } else { path.join(dir) })
}

/// The branches of a checkout, for switching it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Branches {
    /// None for a detached HEAD.
    pub current: Option<String>,
    /// HEAD's short commit id; empty in a repository with no commits.
    pub head: String,
    /// Tracked files are modified or staged. Untracked files do not count: a switch keeps them.
    pub changed: bool,
    /// Short names, most recently committed first.
    pub local: Vec<String>,
    /// `<remote>/<name>`, most recently committed first, leaving out each one a local branch of the same name stands for.
    pub remote: Vec<String>,
}

const MAX_LISTED_BRANCHES: usize = 1000;

/// The branches of the checkout at `path`. Never takes `index.lock`, as `status` does not.
pub fn branches(path: &Path) -> Result<Branches, SessionError> {
    let read = |args: &[&str]| -> Result<String, SessionError> {
        let out = Git::new().dir(path).submodule_commits_only().env("GIT_OPTIONAL_LOCKS", "0").run(args).map_err(|e| SessionError::Git(e.to_string()))?;
        if !out.success {
            return Err(git_failure(args, &String::from_utf8_lossy(&out.stderr)));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let count = format!("--count={MAX_LISTED_BRANCHES}");
    let refs = read(&["for-each-ref", "--sort=-committerdate", &count, "--format=%(refname)%00%(symref)", "refs/heads", "refs/remotes"])?;
    let mut local = Vec::new();
    let mut remote = Vec::new();
    for line in refs.lines() {
        let Some((reference, symref)) = line.split_once('\0') else { continue };
        if !symref.is_empty() {
            continue;
        }
        if let Some(name) = reference.strip_prefix("refs/heads/") {
            local.push(name.to_owned());
        } else if let Some(name) = reference.strip_prefix("refs/remotes/") {
            remote.push(name.to_owned());
        }
    }
    remote.retain(|r| r.split_once('/').is_none_or(|(_, name)| !local.iter().any(|l| l == name)));
    let head = read(&["rev-parse", "--short", "HEAD"]).map(|h| h.trim().to_owned()).unwrap_or_default();
    let changed = !read(&["--no-optional-locks", "status", "--porcelain", "--untracked-files=no"])?.trim().is_empty();
    Ok(Branches { current: branch(path), head, changed, local, remote })
}

/// How long a push may run. It talks to the remote over the network and may run a pre-push hook.
pub const PUSH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// What `push` sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pushed {
    pub branch: String,
    /// The remote ref it went to, as `origin/feat/x`.
    pub upstream: String,
    /// Commits the remote had on no branch before the push.
    pub commits: u32,
}

/// Why `push` sent nothing, or could not tell.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PushError {
    #[error("the checkout is on no branch (detached HEAD), so there is nothing to push")]
    Detached,
    #[error("the checkout has no origin remote to push to")]
    NoRemote,
    /// The remote has commits the branch lacks.
    #[error("the remote refused the push: it has commits this branch lacks")]
    Rejected,
    /// git was killed at `PUSH_TIMEOUT`: the remote may or may not have the commits now.
    #[error("the push did not finish in {}s; the remote may or may not have the commits", PUSH_TIMEOUT.as_secs())]
    TimedOut,
    #[error("{0}")]
    Failed(String),
}

/// Pushes the checked-out branch to its upstream, or to a branch of the same name on origin that becomes its upstream.
/// It never forces, so it never drops a commit on the remote.
pub fn push(path: &Path) -> Result<Pushed, PushError> {
    let branch = branch(path).ok_or(PushError::Detached)?;
    let config = |key: String| {
        let out = Git::new().dir(path).run(&["config", "--get", key.as_str()]).ok()?;
        let value = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (out.success && !value.is_empty()).then_some(value)
    };
    let tracked = config(format!("branch.{branch}.remote")).zip(config(format!("branch.{branch}.merge")).and_then(|merge| merge.strip_prefix("refs/heads/").map(str::to_owned)));
    let (remote, target, sets_upstream) = match tracked {
        Some((remote, target)) if remote != "." => (remote, target, false),
        _ => {
            config("remote.origin.url".to_owned()).ok_or(PushError::NoRemote)?;
            ("origin".to_owned(), branch.clone(), true)
        }
    };
    let commits = Git::new()
        .dir(path)
        .run(&["rev-list", "--count", "HEAD", "--not", &format!("--remotes={remote}")])
        .ok()
        .filter(|out| out.success)
        .and_then(|out| String::from_utf8_lossy(&out.stdout).trim().parse().ok())
        .unwrap_or(0);
    let refspec = format!("HEAD:refs/heads/{target}");
    let mut args = vec!["push", "--porcelain"];
    if sets_upstream {
        args.push("--set-upstream");
    }
    args.extend(["--end-of-options", remote.as_str(), refspec.as_str()]);
    let out = Git::new().dir(path).timeout(PUSH_TIMEOUT).stderr_cap(4096).stdout_cap(4096).run(&args).map_err(|e| match e {
        gitdiff::GitError::Timeout => PushError::TimedOut,
        e => PushError::Failed(e.to_string()),
    })?;
    if !out.success {
        // --porcelain marks a refused ref with `!` on stdout: "!\tHEAD:refs/heads/x\t[rejected] (fetch first)".
        let report = String::from_utf8_lossy(&out.stdout);
        if report.lines().any(|line| line.starts_with('!') && line.contains("[rejected]")) {
            return Err(PushError::Rejected);
        }
        let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(PushError::Failed(if why.is_empty() { report.trim().to_owned() } else { why }));
    }
    Ok(Pushed { branch, upstream: format!("{remote}/{target}"), commits })
}

/// How long the fetch, and then the merge or rebase with its hooks, may each run in `sync`.
pub const SYNC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// How `sync` brought the default branch in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncHow {
    /// The branch has no upstream: nobody else has its commits, so they move on top of the base.
    Rebase,
    /// The branch has an upstream: rewriting its commits would make the next push need force.
    Merge,
}

impl SyncHow {
    pub fn as_str(self) -> &'static str {
        match self {
            SyncHow::Rebase => "rebase",
            SyncHow::Merge => "merge",
        }
    }
}

/// What `sync` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Synced {
    pub how: SyncHow,
    /// The ref caught up with, as `origin/main`.
    pub onto: String,
    /// Commits of `onto` that the branch lacked before.
    pub took: u32,
}

/// Why `sync` changed nothing, or could not tell.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SyncError {
    #[error("the checkout is on no branch (detached HEAD), so there is nothing to catch up")]
    Detached,
    #[error("the checkout has no origin remote to catch up with")]
    NoRemote,
    #[error("the checkout has uncommitted changes")]
    Dirty,
    /// The merge or rebase hit conflicts in these files (relative to the checkout) and was aborted: the checkout is as it was.
    #[error("catching up with {onto} conflicts in {} file(s)", paths.len())]
    Conflicts { onto: String, paths: Vec<String> },
    #[error("git did not finish in {}s", SYNC_TIMEOUT.as_secs())]
    TimedOut,
    #[error("{0}")]
    Failed(String),
}

/// Catches the checked-out branch up with origin's copy of the default branch: fetches it, then merges it into a branch
/// that has an upstream (the default branch too) and rebases a branch without one. It never forces. A conflict aborts the
/// merge or rebase and names the files. `fetch_lock` is the shared clone's lock (`worktree::lock`) for a worktree
/// checkout, held only while fetching: the fetch writes refs the clone's other worktrees read.
pub fn sync(path: &Path, fetch_lock: Option<&std::sync::Mutex<()>>) -> Result<Synced, SyncError> {
    let branch = branch(path).ok_or(SyncError::Detached)?;
    let git = || Git::new().dir(path).env("GIT_EDITOR", "true").stderr_cap(4096).stdout_cap(1 << 20);
    let value = |args: &[&str]| {
        let out = git().run(args).ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (out.success && !text.is_empty()).then_some(text)
    };
    value(&["config", "--get", "remote.origin.url"]).ok_or(SyncError::NoRemote)?;
    if branches(path).map_err(|e| SyncError::Failed(e.to_string()))?.changed {
        return Err(SyncError::Dirty);
    }
    let base = default_branch(&SYSTEM, path);
    let onto = format!("origin/{base}");
    {
        let _held = fetch_lock.map(|lock| lock.lock().unwrap_or_else(|e| e.into_inner()));
        let fetched = git().timeout(SYNC_TIMEOUT).run(&["fetch", "--end-of-options", "origin", base.as_str()]).map_err(timed_out)?;
        if !fetched.success {
            return Err(SyncError::Failed(failure(&fetched)));
        }
    }
    let ahead_of = |from: &str, to: &str| value(&["rev-list", "--count", &format!("{from}..{to}")]).and_then(|n| n.parse::<u32>().ok());
    let took = ahead_of("HEAD", &onto).ok_or_else(|| SyncError::Failed(format!("origin has no branch {base}")))?;
    let tracked = value(&["config", "--get", &format!("branch.{branch}.remote")]).is_some_and(|remote| remote != ".") && value(&["config", "--get", &format!("branch.{branch}.merge")]).is_some();
    let how = if tracked { SyncHow::Merge } else { SyncHow::Rebase };
    if took == 0 {
        return Ok(Synced { how, onto, took });
    }
    let args: &[&str] = match how {
        SyncHow::Merge => &["merge", "--no-edit", "--end-of-options", &onto],
        SyncHow::Rebase => &["rebase", "--end-of-options", &onto],
    };
    let ran = git().timeout(SYNC_TIMEOUT).run(args);
    let failed = match &ran {
        Ok(out) if out.success => return Ok(Synced { how, onto, took }),
        Ok(out) => Some(failure(out)),
        Err(_) => None,
    };
    let unmerged = value(&["diff", "-z", "--name-only", "--diff-filter=U", "--relative"]);
    let abort = if how == SyncHow::Merge { "merge" } else { "rebase" };
    let _ = git().timeout(SYNC_TIMEOUT).run(&[abort, "--abort"]);
    if let Err(e) = ran {
        return Err(timed_out(e));
    }
    match unmerged {
        Some(list) => Err(SyncError::Conflicts { onto, paths: list.split('\0').filter(|p| !p.is_empty()).map(str::to_owned).collect() }),
        None => Err(SyncError::Failed(failed.unwrap_or_default())),
    }
}

fn timed_out(e: gitdiff::GitError) -> SyncError {
    match e {
        gitdiff::GitError::Timeout => SyncError::TimedOut,
        e => SyncError::Failed(e.to_string()),
    }
}

fn failure(out: &gitdiff::GitOutput) -> String {
    let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if why.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_owned() } else { why }
}

/// Switches the checkout at `path` to `branch` and answers the branch it is on after. A remote branch (`origin/x`) with no
/// local branch of its name gets one that tracks it. With `create`, `branch` is a new branch at HEAD.
pub fn switch(runner: &dyn GitRunner, path: &Path, branch: &str, create: bool) -> Result<String, SessionError> {
    let remote_only = !create && is_ref(path, &format!("refs/remotes/{branch}")) && branch.split_once('/').is_some_and(|(_, name)| !is_ref(path, &format!("refs/heads/{name}")));
    if create {
        git(runner, Some(path), &["switch", "--create", branch])?;
    } else if remote_only {
        git(runner, Some(path), &["switch", "--track", branch])?;
    } else {
        git(runner, Some(path), &["switch", "--no-guess", branch])?;
    }
    self::branch(path).ok_or_else(|| SessionError::Git(format!("the checkout is not on a branch after switching to {branch}")))
}

fn is_ref(path: &Path, reference: &str) -> bool {
    Git::new().dir(path).run(&["show-ref", "--verify", "--quiet", reference]).is_ok_and(|out| out.success)
}

/// Work in a checkout that deleting or resetting it would lose.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Risk {
    /// The checked-out branch; None for a detached HEAD.
    pub branch: Option<String>,
    /// `git status --porcelain` lines: modified, staged and untracked files.
    pub dirty: Vec<String>,
    /// `<hash> <subject>` lines of commits that no remote has, the checked-out ones first. A commit only another
    /// local branch holds reads `<hash> (<branch>) <subject>`, and a stash entry `stash@{n} <message>`.
    pub unpushed: Vec<String>,
    /// Where the unpushed commits outside HEAD are: local branch names, and `refs/stash` for stash entries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_refs: Vec<String>,
}

impl Risk {
    pub fn is_empty(&self) -> bool {
        self.dirty.is_empty() && self.unpushed.is_empty()
    }
}

/// What a reset or delete of the checkout at `path` would lose, edits inside a submodule too: `status` leaves those
/// out. A folder that is not a git checkout, or one whose git fails, has no risk to report.
///
/// A clone takes its branches and stash with it, so every local branch and stash entry counts. A worktree shares
/// them with its other worktrees and loses only HEAD and `worktree_branch`, the branch its removal deletes.
pub fn risk(path: &Path, worktree_branch: Option<&str>) -> Risk {
    if is_valid_repo(path).is_err() {
        return Risk::default();
    }
    let lines = |args: &[&str]| -> Vec<String> { SYSTEM.run(Some(path), args).map(|out| out.lines().filter(|l| !l.trim().is_empty()).map(str::to_owned).collect()).unwrap_or_default() };
    let mut unpushed = lines(&["log", "--format=%h %s", "HEAD", "--not", "--remotes"]);
    let elsewhere = match worktree_branch {
        None => "--branches".to_owned(),
        Some(name) => format!("refs/heads/{name}"),
    };
    let mut other_refs: Vec<String> = Vec::new();
    for line in lines(&["log", "--format=%h%x09%S%x09%s", &elsewhere, "--not", "--remotes", "HEAD"]) {
        let mut fields = line.splitn(3, '\t');
        let (hash, source, subject) = (fields.next().unwrap_or_default(), fields.next().unwrap_or_default(), fields.next().unwrap_or_default());
        let name = source.strip_prefix("refs/heads/").unwrap_or(source).to_owned();
        unpushed.push(format!("{hash} ({name}) {subject}"));
        if !other_refs.contains(&name) {
            other_refs.push(name);
        }
    }
    if worktree_branch.is_none() {
        let stash = lines(&["stash", "list", "--format=%gd %gs"]);
        if !stash.is_empty() {
            other_refs.push("refs/stash".to_owned());
        }
        unpushed.extend(stash);
    }
    Risk { branch: branch(path), dirty: lines(&["status", "--porcelain"]), unpushed, other_refs }
}

#[cfg(test)]
mod tests {
    use test_support::git as run;

    use super::*;

    #[test]
    fn porcelain_paths_keep_spaces_and_take_a_rename_s_new_name() {
        let porcelain =
            "# branch.oid abc\n1 .M N... 100644 100644 100644 aaa bbb src/a file.rs\n2 R. N... 100644 100644 100644 aaa bbb R100 new name.rs\told.rs\n? untracked dir/x.txt\n! ignored.txt\n";
        assert_eq!(porcelain_paths(porcelain).collect::<Vec<_>>(), ["src/a file.rs", "new name.rs", "untracked dir/x.txt"]);
    }

    #[test]
    fn the_fingerprint_moves_with_an_edit_that_keeps_the_status_line() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| run(dir.path(), args);
        git(&["init", "-q"]);
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-qm", "first"]);
        std::fs::write(dir.path().join("a.txt"), "two\n").unwrap();
        let (_, before) = status_with_fingerprint(dir.path()).unwrap();
        std::fs::write(dir.path().join("a.txt"), "three plus\n").unwrap();
        let (_, after) = status_with_fingerprint(dir.path()).unwrap();
        assert_ne!(before, after);
        git(&["add", "a.txt"]);
        let (_, staged) = status_with_fingerprint(dir.path()).unwrap();
        assert_ne!(after, staged);
    }

    /// A bare origin with one commit on main, and a clone of it.
    fn origin_and_clone() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let bare = test_support::bare_origin(root.path());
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
    fn branches_list_local_and_remote_ones_and_switch_creates_tracks_and_leaves_detached_head() {
        let (_root, bare, checkout) = origin_and_clone();
        let seed = bare.parent().unwrap().join("seed");
        run(&seed, &["checkout", "-q", "-b", "remote-only"]);
        run(&seed, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "two"]);
        run(&seed, &["push", "-q", &bare.to_string_lossy(), "remote-only"]);
        run(&checkout, &["fetch", "-q", "origin"]);

        let listed = branches(&checkout).unwrap();
        assert_eq!((listed.current.as_deref(), listed.changed), (Some("main"), false));
        assert_eq!(listed.local, ["main"]);
        assert_eq!(listed.remote, ["origin/remote-only"], "origin/main is the local main's, and origin/HEAD only repeats it");
        assert!(!listed.head.is_empty());

        assert_eq!(switch(&SYSTEM, &checkout, "origin/remote-only", false).unwrap(), "remote-only", "a remote branch gets a local one that tracks it");
        assert_eq!(branches(&checkout).unwrap().remote, Vec::<String>::new());
        assert_eq!(switch(&SYSTEM, &checkout, "fix/new", true).unwrap(), "fix/new");
        assert!(switch(&SYSTEM, &checkout, "fix/new", true).is_err(), "a branch that exists is not created again");
        assert_eq!(switch(&SYSTEM, &checkout, "main", false).unwrap(), "main");
        assert!(switch(&SYSTEM, &checkout, "nope", false).is_err(), "a name that is no branch is refused, not guessed");

        std::fs::write(checkout.join("untracked.txt"), "x").unwrap();
        assert!(!branches(&checkout).unwrap().changed, "an untracked file goes along with a switch");
        run(&checkout, &["checkout", "-q", "--detach"]);
        let detached = branches(&checkout).unwrap();
        assert_eq!(detached.current, None);
        assert_eq!(detached.head, listed.head);
    }

    #[test]
    fn recycling_drops_local_work_and_returns_to_the_default_branch() {
        let (_root, _bare, checkout) = origin_and_clone();
        run(&checkout, &["checkout", "-q", "-b", "feature"]);
        run(&checkout, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "forced away"]);
        std::fs::write(checkout.join("stashed.txt"), "x").unwrap();
        run(&checkout, &["-c", "user.name=t", "-c", "user.email=t@t", "stash", "-q", "-u"]);
        std::fs::write(checkout.join("stray.txt"), "x").unwrap();
        recycle(&SYSTEM, &checkout).unwrap();
        assert_eq!(branch(&checkout).as_deref(), Some("main"));
        assert!(!checkout.join("stray.txt").exists());
        assert_eq!(run(&checkout, &["branch", "--format=%(refname:short)"]).trim(), "main", "the next session starts with no other branch");
        assert!(risk(&checkout, None).is_empty(), "nor a stash entry: {:?}", risk(&checkout, None));
        pull(&SYSTEM, &checkout).unwrap();
    }

    #[test]
    fn risk_lists_dirty_files_and_unpushed_commits() {
        let (_root, _bare, checkout) = origin_and_clone();
        assert_eq!(risk(&checkout, None), Risk { branch: Some("main".into()), ..Risk::default() });
        assert!(risk(&checkout, None).is_empty());

        std::fs::write(checkout.join("new.txt"), "x").unwrap();
        let untracked = risk(&checkout, None);
        assert_eq!(untracked.dirty, ["?? new.txt"]);
        assert!(!untracked.is_empty());
        std::fs::remove_file(checkout.join("new.txt")).unwrap();

        run(&checkout, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "local"]);
        let ahead = risk(&checkout, None);
        assert!(ahead.dirty.is_empty());
        assert_eq!(ahead.unpushed.len(), 1);
        assert!(ahead.unpushed[0].ends_with("local"), "{:?}", ahead.unpushed);
    }

    #[test]
    fn risk_names_commits_on_other_local_branches_and_stash_entries() {
        let (_root, _bare, checkout) = origin_and_clone();
        let commit = |message: &str| run(&checkout, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", message]);
        run(&checkout, &["checkout", "-q", "-b", "pushed"]);
        commit("shared");
        run(&checkout, &["push", "-q", "origin", "pushed"]);
        run(&checkout, &["checkout", "-q", "main"]);
        assert!(risk(&checkout, None).is_empty(), "a branch a remote has is not at risk");

        run(&checkout, &["checkout", "-q", "-b", "feat/wip"]);
        commit("wip one");
        run(&checkout, &["checkout", "-q", "main"]);
        let other = risk(&checkout, None);
        assert_eq!(other.branch.as_deref(), Some("main"));
        assert!(other.dirty.is_empty());
        assert_eq!(other.unpushed.len(), 1, "{:?}", other.unpushed);
        assert!(other.unpushed[0].ends_with(" (feat/wip) wip one"), "{:?}", other.unpushed);
        assert_eq!(other.other_refs, ["feat/wip"]);
        run(&checkout, &["branch", "-q", "-D", "feat/wip"]);

        std::fs::write(checkout.join("stashed.txt"), "x").unwrap();
        run(&checkout, &["-c", "user.name=t", "-c", "user.email=t@t", "stash", "-q", "-u"]);
        let stashed = risk(&checkout, None);
        assert!(stashed.dirty.is_empty(), "{:?}", stashed.dirty);
        assert_eq!(stashed.unpushed.len(), 1, "{:?}", stashed.unpushed);
        assert!(stashed.unpushed[0].starts_with("stash@{0} "), "{:?}", stashed.unpushed);
        assert_eq!(stashed.other_refs, ["refs/stash"]);
    }

    #[test]
    fn a_worktree_risks_only_its_head_and_the_branch_its_removal_deletes() {
        let (root, _bare, checkout) = origin_and_clone();
        let commit = |dir: &Path, message: &str| run(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", message]);
        run(&checkout, &["checkout", "-q", "-b", "elsewhere"]);
        commit(&checkout, "kept by the clone");
        run(&checkout, &["checkout", "-q", "main"]);
        let tree = root.path().join("tree");
        run(&checkout, &["worktree", "add", "-q", "-b", "session", &tree.to_string_lossy(), "main"]);
        assert!(risk(&tree, Some("session")).is_empty(), "another worktree's branch stays when this one goes");

        commit(&tree, "on the session branch");
        run(&tree, &["checkout", "-q", "-b", "moved"]);
        let moved = risk(&tree, Some("session"));
        assert_eq!(moved.unpushed.len(), 1, "HEAD has the commit, so it shows once: {:?}", moved.unpushed);
        assert!(moved.other_refs.is_empty());
        run(&tree, &["checkout", "-q", "--detach", "origin/main"]);
        let detached = risk(&tree, Some("session"));
        assert!(detached.unpushed[0].ends_with(" (session) on the session branch"), "{:?}", detached.unpushed);
        assert_eq!(detached.other_refs, ["session"]);
    }

    #[test]
    fn risk_sees_a_modified_tracked_file_with_its_status_columns() {
        let (_root, _bare, checkout) = origin_and_clone();
        std::fs::write(checkout.join("a.txt"), "one").unwrap();
        run(&checkout, &["add", "a.txt"]);
        run(&checkout, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "add a"]);
        run(&checkout, &["push", "-q", "origin", "main"]);
        assert!(risk(&checkout, None).is_empty(), "a pushed commit is not at risk");
        std::fs::write(checkout.join("a.txt"), "two").unwrap();
        assert_eq!(risk(&checkout, None).dirty, [" M a.txt"], "the leading space of the status column stays");
    }

    #[test]
    fn a_submodule_counts_when_its_commit_moves_and_edits_inside_it_only_count_as_risk() {
        let (_root, bare, checkout) = origin_and_clone();
        let lib = checkout.join("lib");
        std::fs::create_dir(&lib).unwrap();
        test_support::repo_with_commit(&lib);
        std::fs::write(lib.join("f.txt"), "one\n").unwrap();
        run(&lib, &["add", "."]);
        run(&lib, &["commit", "-qm", "f"]);
        run(&checkout, &["add", "lib"]);
        run(&checkout, &["commit", "-qm", "add lib"]);
        run(&checkout, &["push", "-q", "origin", "main"]);
        let read = || status(&checkout).unwrap();
        assert_eq!((read().dirty, read().next), (0, Some(NextStep::UpToDate)));

        std::fs::write(lib.join("f.txt"), "two\n").unwrap();
        std::fs::write(lib.join("new.txt"), "x\n").unwrap();
        assert_eq!((read().dirty, read().next), (0, Some(NextStep::UpToDate)), "a commit here could not take these edits");
        assert!(!branches(&checkout).unwrap().changed);
        assert_eq!(risk(&checkout, None).dirty, [" M lib"], "deleting the checkout would lose them");

        let seed = bare.parent().unwrap().join("seed");
        run(&seed, &["pull", "-q", &bare.to_string_lossy(), "main"]);
        run(&seed, &["commit", "-q", "--allow-empty", "-m", "main moved"]);
        run(&seed, &["push", "-q", &bare.to_string_lossy(), "main"]);
        run(&checkout, &["fetch", "-q", "origin"]);
        assert_eq!(read().next, Some(NextStep::CatchUp));
        assert_eq!(sync(&checkout, None).unwrap().took, 1, "the step it offers works");
        assert_eq!(std::fs::read_to_string(lib.join("f.txt")).unwrap(), "two\n");

        run(&lib, &["add", "."]);
        run(&lib, &["commit", "-qm", "moved"]);
        assert_eq!((read().dirty, read().next), (1, Some(NextStep::Commit)), "a moved commit");
        assert!(branches(&checkout).unwrap().changed);
        run(&checkout, &["add", "lib"]);
        assert_eq!((read().dirty, read().next), (1, Some(NextStep::Commit)), "a staged one");
    }

    #[test]
    fn a_folder_outside_git_has_no_risk() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f.txt"), "x").unwrap();
        assert_eq!(risk(dir.path(), None), Risk::default());
        assert_eq!(risk(&dir.path().join("gone"), None), Risk::default());
    }

    const HEADER: &str = "# branch.oid 0123456789abcdef\n# branch.head main\n";

    #[test]
    fn status_of_a_clean_checkout_with_an_upstream() {
        let out = format!("{HEADER}# branch.upstream origin/main\n# branch.ab +0 -0\n");
        assert_eq!(parse_status(&out), GitStatus { dirty: 0, ahead: Some(0), behind: Some(0), ..GitStatus::default() });
    }

    #[test]
    fn status_counts_changed_and_untracked_entries() {
        let out =
            format!("{HEADER}1 .M N... 100644 100644 100644 aaaa bbbb a.txt\n2 R. N... 100644 100644 100644 aaaa bbbb R100 new.txt\told.txt\n? scratch.txt\nu UU N... 1 2 3 4 aaaa bbbb cccc c.txt\n");
        assert_eq!(parse_status(&out), GitStatus { dirty: 4, ahead: None, behind: None, ..GitStatus::default() });
    }

    #[test]
    fn status_reads_ahead_and_behind() {
        let out = format!("{HEADER}# branch.upstream origin/main\n# branch.ab +3 -12\n? x\n");
        assert_eq!(parse_status(&out), GitStatus { dirty: 1, ahead: Some(3), behind: Some(12), ..GitStatus::default() });
    }

    #[test]
    fn status_without_an_upstream_has_no_ahead_or_behind() {
        assert_eq!(parse_status(HEADER), GitStatus::default());
    }

    #[test]
    fn next_step_weighs_commit_then_a_moved_upstream_then_push_then_the_default_branch() {
        let step = |dirty, ahead, behind, ahead_base, behind_base| next_step(&GitStatus { dirty, ahead, behind, ahead_base, behind_base, ..GitStatus::default() }, true);
        assert_eq!(step(2, Some(1), Some(1), 1, 1), NextStep::Commit);
        assert_eq!(step(0, Some(1), Some(1), 1, 0), NextStep::CatchUp, "a push behind its own upstream would be rejected");
        assert_eq!(step(0, Some(2), Some(0), 2, 5), NextStep::Push);
        assert_eq!(step(0, None, None, 1, 5), NextStep::Push, "a branch with no upstream pushes what it has since the default branch");
        assert_eq!(step(0, Some(0), Some(0), 1, 5), NextStep::CatchUp);
        assert_eq!(step(0, None, None, 0, 0), NextStep::UpToDate);
        let detached = GitStatus { ahead_base: 2, ..GitStatus::default() };
        assert_eq!(next_step(&detached, false), NextStep::UpToDate, "a detached HEAD has no branch to push");
    }

    /// Each step changes what a status read depends on in one way: a reused read must still answer what a fresh one does.
    #[test]
    fn a_read_that_reuses_the_last_one_answers_as_a_fresh_read_does() {
        let (_root, bare, checkout) = origin_and_clone();
        let seed = bare.parent().unwrap().join("seed");
        let commit = |dir: &Path, message: &str| run(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", message]);
        let mut last = read_status(&checkout, None).unwrap();
        let mut step = |what: &str| {
            last = read_status_within(&checkout, Some(&last), STATUS_TIMEOUT, Duration::ZERO).unwrap();
            let fresh = read_status(&checkout, None).unwrap();
            assert_eq!((&last.status, &last.fingerprint), (&fresh.status, &fresh.fingerprint), "after {what}");
        };

        step("nothing");
        run(&checkout, &["switch", "-q", "-c", "feat/x"]);
        step("a new branch");
        std::fs::write(checkout.join("a.txt"), "one\n").unwrap();
        step("an untracked file");
        run(&checkout, &["add", "a.txt"]);
        step("staging it");
        commit(&checkout, "work");
        step("a commit");
        std::fs::write(checkout.join("a.txt"), "one\ntwo\n").unwrap();
        step("an edit to a clean file");
        std::fs::write(checkout.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        step("another edit that keeps the status line");
        run(&checkout, &["push", "-q", "-u", "origin", "feat/x"]);
        step("a push");
        commit(&seed, "main moved");
        run(&seed, &["push", "-q", &bare.to_string_lossy(), "main"]);
        run(&checkout, &["fetch", "-q", "origin"]);
        step("a fetch that moves origin's main");
        run(&checkout, &["pack-refs", "--all"]);
        step("packing the refs");
    }

    #[test]
    fn a_status_read_counts_against_one_index_copy_beside_the_index() {
        let (_root, _bare, checkout) = origin_and_clone();
        let tracked = checkout.join("tracked.txt");
        std::fs::write(&tracked, "one\n").unwrap();
        run(&checkout, &["add", "tracked.txt"]);
        run(&checkout, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "tracked"]);
        std::fs::write(&tracked, "one\ntwo\n").unwrap();
        let first = read_status(&checkout, None).unwrap();
        assert!(checkout.join(".git").join(STATUS_INDEX).is_file(), "the copy stays for the next read");
        std::fs::write(&tracked, "one\ntwo\nthree\n").unwrap();
        let second = read_status_within(&checkout, Some(&first), STATUS_TIMEOUT, Duration::ZERO).unwrap();
        assert_eq!((first.status.additions, second.status.additions), (2, 3), "the copy is fresh for each read: the commit and the edits count against origin's main");
    }

    #[cfg(unix)]
    #[test]
    fn a_status_read_that_hangs_gives_up_after_its_timeout() {
        use std::os::unix::fs::PermissionsExt;
        let (root, _bare, checkout) = origin_and_clone();
        let hook = root.path().join("slow-fsmonitor");
        std::fs::write(&hook, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        run(&checkout, &["config", "core.fsmonitor", &hook.to_string_lossy()]);
        let started = Instant::now();
        assert!(read_status_within(&checkout, None, Duration::from_secs(1), FULL_READ_GAP).is_none());
        // Generous under load: the hook sleeps 30 s, and the is_none() above already shows the read gave up.
        assert!(started.elapsed() < Duration::from_secs(60), "gave up after {:?}", started.elapsed());
    }

    #[test]
    fn a_change_within_the_gap_updates_the_entries_and_leaves_the_counts_for_the_next_full_read() {
        let (_root, _bare, checkout) = origin_and_clone();
        let tracked = checkout.join("tracked.txt");
        std::fs::write(&tracked, "one\n").unwrap();
        run(&checkout, &["add", "tracked.txt"]);
        run(&checkout, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "tracked"]);
        let first = read_status(&checkout, None).unwrap();
        let hour = Duration::from_secs(3600);

        std::fs::write(&tracked, "one\ntwo\n").unwrap();
        std::fs::write(checkout.join("new.txt"), "x").unwrap();
        let within = read_status_within(&checkout, Some(&first), STATUS_TIMEOUT, hour).unwrap();
        assert_eq!(within.full_at, first.full_at, "no full read inside the gap");
        assert_eq!((within.status.dirty, within.status.additions), (2, 1), "entries are new, line counts are the last full read's");
        assert_ne!(within.fingerprint, first.fingerprint, "clients still hear that the diff changed");
        assert_eq!(within.status.next, Some(NextStep::Commit));

        let still = read_status_within(&checkout, Some(&within), STATUS_TIMEOUT, hour).unwrap();
        assert_eq!(still.full_at, first.full_at);
        let after = read_status_within(&checkout, Some(&still), STATUS_TIMEOUT, Duration::ZERO).unwrap();
        assert!(after.full_at > first.full_at, "once the gap is over, a full read catches up although nothing moved since");
        assert_eq!(after.status, read_status(&checkout, None).unwrap().status);
        let settled = read_status_within(&checkout, Some(&after), STATUS_TIMEOUT, Duration::ZERO).unwrap();
        assert_eq!(settled.full_at, after.full_at, "and then reads are reused again");
    }

    #[test]
    fn a_read_with_nothing_moved_runs_only_git_status() {
        let (_root, _bare, checkout) = origin_and_clone();
        std::fs::write(checkout.join("a.txt"), "one\n").unwrap();
        let first = read_status(&checkout, None).unwrap();
        let again = read_status(&checkout, Some(&first)).unwrap();
        assert_eq!(again.full_at, first.full_at, "the rest of the read is reused");
        assert!(again.checked_at > first.checked_at);
        std::fs::write(checkout.join("b.txt"), "two\n").unwrap();
        let moved = read_status_within(&checkout, Some(&again), STATUS_TIMEOUT, Duration::ZERO).unwrap();
        assert!(moved.full_at > first.full_at, "a new file is a new status line");
    }

    #[test]
    fn status_counts_the_checkout_against_the_default_branch_and_names_the_next_step() {
        let (_root, bare, checkout) = origin_and_clone();
        let seed = bare.parent().unwrap().join("seed");
        let commit = |dir: &Path, message: &str| run(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", message]);
        let read = || status(&checkout).unwrap();

        assert_eq!((read().base.as_deref(), read().next), (Some("main"), Some(NextStep::UpToDate)));
        run(&checkout, &["switch", "-q", "-c", "feat/x"]);
        commit(&checkout, "work");
        assert_eq!((read().ahead, read().ahead_base, read().next), (None, 1, Some(NextStep::Push)), "no upstream yet");

        assert_eq!(read().unpushed, Some(1));
        run(&checkout, &["push", "-q", "-u", "origin", "feat/x"]);
        assert_eq!((read().ahead, read().unpushed, read().next), (Some(0), Some(0), Some(NextStep::UpToDate)));

        commit(&seed, "main moved");
        run(&seed, &["push", "-q", &bare.to_string_lossy(), "main"]);
        assert_eq!(read().behind_base, 0, "the poll never fetches");
        run(&checkout, &["fetch", "-q", "origin"]);
        assert_eq!((read().behind_base, read().ahead_base, read().next), (1, 1, Some(NextStep::CatchUp)));

        std::fs::write(checkout.join("new.txt"), "x").unwrap();
        assert_eq!(read().next, Some(NextStep::Commit));

        let local = tempfile::tempdir().unwrap();
        run(local.path(), &["init", "-q", "-b", "main"]);
        commit(local.path(), "one");
        let alone = status(local.path()).unwrap();
        assert_eq!((alone.base, alone.next), (None, Some(NextStep::UpToDate)), "a checkout without origin has nothing to push to or catch up with");
    }

    #[test]
    fn main_merged_into_a_pushed_branch_counts_as_ahead_but_only_the_merge_is_unpushed() {
        let (_root, bare, checkout) = origin_and_clone();
        let seed = bare.parent().unwrap().join("seed");
        let commit = |dir: &Path, message: &str| run(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", message]);
        run(&checkout, &["switch", "-q", "-c", "feat/x"]);
        commit(&checkout, "work");
        run(&checkout, &["push", "-q", "-u", "origin", "feat/x"]);
        for message in ["main 1", "main 2", "main 3"] {
            commit(&seed, message);
        }
        run(&seed, &["push", "-q", &bare.to_string_lossy(), "main"]);
        run(&checkout, &["fetch", "-q", "origin"]);
        run(&checkout, &["-c", "user.name=t", "-c", "user.email=t@t", "merge", "-q", "--no-edit", "origin/main"]);
        let read = status(&checkout).unwrap();
        assert_eq!((read.ahead, read.unpushed, read.next), (Some(4), Some(1), Some(NextStep::Push)), "origin has main's 3 commits already");
    }

    #[test]
    fn push_sets_an_upstream_once_never_forces_and_says_why_it_sent_nothing() {
        let (root, bare, checkout) = origin_and_clone();
        let commit = |dir: &Path, message: &str| run(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", message]);
        run(&checkout, &["switch", "-q", "-c", "feat/x"]);
        commit(&checkout, "one");
        commit(&checkout, "two");
        assert_eq!(push(&checkout).unwrap(), Pushed { branch: "feat/x".into(), upstream: "origin/feat/x".into(), commits: 2 });
        assert_eq!(status(&checkout).unwrap().ahead, Some(0), "the push set the upstream");

        commit(&checkout, "three");
        assert_eq!(push(&checkout).unwrap().commits, 1);

        let other = root.path().join("other");
        clone(&SYSTEM, &bare.to_string_lossy(), &other).unwrap();
        run(&other, &["switch", "-q", "feat/x"]);
        commit(&other, "theirs");
        run(&other, &["push", "-q", "origin", "feat/x"]);
        commit(&checkout, "four");
        assert_eq!(push(&checkout), Err(PushError::Rejected));
        let remote_tip = |dir: &Path| run(dir, &["rev-parse", "feat/x"]);
        assert_eq!(remote_tip(&bare), remote_tip(&other), "the refused push left the remote's commit in place");

        run(&checkout, &["switch", "-q", "--detach"]);
        assert_eq!(push(&checkout), Err(PushError::Detached));
        let alone = tempfile::tempdir().unwrap();
        run(alone.path(), &["init", "-q", "-b", "main"]);
        commit(alone.path(), "one");
        assert_eq!(push(alone.path()), Err(PushError::NoRemote));
    }

    #[test]
    fn head_commit_reads_loose_packed_detached_and_worktree_heads_without_git() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]);
        assert_eq!(head_commit(&repo), None, "a branch with no commit yet");
        commit_file(&repo, "a.txt", "a");
        assert_eq!(head_commit(&repo).as_deref(), Some(head(&repo).as_str()), "a loose ref");
        run(&repo, &["pack-refs", "--all"]);
        assert_eq!(head_commit(&repo).as_deref(), Some(head(&repo).as_str()), "a packed ref");
        let tree = root.path().join("tree");
        run(&repo, &["worktree", "add", "-q", "-b", "side", &tree.to_string_lossy()]);
        commit_file(&tree, "b.txt", "b");
        assert_eq!(head_commit(&tree).as_deref(), Some(head(&tree).as_str()), "a worktree's branch lives in the main repository");
        assert_ne!(head_commit(&tree), head_commit(&repo));
        run(&repo, &["switch", "-q", "--detach"]);
        assert_eq!(head_commit(&repo).as_deref(), Some(head(&repo).as_str()), "a detached HEAD");
        assert_eq!(head_commit(root.path()), None, "not a checkout");
    }

    /// Commits `name` with `body` as a file in `dir`, as a person with an identity would.
    fn commit_file(dir: &Path, name: &str, body: &str) {
        std::fs::write(dir.join(name), body).unwrap();
        run(dir, &["add", name]);
        run(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", name]);
    }

    fn head(dir: &Path) -> String {
        git(&SYSTEM, Some(dir), &["rev-parse", "HEAD"]).unwrap()
    }

    /// A clone whose identity is set, and a second clone that moves origin's main.
    fn synced_pair() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let (root, bare, checkout) = origin_and_clone();
        run(&checkout, &["config", "user.name", "t"]);
        run(&checkout, &["config", "user.email", "t@t"]);
        // `sync` runs git with the person's own config, and a fixture's rebase or merge must not ask their signing agent.
        run(&checkout, &["config", "commit.gpgsign", "false"]);
        // A Windows runner's git sets core.autocrlf, which would check a file out with other line ends than the test wrote.
        run(&checkout, &["config", "core.autocrlf", "false"]);
        let other = root.path().join("other");
        clone(&SYSTEM, &bare.to_string_lossy(), &other).unwrap();
        (root, bare, checkout, other)
    }

    fn move_origin(other: &Path, name: &str, body: &str) {
        commit_file(other, name, body);
        run(other, &["push", "-q", "origin", "main"]);
    }

    #[test]
    fn sync_rebases_a_branch_without_an_upstream_and_takes_what_origin_moved() {
        let (_root, _bare, checkout, other) = synced_pair();
        run(&checkout, &["switch", "-q", "-c", "feat/x"]);
        commit_file(&checkout, "mine.txt", "mine");
        move_origin(&other, "theirs.txt", "1");
        move_origin(&other, "theirs2.txt", "2");
        let done = sync(&checkout, None).unwrap();
        assert_eq!(done, Synced { how: SyncHow::Rebase, onto: "origin/main".into(), took: 2 });
        let status = status(&checkout).unwrap();
        assert_eq!((status.behind_base, status.ahead_base), (0, 1));
        assert!(checkout.join("theirs2.txt").is_file() && checkout.join("mine.txt").is_file());
        assert_eq!(git(&SYSTEM, Some(&checkout), &["rev-list", "--merges", "--count", "HEAD"]).unwrap(), "0", "a rebase leaves no merge commit");

        assert_eq!(sync(&checkout, None).unwrap().took, 0, "nothing new to take");
    }

    #[test]
    fn sync_merges_into_a_branch_with_an_upstream_so_the_next_push_needs_no_force() {
        let (_root, _bare, checkout, other) = synced_pair();
        run(&checkout, &["switch", "-q", "-c", "feat/x"]);
        commit_file(&checkout, "mine.txt", "mine");
        push(&checkout).unwrap();
        move_origin(&other, "theirs.txt", "1");
        let before = head(&checkout);
        let done = sync(&checkout, None).unwrap();
        assert_eq!(done, Synced { how: SyncHow::Merge, onto: "origin/main".into(), took: 1 });
        let parent = git(&SYSTEM, Some(&checkout), &["rev-parse", "HEAD^1"]).unwrap();
        assert_eq!(parent, before, "the branch's own commit stays where it was");
        assert_eq!(push(&checkout).unwrap().branch, "feat/x", "the merged branch pushes without force");
    }

    #[test]
    fn sync_fast_forwards_the_default_branch_that_tracks_origin() {
        let (_root, _bare, checkout, other) = synced_pair();
        move_origin(&other, "theirs.txt", "1");
        let done = sync(&checkout, None).unwrap();
        assert_eq!((done.how, done.took), (SyncHow::Merge, 1));
        assert!(checkout.join("theirs.txt").is_file());
        assert_eq!(status(&checkout).unwrap().behind, Some(0));
    }

    #[test]
    fn sync_refuses_changed_files_a_detached_head_and_a_checkout_without_origin_before_fetching() {
        let (_root, _bare, checkout, other) = synced_pair();
        move_origin(&other, "theirs.txt", "1");
        std::fs::write(checkout.join("one.txt"), "x").unwrap();
        run(&checkout, &["add", "one.txt"]);
        assert_eq!(sync(&checkout, None), Err(SyncError::Dirty));
        let known = |dir: &Path| git(&SYSTEM, Some(dir), &["rev-parse", "origin/main"]).unwrap();
        assert_ne!(known(&checkout), known(&other), "the refused call fetched nothing");

        run(&checkout, &["reset", "-q", "--hard"]);
        run(&checkout, &["switch", "-q", "--detach"]);
        assert_eq!(sync(&checkout, None), Err(SyncError::Detached));
        let alone = tempfile::tempdir().unwrap();
        run(alone.path(), &["init", "-q", "-b", "main"]);
        assert_eq!(sync(alone.path(), None), Err(SyncError::NoRemote));
    }

    #[test]
    fn sync_aborts_a_conflict_and_leaves_the_checkout_as_it_was() {
        for upstream in [false, true] {
            let (_root, _bare, checkout, other) = synced_pair();
            commit_file(&checkout, "clash.txt", "base\n");
            run(&checkout, &["push", "-q", "origin", "main"]);
            run(&other, &["pull", "-q", "origin", "main"]);
            run(&checkout, &["switch", "-q", "-c", "feat/x"]);
            commit_file(&checkout, "clash.txt", "mine\n");
            commit_file(&checkout, "fine.txt", "ok");
            if upstream {
                push(&checkout).unwrap();
            }
            move_origin(&other, "clash.txt", "theirs\n");
            let before = head(&checkout);
            let error = sync(&checkout, None).unwrap_err();
            assert_eq!(error, SyncError::Conflicts { onto: "origin/main".into(), paths: vec!["clash.txt".into()] }, "upstream: {upstream}");
            assert_eq!(head(&checkout), before);
            assert_eq!(std::fs::read_to_string(checkout.join("clash.txt")).unwrap(), "mine\n");
            let state = git(&SYSTEM, Some(&checkout), &["status", "--porcelain=v1", "--branch"]).unwrap();
            assert!(!state.lines().skip(1).any(|line| !line.is_empty()), "nothing left half done: {state}");
            assert!(!checkout.join(".git/rebase-merge").exists() && !checkout.join(".git/MERGE_HEAD").exists());
        }
    }

    #[test]
    fn status_of_a_real_checkout_and_of_a_folder_outside_git() {
        let (_root, _bare, checkout) = origin_and_clone();
        std::fs::write(checkout.join("new.txt"), "x").unwrap();
        assert_eq!(status(&checkout).map(|s| s.dirty), Some(1));
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(status(dir.path()), None);
    }

    #[test]
    fn shortstat_reads_insertions_and_deletions_either_alone() {
        assert_eq!(parse_shortstat(" 3 files changed, 10 insertions(+), 5 deletions(-)"), (10, 5));
        assert_eq!(parse_shortstat(" 1 file changed, 1 insertion(+)"), (1, 0));
        assert_eq!(parse_shortstat(" 1 file changed, 2 deletions(-)"), (0, 2));
        assert_eq!(parse_shortstat(""), (0, 0));
    }

    /// Hive's counting: committed and uncommitted lines since the branch left
    /// origin's default branch; untracked files and main's own later commits do not count.
    #[test]
    fn line_counts_cover_the_branch_since_it_left_the_default_branch_and_take_no_index_lock() {
        let (_root, bare, checkout) = origin_and_clone();
        let commit = |dir: &Path, m: &str| run(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-q", "-am", m]);
        std::fs::write(checkout.join("a.txt"), "1\n2\n3\n").unwrap();
        run(&checkout, &["add", "a.txt"]);
        commit(&checkout, "base");
        run(&checkout, &["push", "-q", "origin", "main"]);
        run(&checkout, &["remote", "set-head", "origin", "main"]);
        run(&checkout, &["checkout", "-q", "-b", "feature"]);
        std::fs::write(checkout.join("a.txt"), "1\n2\nthree\nfour\n").unwrap();
        commit(&checkout, "feature work");
        std::fs::write(checkout.join("a.txt"), "1\nthree\nfour\nfive\n").unwrap();
        std::fs::write(checkout.join("untracked.txt"), "x\ny\n").unwrap();
        // main moves on after the branch left it: its lines are not the branch's.
        let other = bare.parent().unwrap().join("other");
        clone(&SYSTEM, &bare.to_string_lossy(), &other).unwrap();
        std::fs::write(other.join("b.txt"), "b\n").unwrap();
        run(&other, &["add", "b.txt"]);
        commit(&other, "main moves");
        run(&other, &["push", "-q", "origin", "main"]);
        run(&checkout, &["fetch", "-q", "origin"]);

        assert_eq!(line_counts(&checkout), Some((3, 2)), "a.txt 1 2 3 -> 1 three four five");
        let index = checkout.join(".git/index");
        let before = std::fs::metadata(&index).unwrap().modified().unwrap();
        let status = status(&checkout).unwrap();
        assert_eq!((status.additions, status.deletions), (3, 2));
        assert_eq!(std::fs::metadata(&index).unwrap().modified().unwrap(), before, "the checkout's own index is untouched");
        assert!(!checkout.join(".git/index.lock").exists());
    }
}
