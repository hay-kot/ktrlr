//! `diff.*`: a session's changes, read with git in its checkout on this machine.
//! The hub routes a `box/s-...` session here, so git never reads one machine's
//! folder for another (multi-machine checklist 3).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gitdiff::{GitError, Repo};
use ktrlr_ops::agent::diff::{
    BranchList, BranchListOut, BranchPush, BranchPushOut, BranchSwitch, BranchSwitchOut, BranchSync, BranchSyncOut, DiffBranches, DiffBranchesOut, DiffChanges, DiffChangesOut, DiffContext,
    DiffContextOut, DiffFiles, DiffFilesOut, DiffLocate, DiffLocateOut, MAX_BRANCHES,
};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::Kind;

use crate::agent_sessions::{WORKTREE_BRANCH_PROP, added_worktree, publish, refresh_git_status, resolve};
use crate::{Inner, Router};

pub fn diff_handlers(router: &mut Router) {
    // Free handlers: git runs with the state lock released, so a slow repository never stalls other ops.
    router.bind_free::<DiffChanges>(|inner, _, input| {
        let (session, checkout) = checkout(inner, &input.session)?;
        let Ok(dir) = checkout else {
            return Ok(DiffChangesOut { machine: LOCAL.to_owned(), session, unavailable: checkout.err(), ..Default::default() });
        };
        match changes(inner, &session, &dir, &input.target.target()) {
            Ok((changes, _)) => Ok(DiffChangesOut { machine: LOCAL.to_owned(), session, unavailable: None, changes }),
            Err(GitError::NotARepository) => Ok(DiffChangesOut { machine: LOCAL.to_owned(), session, unavailable: Some(not_a_repository(&dir)), ..Default::default() }),
            Err(e) => Err(git_error(e)),
        }
    });
    router.bind_free::<DiffFiles>(|inner, _, input| {
        let (session, dir) = readable(inner, &input.session)?;
        let (changes, range) = changes(inner, &session, &dir, &input.target.target()).map_err(git_error)?;
        let files = Repo::new(&dir).file_diffs(&range, &changes.files, &input.paths);
        Ok(DiffFilesOut { machine: LOCAL.to_owned(), session, files })
    });
    router.bind_free::<DiffContext>(|inner, _, input| {
        let (session, dir) = readable(inner, &input.session)?;
        let (changes, range) = changes(inner, &session, &dir, &input.target.target()).map_err(git_error)?;
        let rows = Repo::new(&dir).context(&range, &changes.files, &input.path, input.from, input.to).map_err(git_error)?;
        Ok(DiffContextOut { machine: LOCAL.to_owned(), session, rows })
    });
    router.bind_free::<DiffBranches>(|inner, _, input| {
        let (session, dir) = readable(inner, &input.session)?;
        let refs = Repo::new(&dir).branches(MAX_BRANCHES).map_err(git_error)?;
        Ok(DiffBranchesOut { machine: LOCAL.to_owned(), session, refs })
    });
    router.bind_free::<BranchList>(|inner, _, input| {
        let (session, dir) = readable(inner, &input.session)?;
        let found = sessions::git::branches(&dir).map_err(|e| RpcError::new(ErrorKind::Conflict, e.to_string()))?;
        let prefix = branch_prefix(inner, &session);
        Ok(BranchListOut { machine: LOCAL.to_owned(), session, current: found.current, head: found.head, dirty: found.changed, local: found.local, remote: found.remote, prefix })
    });
    router.bind_free::<BranchSwitch>(|inner, _, input| switch_branch(inner, &input.session, input.branch.trim(), input.create));
    router.bind_free::<BranchPush>(|inner, _, input| push_branch(inner, &input.session));
    router.bind_free::<BranchSync>(|inner, _, input| sync_branch(inner, &input.session));
    router.bind_free::<DiffLocate>(|inner, _, input| {
        let (session, dir) = readable(inner, &input.session)?;
        let root = match Repo::new(&dir).root() {
            Err(GitError::NotARepository) => dir,
            root => root.map_err(git_error)?,
        };
        let file = locate(&root, &input.path)?;
        Ok(DiffLocateOut { machine: LOCAL.to_owned(), session, folder: root.to_string_lossy().into_owned(), file: file.to_string_lossy().into_owned() })
    });
}

/// A diff path inside the checkout. Only plain names are taken, so `..` or a full path never reaches
/// outside it; a link inside the checkout may point elsewhere, as it does for git.
fn locate(dir: &Path, path: &str) -> Result<PathBuf, RpcError> {
    let relative = Path::new(path);
    if !relative.components().all(|c| matches!(c, std::path::Component::Normal(_))) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{path:?} is no path inside the checkout")));
    }
    let file = dir.join(relative);
    if file.is_dir() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{path} is a folder, not a file")));
    }
    if !file.exists() {
        return Err(RpcError::new(ErrorKind::NotFound, format!("{path} is not in the checkout now: a deleted file has nothing to open")));
    }
    Ok(file)
}

/// The session's id and its checkout folder, or why it has none to read. A
/// missing checkout is an answer, not a failure: a chat or a recycled session
/// simply has nothing to diff.
/// The last change list read for each session and target, with the checkout fingerprint it was read at.
type ReadChanges = std::collections::HashMap<(String, String), (String, gitdiff::Changes, gitdiff::DiffRange)>;

static READ_CHANGES: std::sync::Mutex<Option<ReadChanges>> = std::sync::Mutex::new(None);

/// At most this many change lists are kept: one per open diff pane is the usual case.
const KEPT_CHANGES: usize = 32;

/// `Repo::changes`, read again only when the session's checkout fingerprint moved since the last read for this target.
///
/// A diff pane reads diff.changes and then diff.files for each window of 200 files, and each read ran every git command
/// of the change list again (t-9vcsgazv: up to 1 s each). The fingerprint is the one the git status poll keeps
/// (`live.diff`): it moves with HEAD, the index, every entry and each changed file's size and mtime, and `diff.changed`
/// goes out when it does, which is when the app reads again. Between an edit and the next poll, a cached answer is the
/// list the pane already shows, and the poll's `diff.changed` reads both again. A session the poll has not read yet has
/// no fingerprint and is never cached.
fn changes(inner: &Arc<Inner>, session: &str, dir: &Path, target: &gitdiff::Target) -> Result<(gitdiff::Changes, gitdiff::DiffRange), GitError> {
    let fingerprint = inner.state().live.diff.get(session).cloned();
    let key = (session.to_owned(), format!("{target:?}"));
    if let Some(fingerprint) = &fingerprint {
        let read = crate::lock(&READ_CHANGES);
        if let Some((at, changes, range)) = read.as_ref().and_then(|read| read.get(&key))
            && at == fingerprint
        {
            return Ok((changes.clone(), range.clone()));
        }
    }
    let (changes, range) = Repo::new(dir).changes(target)?;
    if let Some(fingerprint) = fingerprint {
        let mut read = crate::lock(&READ_CHANGES);
        let read = read.get_or_insert_default();
        if read.len() >= KEPT_CHANGES && !read.contains_key(&key) {
            read.clear();
        }
        read.insert(key, (fingerprint, changes.clone(), range.clone()));
    }
    Ok((changes, range))
}

/// The top folder of `session`'s checkout, which the changed paths start from, and what changed in it against `target`, read as the diff ops read it, with their cache. Err says in words for
/// people why there is nothing to read.
pub(crate) fn checkout_and_changes(inner: &Arc<Inner>, session: &str, target: &gitdiff::Target) -> Result<(PathBuf, gitdiff::Changes, gitdiff::DiffRange), String> {
    let (session, dir) = checkout(inner, session).map_err(|e| e.to_string())?;
    let dir = dir?;
    match changes(inner, &session, &dir, target) {
        Ok((changes, range)) => Ok((PathBuf::from(&changes.root), changes, range)),
        Err(GitError::NotARepository) => Err(not_a_repository(&dir)),
        Err(e) => Err(git_error(e).to_string()),
    }
}

fn checkout(inner: &Arc<Inner>, reference: &str) -> Result<(String, Result<PathBuf, String>), RpcError> {
    let session = resolve(&inner.state(), reference)?;
    let folder = if session.kind == Kind::Chat {
        Err("a chat has no checkout to diff".to_owned())
    } else if session.path.trim().is_empty() {
        Err("the session has no checkout".to_owned())
    } else if !Path::new(&session.path).is_dir() {
        Err(format!("the session's checkout {} is gone", session.path))
    } else {
        Ok(PathBuf::from(&session.path))
    };
    Ok((session.id, folder))
}

fn branch_prefix(inner: &Arc<Inner>, id: &str) -> Option<String> {
    let remote = inner.state().sessions.get(id).ok()?.remote;
    let config = crate::lock(&inner.config).clone();
    let resolved = crate::rules::resolve(&config.rules, &config.agents, sessions::LOCAL_MACHINE, &remote);
    let (owner, repo) = resolved.repo.split_once('/').unwrap_or_default();
    crate::rules::branch_prefix(resolved.branch_template.as_deref()?, owner, repo)
}

/// Refuses to switch a checkout with changed tracked files to another branch rather than carry them there or stash them
/// (Hayden, t-bqnmu7rf: refusing loses nothing). A new branch takes them along: it starts at HEAD, so nothing moves.
fn switch_branch(inner: &Arc<Inner>, reference: &str, branch: &str, create: bool) -> Result<BranchSwitchOut, RpcError> {
    let (id, dir) = readable(inner, reference)?;
    if create {
        crate::rules::valid_branch(branch).map_err(|why| RpcError::new(ErrorKind::Invalid, why))?;
    }
    let conflict = |e: sessions::SessionError| RpcError::new(ErrorKind::Conflict, e.to_string());
    if !create && sessions::git::branches(&dir).map_err(conflict)?.changed {
        return Err(RpcError::new(ErrorKind::Conflict, "the checkout has uncommitted changes").hint("commit or stash them, then switch, or create a new branch, which takes them along"));
    }
    keep_worktree_branch(inner, &id)?;
    let now_on = sessions::git::switch(&sessions::git::SYSTEM, &dir, branch, create).map_err(conflict)?;
    refresh_git_status(inner, &id);
    Ok(BranchSwitchOut { machine: LOCAL.to_owned(), session: id, branch: now_on })
}

fn push_branch(inner: &Arc<Inner>, reference: &str) -> Result<BranchPushOut, RpcError> {
    use sessions::git::PushError;
    let (id, dir) = readable(inner, reference)?;
    let pushed = sessions::git::push(&dir).map_err(|e| match e {
        PushError::Detached | PushError::NoRemote => RpcError::new(ErrorKind::Invalid, e.to_string()),
        PushError::Rejected => RpcError::new(ErrorKind::Conflict, e.to_string()).hint("catch up with the remote first, then push again"),
        PushError::TimedOut => RpcError::new(ErrorKind::Unavailable, e.to_string()).hint("the session's git status shows whether the commits reached it"),
        PushError::Failed(why) => RpcError::new(ErrorKind::Conflict, format!("git push failed: {why}")),
    });
    refresh_git_status(inner, &id);
    let pushed = pushed?;
    Ok(BranchPushOut { machine: LOCAL.to_owned(), session: id, branch: pushed.branch, upstream: pushed.upstream, pushed: pushed.commits })
}

/// Catches the branch up with origin's default branch. A chat, a missing checkout and a checkout without origin are refused
/// before git runs. Conflicting files go in the error's detail as `{"conflicts": [...]}`, the remote machine's paths.
pub(crate) fn sync_branch(inner: &Arc<Inner>, reference: &str) -> Result<BranchSyncOut, RpcError> {
    use sessions::git::SyncError;
    let (id, folder) = checkout(inner, reference)?;
    let dir = folder.map_err(|why| RpcError::new(ErrorKind::Invalid, why))?;
    if sessions::git::origin(&sessions::git::SYSTEM, &dir).is_none() {
        return Err(RpcError::new(ErrorKind::Invalid, "the checkout has no origin remote to catch up with"));
    }
    let clone_lock = {
        let state = inner.state();
        state.sessions.get(&id).ok().and_then(|session| added_worktree(inner, &session)).map(|(base, _)| sessions::worktree::lock(&base))
    };
    let held = clone_lock.as_deref();
    let synced = sessions::git::sync(&dir, held).map_err(|e| match e {
        SyncError::Detached | SyncError::NoRemote => RpcError::new(ErrorKind::Invalid, e.to_string()),
        SyncError::Dirty => RpcError::new(ErrorKind::Conflict, e.to_string()).hint("commit or stash them, then catch up"),
        SyncError::Conflicts { ref paths, .. } => {
            let detail = serde_json::json!({ "conflicts": paths });
            RpcError::new(ErrorKind::Conflict, e.to_string()).hint("the checkout is as it was: resolve these files with the agent").detail(detail)
        }
        SyncError::TimedOut => RpcError::new(ErrorKind::Unavailable, e.to_string()).hint("the checkout is as it was, or the session's git status shows where it stands"),
        SyncError::Failed(why) => RpcError::new(ErrorKind::Conflict, format!("git failed: {why}")),
    });
    refresh_git_status(inner, &id);
    let synced = synced?;
    Ok(BranchSyncOut { machine: LOCAL.to_owned(), session: id, how: synced.how.as_str().to_owned(), onto: synced.onto, took: synced.took })
}

/// Saves the branch a daemon-made worktree was made on before its first switch, so a later delete removes that branch and
/// not the one the checkout is on then.
fn keep_worktree_branch(inner: &Arc<Inner>, id: &str) -> Result<(), RpcError> {
    let mut state = inner.state();
    let session = state.sessions.get(id).map_err(crate::errors::store_error)?;
    if session.props.contains_key(WORKTREE_BRANCH_PROP) {
        return Ok(());
    }
    let Some((_, branch)) = added_worktree(inner, &session) else { return Ok(()) };
    let props = [(WORKTREE_BRANCH_PROP.to_owned(), serde_json::Value::String(branch))].into_iter().collect();
    let updated = state.sessions.update(id, None, &props, &sessions::TagChanges::default(), ktrlr_kernel::Timestamp::now()).map_err(crate::errors::store_error)?;
    publish(&mut state, &updated, "session.updated");
    Ok(())
}

fn readable(inner: &Arc<Inner>, reference: &str) -> Result<(String, PathBuf), RpcError> {
    let (session, folder) = checkout(inner, reference)?;
    let dir = folder.map_err(|why| RpcError::new(ErrorKind::Conflict, why))?;
    Ok((session, dir))
}

fn not_a_repository(dir: &Path) -> String {
    format!("{} is no git repository", dir.display())
}

pub(crate) fn git_error(e: GitError) -> RpcError {
    match e {
        GitError::NotARepository => RpcError::new(ErrorKind::Conflict, "the session's checkout is no git repository"),
        GitError::Timeout => RpcError::new(ErrorKind::Unavailable, "git did not finish in time"),
        GitError::Git(message) => RpcError::new(ErrorKind::Internal, message),
        GitError::Io(message) => RpcError::new(ErrorKind::Unavailable, format!("cannot run git: {message}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locate_takes_a_file_inside_the_checkout_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a b.rs"), "").unwrap();
        assert_eq!(locate(dir.path(), "src/a b.rs").unwrap(), dir.path().join("src/a b.rs"));
        let kind = |path: &str| locate(dir.path(), path).unwrap_err().kind();
        assert_eq!(kind("src"), ErrorKind::Invalid, "a folder");
        assert_eq!(kind("gone.rs"), ErrorKind::NotFound, "a deleted file");
        assert_eq!(kind("../a.rs"), ErrorKind::Invalid, "outside the checkout");
        assert_eq!(kind("src/../src/a b.rs"), ErrorKind::Invalid, "no .. anywhere");
        assert_eq!(kind("/etc/hosts"), ErrorKind::Invalid, "a full path");
        assert_eq!(kind("./src/a b.rs"), ErrorKind::Invalid, "only plain names");
    }
}
