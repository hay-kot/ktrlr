//! A checkout's git diff, read for review: the seven comparison targets, the changed files with line counts,
//! parsed hunks and rows, and whole-file context. A port of Hive's `gitstatus/changes.go`,
//! `platform/git/changes.go` and `review/diff_rows.go`.
//!
//! Every read runs beside an agent that uses the same checkout, so nothing here holds `index.lock` or writes under
//! `.git`, apart from the objects of a snapshot: `git diff` runs on a scratch copy of the index (`with_scratch_index`).

mod model;
mod patch;
mod run;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

pub use model::*;
pub use patch::{PatchFile, parse_files, parse_patch, span_quote};
use run::{DIFF_FLAGS, nul_fields, run_git, strs};
pub use run::{GIT_ENV, Git, GitOutput, SUBMODULE_COMMITS_ONLY};

/// Changed lines (additions plus deletions) one file may have. Rendering is virtualized, so lines cost little.
const MAX_CHANGED_LINES: u32 = 20_000;
/// The patch's own line cap counts context too, so a file under the changed-line cap with many small hunks still shows.
const MAX_PATCH_LINES: usize = 2 * MAX_CHANGED_LINES as usize;
const MAX_LINE_BYTES: usize = 4_000;
/// Keeps one generated file from buffering in memory.
const MAX_PATCH_BYTES: usize = 2 << 20;
const MAX_BATCH_BYTES: usize = 32 << 20;
const BINARY_SNIFF_BYTES: usize = 8 << 10;
const MAX_COMMITS: usize = 200;
const LIST_TIMEOUT: Duration = Duration::from_secs(10);
const DIFF_TIMEOUT: Duration = Duration::from_secs(15);
/// `git add --all` hashes every changed and untracked file, so a large untracked folder takes a while.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(30);
/// A context length past any file a read accepts, so every unchanged line is in the patch.
const WHOLE_FILE_CONTEXT: &str = "--unified=1000000000";

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GitError {
    #[error("not a git repository")]
    NotARepository,
    /// Git's stderr, capped at 500 bytes.
    #[error("git: {0}")]
    Git(String),
    #[error("git timed out")]
    Timeout,
    #[error("{0}")]
    Io(String),
}

/// The two sides of a diff, as a read of `Repo::changes` resolved them.
#[derive(Clone, Debug)]
pub struct DiffRange {
    /// Where git runs for the range's files: it names a changed file from the root, but takes a path from the folder it runs in.
    root: PathBuf,
    options: Vec<String>,
    revs: Vec<String>,
    /// The range reads the working tree: untracked files count, and files have a stage state.
    untracked: bool,
}

impl DiffRange {
    /// The revision the old side comes from, as git is given it: a commit, a tree or `HEAD`. None for a range of the index or the work tree.
    pub fn start(&self) -> Option<&str> {
        self.revs.first().map(String::as_str)
    }

    /// What follows the diff's own flags. `--end-of-options` keeps a rev from reading as an option.
    fn tail(&self) -> Vec<String> {
        let mut tail = self.options.clone();
        tail.push("--end-of-options".into());
        tail.extend(self.revs.iter().cloned());
        tail.push("--".into());
        tail
    }
}

/// Reads one checkout.
pub struct Repo<'a> {
    dir: &'a Path,
    timeout: Duration,
}

/// Why one file has no patch text.
enum NoPatch {
    Binary,
    TooLarge,
    Unavailable,
    Gone,
    Git(GitError),
}

impl<'a> Repo<'a> {
    pub fn new(dir: &'a Path) -> Self {
        Self { dir, timeout: DIFF_TIMEOUT }
    }

    /// Sets the time limit of a diff read (a batch of file patches). List reads keep their own limit.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn read(&self, args: &[&str]) -> Result<Vec<u8>, GitError> {
        Ok(run_git(self.dir, &strs(args), None, LIST_TIMEOUT, 64 << 20)?.bytes)
    }

    fn read_text(&self, args: &[&str]) -> Option<String> {
        let text = String::from_utf8_lossy(&self.read(args).ok()?).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }

    /// The top folder of the work tree, which the paths of a change list start from. It is `dir` as given when that is the top.
    pub fn root(&self) -> Result<PathBuf, GitError> {
        if self.read(&["rev-parse", "--show-prefix"])?.trim_ascii().is_empty() {
            return Ok(self.dir.to_owned());
        }
        let top = self.read(&["rev-parse", "--show-toplevel"])?;
        let top = String::from_utf8_lossy(&top);
        let top = top.trim_end_matches(['\r', '\n']);
        // On Windows git prints `C:/w/app`, and a folder at the top keeps the `C:\w\app` it was given as.
        Ok(PathBuf::from(if cfg!(windows) { top.replace('/', "\\") } else { top.to_owned() }))
    }

    fn resolve_commit(&self, rev: &str) -> Option<String> {
        self.read_text(&["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{rev}^{{commit}}")])
    }

    fn resolve_tree(&self, rev: &str) -> Option<String> {
        self.read_text(&["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{rev}^{{tree}}")])
    }

    /// A tree of the checkout as it is now: every tracked file as it is on disk, and the untracked files git does not
    /// ignore. The files go into the object store, which git writes safely beside other writers, and nothing else
    /// changes: the index it adds to is a scratch copy, and no ref names the tree, so `git gc` drops it in time.
    pub fn snapshot(&self) -> Result<String, GitError> {
        self.read(&["rev-parse", "--git-dir"])?;
        with_scratch_index(self.dir, |index| {
            // No pathspec: `add --all` then covers the whole work tree, also from a session folder below the root.
            run_git(self.dir, &strs(&["add", "--all"]), Some(index), SNAPSHOT_TIMEOUT, 64 << 10)?;
            let out = run_git(self.dir, &strs(&["write-tree"]), Some(index), LIST_TIMEOUT, 4096)?;
            Ok(String::from_utf8_lossy(&out.bytes).trim().to_owned())
        })?
    }

    /// The empty tree in the repository's own hash. `hash-object` writes nothing without `-w`.
    fn empty_tree(&self) -> Result<String, GitError> {
        let out = self.read(&["hash-object", "-t", "tree", "/dev/null"])?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    /// Where the checkout's index file lives. A linked worktree keeps its own under the main `.git`.
    pub fn index_path(&self) -> Option<PathBuf> {
        self.read_text(&["rev-parse", "--path-format=absolute", "--git-path", "index"]).map(PathBuf::from)
    }

    /// The default branch of origin, from `refs/remotes/origin/HEAD`.
    pub fn default_branch(&self) -> Option<String> {
        self.read_text(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])?.strip_prefix("origin/").map(str::to_owned).filter(|b| !b.is_empty())
    }

    /// The commit where HEAD left `branch`. It prefers `refs/remotes/origin/<branch>`, because a checkout's
    /// local default branch goes stale and would inflate the diff.
    pub fn merge_base(&self, branch: &str) -> Option<String> {
        let remote = format!("refs/remotes/origin/{branch}");
        let reference = if self.resolve_commit(&remote).is_some() { remote } else { format!("refs/heads/{branch}") };
        self.merge_base_ref(&reference)
    }

    /// Commits origin's `branch` has that HEAD lacks, and commits HEAD has that it lacks. None without origin's copy:
    /// a local branch is nothing to push to or catch up with. Nothing is fetched, so origin's copy is as of the last fetch.
    pub fn base_counts(&self, branch: &str) -> Option<(u32, u32)> {
        let remote = format!("refs/remotes/origin/{branch}");
        self.resolve_commit(&remote)?;
        let range = format!("{remote}...HEAD");
        let text = self.read_text(&["rev-list", "--count", "--left-right", "--end-of-options", &range])?;
        let mut counts = text.split_whitespace().map(str::parse::<u32>);
        Some((counts.next()?.ok()?, counts.next()?.ok()?))
    }

    fn merge_base_ref(&self, reference: &str) -> Option<String> {
        self.read_text(&["merge-base", "--end-of-options", reference, "HEAD"])
    }

    /// Full refs of local and remote branches, most recently committed first. A symbolic ref such as
    /// `origin/HEAD` only repeats a branch.
    pub fn branches(&self, limit: usize) -> Result<Vec<String>, GitError> {
        let count = format!("--count={limit}");
        let out = self.read(&["for-each-ref", "--sort=-committerdate", &count, "--format=%(refname)%00%(symref)", "refs/heads", "refs/remotes"])?;
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|line| {
                let (reference, symref) = line.split_once('\0')?;
                symref.is_empty().then(|| reference.to_owned())
            })
            .collect())
    }

    /// The newest `MAX_COMMITS` commits, and whether there are older ones.
    fn commits(&self, merge_base: Option<&str>) -> (Vec<CommitInfo>, bool) {
        let revisions = merge_base.map_or_else(|| "HEAD".to_owned(), |base| format!("{base}..HEAD"));
        let max = format!("--max-count={}", MAX_COMMITS + 1);
        // log.showSignature would otherwise write gpg's output between the records.
        let Ok(out) = self.read(&["log", "--no-show-signature", "--no-color", "--topo-order", "-z", "--format=%H%x00%s%x00%b%x00%an%x00%ct%x00%P", &max, "--end-of-options", &revisions, "--"]) else {
            return (Vec::new(), false);
        };
        let fields = nul_fields_keeping_empty(&out);
        let (records, _) = fields.as_chunks::<6>();
        let commit = |f: &[String; 6]| CommitInfo {
            id: f[0].clone(),
            subject: f[1].clone(),
            body: f[2].trim().to_owned(),
            author: f[3].clone(),
            time: f[4].parse().unwrap_or(0),
            merge: f[5].split_whitespace().count() > 1,
        };
        (records.iter().take(MAX_COMMITS).map(commit).collect(), records.len() > MAX_COMMITS)
    }

    /// The chosen ref and the merge base a branch read compares with, or why there is none. A chosen ref that
    /// no longer resolves gives way to the default branch.
    fn branch_base(&self, branch: &str, default: Option<&str>, chosen: Option<&str>) -> (Option<String>, Result<String, String>) {
        // The prefix also keeps a ref from reaching git as an option.
        if let Some(chosen) = chosen.filter(|c| c.starts_with("refs/heads/") || c.starts_with("refs/remotes/"))
            && let Some(base) = self.merge_base_ref(chosen)
        {
            return (Some(chosen.to_owned()), Ok(base));
        }
        let Some(default) = default else {
            return (None, Err("the checkout has no default branch to compare with".into()));
        };
        if default == branch {
            return (None, Err(format!("the checkout is on the default branch ({default}), so it has nothing to compare with")));
        }
        match self.merge_base(default) {
            Some(base) => (None, Ok(base)),
            None => (None, Err(format!("the branch shares no history with {default}"))),
        }
    }

    /// Reads what differs for `target`. The range goes back into `file_diffs` and `context`, so a later read
    /// compares the same two sides.
    pub fn changes(&self, target: &Target) -> Result<(Changes, DiffRange), GitError> {
        let root = self.root()?;
        let range = |options, revs, untracked| DiffRange { root: root.clone(), options, revs, untracked };
        let branch = self.read_text(&["symbolic-ref", "--short", "-q", "HEAD"]).unwrap_or_default();
        let head = self.resolve_commit("HEAD").unwrap_or_default();
        let default_branch = self.default_branch();
        let (against, merge_base) = self.branch_base(&branch, default_branch.as_deref(), target.against.as_deref());
        let head_rev = if head.is_empty() { self.empty_tree()? } else { "HEAD".to_owned() };

        let mut fallback = None;
        let (resolved, range) = match target.base {
            Base::Staged => (Target { base: Base::Staged, ..Target::default() }, range(vec!["--cached".into()], vec![head_rev], false)),
            Base::Unstaged => (Target { base: Base::Unstaged, ..Target::default() }, range(vec![], vec![], true)),
            Base::LastCommit | Base::Commit => {
                let wanted = if target.base == Base::Commit { target.commit.as_deref() } else { None };
                let id = wanted.and_then(|rev| self.resolve_commit(rev)).or_else(|| self.resolve_commit("HEAD")).ok_or_else(|| GitError::Git("the checkout has no commits".into()))?;
                let parent = format!("{id}^");
                let from = if self.resolve_commit(&parent).is_some() { parent } else { self.empty_tree()? };
                (Target { base: target.base, commit: Some(id.clone()), ..Target::default() }, range(vec![], vec![from, id], false))
            }
            Base::Turn => {
                let from = target.before.as_deref().and_then(|id| self.resolve_tree(id));
                let to = target.after.as_deref().and_then(|id| self.resolve_tree(id));
                let (Some(from), Some(to)) = (from, to) else {
                    return Err(GitError::Git("the snapshots of this turn are gone: git removes them a while after the turn".into()));
                };
                (Target { base: Base::Turn, before: Some(from.clone()), after: Some(to.clone()), ..Target::default() }, range(vec![], vec![from, to], false))
            }
            Base::Branch => match &merge_base {
                Ok(base) => (Target { base: Base::Branch, against: against.clone(), ..Target::default() }, range(vec![], vec![base.clone()], true)),
                Err(why) => {
                    fallback = Some(why.clone());
                    (Target { base: Base::Uncommitted, ..Target::default() }, range(vec![], vec![head_rev], true))
                }
            },
            Base::Uncommitted => (Target { base: Base::Uncommitted, ..Target::default() }, range(vec![], vec![head_rev], true)),
        };

        let (commits, more_commits) = self.commits(merge_base.as_ref().ok().map(String::as_str));
        let files = self.changed_files(&range)?;
        let changes = Changes {
            root: root.to_string_lossy().into_owned(),
            resolved,
            fallback,
            branch,
            default_branch: default_branch.unwrap_or_default(),
            branch_available: merge_base.is_ok(),
            head,
            commits,
            more_commits,
            files,
        };
        Ok((changes, range))
    }

    fn diff_args(&self, flags: &[&str], range: &DiffRange, paths: &[String]) -> Vec<String> {
        let mut args = vec!["diff".to_owned()];
        args.extend(DIFF_FLAGS.iter().map(|f| (*f).to_owned()));
        args.extend(flags.iter().map(|f| (*f).to_owned()));
        args.extend(range.tail());
        args.extend(paths.iter().cloned());
        args
    }

    fn changed_files(&self, range: &DiffRange) -> Result<Vec<ChangedFile>, GitError> {
        let (names, stats, cached, unstaged) = with_scratch_index(&range.root, |index| -> Result<_, GitError> {
            let cap = MAX_BATCH_BYTES;
            let names = run_git(&range.root, &self.diff_args(&["--name-status", "-z", "--find-renames"], range, &[]), Some(index), LIST_TIMEOUT, cap)?.bytes;
            let stats = run_git(&range.root, &self.diff_args(&["--numstat", "-z", "--find-renames"], range, &[]), Some(index), LIST_TIMEOUT, cap)?.bytes;
            let (mut cached, mut unstaged) = (HashSet::new(), HashSet::new());
            if range.untracked {
                let names_only = |extra: &[&str]| {
                    let mut args = strs(&["diff", "--name-only", "-z"]);
                    args.extend(extra.iter().map(|a| (*a).to_owned()));
                    run_git(&range.root, &args, Some(index), LIST_TIMEOUT, cap).map(|out| nul_fields(&out.bytes).into_iter().collect::<HashSet<String>>())
                };
                cached = names_only(&["--cached"])?;
                unstaged = names_only(&[])?;
            }
            Ok((names, stats, cached, unstaged))
        })??;

        let counts = parse_numstat(&stats);
        let mut files = parse_name_status(&names);
        for file in &mut files {
            if let Some(count) = counts.get(&file.path) {
                (file.additions, file.deletions, file.binary) = *count;
            }
            if range.untracked {
                file.staged = Some(match (cached.contains(&file.path), unstaged.contains(&file.path)) {
                    (true, true) => StageState::Partial,
                    (true, false) => StageState::All,
                    (false, _) => StageState::None,
                });
            }
        }
        if range.untracked {
            for path in nul_fields(&self.read(&["ls-files", "--others", "--exclude-standard", "--full-name", "-z"])?) {
                let (additions, binary) = count_untracked(&range.root.join(&path));
                files.push(ChangedFile { path, old_path: None, status: FileStatus::Untracked, additions, deletions: 0, binary, staged: Some(StageState::None) });
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    /// The diff of each path in `paths`, in order. A path not in `files` is `Gone`. One `git diff` covers the
    /// tracked files, because a process per file costs far more than the diff. A file that run cannot answer is
    /// read on its own, so a failure stays with the one file it belongs to.
    pub fn file_diffs(&self, range: &DiffRange, files: &[ChangedFile], paths: &[String]) -> Vec<FileDiff> {
        let listed: HashMap<&str, &ChangedFile> = files.iter().map(|f| (f.path.as_str(), f)).collect();
        let mut out: Vec<Option<FileDiff>> = vec![None; paths.len()];
        let mut to_read: Vec<(usize, &ChangedFile)> = Vec::new();
        for (i, path) in paths.iter().enumerate() {
            let state = |state| FileDiff { path: path.clone(), state, version: String::new(), hunks: Vec::new(), error: None };
            match listed.get(path.as_str()) {
                None => out[i] = Some(state(FileState::Gone)),
                Some(file) if file.binary => out[i] = Some(state(FileState::Binary)),
                // Decided from the counts so a generated file never buffers its patch.
                Some(file) if file.additions.saturating_add(file.deletions) > MAX_CHANGED_LINES => out[i] = Some(state(FileState::Truncated)),
                Some(file) => to_read.push((i, file)),
            }
        }

        let tracked: Vec<&ChangedFile> = to_read.iter().map(|(_, f)| *f).filter(|f| f.status != FileStatus::Untracked).collect();
        let sections = self.tracked_sections(range, &tracked);
        for (i, file) in to_read {
            let patch = if file.status == FileStatus::Untracked {
                untracked_patch(&range.root.join(&file.path))
            } else if let Some(section) = sections.as_ref().and_then(|s| s.get(&file_header(file))) {
                if section.len() > MAX_PATCH_BYTES { Err(NoPatch::TooLarge) } else { Ok(section.clone()) }
            } else {
                self.file_patch(range, file, false)
            };
            out[i] = Some(file_diff_of(file, patch));
        }
        out.into_iter().flatten().collect()
    }

    /// One `git diff` over `files`, split by file header. None when the run fails, so every file gets its own read,
    /// where a real failure is reported against that file.
    fn tracked_sections(&self, range: &DiffRange, files: &[&ChangedFile]) -> Option<HashMap<String, String>> {
        if files.is_empty() {
            return None;
        }
        let paths: Vec<String> = files.iter().flat_map(|f| f.old_path.iter().chain(std::iter::once(&f.path)).cloned()).collect();
        let args = self.diff_args(&["--find-renames"], range, &paths);
        let out = with_scratch_index(&range.root, |index| run_git(&range.root, &args, Some(index), self.timeout, MAX_BATCH_BYTES)).ok()?.ok()?;
        (!out.overflowed).then(|| split_patch(&String::from_utf8_lossy(&out.bytes)))
    }

    fn file_patch(&self, range: &DiffRange, file: &ChangedFile, whole_file: bool) -> Result<String, NoPatch> {
        if file.status == FileStatus::Untracked {
            return untracked_patch(&range.root.join(&file.path));
        }
        let paths: Vec<String> = file.old_path.iter().chain(std::iter::once(&file.path)).cloned().collect();
        let mut flags = vec!["--find-renames"];
        if whole_file {
            flags.insert(0, WHOLE_FILE_CONTEXT);
        }
        let args = self.diff_args(&flags, range, &paths);
        let out = with_scratch_index(&range.root, |index| run_git(&range.root, &args, Some(index), self.timeout, MAX_PATCH_BYTES)).and_then(|r| r).map_err(NoPatch::Git)?;
        if out.overflowed {
            return Err(NoPatch::TooLarge);
        }
        Ok(String::from_utf8_lossy(&out.bytes).into_owned())
    }

    /// Rows of one file with the whole file as context, those whose `new_line` (`old_line` for a deletion) is in
    /// `from..=to`. A binary, vanished or non-text file has none. `path` must be in `files`.
    pub fn context(&self, range: &DiffRange, files: &[ChangedFile], path: &str, from: u32, to: u32) -> Result<Vec<Row>, GitError> {
        let file = files.iter().find(|f| f.path == path).ok_or_else(|| GitError::Git(format!("{path} is not in the change list")))?;
        let text = match self.file_patch(range, file, true) {
            Ok(text) => text,
            Err(NoPatch::Git(e)) => return Err(e),
            Err(NoPatch::TooLarge) => return Err(GitError::Git(format!("{path} is too large to read whole"))),
            Err(NoPatch::Binary | NoPatch::Unavailable | NoPatch::Gone) => return Ok(Vec::new()),
        };
        let Some(text) = clip_patch(&text) else {
            return Err(GitError::Git(format!("{path} is too large to read whole")));
        };
        Ok(parse_patch(&text)
            .into_iter()
            .flat_map(|hunk| hunk.rows)
            .filter(|row| {
                let line = if row.kind == RowKind::Deletion { row.old_line } else { row.new_line };
                (from..=to).contains(&line)
            })
            .collect())
    }
}

/// Runs `read` with a private copy of `dir`'s index, passing the copy's path (set `GIT_INDEX_FILE` to it).
///
/// `git diff` takes `index.lock` and rewrites the index when it meets a touched file, even under
/// `--no-optional-locks`, and a lock held at that moment fails an agent's own git command.
/// `diff.autoRefreshIndex=false` stops the write but reports a touched file as modified with an empty diff.
/// A copy gives the right answer and leaves the write somewhere nothing else looks.
pub fn with_scratch_index<T>(dir: &Path, read: impl FnOnce(&Path) -> T) -> Result<T, GitError> {
    let out = run_git(dir, &strs(&["rev-parse", "--path-format=absolute", "--git-path", "index"]), None, LIST_TIMEOUT, 4096)?;
    let source = PathBuf::from(String::from_utf8_lossy(&out.bytes).trim());
    let scratch = ScratchDir::create()?;
    let index = scratch.0.join("index");
    match fs::copy(&source, &index) {
        Ok(_) => {}
        // A repository with nothing added has no index, which git reads as an empty one.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(GitError::Io(format!("cannot copy the index: {e}"))),
    }
    Ok(read(&index))
}

/// `with_scratch_index` into a copy at the fixed path `copy`, for a caller that reads the same checkout over and over: a
/// new folder for each read leaves fseventsd one more path to remember, and it never forgets one. The caller makes sure
/// no two reads share `copy` at once.
pub fn with_index_copy_at<T>(source: &Path, copy: &Path, read: impl FnOnce(&Path) -> T) -> Result<T, GitError> {
    match fs::copy(source, copy) {
        Ok(_) => {}
        // A repository with nothing added has no index, which git reads as an empty one: so must the copy.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match fs::remove_file(copy) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(GitError::Io(format!("cannot clear the index copy: {e}"))),
            _ => {}
        },
        Err(e) => return Err(GitError::Io(format!("cannot copy the index: {e}"))),
    }
    Ok(read(copy))
}

const SCRATCH_PREFIX: &str = "ktrl-git-index-";
/// A scratch folder lives for one read, under a minute of git timeouts; one this old belongs to a process that was
/// killed before it could remove it.
const SCRATCH_STALE_AFTER: Duration = Duration::from_secs(60 * 60);

/// A private folder in the temp folder, removed when dropped.
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn create() -> Result<Self, GitError> {
        static SWEPT: std::sync::Once = std::sync::Once::new();
        let parent = std::env::temp_dir();
        SWEPT.call_once(|| sweep_stale_scratch(&parent, SystemTime::now()));
        Self::create_in(&parent)
    }

    /// A killed process leaves its folder behind and pids come back, so a name of pid and counter alone collides
    /// with a dead process's folder: the random part keeps names apart, and a name that still exists is drawn again.
    fn create_in(parent: &Path) -> Result<Self, GitError> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        let mut last = None;
        for _ in 0..8 {
            let path = parent.join(format!("{SCRATCH_PREFIX}{}-{:016x}", std::process::id(), scratch_nonce()));
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
                Err(e) => return Err(GitError::Io(format!("cannot create a scratch index: {e}"))),
            }
        }
        Err(GitError::Io(format!("cannot create a scratch index: {}", last.map_or_else(String::new, |e| e.to_string()))))
    }
}

fn scratch_nonce() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(NEXT.fetch_add(1, Ordering::Relaxed));
    hasher.write_u128(SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    hasher.finish()
}

/// Removes the scratch folders in `parent` last changed `SCRATCH_STALE_AFTER` before `now`. A live read's folder is
/// younger than that, so it stays.
fn sweep_stale_scratch(parent: &Path, now: SystemTime) {
    let Ok(entries) = fs::read_dir(parent) else { return };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(SCRATCH_PREFIX) {
            continue;
        }
        let changed = entry.metadata().and_then(|m| m.modified());
        if changed.is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age >= SCRATCH_STALE_AFTER)) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `-z` output keeps empty fields here: an empty subject must not shift the records.
fn nul_fields_keeping_empty(bytes: &[u8]) -> Vec<String> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    bytes.split(|b| *b == 0).map(|f| String::from_utf8_lossy(f).into_owned()).collect()
}

/// `diff --name-status -z`: `M\0path\0`, or `R100\0old\0new\0` for a rename.
fn parse_name_status(out: &[u8]) -> Vec<ChangedFile> {
    let fields = nul_fields(out);
    let mut files = Vec::new();
    let mut i = 0;
    while i + 1 < fields.len() {
        let mut file = ChangedFile { path: fields[i + 1].clone(), old_path: None, status: FileStatus::Modified, additions: 0, deletions: 0, binary: false, staged: None };
        match fields[i].as_bytes().first() {
            Some(b'A') => file.status = FileStatus::Added,
            Some(b'D') => file.status = FileStatus::Deleted,
            Some(b'T') => file.status = FileStatus::TypeChanged,
            Some(b'R') => {
                let Some(new) = fields.get(i + 2) else { break };
                file.status = FileStatus::Renamed;
                file.old_path = Some(fields[i + 1].clone());
                file.path = new.clone();
                i += 1;
            }
            _ => {}
        }
        files.push(file);
        i += 2;
    }
    files
}

/// `diff --numstat -z`, keyed by the new path: `add\tdel\tpath\0`, or `add\tdel\t\0old\0new\0` for a rename.
/// A binary file reports `-` for both counts.
fn parse_numstat(out: &[u8]) -> HashMap<String, (u32, u32, bool)> {
    let fields = nul_fields(out);
    let mut counts = HashMap::new();
    let mut i = 0;
    while i < fields.len() {
        let parts: Vec<&str> = fields[i].splitn(3, '\t').collect();
        i += 1;
        let [added, deleted, path] = parts[..] else { continue };
        let path = if path.is_empty() {
            let Some(new) = fields.get(i + 1) else { break };
            i += 2;
            new.clone()
        } else {
            path.to_owned()
        };
        let count = if added == "-" { (0, 0, true) } else { (added.parse().unwrap_or(0), deleted.parse().unwrap_or(0), false) };
        counts.insert(path, count);
    }
    counts
}

/// Line count and binary flag of an untracked file, read without loading it whole. Anything that is not a
/// regular file counts nothing. Counting stops past the changed-line cap, so a huge file reads as truncated.
fn count_untracked(path: &Path) -> (u32, bool) {
    let Ok(meta) = fs::symlink_metadata(path) else { return (0, false) };
    if !meta.is_file() {
        return (0, false);
    }
    let Ok(mut file) = fs::File::open(path) else { return (0, false) };
    let mut chunk = [0u8; 64 << 10];
    let (mut lines, mut last, mut first_chunk) = (0u32, b'\n', true);
    while let Ok(n) = file.read(&mut chunk) {
        if n == 0 {
            break;
        }
        if first_chunk && chunk[..n.min(BINARY_SNIFF_BYTES)].contains(&0) {
            return (0, true);
        }
        first_chunk = false;
        lines = lines.saturating_add(chunk[..n].iter().filter(|b| **b == b'\n').count() as u32);
        last = chunk[n - 1];
        if lines > MAX_CHANGED_LINES {
            return (lines, false);
        }
    }
    (if last == b'\n' { lines } else { lines + 1 }, false)
}

/// Writes an untracked file's diff itself: `git diff --no-index` hangs on a FIFO and exits 1 for both a
/// success and a vanished file.
fn untracked_patch(path: &Path) -> Result<String, NoPatch> {
    let meta = fs::symlink_metadata(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => NoPatch::Gone,
        _ => NoPatch::Git(GitError::Io(e.to_string())),
    })?;
    if !meta.is_file() {
        return Err(NoPatch::Unavailable);
    }
    let file = fs::File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => NoPatch::Gone,
        _ => NoPatch::Git(GitError::Io(e.to_string())),
    })?;
    let mut content = Vec::new();
    file.take(MAX_PATCH_BYTES as u64 + 1).read_to_end(&mut content).map_err(|e| NoPatch::Git(GitError::Io(e.to_string())))?;
    if content[..content.len().min(BINARY_SNIFF_BYTES)].contains(&0) {
        return Err(NoPatch::Binary);
    }
    if content.len() > MAX_PATCH_BYTES {
        return Err(NoPatch::TooLarge);
    }
    Ok(additions_patch(&String::from_utf8_lossy(&content)))
}

/// The diff of untracked `file` from its bytes, which the caller read: a reader that must not follow links reads them its own way. The limits
/// are those of `file_diffs`.
pub fn untracked_file_diff(file: &ChangedFile, content: &[u8]) -> FileDiff {
    let patch = if content[..content.len().min(BINARY_SNIFF_BYTES)].contains(&0) {
        Err(NoPatch::Binary)
    } else if content.len() > MAX_PATCH_BYTES {
        Err(NoPatch::TooLarge)
    } else {
        Ok(additions_patch(&String::from_utf8_lossy(content)))
    };
    file_diff_of(file, patch)
}

/// The most bytes of an untracked file `untracked_file_diff` takes; read one more to tell a file past it.
pub const MAX_UNTRACKED_BYTES: usize = MAX_PATCH_BYTES;

fn additions_patch(content: &str) -> String {
    if content.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = content.strip_suffix('\n').unwrap_or(content).split('\n').collect();
    let mut patch = format!("@@ -0,0 +1,{} @@\n", lines.len());
    for line in &lines {
        patch.push('+');
        patch.push_str(line);
        patch.push('\n');
    }
    if !content.ends_with('\n') {
        patch.push_str("\\ No newline at end of file\n");
    }
    patch
}

fn file_header(file: &ChangedFile) -> String {
    format!("diff --git a/{} b/{}", file.old_path.as_deref().unwrap_or(&file.path), file.path)
}

/// Keys each file's section of a combined patch by its header line. A file that changes between a regular file
/// and a symlink has two sections under one header, so sections under one header join.
fn split_patch(patch: &str) -> HashMap<String, String> {
    const STARTS: [&str; 4] = ["diff --git ", "diff --cc ", "diff --combined ", "* Unmerged path "];
    let mut sections: HashMap<String, String> = HashMap::new();
    let mut current: Option<String> = None;
    for line in patch.split_inclusive('\n') {
        if STARTS.iter().any(|s| line.starts_with(s)) {
            current = Some(line.trim_end_matches('\n').to_owned());
        }
        if let Some(header) = &current {
            sections.entry(header.clone()).or_default().push_str(line);
        }
    }
    sections
}

/// Caps the lines and their length. None when the patch has too many lines.
fn clip_patch(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.len() > MAX_PATCH_LINES {
        return None;
    }
    let clipped: Vec<&str> = lines
        .into_iter()
        .map(|line| {
            let mut end = line.len().min(MAX_LINE_BYTES);
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            &line[..end]
        })
        .collect();
    Some(clipped.join("\n"))
}

fn file_diff_of(file: &ChangedFile, patch: Result<String, NoPatch>) -> FileDiff {
    let diff = |state, version: String, hunks, error| FileDiff { path: file.path.clone(), state, version, hunks, error };
    match patch {
        Ok(text) => {
            // The list can be seconds old. A tracked file with no diff has gone back to matching its base.
            // An empty untracked file and a pure rename are still changes.
            if text.is_empty() && file.status != FileStatus::Untracked && file.status != FileStatus::Renamed {
                return diff(FileState::Gone, String::new(), Vec::new(), None);
            }
            if !text.contains("\n@@ ") && !text.starts_with("@@ ") && (text.contains("\nBinary files ") || text.starts_with("Binary files ") || text.contains("GIT binary patch")) {
                return diff(FileState::Binary, String::new(), Vec::new(), None);
            }
            match clip_patch(&text) {
                None => diff(FileState::Truncated, String::new(), Vec::new(), None),
                Some(clipped) => {
                    let version = Sha256::digest(clipped.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
                    diff(FileState::Text, version, parse_patch(&clipped), None)
                }
            }
        }
        Err(NoPatch::Binary) => diff(FileState::Binary, String::new(), Vec::new(), None),
        Err(NoPatch::TooLarge) => diff(FileState::Truncated, String::new(), Vec::new(), None),
        Err(NoPatch::Unavailable) => diff(FileState::Unavailable, String::new(), Vec::new(), None),
        Err(NoPatch::Gone) => diff(FileState::Gone, String::new(), Vec::new(), None),
        Err(NoPatch::Git(e)) => diff(FileState::Error, String::new(), Vec::new(), Some(e.to_string())),
    }
}

#[cfg(test)]
mod scratch_tests {
    use super::*;

    #[test]
    fn a_dead_processs_leftover_folder_with_this_pid_does_not_fail_a_read() {
        let parent = tempfile::tempdir().unwrap();
        for n in 0..64 {
            fs::create_dir(parent.path().join(format!("{SCRATCH_PREFIX}{}-{n}", std::process::id()))).unwrap();
        }
        let scratch = ScratchDir::create_in(parent.path()).expect("a folder left by the pid's last owner is no obstacle");
        assert!(scratch.0.is_dir());
    }

    #[test]
    fn reads_at_once_never_share_a_folder_and_each_removes_its_own() {
        let parent = tempfile::tempdir().unwrap();
        let held: Vec<ScratchDir> = std::thread::scope(|s| {
            let readers: Vec<_> = (0..16).map(|_| s.spawn(|| ScratchDir::create_in(parent.path()).unwrap())).collect();
            readers.into_iter().map(|r| r.join().unwrap()).collect()
        });
        let paths: HashSet<PathBuf> = held.iter().map(|s| s.0.clone()).collect();
        assert_eq!(paths.len(), held.len());
        drop(held);
        assert!(paths.iter().all(|p| !p.exists()));
    }

    #[test]
    fn a_sweep_removes_only_old_scratch_folders() {
        let parent = tempfile::tempdir().unwrap();
        let old = parent.path().join(format!("{SCRATCH_PREFIX}1-0"));
        let other = parent.path().join("someone-elses-folder");
        fs::create_dir_all(old.join("nested")).unwrap();
        fs::create_dir(&other).unwrap();

        sweep_stale_scratch(parent.path(), SystemTime::now());
        assert!(old.exists(), "a folder younger than an hour may be a live read's");

        sweep_stale_scratch(parent.path(), SystemTime::now() + SCRATCH_STALE_AFTER);
        assert!(!old.exists(), "an hour on, it is a dead process's");
        assert!(other.exists(), "nothing else in the temp folder is touched");
    }
}
