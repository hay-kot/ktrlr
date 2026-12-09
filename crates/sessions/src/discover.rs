//! Repositories the daemon knows about: those under configured roots, those
//! named in `daemon.json`, and the checkouts of stored sessions. Pure: the
//! daemon reads its config and the store, then hands the parts in.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::remote;
use crate::{Session, State, Timestamp};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// A folder directly under one of the configured `workspaces`.
    Workspace,
    /// An entry of `repos` in `daemon.json`.
    Config,
    /// The checkout of a stored session.
    Session,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Repo {
    /// The machine the repository is on, and where `path` is.
    pub machine: String,
    /// owner/repo from the remote, or the folder name when there is no remote.
    pub name: String,
    /// The origin URL; empty for a repository with no origin.
    pub remote: String,
    /// A checkout on this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub source: Source,
    /// The newest session of this repository, any state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used: Option<Timestamp>,
}

/// What a scan of the roots found, and the roots it could not read.
#[derive(Debug, Default)]
pub struct Scan {
    pub repos: Vec<Repo>,
    pub unreadable: Vec<(PathBuf, io::Error)>,
}

/// Depth 1 under each root. An unreadable root is reported, not fatal.
pub fn scan_roots(roots: &[PathBuf]) -> Scan {
    let mut scan = Scan::default();
    for root in roots {
        match scan_root(root) {
            Ok(mut repos) => scan.repos.append(&mut repos),
            Err(e) => scan.unreadable.push((root.clone(), e)),
        }
    }
    scan
}

fn scan_root(root: &Path) -> io::Result<Vec<Repo>> {
    let mut repos = Vec::new();
    for entry in fs::read_dir(root)? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        // `metadata` follows symlinks, so a linked repository folder counts.
        if !fs::metadata(&path).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let Some(config) = git_config_path(&path) else { continue };
        let remote = origin_url(&config).unwrap_or_default();
        let folder = entry.file_name().to_string_lossy().into_owned();
        repos.push(Repo {
            machine: crate::LOCAL_MACHINE.into(),
            name: display_name(&remote, &folder),
            remote,
            path: Some(path.to_string_lossy().into_owned()),
            source: Source::Workspace,
            last_used: None,
        });
    }
    Ok(repos)
}

/// The `config` file of the repository at `folder`, or None when `folder` has no `.git`.
fn git_config_path(folder: &Path) -> Option<PathBuf> {
    let dot_git = folder.join(".git");
    let meta = fs::metadata(&dot_git).ok()?;
    if meta.is_dir() {
        return Some(dot_git.join("config"));
    }
    let text = fs::read_to_string(&dot_git).ok()?;
    let gitdir = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    let gitdir = folder.join(gitdir);
    // A linked worktree keeps its own gitdir but shares the main repository's config.
    match fs::read_to_string(gitdir.join("commondir")) {
        Ok(common) => Some(gitdir.join(common.trim()).join("config")),
        Err(_) => Some(gitdir.join("config")),
    }
}

/// The `url` of `[remote "origin"]` in a git config file.
fn origin_url(config: &Path) -> Option<String> {
    let text = fs::read_to_string(config).ok()?;
    let mut in_origin = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(header) = line.strip_prefix('[') {
            let header = header.split(']').next().unwrap_or_default();
            in_origin = header.split_once(char::is_whitespace).is_some_and(|(section, name)| section.eq_ignore_ascii_case("remote") && name.trim() == "\"origin\"");
        } else if in_origin
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            let value = value.trim().trim_matches('"');
            return (!value.is_empty()).then(|| value.to_owned());
        }
    }
    None
}

fn display_name(remote: &str, folder: &str) -> String {
    if remote.trim().is_empty() {
        return folder.to_owned();
    }
    let name = remote::owner_repo(remote);
    if !name.is_empty() {
        return name;
    }
    let name = remote::repo_name(remote);
    if name.is_empty() { folder.to_owned() } else { name }
}

fn folder_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_owned())
}

/// A `repos` entry of `daemon.json`, with `path` already expanded.
pub fn config_repo(remote: &str, path: Option<String>) -> Repo {
    let folder = path.as_deref().map(folder_name).unwrap_or_default();
    Repo { machine: crate::LOCAL_MACHINE.into(), name: display_name(remote, &folder), remote: remote.trim().to_owned(), path, source: Source::Config, last_used: None }
}

fn key(repo: &Repo) -> String {
    match (repo.remote.trim().is_empty(), &repo.path) {
        (false, _) => remote::identity(&repo.remote),
        (true, Some(path)) => format!("path:{path}"),
        (true, None) => format!("name:{}", repo.name),
    }
}

/// Config entries, then root discoveries, then session checkouts, one per repository.
/// A later entry replaces an earlier one only to give it a local path it lacked.
/// Newest use first, then the never used by name.
pub fn merge(config: Vec<Repo>, discovered: Vec<Repo>, sessions: &[Session]) -> Vec<Repo> {
    let checkouts = sessions.iter().filter(|s| s.state != State::Corrupted && !s.path.is_empty()).map(|s| Repo {
        machine: crate::LOCAL_MACHINE.into(),
        name: display_name(&s.remote, &folder_name(&s.path)),
        remote: s.remote.clone(),
        path: Some(s.path.clone()),
        source: Source::Session,
        last_used: None,
    });
    let mut merged: Vec<Repo> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for repo in config.into_iter().chain(discovered).chain(checkouts) {
        match index.get(&key(&repo)) {
            Some(&at) => {
                if merged[at].path.is_none() && repo.path.is_some() {
                    merged[at] = repo;
                }
            }
            None => {
                index.insert(key(&repo), merged.len());
                merged.push(repo);
            }
        }
    }
    for repo in &mut merged {
        repo.last_used = sessions
            .iter()
            .filter(|s| if repo.remote.trim().is_empty() { s.remote.trim().is_empty() && repo.path.as_deref() == Some(s.path.as_str()) } else { remote::equivalent(&repo.remote, &s.remote) })
            .map(|s| s.created_at)
            .max();
    }
    merged.sort_by_cached_key(|r| (Reverse(r.last_used), r.name.to_lowercase()));
    merged
}

#[cfg(test)]
mod tests {
    use serde_json::Map;

    use super::*;

    fn repo_dir(parent: &Path, name: &str, origin: Option<&str>) -> PathBuf {
        let dir = parent.join(name);
        fs::create_dir_all(dir.join(".git")).unwrap();
        let mut config = String::from("[core]\n\tbare = false\n");
        if let Some(url) = origin {
            config.push_str(&format!("[remote \"origin\"]\n\turl = {url}\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n"));
        }
        fs::write(dir.join(".git/config"), config).unwrap();
        dir
    }

    fn found(scan: &Scan) -> Vec<(String, String)> {
        let mut found: Vec<_> = scan.repos.iter().map(|r| (r.name.clone(), r.remote.clone())).collect();
        found.sort();
        found
    }

    #[test]
    fn a_root_lists_its_direct_repositories_only() {
        let root = tempfile::tempdir().unwrap();
        repo_dir(root.path(), "app", Some("git@github.com:acme/app.git"));
        fs::create_dir_all(root.path().join("group")).unwrap();
        repo_dir(&root.path().join("group"), "nested", Some("git@github.com:acme/nested.git"));
        fs::create_dir_all(root.path().join("plain")).unwrap();
        fs::write(root.path().join("file.txt"), "").unwrap();

        let scan = scan_roots(&[root.path().to_owned()]);
        assert_eq!(found(&scan), [("acme/app".to_owned(), "git@github.com:acme/app.git".to_owned())]);
        assert_eq!(scan.repos[0].source, Source::Workspace);
        assert_eq!(scan.repos[0].path.as_deref(), Some(root.path().join("app").to_str().unwrap()));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_repository_folder_is_found() {
        let elsewhere = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let real = repo_dir(elsewhere.path(), "real", Some("https://github.com/acme/linked"));
        std::os::unix::fs::symlink(&real, root.path().join("linked")).unwrap();
        assert_eq!(found(&scan_roots(&[root.path().to_owned()])), [("acme/linked".to_owned(), "https://github.com/acme/linked".to_owned())]);
    }

    #[test]
    fn a_worktree_reads_the_origin_from_the_common_dir() {
        let root = tempfile::tempdir().unwrap();
        let main = repo_dir(root.path(), "main", Some("git@github.com:acme/app.git"));
        let admin = main.join(".git/worktrees/wt");
        fs::create_dir_all(&admin).unwrap();
        fs::write(admin.join("commondir"), "../..\n").unwrap();
        let wt = root.path().join("wt");
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();

        let remotes: Vec<_> = scan_roots(&[root.path().to_owned()]).repos.into_iter().map(|r| (r.name, r.remote)).collect();
        assert_eq!(remotes.iter().filter(|(n, r)| n == "acme/app" && r == "git@github.com:acme/app.git").count(), 2, "{remotes:?}");
    }

    #[test]
    fn a_relative_gitdir_resolves_against_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let module = root.path().join("sub");
        fs::create_dir_all(&module).unwrap();
        fs::create_dir_all(root.path().join("store")).unwrap();
        fs::write(root.path().join("store/config"), "[remote \"origin\"]\nurl = git@host:o/sub.git\n").unwrap();
        fs::write(module.join(".git"), "gitdir: ../store\n").unwrap();
        assert_eq!(found(&scan_roots(&[root.path().to_owned()])), [("o/sub".to_owned(), "git@host:o/sub.git".to_owned())]);
    }

    #[test]
    fn a_repository_without_origin_keeps_its_folder_name() {
        let root = tempfile::tempdir().unwrap();
        repo_dir(root.path(), "scratch", None);
        let scan = scan_roots(&[root.path().to_owned()]);
        assert_eq!(found(&scan), [("scratch".to_owned(), String::new())]);
    }

    #[test]
    fn a_missing_root_is_skipped_and_reported() {
        let root = tempfile::tempdir().unwrap();
        repo_dir(root.path(), "app", Some("git@github.com:acme/app.git"));
        let gone = root.path().join("gone");
        let scan = scan_roots(&[gone.clone(), root.path().to_owned()]);
        assert_eq!(scan.repos.len(), 1);
        assert_eq!(scan.unreadable.len(), 1);
        assert_eq!(scan.unreadable[0].0, gone);
    }

    fn session(remote: &str, path: &str, state: State, at: i64) -> Session {
        Session {
            id: format!("id{at}"),
            machine: crate::LOCAL_MACHINE.into(),
            name: format!("s{at}"),
            slug: format!("s{at}"),
            remote: remote.into(),
            repo: remote::owner_repo(remote),
            path: path.into(),
            owned: true,
            state,
            launch: Default::default(),
            props: Map::new(),
            tags: Vec::new(),
            created_at: Timestamp(at),
            updated_at: Timestamp(at),
            kind: Default::default(),
            workspace: None,
            agent_session_id: None,
            source_item: None,
            token_hash: None,
        }
    }

    fn root_repo(remote: &str, path: &str) -> Repo {
        Repo { machine: crate::LOCAL_MACHINE.into(), name: display_name(remote, &folder_name(path)), remote: remote.into(), path: Some(path.into()), source: Source::Workspace, last_used: None }
    }

    #[test]
    fn equivalent_remotes_merge_and_the_first_source_wins() {
        let config = vec![config_repo("git@github.com:Acme/App.git", Some("/src/app".into()))];
        let roots = vec![root_repo("https://github.com/acme/app", "/code/app")];
        let merged = merge(config, roots, &[]);
        assert_eq!(merged.len(), 1);
        assert_eq!((merged[0].source, merged[0].path.as_deref()), (Source::Config, Some("/src/app")));
    }

    #[test]
    fn a_local_path_wins_over_a_session_clone() {
        let sessions = [session("git@github.com:acme/app.git", "/data/repos/clone", State::Active, 5)];
        let merged = merge(vec![config_repo("git@github.com:acme/app.git", None)], vec![root_repo("https://github.com/acme/app", "/code/app")], &sessions);
        assert_eq!(merged.len(), 1);
        assert_eq!((merged[0].source, merged[0].path.as_deref()), (Source::Workspace, Some("/code/app")));

        let merged = merge(vec![config_repo("git@github.com:acme/app.git", Some("/src/app".into()))], vec![], &sessions);
        assert_eq!((merged[0].source, merged[0].path.as_deref()), (Source::Config, Some("/src/app")));
    }

    #[test]
    fn session_checkouts_fill_in_and_corrupted_ones_do_not() {
        let sessions = [
            session("git@github.com:acme/app.git", "/data/repos/a", State::Recycled, 1),
            session("git@github.com:acme/bad.git", "/data/repos/b", State::Corrupted, 2),
            session("", "/work/adopted", State::Active, 3),
        ];
        let merged = merge(vec![], vec![], &sessions);
        let names: Vec<_> = merged.iter().map(|r| (r.name.as_str(), r.source)).collect();
        assert_eq!(names, [("adopted", Source::Session), ("acme/app", Source::Session)]);
    }

    #[test]
    fn last_used_is_the_newest_session_of_any_state_and_sorts_first() {
        let sessions = [
            session("git@github.com:acme/old.git", "/c/old", State::Recycled, 10),
            session("https://github.com/acme/old", "/c/old2", State::Corrupted, 30),
            session("git@github.com:acme/new.git", "/c/new", State::Active, 20),
        ];
        let roots = vec![
            root_repo("git@github.com:acme/zeta.git", "/r/zeta"),
            root_repo("git@github.com:acme/Alpha.git", "/r/Alpha"),
            root_repo("git@github.com:acme/old.git", "/r/old"),
            root_repo("git@github.com:acme/new.git", "/r/new"),
        ];
        let merged = merge(vec![], roots, &sessions);
        let order: Vec<_> = merged.iter().map(|r| (r.name.as_str(), r.last_used)).collect();
        assert_eq!(order, [("acme/old", Some(Timestamp(30))), ("acme/new", Some(Timestamp(20))), ("acme/Alpha", None), ("acme/zeta", None)]);
    }

    #[test]
    fn entries_without_a_remote_dedupe_by_path() {
        let a = Repo { machine: crate::LOCAL_MACHINE.into(), name: "x".into(), remote: String::new(), path: Some("/r/x".into()), source: Source::Workspace, last_used: None };
        let merged = merge(vec![], vec![a.clone(), a], &[session("", "/r/x", State::Recycled, 7)]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].last_used, Some(Timestamp(7)));
    }
}
