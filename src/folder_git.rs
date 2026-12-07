//! A terminal folder's repo and branch, read with git from the app. Windows
//! only: the ktrl daemon does not run there yet, so `repo.info` has no daemon
//! to ask (hc-0cr43ytj). Elsewhere the app asks the daemon.

use crate::{model, mods};

/// The repo a folder is in (a worktree counts as its main checkout's), else the
/// folder itself, and the branch; and whether it is a repo (or git couldn't say).
pub fn folder_info(cwd: &str, on: Option<&str>) -> (model::FolderInfo, bool) {
    let none = model::FolderInfo {
        top: cwd.into(),
        branch: None,
        repo: None,
        origin: None,
    };
    let args = [
        "-C",
        cwd,
        "rev-parse",
        "--show-toplevel",
        "--abbrev-ref",
        "HEAD",
        "--path-format=absolute",
        "--git-common-dir",
    ]
    .map(str::to_owned);
    let git = |args: &[String]| match on {
        Some(m) => mods::run_remote(m, "git", args, None)
            .ok()
            .map(|(code, out, err)| (code == 0, out, err)),
        None if crate::wsl::active().is_some() => crate::wsl::command("git", None)
            .args(args)
            .output()
            .ok()
            .map(|o| (o.status.success(), o.stdout, o.stderr)),
        None => crate::spawn::command("git")
            .args(args)
            .output()
            .ok()
            .map(|o| (o.status.success(), o.stdout, o.stderr)),
    };
    let ran = git(&args);
    let Some((true, out, _)) = ran else {
        // Only git's own "no" means no repo; a failed run, a repo without commits
        // or one git won't read are asked again.
        let no = ran.is_some_and(|(_, _, err)| {
            String::from_utf8_lossy(&err)
                .to_lowercase()
                .contains("not a git repository")
        });
        return (none, !no);
    };
    let out: Vec<String> = String::from_utf8_lossy(&out)
        .lines()
        .map(str::to_owned)
        .collect();
    let [top, head, rest @ ..] = out.as_slice() else {
        return (none, true);
    };
    let branch = (head != "HEAD").then(|| head.clone());
    // git before 2.31 (an old remote) echoes --path-format back and gives a relative common dir.
    let repo = rest
        .last()
        .filter(|common| common.starts_with('/') || common.get(1..2) == Some(":"))
        .cloned();
    let origin = git(&["-C", cwd, "remote", "get-url", "origin"].map(str::to_owned))
        .filter(|(ok, _, _)| *ok)
        .map(|(_, out, _)| String::from_utf8_lossy(&out).trim().to_owned())
        .filter(|url| !url.is_empty());
    (
        model::FolderInfo {
            top: top.clone(),
            branch,
            repo,
            origin,
        },
        true,
    )
}
