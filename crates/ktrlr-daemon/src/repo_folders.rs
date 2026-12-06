//! `repo_folder.suggest` and `repo_folder.set`: the folders of repositories in this machine's daemon.json.

use ktrlr_ops::agent::repos::{RepoFolder, RepoSetFolders, RepoSetFoldersIn, RepoSetFoldersOut, RepoSuggestFolders, RepoSuggestFoldersIn, RepoSuggestFoldersOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::discover;

use crate::agent_sessions::expand_home;
use crate::{Inner, Router, config, lock};

/// Where people keep their checkouts, most common first.
const USUAL: [&str; 9] = ["~/code", "~/code/repos", "~/src", "~/Projects", "~/projects", "~/dev", "~/repos", "~/git", "~/work"];
const NAMES: usize = 5;

fn this_machine(machine: &str) -> Result<(), RpcError> {
    if machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}")).hint("the hub forwards a repo_folder op to its machine"));
    }
    Ok(())
}

pub(crate) fn folder(path: &str, configured: bool) -> RepoFolder {
    let full = expand_home(path);
    let empty = |problem: String| RepoFolder { path: path.to_owned(), configured, problem: Some(problem), repos: 0, names: Vec::new() };
    if !full.is_dir() {
        return empty("not a folder on this machine".into());
    }
    let scan = discover::scan_roots(std::slice::from_ref(&full));
    if let Some((_, e)) = scan.unreadable.first() {
        return empty(format!("cannot read it: {e}"));
    }
    if scan.repos.is_empty() {
        return empty("no git repositories directly inside".into());
    }
    let mut names: Vec<String> = scan.repos.iter().map(|r| r.name.clone()).collect();
    names.sort();
    names.truncate(NAMES);
    RepoFolder { path: path.to_owned(), configured, problem: None, repos: scan.repos.len(), names }
}

/// Two spellings of one folder (`~/code` and `/Users/a/code`) count once.
fn same(a: &str, b: &str) -> bool {
    let canon = |p: &str| std::fs::canonicalize(expand_home(p)).unwrap_or_else(|_| expand_home(p));
    canon(a) == canon(b)
}

fn suggest(inner: &Inner, input: RepoSuggestFoldersIn) -> Result<RepoSuggestFoldersOut, RpcError> {
    this_machine(&input.machine)?;
    let configured = lock(&inner.config).workspaces.clone();
    let mut folders: Vec<RepoFolder> = configured.iter().map(|p| folder(p, true)).collect();
    for path in USUAL {
        if !folders.iter().any(|f| same(&f.path, path)) {
            let found = folder(path, false);
            if found.problem.is_none() {
                folders.push(found);
            }
        }
    }
    for path in &input.paths {
        if !folders.iter().any(|f| same(&f.path, path)) {
            folders.push(folder(path.trim(), false));
        }
    }
    Ok(RepoSuggestFoldersOut { machine: LOCAL.to_owned(), folders })
}

fn set(inner: &Inner, input: RepoSetFoldersIn) -> Result<RepoSetFoldersOut, RpcError> {
    this_machine(&input.machine)?;
    let mut paths: Vec<String> = Vec::new();
    for path in input.folders.iter().map(|p| p.trim()) {
        if !expand_home(path).is_dir() {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{path} is not a folder on this machine; nothing changed")));
        }
        if !paths.iter().any(|p| same(p, path)) {
            paths.push(path.to_owned());
        }
    }
    let written = config::write_key(&inner.options.paths.config_home, "workspaces", &serde_json::json!(paths)).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
    *lock(&inner.config) = written;
    Ok(RepoSetFoldersOut { machine: LOCAL.to_owned(), folders: paths.iter().map(|p| folder(p, true)).collect() })
}

pub fn repo_folder_handlers(router: &mut Router) {
    router.bind_free::<RepoSuggestFolders>(|inner, _, input| suggest(inner, input));
    router.bind_free::<RepoSetFolders>(|inner, _, input| set(inner, input));
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn repo(root: &Path, name: &str) {
        std::fs::create_dir_all(root.join(name).join(".git")).unwrap();
    }

    #[test]
    fn a_folder_counts_its_repositories_or_says_why_not() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["b", "a", "c", "d", "e", "f"] {
            repo(dir.path(), name);
        }
        let found = folder(dir.path().to_str().unwrap(), false);
        assert_eq!((found.repos, found.names.len(), found.problem), (6, NAMES, None));
        let empty = tempfile::tempdir().unwrap();
        assert!(folder(empty.path().to_str().unwrap(), true).problem.unwrap().contains("no git"));
        assert!(folder("/no/such/ktrlr/folder", true).problem.unwrap().contains("not a folder"));
    }
}
