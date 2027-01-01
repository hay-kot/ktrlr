//! The worktree clone strategy, after Hive's (`.hive/hive-answers/worktree-clone-strategy.md`):
//! one shared clone per repository, and a worktree on a new branch per session.
//!
//! Two changes from Hive. The shared clone keeps origin's branches as
//! `refs/remotes/origin/*`, so a worktree answers the same git questions as a
//! full clone. And `git worktree prune` runs before every add and remove, so a
//! worktree folder deleted by hand does not block its branch.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::SessionError;
use crate::git::{GitRunner, default_branch, git, origin, refresh_index};
use crate::remote;

/// The shared clone of `remote` under `repos`: `.base/<host>/<path>`.
pub fn base_dir(repos: &Path, remote: &str) -> PathBuf {
    remote_dir(&repos.join(".base"), remote)
}

/// `root/<host>/<path>` of `remote`, with nothing that could leave `root`.
pub(crate) fn remote_dir(root: &Path, remote: &str) -> PathBuf {
    let identity = remote::identity(remote);
    let safe: String = identity.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.') { c } else { '_' }).collect();
    let parts = safe.split('/').filter(|p| !p.is_empty() && *p != "." && *p != "..");
    parts.fold(root.to_path_buf(), |dir, part| dir.join(part))
}

/// One lock per shared clone. Fetches and worktree changes on one clone run
/// one at a time; the daemon is the only process that touches these clones.
pub fn lock(base: &Path) -> Arc<Mutex<()>> {
    static LOCKS: Mutex<Option<HashMap<PathBuf, Arc<Mutex<()>>>>> = Mutex::new(None);
    let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    locks.get_or_insert_with(HashMap::new).entry(base.to_path_buf()).or_default().clone()
}

/// Makes the shared clone, or points it at `remote` and fetches. Answers the
/// default branch. A failed first clone leaves nothing behind; a failed fetch
/// after a new spelling of the remote restores the old one, so the worktrees
/// that work keep working.
pub fn ensure_base(runner: &dyn GitRunner, base: &Path, remote: &str) -> Result<String, SessionError> {
    if !base.join("HEAD").is_file() {
        if let Some(parent) = base.parent() {
            std::fs::create_dir_all(parent).map_err(|e| SessionError::Git(format!("cannot create {}: {e}", parent.display())))?;
        }
        let made = git(runner, None, &["clone", "--bare", "--", remote, &base.to_string_lossy()])
            .and_then(|_| git(runner, Some(base), &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]))
            .and_then(|_| git(runner, Some(base), &["fetch", "--prune", "origin"]))
            .and_then(|_| git(runner, Some(base), &["remote", "set-head", "origin", "--auto"]));
        if let Err(e) = made {
            let _ = std::fs::remove_dir_all(base);
            return Err(e);
        }
        return Ok(default_branch(runner, base));
    }
    let old = origin(runner, base).unwrap_or_default();
    let rewritten = old != remote;
    if rewritten {
        git(runner, Some(base), &["remote", "set-url", "origin", remote])?;
    }
    if let Err(e) = git(runner, Some(base), &["fetch", "--prune", "origin"]) {
        if rewritten && !old.is_empty() {
            let _ = git(runner, Some(base), &["remote", "set-url", "origin", &old]);
        }
        return Err(e);
    }
    let _ = git(runner, Some(base), &["remote", "set-head", "origin", "--auto"]);
    Ok(default_branch(runner, base))
}

/// Adds a worktree at `path` on the new branch `branch`, from origin's `start`.
pub fn add(runner: &dyn GitRunner, base: &Path, path: &Path, branch: &str, start: &str) -> Result<(), SessionError> {
    git(runner, Some(base), &["worktree", "prune"])?;
    git(runner, Some(base), &["worktree", "add", "-b", branch, &path.to_string_lossy(), &format!("origin/{start}")])?;
    refresh_index(runner, path);
    Ok(())
}

/// Adds a worktree at `path` on the remote's own `branch`, tracking `origin/<branch>`. -B because the bare
/// shared clone copied the remote's branches as its own heads, so a local `branch` usually exists already.
pub fn add_existing(runner: &dyn GitRunner, base: &Path, path: &Path, branch: &str) -> Result<(), SessionError> {
    git(runner, Some(base), &["worktree", "prune"])?;
    git(runner, Some(base), &["worktree", "add", "--track", "-B", branch, &path.to_string_lossy(), &format!("origin/{branch}")])?;
    refresh_index(runner, path);
    Ok(())
}

/// Removes the worktree at `path` and deletes `branch`, unpushed commits
/// included. A folder already gone still has its branch deleted.
pub fn remove(runner: &dyn GitRunner, base: &Path, path: &Path, branch: Option<&str>) -> Result<(), SessionError> {
    git(runner, Some(base), &["worktree", "prune"])?;
    if path.exists() {
        // git refuses a worktree it no longer knows (its metadata lost some other
        // way than a deleted folder); the folder is still ours to delete.
        if git(runner, Some(base), &["worktree", "remove", "--force", &path.to_string_lossy()]).is_err() {
            remove_folder(path).map_err(|e| SessionError::Git(format!("cannot remove {}: {e}", path.display())))?;
            git(runner, Some(base), &["worktree", "prune"])?;
        }
    }
    if let Some(branch) = branch
        && git(runner, Some(base), &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok()
    {
        git(runner, Some(base), &["branch", "-D", branch])?;
    }
    Ok(())
}

/// How long a checkout's folder may take to go while something still writes in it.
const STILL_WRITTEN: Duration = Duration::from_secs(5);

/// Removes a checkout's folder. The session's programs were told to end, but one of them, or a git it started, can still put a file in a
/// folder that was just emptied. The removal then stops halfway, so it goes on until the folder is gone or `STILL_WRITTEN` is over.
pub fn remove_folder(path: &Path) -> std::io::Result<()> {
    let since = Instant::now();
    loop {
        match std::fs::remove_dir_all(path) {
            Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty && since.elapsed() < STILL_WRITTEN => std::thread::sleep(Duration::from_millis(20)),
            removed => return removed,
        }
    }
}

/// A checkout whose `.git` is a file: a worktree (or a submodule).
pub fn is_worktree(path: &Path) -> bool {
    path.join(".git").is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{SYSTEM, branch};

    use test_support::git as run;

    /// A delete ends the session's programs first, but one that still ends can write a file while the folder goes.
    #[test]
    fn a_checkout_that_a_program_still_writes_in_goes_once_the_program_is_done() {
        let root = tempfile::tempdir().unwrap();
        let checkout = root.path().join("checkout");
        std::fs::create_dir_all(checkout.join(".git")).unwrap();
        let (started, writes) = std::sync::mpsc::channel();
        let at = checkout.clone();
        let writer = std::thread::spawn(move || {
            for n in 0..600 {
                let _ = std::fs::write(at.join(format!("late-{n}")), "x");
                if n == 100 {
                    started.send(()).unwrap();
                }
            }
        });
        writes.recv().unwrap();
        let removed = remove_folder(&checkout);
        writer.join().unwrap();
        removed.unwrap();
        assert!(!checkout.exists());
    }

    fn origin_repo(root: &Path) -> String {
        test_support::bare_origin(root).to_string_lossy().into_owned()
    }

    /// Runs git as `SYSTEM` does and keeps each call's folder and arguments.
    struct Recording(Mutex<Vec<(Option<PathBuf>, Vec<String>)>>);

    impl GitRunner for Recording {
        fn run(&self, dir: Option<&Path>, args: &[&str]) -> Result<String, SessionError> {
            self.0.lock().unwrap().push((dir.map(Path::to_path_buf), args.iter().map(|a| (*a).to_owned()).collect()));
            SYSTEM.run(dir, args)
        }
    }

    #[test]
    fn a_new_clone_or_worktree_refreshes_its_index_once() {
        let root = tempfile::tempdir().unwrap();
        let seed = root.path().join("seed");
        std::fs::create_dir(&seed).unwrap();
        run(&seed, &["init", "-q", "-b", "main"]);
        std::fs::write(seed.join("README.md"), "hello\n").unwrap();
        run(&seed, &["add", "README.md"]);
        run(&seed, &["commit", "-q", "-m", "one"]);
        let remote = root.path().join("origin.git").to_string_lossy().into_owned();
        git(&SYSTEM, None, &["clone", "-q", "--bare", &seed.to_string_lossy(), &remote]).unwrap();
        let refresh = || vec!["update-index".to_owned(), "-q".to_owned(), "--refresh".to_owned()];
        let calls = Recording(Mutex::new(Vec::new()));
        let clone = root.path().join("clone");
        crate::git::clone(&calls, &remote, &clone).unwrap();
        let base = root.path().join("base");
        let default = ensure_base(&calls, &base, &remote).unwrap();
        let tree = root.path().join("tree");
        add(&calls, &base, &tree, "feat/x", &default).unwrap();
        let refreshed: Vec<_> = calls.0.lock().unwrap().iter().filter(|(_, args)| *args == refresh()).map(|(dir, _)| dir.clone()).collect();
        assert_eq!(refreshed, [Some(clone.clone()), Some(tree.clone())]);

        // Git compares mtimes in whole seconds: an index from the same second as a file leaves that file racily clean.
        let second = |path: &Path| std::fs::metadata(path).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        for (checkout, index) in [(&clone, clone.join(".git/index")), (&tree, base.join("worktrees/tree/index"))] {
            let file = checkout.join("README.md");
            assert!(second(&index) > second(&file), "{} has an index from a later second than its files", checkout.display());
        }
    }

    #[test]
    fn the_shared_clone_lives_under_the_remotes_host_and_path() {
        let repos = Path::new("/r");
        assert_eq!(base_dir(repos, "git@github.com:Acme/App.git"), Path::new("/r/.base/github.com/acme/app"));
        assert_eq!(base_dir(repos, "https://github.com/acme/app"), Path::new("/r/.base/github.com/acme/app"));
        assert_eq!(base_dir(repos, "ssh://git@host:2222/x/y.git"), Path::new("/r/.base/host_2222/x/y"));
        assert_eq!(base_dir(repos, "/tmp/../x.git"), Path::new("/r/.base/tmp/x.git"));
    }

    #[test]
    fn two_worktrees_share_one_clone_and_removing_one_leaves_the_other() {
        let root = tempfile::tempdir().unwrap();
        let remote = origin_repo(root.path());
        let base = base_dir(&root.path().join("repos"), &remote);
        let default = ensure_base(&SYSTEM, &base, &remote).unwrap();
        assert_eq!(default, "main");
        let (one, two) = (root.path().join("repos/app-wt-1"), root.path().join("repos/app-wt-2"));
        add(&SYSTEM, &base, &one, "ktrlr/one", &default).unwrap();
        assert_eq!(ensure_base(&SYSTEM, &base, &remote).unwrap(), "main", "a second create fetches the same clone");
        add(&SYSTEM, &base, &two, "ktrlr/two", &default).unwrap();
        assert!(is_worktree(&one) && is_worktree(&two));
        assert_eq!(branch(&one).as_deref(), Some("ktrlr/one"));
        assert_eq!(crate::git::default_branch(&SYSTEM, &one), "main", "a worktree sees origin's branches");

        run(&one, &["commit", "-q", "--allow-empty", "-m", "unpushed"]);
        remove(&SYSTEM, &base, &one, Some("ktrlr/one")).unwrap();
        assert!(!one.exists());
        assert!(git(&SYSTEM, Some(&base), &["rev-parse", "--verify", "--quiet", "refs/heads/ktrlr/one"]).is_err(), "the branch goes too");
        assert_eq!(branch(&two).as_deref(), Some("ktrlr/two"));
    }

    #[test]
    fn a_worktree_deleted_by_hand_still_frees_its_branch() {
        let root = tempfile::tempdir().unwrap();
        let remote = origin_repo(root.path());
        let base = base_dir(&root.path().join("repos"), &remote);
        let default = ensure_base(&SYSTEM, &base, &remote).unwrap();
        let path = root.path().join("repos/app-wt-1");
        add(&SYSTEM, &base, &path, "ktrlr/one", &default).unwrap();
        std::fs::remove_dir_all(&path).unwrap();
        remove(&SYSTEM, &base, &path, Some("ktrlr/one")).unwrap();
        add(&SYSTEM, &base, &path, "ktrlr/one", &default).unwrap();
    }

    #[test]
    fn a_failed_first_clone_leaves_nothing_and_a_bad_new_spelling_keeps_the_old_one() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing.git").to_string_lossy().into_owned();
        let base = base_dir(&root.path().join("repos"), &missing);
        assert!(ensure_base(&SYSTEM, &base, &missing).is_err());
        assert!(!base.exists());

        let remote = origin_repo(root.path());
        let base = base_dir(&root.path().join("repos"), &remote);
        ensure_base(&SYSTEM, &base, &remote).unwrap();
        assert!(ensure_base(&SYSTEM, &base, &missing).is_err());
        assert_eq!(origin(&SYSTEM, &base).as_deref(), Some(remote.as_str()));
    }
}
