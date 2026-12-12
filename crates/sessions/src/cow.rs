//! Copy-on-write checkouts (APFS `clonefile(2)`), a per-repository choice that is off by default. A new
//! session's files come from a cache checkout that sits on the commit the session starts from, so a large repository is
//! ready in seconds instead of after a clone or a checkout that writes every file.
//!
//! Two kinds, each with its own toggle. A full clone copies a whole cached clone, `.git` included: the copy has
//! no alternates and shares no file with the cache that a later write could change, since APFS gives a written block
//! its own copy. A worktree is added with `--no-checkout` off the shared clone (`worktree`) and gets its files
//! and index from a cached worktree of that clone.
//!
//! A copy has new inodes and ctimes, so git would hash every file again before it trusts the index: 4.4 s for the
//! 32,119 files of kubernetes, more than the copy saves. `adopt_index_stat` writes the copy's stat data into the index
//! for each entry whose size and mtime still match the cache's, as git's own refresh does after it hashes a file.
//!
//! Only the daemon writes a cache, under `worktree::lock`, and no copy runs while it does.

use std::path::{Path, PathBuf};

use crate::SessionError;
use crate::git::{GitRunner, default_branch, git, origin, refresh_index};
use crate::worktree::remote_dir;

/// Why a copy-on-write checkout cannot be made on this machine, for the run's log.
pub const UNSUPPORTED_OS: &str = "copy-on-write checkouts need macOS with APFS";

/// Whether this build can clone files at all. A volume that is not APFS still refuses at copy time.
pub const fn supported() -> bool {
    cfg!(target_os = "macos")
}

/// The cached clone that full-clone copies of `remote` come from: `.cow/clone/<host>/<path>`.
pub fn clone_cache_dir(repos: &Path, remote: &str) -> PathBuf {
    remote_dir(&repos.join(".cow").join("clone"), remote)
}

/// The cached worktree of the shared clone that worktree copies come from: `.cow/worktree/<host>/<path>`.
pub fn worktree_cache_dir(repos: &Path, remote: &str) -> PathBuf {
    remote_dir(&repos.join(".cow").join("worktree"), remote)
}

#[derive(Debug)]
pub enum CopyError {
    /// The machine or its volume cannot clone files; the caller makes the checkout the plain way.
    Unsupported(String),
    Failed(SessionError),
}

impl From<SessionError> for CopyError {
    fn from(e: SessionError) -> Self {
        CopyError::Failed(e)
    }
}

/// Makes the cached clone of `remote`, or fetches it, and puts it clean on origin's default branch. Answers that branch.
/// A failed first clone leaves nothing behind; a failed fetch after a new spelling of the remote restores the old one.
pub fn ensure_clone_cache(runner: &dyn GitRunner, cache: &Path, remote: &str) -> Result<String, SessionError> {
    let cache_arg = cache.to_string_lossy();
    if cache.join(".git").is_dir() {
        let old = origin(runner, cache).unwrap_or_default();
        let rewritten = old != remote;
        if rewritten {
            git(runner, Some(cache), &["remote", "set-url", "origin", remote])?;
        }
        if let Err(e) = git(runner, Some(cache), &["fetch", "--prune", "origin"]) {
            if rewritten && !old.is_empty() {
                let _ = git(runner, Some(cache), &["remote", "set-url", "origin", &old]);
            }
            return Err(e);
        }
    } else {
        if cache.exists() {
            std::fs::remove_dir_all(cache).map_err(|e| SessionError::Git(format!("cannot remove the broken cache {}: {e}", cache.display())))?;
        }
        if let Some(parent) = cache.parent() {
            std::fs::create_dir_all(parent).map_err(|e| SessionError::Git(format!("cannot create {}: {e}", parent.display())))?;
        }
        if let Err(e) = git(runner, None, &["clone", "--", remote, &cache_arg]) {
            let _ = std::fs::remove_dir_all(cache);
            return Err(e);
        }
    }
    let _ = git(runner, Some(cache), &["remote", "set-head", "origin", "--auto"]);
    let default = default_branch(runner, cache);
    git(runner, Some(cache), &["checkout", "-q", "-f", "-B", &default, &format!("origin/{default}")])?;
    clean(runner, cache)?;
    Ok(default)
}

/// Puts the cached worktree of the shared clone at `base` clean on `start` (`origin/<branch>`), detached so it holds
/// no branch a session might want. The shared clone must be fetched already.
pub fn ensure_worktree_cache(runner: &dyn GitRunner, base: &Path, cache: &Path, start: &str) -> Result<(), SessionError> {
    git(runner, Some(base), &["worktree", "prune"])?;
    if cache.join(".git").is_file() {
        git(runner, Some(cache), &["checkout", "-q", "-f", "--detach", start])?;
    } else {
        if cache.exists() {
            std::fs::remove_dir_all(cache).map_err(|e| SessionError::Git(format!("cannot remove the broken cache {}: {e}", cache.display())))?;
            git(runner, Some(base), &["worktree", "prune"])?;
        }
        if let Some(parent) = cache.parent() {
            std::fs::create_dir_all(parent).map_err(|e| SessionError::Git(format!("cannot create {}: {e}", parent.display())))?;
        }
        git(runner, Some(base), &["worktree", "add", "-q", "--detach", &cache.to_string_lossy(), start])?;
    }
    clean(runner, cache)
}

/// No untracked or ignored file reaches a copy, and the index matches the files, so a copy starts with a clean status.
fn clean(runner: &dyn GitRunner, cache: &Path) -> Result<(), SessionError> {
    git(runner, Some(cache), &["clean", "-q", "-ffdx"])?;
    // Not git::refresh_index: it waits for the next second, and the few entries git marks racily clean here only cost
    // the copy a hash each.
    let _ = git(runner, Some(cache), &["update-index", "-q", "--refresh"]);
    Ok(())
}

/// Copies the whole cached clone to `dest`, which must not exist, and adopts its index. Answers how many index entries
/// were adopted. A failed copy leaves no `dest`.
pub fn copy_clone(runner: &dyn GitRunner, cache: &Path, dest: &Path) -> Result<usize, CopyError> {
    if dest.exists() {
        return Err(CopyError::Failed(SessionError::Git(format!("{} is in the way", dest.display()))));
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| SessionError::Git(format!("cannot create {}: {e}", parent.display())))?;
    }
    if let Err(e) = clonefile(cache, dest) {
        let _ = std::fs::remove_dir_all(dest);
        return Err(e);
    }
    let adopted = adopt_or_zero(dest, &dest.join(".git").join("index"));
    refresh_index(runner, dest);
    Ok(adopted)
}

/// Adds a worktree at `dest` on `branch` without checking out files, then copies the cached worktree's files and index
/// into it. `existing`: `branch` is origin's own and tracks `start`; otherwise it is new, from `start`. When the files
/// cannot be cloned the worktree is checked out the plain way and the error says why, so the caller only logs it.
pub fn add_worktree_copy(runner: &dyn GitRunner, base: &Path, cache: &Path, dest: &Path, branch: &str, start: &str, existing: bool) -> Result<usize, CopyError> {
    let dest_arg = dest.to_string_lossy();
    git(runner, Some(base), &["worktree", "prune"])?;
    let add: Vec<&str> = if existing {
        vec!["worktree", "add", "-q", "--no-checkout", "--track", "-B", branch, &dest_arg, start]
    } else {
        vec!["worktree", "add", "-q", "--no-checkout", "-b", branch, &dest_arg, start]
    };
    git(runner, Some(base), &add)?;
    let copied = copy_files(runner, cache, dest);
    if let Err(CopyError::Unsupported(_)) = &copied {
        git(runner, Some(dest), &["reset", "-q", "--hard"])?;
    }
    refresh_index(runner, dest);
    copied
}

fn copy_files(runner: &dyn GitRunner, cache: &Path, dest: &Path) -> Result<usize, CopyError> {
    let entries = std::fs::read_dir(cache).map_err(|e| SessionError::Git(format!("cannot read {}: {e}", cache.display())))?;
    for entry in entries {
        let name = entry.map_err(|e| SessionError::Git(format!("cannot read {}: {e}", cache.display())))?.file_name();
        if name != ".git" {
            clonefile(&cache.join(&name), &dest.join(&name))?;
        }
    }
    let from = git_path(runner, cache, "index")?;
    let to = git_path(runner, dest, "index")?;
    std::fs::copy(&from, &to).map_err(|e| SessionError::Git(format!("cannot copy {} to {}: {e}", from.display(), to.display())))?;
    Ok(adopt_or_zero(dest, &to))
}

/// A file of a checkout's git folder; a worktree keeps its own index under the shared clone.
fn git_path(runner: &dyn GitRunner, checkout: &Path, name: &str) -> Result<PathBuf, SessionError> {
    let path = PathBuf::from(git(runner, Some(checkout), &["rev-parse", "--git-path", name])?);
    Ok(if path.is_absolute() { path } else { checkout.join(path) })
}

/// An index this code cannot rewrite still works: git hashes the files once on the next refresh.
fn adopt_or_zero(root: &Path, index: &Path) -> usize {
    adopt_index_stat(root, index).unwrap_or(0)
}

#[cfg(target_os = "macos")]
fn clonefile(from: &Path, to: &Path) -> Result<(), CopyError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    // Without it a symlink at the top is followed and its target copied in its place (kubernetes' Makefile).
    const CLONE_NOFOLLOW: u32 = 0x0001;
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| CopyError::Failed(SessionError::Git(format!("{} has a NUL in its name", p.display()))));
    let (src, dst) = (c(from)?, c(to)?);
    // SAFETY: both are valid NUL-terminated paths that outlive the call.
    if unsafe { libc::clonefile(src.as_ptr(), dst.as_ptr(), CLONE_NOFOLLOW) } == 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    match e.raw_os_error() {
        Some(libc::ENOTSUP | libc::EXDEV) => Err(CopyError::Unsupported(format!("{} cannot be cloned to {}: {e}; both must be on one APFS volume", from.display(), to.display()))),
        _ => Err(CopyError::Failed(SessionError::Git(format!("cannot clone {} to {}: {e}", from.display(), to.display())))),
    }
}

#[cfg(not(target_os = "macos"))]
fn clonefile(_: &Path, _: &Path) -> Result<(), CopyError> {
    Err(CopyError::Unsupported(UNSUPPORTED_OS.to_owned()))
}

const SHA1_LEN: usize = 20;

/// Writes the files' stat data (ctime, device, inode, owner) into the index at `index` for every entry whose file under
/// `root` still has the entry's size and mtime, and answers how many it changed. That is what `git update-index --refresh`
/// stores after it hashes a file and finds it unchanged; a copy keeps each file's bytes and mtime, so the hash is
/// known. An entry whose file differs is left alone and git hashes it as usual.
///
/// Reads index versions 2 to 4 (4 is what `feature.manyFiles` writes) and keeps an index written without a checksum
/// (`index.skipHash`) without one. Refuses, changing nothing, a split index, an index whose checksum is not SHA-1 (a
/// SHA-256 repository), or one that does not check out.
#[cfg(unix)]
pub fn adopt_index_stat(root: &Path, index: &Path) -> Result<usize, String> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    use sha1::{Digest, Sha1};

    let mut data = std::fs::read(index).map_err(|e| format!("cannot read {}: {e}", index.display()))?;
    if data.len() < 12 + SHA1_LEN || &data[..4] != b"DIRC" {
        return Err("not a git index".into());
    }
    let body = data.len() - SHA1_LEN;
    let skip_hash = data[body..].iter().all(|b| *b == 0);
    if !skip_hash && Sha1::digest(&data[..body]).as_slice() != &data[body..] {
        return Err("the index checksum is not SHA-1".into());
    }
    let version = be32(&data, 4);
    if !matches!(version, 2..=4) {
        return Err(format!("index version {version}"));
    }
    let count = be32(&data, 8);
    let mut pos = 12;
    let mut adopted = 0;
    let mut path: Vec<u8> = Vec::new();
    for _ in 0..count {
        if pos + 62 > body {
            return Err("the index ends inside an entry".into());
        }
        let flags = u16::from_be_bytes([data[pos + 60], data[pos + 61]]);
        let extended = flags & 0x4000 != 0;
        let header = if extended { 64 } else { 62 };
        let mut name_start = pos + header;
        if version == 4 {
            // The path is the previous one less `strip` bytes from its end, then this entry's suffix.
            let (strip, read) = varint(&data[name_start.min(body)..body]).ok_or("a bad path prefix in the index")?;
            path.truncate(path.len().checked_sub(strip).ok_or("a bad path prefix in the index")?);
            name_start += read;
        } else {
            path.clear();
        }
        let name_end = data[name_start.min(body)..body].iter().position(|b| *b == 0).map(|n| name_start + n).ok_or("an index path has no end")?;
        path.extend_from_slice(&data[name_start..name_end]);
        let next = if version == 4 { name_end + 1 } else { pos + ((header + (name_end - name_start) + 8) & !7) };
        // skip-worktree and intent-to-add entries have no file that matches them.
        let skipped = extended && u16::from_be_bytes([data[pos + 62], data[pos + 63]]) & 0x6000 != 0;
        let gitlink = be32(&data, pos + 24) & 0o170000 == 0o160000;
        if !skipped
            && !gitlink
            && let Ok(meta) = std::fs::symlink_metadata(root.join(std::ffi::OsStr::from_bytes(&path)))
        {
            let (mtime, mtime_ns, size) = (be32(&data, pos + 8), be32(&data, pos + 12), be32(&data, pos + 36));
            // A git built without nanosecond times stores 0 there.
            let same = meta.size() as u32 == size && meta.mtime() as u32 == mtime && (mtime_ns == 0 || meta.mtime_nsec() as u32 == mtime_ns);
            if same {
                put32(&mut data, pos, meta.ctime() as u32);
                put32(&mut data, pos + 4, if mtime_ns == 0 { 0 } else { meta.ctime_nsec() as u32 });
                put32(&mut data, pos + 16, meta.dev() as u32);
                put32(&mut data, pos + 20, meta.ino() as u32);
                put32(&mut data, pos + 28, meta.uid());
                put32(&mut data, pos + 32, meta.gid());
                adopted += 1;
            }
        }
        pos = next;
    }
    while pos + 8 <= body {
        if &data[pos..pos + 4] == b"link" {
            return Err("a split index".into());
        }
        pos += 8 + be32(&data, pos + 4) as usize;
    }
    if !skip_hash {
        let sum = Sha1::digest(&data[..body]);
        data[body..].copy_from_slice(&sum);
    }
    // git's own lock: a git process that holds it is mid-write, and this one waits for nobody.
    let lock = index.with_extension("lock");
    std::fs::OpenOptions::new().write(true).create_new(true).open(&lock).and_then(|mut f| std::io::Write::write_all(&mut f, &data)).and_then(|()| std::fs::rename(&lock, index)).map_err(|e| {
        let _ = std::fs::remove_file(&lock);
        format!("cannot write {}: {e}", index.display())
    })?;
    Ok(adopted)
}

/// git's offset varint (`decode_varint`): the value and how many bytes it took.
#[cfg(unix)]
fn varint(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut iter = bytes.iter().enumerate();
    let (_, first) = iter.next()?;
    let mut value = usize::from(first & 0x7f);
    let mut more = first & 0x80 != 0;
    let mut read = 1;
    while more {
        let (i, byte) = iter.next()?;
        value = (value + 1).checked_shl(7)? | usize::from(byte & 0x7f);
        more = byte & 0x80 != 0;
        read = i + 1;
    }
    Some((value, read))
}

#[cfg(not(unix))]
pub fn adopt_index_stat(_: &Path, _: &Path) -> Result<usize, String> {
    Err("no stat data to adopt on this platform".into())
}

fn be32(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

#[cfg(unix)]
fn put32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{SYSTEM, branch};

    use test_support::git as run;

    /// A bare origin whose `main` holds README.md and src/lib.rs.
    fn origin_repo(root: &Path) -> String {
        let seed = root.join("seed");
        std::fs::create_dir_all(seed.join("src")).unwrap();
        test_support::repo_with_commit(&seed);
        std::fs::write(seed.join("README.md"), "hello\n").unwrap();
        std::fs::write(seed.join("src/lib.rs"), "fn a() {}\n").unwrap();
        run(&seed, &["add", "."]);
        run(&seed, &["commit", "-qm", "files"]);
        let bare = root.join("origin.git");
        run(root, &["clone", "-q", "--bare", &seed.to_string_lossy(), &bare.to_string_lossy()]);
        bare.to_string_lossy().into_owned()
    }

    fn status(path: &Path) -> String {
        run(path, &["status", "--porcelain"])
    }

    /// cp -p keeps each file's bytes and mtime, as clonefile does, and gives it a new inode and ctime.
    #[cfg(unix)]
    fn copy_keeping_mtimes(from: &Path, to: &Path) {
        let ok = std::process::Command::new("cp").args(["-Rp"]).arg(from).arg(to).status().unwrap().success();
        assert!(ok);
    }

    /// Each index entry's path and inode, as git reads them.
    fn index_inodes(checkout: &Path) -> Vec<(String, u32)> {
        let listed = run(checkout, &["ls-files", "--debug"]);
        let mut out = Vec::new();
        for line in listed.lines() {
            match line.trim().strip_prefix("dev: ") {
                Some(stat) => {
                    let ino = stat.split_once("ino: ").map(|(_, ino)| ino.trim().parse::<u32>().unwrap()).unwrap();
                    out.last_mut().map(|(_, slot): &mut (String, u32)| *slot = ino);
                }
                None if !line.starts_with(' ') && !line.starts_with('\t') => out.push((line.to_owned(), 0)),
                None => {}
            }
        }
        out
    }

    #[cfg(unix)]
    #[test]
    fn a_copied_index_takes_the_copies_stat_data_where_size_and_mtime_match() {
        use std::os::unix::fs::MetadataExt;
        // 2 is git's default; 4 with no checksum is what feature.manyFiles writes.
        for (version, skip_hash) in [("2", "false"), ("3", "false"), ("4", "true")] {
            let root = tempfile::tempdir().unwrap();
            let first = root.path().join("first");
            run(root.path(), &["clone", "-q", &origin_repo(root.path()), &first.to_string_lossy()]);
            run(&first, &["-c", &format!("index.skipHash={skip_hash}"), "update-index", "--index-version", version]);
            let copy = root.path().join("copy");
            copy_keeping_mtimes(&first, &copy);
            std::fs::write(copy.join("src/lib.rs"), "fn changed() {}\n").unwrap();

            let entries = index_inodes(&copy).len();
            assert_eq!(adopt_index_stat(&copy, &copy.join(".git/index")).unwrap(), entries - 1, "version {version}: the changed file is left to git");
            for (path, ino) in index_inodes(&copy) {
                let on_disk = std::fs::symlink_metadata(copy.join(&path)).unwrap().ino() as u32;
                assert_eq!(ino == on_disk, path != "src/lib.rs", "version {version}: {path}");
            }
            assert_eq!(status(&copy), " M src/lib.rs\n", "version {version}: git still reads the index and sees the change");
            assert_eq!(status(&first), "", "the cache is untouched");
        }
    }

    #[test]
    fn an_index_it_cannot_read_is_refused_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let index = dir.path().join("index");
        std::fs::write(&index, b"DIRC\0\0\0\x04\0\0\0\0garbage-that-is-not-a-checksum").unwrap();
        assert!(adopt_index_stat(dir.path(), &index).is_err());
        assert_eq!(std::fs::read(&index).unwrap(), b"DIRC\0\0\0\x04\0\0\0\0garbage-that-is-not-a-checksum");
    }

    #[test]
    fn the_caches_live_under_the_remotes_host_and_path() {
        let repos = Path::new("/r");
        assert_eq!(clone_cache_dir(repos, "git@github.com:acme/app.git"), Path::new("/r/.cow/clone/github.com/acme/app"));
        assert_eq!(worktree_cache_dir(repos, "https://github.com/acme/app"), Path::new("/r/.cow/worktree/github.com/acme/app"));
    }

    #[test]
    fn the_clone_cache_is_clean_on_the_default_branch_after_every_refresh() {
        let root = tempfile::tempdir().unwrap();
        let remote = origin_repo(root.path());
        let cache = root.path().join("cache");
        assert_eq!(ensure_clone_cache(&SYSTEM, &cache, &remote).unwrap(), "main");
        std::fs::write(cache.join("stray.txt"), "x").unwrap();
        std::fs::write(cache.join("README.md"), "edited").unwrap();
        run(&cache, &["checkout", "-qb", "elsewhere"]);
        assert_eq!(ensure_clone_cache(&SYSTEM, &cache, &remote).unwrap(), "main");
        assert_eq!((branch(&cache).as_deref(), status(&cache).as_str()), (Some("main"), ""));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_full_clone_copy_is_a_clean_clone_of_the_remote_with_its_symlinks_kept() {
        let root = tempfile::tempdir().unwrap();
        let remote = origin_repo(root.path());
        let cache = root.path().join("cache");
        ensure_clone_cache(&SYSTEM, &cache, &remote).unwrap();
        std::os::unix::fs::symlink("README.md", cache.join("link")).unwrap();
        run(&cache, &["add", "link"]);
        run(&cache, &["commit", "-qm", "link"]);
        let dest = root.path().join("repos/app-cow-abc123");
        assert!(copy_clone(&SYSTEM, &cache, &dest).unwrap() > 0);
        assert!(std::fs::symlink_metadata(dest.join("link")).unwrap().file_type().is_symlink());
        assert_eq!(status(&dest), "");
        assert_eq!(origin(&SYSTEM, &dest).as_deref(), Some(remote.as_str()));
        assert!(copy_clone(&SYSTEM, &cache, &dest).is_err(), "an existing folder is never copied over");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_worktree_copy_is_on_its_branch_with_the_caches_files_and_a_clean_status() {
        let root = tempfile::tempdir().unwrap();
        let remote = origin_repo(root.path());
        let base = root.path().join(".base");
        let default = crate::worktree::ensure_base(&SYSTEM, &base, &remote).unwrap();
        let cache = root.path().join("cache");
        let start = format!("origin/{default}");
        ensure_worktree_cache(&SYSTEM, &base, &cache, &start).unwrap();
        std::fs::write(cache.join("ignored-build-output"), "x").unwrap();
        ensure_worktree_cache(&SYSTEM, &base, &cache, &start).unwrap();
        let dest = root.path().join("app-wt-abc123");
        assert!(add_worktree_copy(&SYSTEM, &base, &cache, &dest, "me/task", &start, false).unwrap() > 0);
        assert_eq!(branch(&dest).as_deref(), Some("me/task"));
        assert_eq!(status(&dest), "");
        assert!(dest.join("README.md").is_file());
        assert!(!dest.join("ignored-build-output").exists(), "the cache is cleaned before it is copied");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn elsewhere_a_worktree_copy_falls_back_to_a_plain_checkout_and_says_why() {
        let root = tempfile::tempdir().unwrap();
        let remote = origin_repo(root.path());
        let base = root.path().join(".base");
        let default = crate::worktree::ensure_base(&SYSTEM, &base, &remote).unwrap();
        let cache = root.path().join("cache");
        let start = format!("origin/{default}");
        ensure_worktree_cache(&SYSTEM, &base, &cache, &start).unwrap();
        let dest = root.path().join("app-wt-abc123");
        assert!(matches!(add_worktree_copy(&SYSTEM, &base, &cache, &dest, "me/task", &start, false), Err(CopyError::Unsupported(_))));
        assert_eq!((branch(&dest).as_deref(), status(&dest).as_str()), (Some("me/task"), ""));
        assert!(dest.join("README.md").is_file());
        assert!(matches!(copy_clone(&SYSTEM, &cache, &root.path().join("copy")), Err(CopyError::Unsupported(_))));
    }

    /// Times each way to a ready checkout, through the same calls a create makes (index refresh included). By hand only:
    /// KTRLR_COW_BENCH_REMOTE=<remote> KTRLR_COW_BENCH_DIR=<empty scratch folder> mise run cargo test -p ktrlr-sessions
    /// cow_bench -- --ignored --nocapture
    #[test]
    #[ignore = "a benchmark against a real remote, run by hand"]
    fn cow_bench() {
        use std::time::Instant;
        let (Ok(remote), Ok(dir)) = (std::env::var("KTRLR_COW_BENCH_REMOTE"), std::env::var("KTRLR_COW_BENCH_DIR")) else {
            panic!("set KTRLR_COW_BENCH_REMOTE and KTRLR_COW_BENCH_DIR");
        };
        let repos = PathBuf::from(dir);
        let timed = |what: &str, work: &mut dyn FnMut()| {
            let started = Instant::now();
            work();
            println!("{what}: {:.2}s", started.elapsed().as_secs_f64());
        };
        let status_time = |path: &Path| {
            let started = Instant::now();
            assert_eq!(SYSTEM.run(Some(path), &["--no-optional-locks", "status", "--porcelain"]).unwrap(), "", "{}", path.display());
            format!("{:.2}s", started.elapsed().as_secs_f64())
        };
        let full = repos.join("plain-full");
        timed("full clone", &mut || crate::git::clone(&SYSTEM, &remote, &full).unwrap());
        println!("  then status: {}", status_time(&full));

        let cache = clone_cache_dir(&repos, &remote);
        timed("full copy, first (makes the cache)", &mut || {
            ensure_clone_cache(&SYSTEM, &cache, &remote).unwrap();
            copy_clone(&SYSTEM, &cache, &repos.join("cow-full-1")).unwrap();
        });
        let mut adopted = 0;
        timed("full copy, cache warm (fetch + copy)", &mut || {
            ensure_clone_cache(&SYSTEM, &cache, &remote).unwrap();
            adopted = copy_clone(&SYSTEM, &cache, &repos.join("cow-full-2")).unwrap();
        });
        println!("  adopted {adopted} index entries; then status: {}", status_time(&repos.join("cow-full-2")));

        let base = crate::worktree::base_dir(&repos, &remote);
        let default = crate::worktree::ensure_base(&SYSTEM, &base, &remote).unwrap();
        timed("worktree, shared clone warm (fetch + add)", &mut || {
            crate::worktree::ensure_base(&SYSTEM, &base, &remote).unwrap();
            crate::worktree::add(&SYSTEM, &base, &repos.join("plain-wt"), "bench/plain", &default).unwrap();
        });
        println!("  then status: {}", status_time(&repos.join("plain-wt")));
        let wt_cache = worktree_cache_dir(&repos, &remote);
        let start = format!("origin/{default}");
        timed("worktree copy, first (makes the cache)", &mut || {
            crate::worktree::ensure_base(&SYSTEM, &base, &remote).unwrap();
            ensure_worktree_cache(&SYSTEM, &base, &wt_cache, &start).unwrap();
            add_worktree_copy(&SYSTEM, &base, &wt_cache, &repos.join("cow-wt-1"), "bench/cow1", &start, false).unwrap();
        });
        timed("worktree copy, cache warm (fetch + copy)", &mut || {
            crate::worktree::ensure_base(&SYSTEM, &base, &remote).unwrap();
            ensure_worktree_cache(&SYSTEM, &base, &wt_cache, &start).unwrap();
            adopted = add_worktree_copy(&SYSTEM, &base, &wt_cache, &repos.join("cow-wt-2"), "bench/cow2", &start, false).unwrap();
        });
        println!("  adopted {adopted} index entries; then status: {}", status_time(&repos.join("cow-wt-2")));
    }
}
