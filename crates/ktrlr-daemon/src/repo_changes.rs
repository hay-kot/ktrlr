//! `repo.status`, `repo.diff` and `repo.commit`: the changes of a git repository on this machine.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path};
use std::time::Duration;

use ktrlr_ops::agent::repos::{DiffKind, FolderStatus, RepoCommitIn, RepoCommitOut, RepoDiffIn, RepoDiffOut, RepoStatusIn, RepoStatusOut, StatusEntry};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};

use crate::repo_info::{GIT_TIMEOUT, git, git_capped, git_within, one_line};

/// The changes panel and the files tree show at most this many entries.
const MAX_ENTRIES: usize = 5000;
const MAX_DIFF_LINES: usize = 1500;
/// What a diff read keeps of git's output: room for `MAX_DIFF_LINES` long lines, without holding a huge diff whole.
const MAX_DIFF_BYTES: usize = 4 * 1024 * 1024;
/// A whole-file diff shows this much of the text, in characters.
const MAX_WHOLE_CHARS: usize = 400_000;
/// A file bigger than this is not read at all.
const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;
/// A commit may run hooks. The hub forwards `repo.commit` with this much more time, so a slow hook does not look like a lost reply.
pub(crate) const COMMIT_TIMEOUT: Duration = Duration::from_secs(120);

/// Reads write nothing under .git (no index refresh, no lock, no fsmonitor cookie): the
/// folder watch of the app would see it, and every refresh would start the next one.
/// The submodule setting matches the session's git state, so both name the same changes.
pub(crate) const READ_FLAGS: [&str; 7] =
    ["--no-optional-locks", "-c", "core.fsmonitor=false", "-c", "diff.autoRefreshIndex=false", gitdiff::SUBMODULE_COMMITS_ONLY[0], gitdiff::SUBMODULE_COMMITS_ONLY[1]];

fn read_git(root: &str, args: &[&str]) -> Result<String, RpcError> {
    read_git_capped(root, args, usize::MAX)
}

fn read_git_capped(root: &str, args: &[&str], max: usize) -> Result<String, RpcError> {
    let mut full: Vec<&str> = READ_FLAGS.to_vec();
    full.extend_from_slice(args);
    match git_capped(root, &full, GIT_TIMEOUT, max) {
        Some((true, out, _)) => Ok(out),
        Some((false, _, err)) => Err(RpcError::new(ErrorKind::Internal, err.trim())),
        None => Err(RpcError::new(ErrorKind::Unavailable, "git did not run or did not finish in time")),
    }
}

pub(crate) fn status(input: RepoStatusIn) -> Result<RepoStatusOut, RpcError> {
    let answer = |state, root, has_head, entries: Vec<StatusEntry>, total: usize| RepoStatusOut {
        machine: LOCAL.to_owned(),
        path: input.path.clone(),
        state,
        root,
        has_head,
        last_subject: None,
        limited: total > entries.len(),
        total: u32::try_from(total).unwrap_or(u32::MAX),
        entries,
    };
    let ran = git(&input.path, &["rev-parse", "--show-toplevel"]);
    let Some((true, top, _)) = ran else {
        // Only git's own "no" means no repository, as for repo.info.
        let no = ran.is_some_and(|(_, _, err)| err.to_lowercase().contains("not a git repository"));
        return Ok(answer(if no { FolderStatus::Folder } else { FolderStatus::Unknown }, None, false, Vec::new(), 0));
    };
    let root = one_line(&top);
    let printed = read_git(&root, &["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all"])?;
    let all: Vec<&str> = printed.split('\0').filter(|entry| !entry.is_empty()).collect();
    let mut entries: Vec<StatusEntry> =
        all.iter().take(MAX_ENTRIES).map(|entry| StatusEntry { xy: entry.chars().take(2).collect(), path: entry.chars().skip(3).collect(), add: None, del: None, binary: false }).collect();
    let has_head = git(&root, &["rev-parse", "--verify", "HEAD"]).is_some_and(|(ok, _, _)| ok);
    if input.counts {
        attach_counts(&root, has_head, &mut entries)?;
    }
    let last_subject = if has_head { read_git(&root, &["log", "-1", "--format=%s"]).ok().map(|out| one_line(&out)).filter(|subject| !subject.is_empty()) } else { None };
    Ok(RepoStatusOut { last_subject, ..answer(FolderStatus::Repo, Some(root), has_head, entries, all.len()) })
}

struct Counts {
    add: u32,
    del: u32,
    binary: bool,
}

fn attach_counts(root: &str, has_head: bool, entries: &mut [StatusEntry]) -> Result<(), RpcError> {
    let mut counts: HashMap<String, Counts> = HashMap::new();
    if entries.iter().any(|entry| entry.xy != "??") {
        let runs: &[&[&str]] =
            if has_head { &[&["diff", "HEAD", "--numstat", "-z", "--no-renames"]] } else { &[&["diff", "--cached", "--numstat", "-z", "--no-renames"], &["diff", "--numstat", "-z", "--no-renames"]] };
        for args in runs {
            for row in read_git(root, args)?.split('\0') {
                let mut parts = row.splitn(3, '\t');
                let (Some(added), Some(deleted), Some(path)) = (parts.next(), parts.next(), parts.next()) else { continue };
                let seen = counts.entry(path.to_owned()).or_insert(Counts { add: 0, del: 0, binary: false });
                seen.add += added.parse().unwrap_or(0);
                seen.del += deleted.parse().unwrap_or(0);
                // git prints "-" for both numbers of a binary file.
                seen.binary = added == "-";
            }
        }
    }
    for entry in entries {
        let found = counts.get(&entry.path);
        entry.add = Some(found.map_or(0, |c| c.add));
        entry.del = Some(found.map_or(0, |c| c.del));
        entry.binary = found.is_some_and(|c| c.binary);
    }
    Ok(())
}

pub(crate) fn diff(input: RepoDiffIn) -> Result<RepoDiffOut, RpcError> {
    let answer = |kind, lines: Vec<String>, added| RepoDiffOut { machine: LOCAL.to_owned(), kind, lines, added };
    if input.whole {
        return whole_file(&input.path, &input.file).map(|(kind, lines, added)| answer(kind, lines, added));
    }
    let mut args = vec!["diff"];
    if input.has_head {
        args.push("HEAD");
    }
    args.extend(["--no-ext-diff", "--no-textconv", "--no-color", "--", input.file.as_str()]);
    let printed = read_git_capped(&input.path, &args, MAX_DIFF_BYTES)?;
    let all: Vec<&str> = printed.strip_suffix('\n').unwrap_or(&printed).split('\n').collect();
    let Some(first) = all.iter().position(|line| line.starts_with("@@")) else { return Ok(answer(DiffKind::None, Vec::new(), None)) };
    Ok(answer(DiffKind::Text, all[first..].iter().take(MAX_DIFF_LINES).map(|line| (*line).to_owned()).collect(), None))
}

/// The file shown as added lines, for a file git has no diff for.
fn whole_file(root: &str, file: &str) -> Result<(DiffKind, Vec<String>, Option<u32>), RpcError> {
    let inside = Path::new(file).components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if !inside || file.is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, "the file must be a path inside the repository").hint("give it relative to the repository's top folder, without .."));
    }
    // A symlink in the checkout may point anywhere; only a file that resolves inside the repository is read.
    let resolved = dunce::canonicalize(root).and_then(|top| dunce::canonicalize(Path::new(root).join(file)).map(|full| (top, full)));
    let Ok((top, full)) = resolved else { return Ok((DiffKind::Unreadable, Vec::new(), None)) };
    if !full.starts_with(&top) {
        return Err(RpcError::new(ErrorKind::Invalid, "the file must be a path inside the repository").hint("it is a link to a file outside the repository"));
    }
    let mut bytes = Vec::new();
    let read = std::fs::File::open(&full).and_then(|f| f.take(MAX_READ_BYTES + 1).read_to_end(&mut bytes));
    if read.is_err() || bytes.len() as u64 > MAX_READ_BYTES {
        return Ok((DiffKind::Unreadable, Vec::new(), None));
    }
    if bytes.contains(&0) {
        return Ok((DiffKind::Binary, Vec::new(), None));
    }
    let text = String::from_utf8_lossy(&bytes);
    let added = if text.is_empty() { 0 } else { text.split('\n').count() - usize::from(text.ends_with('\n')) };
    let shown: String = text.chars().take(MAX_WHOLE_CHARS).collect();
    let body = shown.strip_suffix('\n').unwrap_or(&shown);
    let lines = std::iter::once(format!("@@ -0,0 +1,{added} @@")).chain(body.split('\n').map(|line| format!("+{line}"))).take(MAX_DIFF_LINES).collect();
    Ok((DiffKind::Text, lines, Some(u32::try_from(added).unwrap_or(u32::MAX))))
}

pub(crate) fn commit(input: RepoCommitIn) -> Result<RepoCommitOut, RpcError> {
    for args in [vec!["add", "-A"], vec!["commit", "-m", input.message.as_str()]] {
        match git_within(&input.path, &args, COMMIT_TIMEOUT) {
            Some((true, _, _)) => {}
            Some((false, out, err)) => {
                let said = if err.trim().is_empty() { out } else { err };
                let said = said.trim();
                return Err(RpcError::new(ErrorKind::Conflict, if said.is_empty() { format!("git {} failed", args[0]) } else { said.to_owned() }));
            }
            None => return Err(RpcError::new(ErrorKind::Unavailable, format!("git {} did not run or did not finish in time", args[0]))),
        }
    }
    Ok(RepoCommitOut { machine: LOCAL.to_owned(), path: input.path })
}

#[cfg(test)]
mod tests {
    use test_support::git as run;

    use super::*;

    fn repo() -> (tempfile::TempDir, std::path::PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap().join("repo");
        std::fs::create_dir(&root).unwrap();
        run(&root, &["init", "-b", "main"]);
        (temp, root)
    }

    fn ask_status(path: &Path, counts: bool) -> RepoStatusOut {
        status(RepoStatusIn { path: path.to_str().unwrap().to_owned(), machine: LOCAL.to_owned(), counts }).unwrap()
    }

    fn row<'a>(out: &'a RepoStatusOut, path: &str) -> &'a StatusEntry {
        out.entries.iter().find(|e| e.path == path).unwrap_or_else(|| panic!("no {path} in {:?}", out.entries))
    }

    fn ask_diff(root: &Path, file: &str, whole: bool, has_head: bool) -> Result<RepoDiffOut, RpcError> {
        diff(RepoDiffIn { path: root.to_str().unwrap().to_owned(), file: file.to_owned(), machine: LOCAL.to_owned(), whole, has_head })
    }

    #[test]
    fn status_lists_staged_unstaged_untracked_and_deleted_entries_with_counts() {
        let (_temp, root) = repo();
        for name in ["kept", "edited", "gone", "staged"] {
            std::fs::write(root.join(name), "one\ntwo\n").unwrap();
        }
        run(&root, &["add", "-A"]);
        run(&root, &["commit", "-m", "base"]);
        std::fs::write(root.join("edited"), "one\nTWO\nthree\n").unwrap();
        std::fs::remove_file(root.join("gone")).unwrap();
        std::fs::write(root.join("staged"), "one\n").unwrap();
        run(&root, &["add", "staged"]);
        std::fs::create_dir(root.join("dir")).unwrap();
        std::fs::write(root.join("dir/new.txt"), "x\n").unwrap();
        let sub = root.join("dir");

        let out = ask_status(&sub, true);
        // git writes `C:/...` on Windows: compared as paths, it matches the backslashed one.
        assert_eq!((out.state, out.root.as_deref().map(Path::new), out.has_head, out.machine.as_str()), (FolderStatus::Repo, Some(root.as_path()), true, LOCAL));
        assert_eq!((out.total, out.limited, out.entries.len()), (4, false, 4));
        assert_eq!(out.last_subject.as_deref(), Some("base"));
        assert_eq!(row(&out, "edited").xy, " M");
        assert_eq!((row(&out, "edited").add, row(&out, "edited").del), (Some(2), Some(1)));
        assert_eq!(row(&out, "gone").xy, " D");
        assert_eq!((row(&out, "gone").add, row(&out, "gone").del), (Some(0), Some(2)));
        assert_eq!((row(&out, "staged").xy.as_str(), row(&out, "staged").del), ("M ", Some(1)));
        assert_eq!(
            (row(&out, "dir/new.txt").xy.as_str(), row(&out, "dir/new.txt").add, row(&out, "dir/new.txt").del),
            ("??", Some(0), Some(0)),
            "untracked files are listed one by one, with no numstat row"
        );

        let plain = ask_status(&root, false);
        assert!(plain.entries.iter().all(|e| e.add.is_none() && e.del.is_none() && !e.binary), "{:?}", plain.entries);
    }

    #[test]
    fn a_submodule_is_listed_when_its_commit_moves_and_not_for_an_edit_inside_it() {
        let (_temp, root) = repo();
        let lib = root.join("lib");
        std::fs::create_dir(&lib).unwrap();
        test_support::repo_with_commit(&lib);
        run(&root, &["add", "lib"]);
        run(&root, &["commit", "-m", "base"]);
        std::fs::write(lib.join("new.txt"), "x\n").unwrap();
        assert_eq!(ask_status(&root, true).total, 0);

        run(&lib, &["add", "."]);
        run(&lib, &["commit", "-m", "moved"]);
        assert_eq!(row(&ask_status(&root, true), "lib").xy, " M");
        run(&root, &["add", "lib"]);
        let staged = ask_status(&root, true);
        assert_eq!((row(&staged, "lib").xy.as_str(), row(&staged, "lib").add), ("M ", Some(1)));
        assert_eq!(ask_diff(&root, "lib", false, true).unwrap().kind, DiffKind::Text);
    }

    #[test]
    fn counts_without_a_first_commit_sum_the_index_and_the_work_tree() {
        let (_temp, root) = repo();
        std::fs::write(root.join("a"), "1\n2\n").unwrap();
        run(&root, &["add", "a"]);
        std::fs::write(root.join("a"), "1\n2\n3\n").unwrap();
        let out = ask_status(&root, true);
        assert!(!out.has_head);
        assert_eq!(out.last_subject, None, "no commit, no subject");
        assert_eq!(row(&out, "a").xy, "AM");
        assert_eq!((row(&out, "a").add, row(&out, "a").del), (Some(3), Some(0)), "2 added in the index, then 1 more in the work tree");
    }

    #[test]
    fn a_binary_file_has_no_line_counts_and_says_so() {
        let (_temp, root) = repo();
        std::fs::write(root.join("blob"), [0u8, 1, 2]).unwrap();
        run(&root, &["add", "blob"]);
        run(&root, &["commit", "-m", "base"]);
        std::fs::write(root.join("blob"), [0u8, 9, 9, 9]).unwrap();
        let out = ask_status(&root, true);
        assert_eq!((row(&out, "blob").binary, row(&out, "blob").add, row(&out, "blob").del), (true, Some(0), Some(0)));
    }

    #[test]
    fn a_clean_repo_a_plain_folder_and_a_missing_folder_answer_by_state() {
        let (temp, root) = repo();
        let clean = ask_status(&root, true);
        assert_eq!((clean.state, clean.entries.len(), clean.total, clean.has_head), (FolderStatus::Repo, 0, 0, false));
        let plain = dunce::canonicalize(temp.path()).unwrap();
        let out = ask_status(&plain, true);
        assert_eq!((out.state, out.root, out.entries.len()), (FolderStatus::Folder, None, 0));
        assert_eq!(ask_status(&plain.join("missing"), false).state, FolderStatus::Unknown);
    }

    #[test]
    fn a_repo_git_cannot_read_status_for_is_an_error_with_gits_message() {
        let (_temp, root) = repo();
        std::fs::write(root.join(".git/index"), "not an index").unwrap();
        let input = RepoStatusIn { path: root.to_str().unwrap().to_owned(), machine: LOCAL.to_owned(), counts: false };
        let error = status(input).unwrap_err();
        assert!(!error.message.is_empty(), "{error:?}");
    }

    #[test]
    fn a_whole_diff_shows_an_untracked_text_file_as_added_lines() {
        let (_temp, root) = repo();
        std::fs::write(root.join("new.txt"), "a\nb\n").unwrap();
        let out = ask_diff(&root, "new.txt", true, false).unwrap();
        assert_eq!((out.kind, out.added, out.lines), (DiffKind::Text, Some(2), vec!["@@ -0,0 +1,2 @@".to_owned(), "+a".to_owned(), "+b".to_owned()]));
        let big: String = (0..2000).map(|n| format!("{n}\n")).collect();
        std::fs::write(root.join("big.txt"), big).unwrap();
        let out = ask_diff(&root, "big.txt", true, false).unwrap();
        assert_eq!((out.added, out.lines.len()), (Some(2000), 1500));
    }

    #[test]
    fn a_whole_diff_tells_binary_and_unreadable_files_apart() {
        let (_temp, root) = repo();
        std::fs::write(root.join("blob"), [1u8, 0, 2]).unwrap();
        assert_eq!(ask_diff(&root, "blob", true, false).unwrap().kind, DiffKind::Binary);
        assert_eq!(ask_diff(&root, "missing", true, false).unwrap().kind, DiffKind::Unreadable);
    }

    #[test]
    fn a_whole_diff_refuses_a_file_outside_the_repository() {
        let (_temp, root) = repo();
        std::fs::write(root.parent().unwrap().join("secret"), "x").unwrap();
        for file in ["../secret", "a/../../secret", "/etc/hosts"] {
            let error = ask_diff(&root, file, true, false).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Invalid, "{file}: {error:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_whole_diff_refuses_a_link_that_points_outside_the_repository() {
        let (_temp, root) = repo();
        std::fs::write(root.parent().unwrap().join("secret"), "x").unwrap();
        std::os::unix::fs::symlink("../secret", root.join("out")).unwrap();
        let error = ask_diff(&root, "out", true, false).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Invalid, "{error:?}");
        std::fs::write(root.join("real"), "y\n").unwrap();
        std::os::unix::fs::symlink("real", root.join("in")).unwrap();
        assert_eq!(ask_diff(&root, "in", true, false).unwrap().lines, ["@@ -0,0 +1,1 @@", "+y"], "a link inside the repository is still read");
    }

    #[test]
    fn a_diff_of_a_tracked_change_starts_at_its_first_hunk() {
        let (_temp, root) = repo();
        std::fs::write(root.join("a"), "1\n2\n").unwrap();
        run(&root, &["add", "a"]);
        run(&root, &["commit", "-m", "base"]);
        std::fs::write(root.join("a"), "1\nTWO\n").unwrap();
        let out = ask_diff(&root, "a", false, true).unwrap();
        assert_eq!(out.kind, DiffKind::Text);
        assert!(out.lines[0].starts_with("@@ "), "{:?}", out.lines);
        assert!(out.lines.contains(&"-2".to_owned()) && out.lines.contains(&"+TWO".to_owned()), "{:?}", out.lines);
        assert_eq!(ask_diff(&root, "a", false, false).unwrap().kind, DiffKind::Text, "without HEAD in the question, the diff is against the index");

        std::fs::write(root.join("a"), "1\n2\n").unwrap();
        assert_eq!(ask_diff(&root, "a", false, true).unwrap().kind, DiffKind::None);
    }

    #[test]
    fn a_commit_stages_everything_and_a_second_one_fails_with_gits_message() {
        let (_temp, root) = repo();
        run(&root, &["config", "user.name", "t"]);
        run(&root, &["config", "user.email", "t@example.com"]);
        run(&root, &["config", "commit.gpgsign", "false"]);
        std::fs::write(root.join("a"), "1\n").unwrap();
        let path = root.to_str().unwrap().to_owned();
        let done = commit(RepoCommitIn { path: path.clone(), message: "first".to_owned(), machine: LOCAL.to_owned() }).unwrap();
        assert_eq!((done.machine.as_str(), done.path.as_str()), (LOCAL, path.as_str()));
        let clean = ask_status(&root, true);
        assert_eq!((clean.entries.len(), clean.has_head), (0, true));

        let error = commit(RepoCommitIn { path, message: "again".to_owned(), machine: LOCAL.to_owned() }).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Conflict);
        assert!(error.message.contains("nothing to commit"), "{error:?}");
    }
}
