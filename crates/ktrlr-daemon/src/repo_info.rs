//! `repo.info`: which git repository and branch a folder on this machine is in.

use std::time::Duration;

use gitdiff::Git;
use ktrlr_ops::agent::repos::{FolderStatus, RepoInfoIn, RepoInfoOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::RpcError;

pub(crate) const GIT_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn read(input: RepoInfoIn) -> Result<RepoInfoOut, RpcError> {
    Ok(inspect(&input.path))
}

/// Runs git in `path` and answers success, stdout and stderr. None when git did not run or outlived `GIT_TIMEOUT`.
pub(crate) fn git(path: &str, args: &[&str]) -> Option<(bool, String, String)> {
    git_within(path, args, GIT_TIMEOUT)
}

pub(crate) fn git_within(path: &str, args: &[&str], timeout: Duration) -> Option<(bool, String, String)> {
    git_capped(path, args, timeout, usize::MAX)
}

/// Like `git_within`, keeping only the first `max_stdout` bytes of what git prints.
pub(crate) fn git_capped(path: &str, args: &[&str], timeout: Duration, max_stdout: usize) -> Option<(bool, String, String)> {
    let output = Git::new().dir(path).timeout(timeout).stdout_cap(max_stdout).run(args).ok()?;
    Some((output.success, String::from_utf8_lossy(&output.stdout).into_owned(), String::from_utf8_lossy(&output.stderr).into_owned()))
}

/// git prints one path and a trailing newline. A folder name may hold a
/// newline, so the output is never split into lines.
pub(crate) fn one_line(out: &str) -> String {
    out.strip_suffix('\n').unwrap_or(out).to_owned()
}

fn inspect(path: &str) -> RepoInfoOut {
    let answer = |status, top, branch, common_dir, origin, ahead, behind| RepoInfoOut { machine: LOCAL.to_owned(), path: path.to_owned(), status, top, branch, common_dir, origin, ahead, behind };
    let unanswered = |status| answer(status, None, None, None, None, None, None);
    let (top, common) = match top_and_common(|args| git(path, args)) {
        Ok(paths) => paths,
        Err(status) => return unanswered(status),
    };
    // The branch, upstream counts and origin do not depend on each other: they run at once, so a call waits for one git
    // run, not three (t-9vcsgazv: the app asks each repo folder again after every agent turn).
    let (branch, counts, origin) = std::thread::scope(|scope| {
        // symbolic-ref reads HEAD without resolving it, so it also works before the first commit.
        let branch = scope.spawn(|| git(path, &["symbolic-ref", "-q", "HEAD"]).filter(|(ok, _, _)| *ok).map(|(_, out, _)| out.trim().trim_start_matches("refs/heads/").to_owned()));
        let counts = scope.spawn(|| {
            git(path, &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"]).filter(|(ok, _, _)| *ok).and_then(|(_, out, _)| {
                let mut numbers = out.split_whitespace().map(|n| n.parse::<u32>().ok());
                Some((numbers.next()??, numbers.next()??))
            })
        });
        let origin = git(path, &["remote", "get-url", "origin"]).filter(|(ok, _, _)| *ok).map(|(_, out, _)| out.trim().to_owned()).filter(|url| !url.is_empty());
        (branch.join().unwrap_or_default(), counts.join().unwrap_or_default(), origin)
    });
    // git before 2.31 echoes --path-format back and gives a relative common dir.
    let common_dir = (common.starts_with('/') || common.get(1..2) == Some(":")).then_some(common);
    answer(FolderStatus::Repo, Some(top), branch, common_dir, origin, counts.map(|c| c.0), counts.map(|c| c.1))
}

/// The top folder and the common git folder, from one git run. Git prints a path per line, so a folder name that holds a
/// newline (or a git before 2.31, which echoes `--path-format` back) gives more than two lines: then each is asked alone.
fn top_and_common(git: impl Fn(&[&str]) -> Option<(bool, String, String)>) -> Result<(String, String), FolderStatus> {
    let ask = |flags: &[&str]| match git(&[&["rev-parse", "--path-format=absolute"], flags].concat()) {
        Some((true, out, _)) => Ok(out),
        // Only git's own "no" means no repository. A failed run or a repository git will not read is "unknown": ask again.
        Some((_, _, err)) if err.to_lowercase().contains("not a git repository") => Err(FolderStatus::Folder),
        _ => Err(FolderStatus::Unknown),
    };
    let both = ask(&["--show-toplevel", "--git-common-dir"])?;
    let lines: Vec<&str> = both.lines().collect();
    if let [top, common] = lines[..] {
        return Ok((top.to_owned(), common.to_owned()));
    }
    Ok((one_line(&ask(&["--show-toplevel"])?), one_line(&ask(&["--git-common-dir"])?)))
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use test_support::git as run;

    use super::*;

    /// git writes `C:/...` on Windows: compared as paths, it matches the backslashed one.
    fn path(s: &Option<String>) -> Option<&Path> {
        s.as_deref().map(Path::new)
    }

    #[test]
    fn a_repo_gives_its_branch_and_a_worktree_gives_the_main_checkouts_common_dir() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let main = root.join("main");
        std::fs::create_dir(&main).unwrap();
        run(&main, &["init", "-b", "trunk"]);
        run(&main, &["commit", "--allow-empty", "-m", "first"]);
        run(&main, &["remote", "add", "origin", "https://example.com/o/r.git"]);
        let sub = main.join("sub");
        std::fs::create_dir(&sub).unwrap();

        let info = inspect(sub.to_str().unwrap());
        assert_eq!(info.status, FolderStatus::Repo);
        assert_eq!((path(&info.top), info.branch.as_deref()), (Some(main.as_path()), Some("trunk")));
        let common = main.join(".git");
        assert_eq!(path(&info.common_dir), Some(common.as_path()));
        assert_eq!(info.origin.as_deref(), Some("https://example.com/o/r.git"));
        assert_eq!(info.machine, LOCAL);

        let linked = root.join("linked");
        run(&main, &["worktree", "add", "-b", "side", linked.to_str().unwrap()]);
        let info = inspect(linked.to_str().unwrap());
        assert_eq!((info.status, path(&info.top), info.branch.as_deref()), (FolderStatus::Repo, Some(linked.as_path()), Some("side")));
        assert_eq!(path(&info.common_dir), Some(common.as_path()), "a worktree names its main checkout's git folder");
    }

    #[test]
    fn the_two_paths_take_one_git_run_unless_a_name_holds_a_newline() {
        let asked = std::cell::RefCell::new(Vec::new());
        let answers = |top: &'static str| {
            let asked = &asked;
            move |args: &[&str]| {
                asked.borrow_mut().push(args[2..].join(" "));
                let lines = args[2..].iter().map(|flag| if *flag == "--show-toplevel" { format!("{top}\n") } else { "/r/.git\n".to_owned() });
                Some((true, lines.collect(), String::new()))
            }
        };
        assert_eq!(super::top_and_common(answers("/r")), Ok(("/r".to_owned(), "/r/.git".to_owned())));
        assert_eq!(asked.take(), ["--show-toplevel --git-common-dir"]);
        assert_eq!(super::top_and_common(answers("/r\nx")), Ok(("/r\nx".to_owned(), "/r/.git".to_owned())));
        assert_eq!(asked.take().len(), 3);
    }

    #[test]
    fn a_plain_folder_is_a_folder_and_a_repo_without_commits_is_a_repo() {
        let temp = tempfile::tempdir().unwrap();
        let plain = dunce::canonicalize(temp.path()).unwrap().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let info = inspect(plain.to_str().unwrap());
        assert_eq!((info.status, info.top), (FolderStatus::Folder, None));

        assert_eq!(inspect(temp.path().join("missing").to_str().unwrap()).status, FolderStatus::Unknown, "git cannot enter a folder that is not there");
    }

    #[test]
    fn a_repo_without_commits_gives_its_branch_and_no_counts() {
        let temp = tempfile::tempdir().unwrap();
        let fresh = dunce::canonicalize(temp.path()).unwrap().join("fresh");
        std::fs::create_dir(&fresh).unwrap();
        run(&fresh, &["init", "-b", "main"]);
        let info = inspect(fresh.to_str().unwrap());
        assert_eq!((info.status, info.branch.as_deref(), info.ahead, info.behind), (FolderStatus::Repo, Some("main"), None, None));
    }

    #[test]
    fn ahead_and_behind_count_against_the_upstream_branch() {
        let temp = tempfile::tempdir().unwrap();
        let repo = dunce::canonicalize(temp.path()).unwrap().join("repo");
        std::fs::create_dir(&repo).unwrap();
        run(&repo, &["init", "-b", "main"]);
        let info = inspect(repo.to_str().unwrap());
        assert_eq!((info.ahead, info.behind), (None, None));
        run(&repo, &["commit", "--allow-empty", "-m", "base"]);
        run(&repo, &["branch", "upstream"]);
        run(&repo, &["branch", "--set-upstream-to=upstream"]);
        let info = inspect(repo.to_str().unwrap());
        assert_eq!((info.ahead, info.behind), (Some(0), Some(0)));
        run(&repo, &["commit", "--allow-empty", "-m", "ahead"]);
        run(&repo, &["checkout", "upstream"]);
        run(&repo, &["commit", "--allow-empty", "-m", "behind"]);
        run(&repo, &["checkout", "main"]);
        let info = inspect(repo.to_str().unwrap());
        assert_eq!((info.branch.as_deref(), info.ahead, info.behind), (Some("main"), Some(1), Some(1)));
    }

    #[test]
    fn a_detached_head_is_a_repo_without_a_branch() {
        let temp = tempfile::tempdir().unwrap();
        let repo = dunce::canonicalize(temp.path()).unwrap().join("repo");
        std::fs::create_dir(&repo).unwrap();
        run(&repo, &["init", "-b", "main"]);
        run(&repo, &["commit", "--allow-empty", "-m", "base"]);
        run(&repo, &["checkout", "--detach"]);
        let info = inspect(repo.to_str().unwrap());
        assert_eq!((info.status, info.branch, info.ahead, info.behind), (FolderStatus::Repo, None, None, None));
    }

    #[test]
    fn a_worktree_of_a_bare_clone_names_the_bare_repo_as_common_dir() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let source = root.join("source");
        std::fs::create_dir(&source).unwrap();
        run(&source, &["init", "-b", "main"]);
        run(&source, &["commit", "--allow-empty", "-m", "base"]);
        let bare = root.join("bare.git");
        run(&root, &["clone", "--bare", source.to_str().unwrap(), bare.to_str().unwrap()]);
        let tree = root.join("bare-tree");
        run(&bare, &["worktree", "add", "-b", "bare-topic", tree.to_str().unwrap()]);
        let info = inspect(tree.to_str().unwrap());
        assert_eq!((info.status, info.branch.as_deref(), path(&info.common_dir)), (FolderStatus::Repo, Some("bare-topic"), Some(bare.as_path())));

        assert_eq!(inspect(bare.to_str().unwrap()).status, FolderStatus::Unknown, "a bare repo has no working tree to take the top of");
    }
}
