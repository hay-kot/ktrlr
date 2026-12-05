//! `repo.info`: which git repository and branch a folder on this machine is in.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use ktrlr_ops::agent::repos::{FolderStatus, RepoInfoIn, RepoInfoOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::RpcError;
use sessions::git::GIT_ENV;

use crate::machines::capture_command;

const GIT_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn read(input: RepoInfoIn) -> Result<RepoInfoOut, RpcError> {
    Ok(inspect(&input.path))
}

fn git(path: &str, args: &[&str]) -> Option<(bool, String, String)> {
    let mut command = Command::new("git");
    command.arg("-C").arg(Path::new(path)).args(args).envs(GIT_ENV);
    let output = capture_command(command, None, GIT_TIMEOUT).ok()?;
    Some((output.code == 0, String::from_utf8_lossy(&output.stdout).into_owned(), String::from_utf8_lossy(&output.stderr).into_owned()))
}

fn inspect(path: &str) -> RepoInfoOut {
    let answer = |status, top, branch, common_dir, origin| RepoInfoOut { machine: LOCAL.to_owned(), path: path.to_owned(), status, top, branch, common_dir, origin };
    let ran = git(path, &["rev-parse", "--show-toplevel", "--abbrev-ref", "HEAD", "--path-format=absolute", "--git-common-dir"]);
    let Some((true, out, _)) = ran else {
        // Only git's own "no" means no repository. A failed run, a repository
        // without commits or one git will not read is "unknown": ask again.
        let no = ran.is_some_and(|(_, _, err)| err.to_lowercase().contains("not a git repository"));
        return answer(if no { FolderStatus::Folder } else { FolderStatus::Unknown }, None, None, None, None);
    };
    let lines: Vec<&str> = out.lines().collect();
    let [top, head, rest @ ..] = lines.as_slice() else { return answer(FolderStatus::Unknown, None, None, None, None) };
    let branch = (*head != "HEAD").then(|| (*head).to_owned());
    // git before 2.31 echoes --path-format back and gives a relative common dir.
    let common_dir = rest.last().filter(|common| common.starts_with('/') || common.get(1..2) == Some(":")).map(|c| (*c).to_owned());
    let origin = git(path, &["remote", "get-url", "origin"]).filter(|(ok, _, _)| *ok).map(|(_, out, _)| out.trim().to_owned()).filter(|url| !url.is_empty());
    answer(FolderStatus::Repo, Some((*top).to_owned()), branch, common_dir, origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        let status = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).status().unwrap();
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn a_repo_gives_its_branch_and_a_worktree_gives_the_main_checkouts_common_dir() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let main = root.join("main");
        std::fs::create_dir(&main).unwrap();
        run(&main, &["init", "-b", "trunk"]);
        run(&main, &["commit", "--allow-empty", "-m", "first"]);
        run(&main, &["remote", "add", "origin", "https://example.com/o/r.git"]);
        let sub = main.join("sub");
        std::fs::create_dir(&sub).unwrap();

        let info = inspect(sub.to_str().unwrap());
        assert_eq!(info.status, FolderStatus::Repo);
        assert_eq!((info.top.as_deref(), info.branch.as_deref()), (main.to_str(), Some("trunk")));
        let common = main.join(".git");
        assert_eq!(info.common_dir.as_deref(), common.to_str());
        assert_eq!(info.origin.as_deref(), Some("https://example.com/o/r.git"));
        assert_eq!(info.machine, LOCAL);

        let linked = root.join("linked");
        run(&main, &["worktree", "add", "-b", "side", linked.to_str().unwrap()]);
        let info = inspect(linked.to_str().unwrap());
        assert_eq!((info.status, info.top.as_deref(), info.branch.as_deref()), (FolderStatus::Repo, linked.to_str(), Some("side")));
        assert_eq!(info.common_dir.as_deref(), common.to_str(), "a worktree names its main checkout's git folder");
    }

    #[test]
    fn a_plain_folder_is_a_folder_and_a_repo_without_commits_is_unknown() {
        let temp = tempfile::tempdir().unwrap();
        let plain = temp.path().canonicalize().unwrap().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let info = inspect(plain.to_str().unwrap());
        assert_eq!((info.status, info.top), (FolderStatus::Folder, None));

        let fresh = temp.path().join("fresh");
        std::fs::create_dir(&fresh).unwrap();
        run(&fresh, &["init"]);
        assert_eq!(inspect(fresh.to_str().unwrap()).status, FolderStatus::Unknown);

        assert_eq!(inspect(temp.path().join("missing").to_str().unwrap()).status, FolderStatus::Unknown, "git cannot enter a folder that is not there");
    }
}
