//! `diff.*`: a session's changes, read with git in its checkout on this machine.
//! The hub routes a `box/s-...` session here, so git never reads one machine's
//! folder for another (multi-machine checklist 3).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gitdiff::{GitError, Repo};
use ktrlr_ops::agent::diff::{DiffBranches, DiffBranchesOut, DiffChanges, DiffChangesOut, DiffContext, DiffContextOut, DiffFiles, DiffFilesOut, DiffLocate, DiffLocateOut, MAX_BRANCHES};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::Kind;

use crate::agent_sessions::resolve;
use crate::{Inner, Router};

pub fn diff_handlers(router: &mut Router) {
    // Free handlers: git runs with the state lock released, so a slow repository never stalls other ops.
    router.bind_free::<DiffChanges>(|inner, _, input| {
        let (session, checkout) = checkout(inner, &input.session)?;
        let Ok(dir) = checkout else {
            return Ok(DiffChangesOut { machine: LOCAL.to_owned(), session, unavailable: checkout.err(), ..Default::default() });
        };
        match Repo::new(&dir).changes(&input.target.target()) {
            Ok((changes, _)) => Ok(DiffChangesOut { machine: LOCAL.to_owned(), session, unavailable: None, changes }),
            Err(GitError::NotARepository) => {
                Ok(DiffChangesOut { machine: LOCAL.to_owned(), session, unavailable: Some(not_a_repository(&dir)), ..Default::default() })
            }
            Err(e) => Err(git_error(e)),
        }
    });
    router.bind_free::<DiffFiles>(|inner, _, input| {
        let (session, dir) = readable(inner, &input.session)?;
        let repo = Repo::new(&dir);
        let (changes, range) = repo.changes(&input.target.target()).map_err(git_error)?;
        let files = repo.file_diffs(&range, &changes.files, &input.paths);
        Ok(DiffFilesOut { machine: LOCAL.to_owned(), session, files })
    });
    router.bind_free::<DiffContext>(|inner, _, input| {
        let (session, dir) = readable(inner, &input.session)?;
        let repo = Repo::new(&dir);
        let (changes, range) = repo.changes(&input.target.target()).map_err(git_error)?;
        let rows = repo.context(&range, &changes.files, &input.path, input.from, input.to).map_err(git_error)?;
        Ok(DiffContextOut { machine: LOCAL.to_owned(), session, rows })
    });
    router.bind_free::<DiffBranches>(|inner, _, input| {
        let (session, dir) = readable(inner, &input.session)?;
        let refs = Repo::new(&dir).branches(MAX_BRANCHES).map_err(git_error)?;
        Ok(DiffBranchesOut { machine: LOCAL.to_owned(), session, refs })
    });
    router.bind_free::<DiffLocate>(|inner, _, input| {
        let (session, dir) = readable(inner, &input.session)?;
        let file = locate(&dir, &input.path)?;
        Ok(DiffLocateOut { machine: LOCAL.to_owned(), session, folder: dir.to_string_lossy().into_owned(), file: file.to_string_lossy().into_owned() })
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
