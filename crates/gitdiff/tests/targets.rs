use std::path::{Path, PathBuf};
use std::process::Command;

use gitdiff::{Base, ChangedFile, Changes, FileState, FileStatus, GitError, Repo, RowKind, StageState, Target};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "init.defaultBranch")
        .env("GIT_CONFIG_VALUE_0", "main")
        .env("GIT_CONFIG_KEY_1", "commit.gpgsign")
        .env("GIT_CONFIG_VALUE_1", "false")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn write(dir: &Path, name: &str, content: &str) {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

struct Fixture {
    _root: tempfile::TempDir,
    dir: PathBuf,
}

/// A bare origin with one commit on main and a clone of it.
fn clone_of_origin() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let seed = root.path().join("seed");
    std::fs::create_dir(&seed).unwrap();
    git(&seed, &["init", "-q"]);
    write(&seed, "keep.txt", "one\ntwo\nthree\n");
    write(&seed, "gone.txt", "bye\n");
    write(&seed, "moved.txt", "a\nb\nc\nd\ne\nf\n");
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-qm", "base"]);
    let bare = root.path().join("origin.git");
    git(root.path(), &["clone", "-q", "--bare", seed.to_str().unwrap(), bare.to_str().unwrap()]);
    let dir = root.path().join("work");
    git(root.path(), &["clone", "-q", bare.to_str().unwrap(), dir.to_str().unwrap()]);
    Fixture { _root: root, dir }
}

fn on_branch(f: &Fixture) {
    git(&f.dir, &["checkout", "-q", "-b", "feature"]);
}

fn target(base: Base) -> Target {
    Target { base, ..Target::default() }
}

fn read(dir: &Path, target: &Target) -> Changes {
    Repo::new(dir).changes(target).unwrap().0
}

fn paths(changes: &Changes) -> Vec<(&str, FileStatus)> {
    changes.files.iter().map(|f| (f.path.as_str(), f.status)).collect()
}

fn file<'a>(changes: &'a Changes, path: &str) -> &'a ChangedFile {
    changes.files.iter().find(|f| f.path == path).unwrap_or_else(|| panic!("{path} not listed"))
}

#[test]
fn branch_on_the_default_branch_falls_back_to_uncommitted() {
    let f = clone_of_origin();
    write(&f.dir, "keep.txt", "one\nTWO\nthree\n");
    let changes = read(&f.dir, &target(Base::Branch));
    assert_eq!(changes.resolved.base, Base::Uncommitted);
    assert!(changes.fallback.as_deref().unwrap().contains("default branch (main)"));
    assert!(!changes.branch_available);
    assert_eq!((changes.branch.as_str(), changes.default_branch.as_str()), ("main", "main"));
    assert_eq!(paths(&changes), vec![("keep.txt", FileStatus::Modified)]);
    assert!(!changes.commits.is_empty(), "HEAD's history stands in with no merge base");
}

#[test]
fn branch_compares_the_working_tree_with_the_merge_base() {
    let f = clone_of_origin();
    on_branch(&f);
    write(&f.dir, "committed.txt", "x\ny\n");
    git(&f.dir, &["add", "."]);
    git(&f.dir, &["commit", "-qm", "add committed"]);
    write(&f.dir, "keep.txt", "one\ntwo\nthree\nfour\n");
    let changes = read(&f.dir, &target(Base::Branch));
    assert_eq!(changes.resolved.base, Base::Branch);
    assert_eq!(changes.fallback, None);
    assert!(changes.branch_available);
    assert_eq!(paths(&changes), vec![("committed.txt", FileStatus::Added), ("keep.txt", FileStatus::Modified)]);
    assert_eq!(file(&changes, "committed.txt").additions, 2);
    assert_eq!(changes.commits.len(), 1);
    assert_eq!(changes.commits[0].subject, "add committed");
    assert_eq!(changes.commits[0].author, "t");
    assert_eq!(changes.commits[0].id, changes.head);
    assert_eq!(changes.commits[0].body, "");
}

#[test]
fn a_commit_body_reads_without_shifting_the_next_commit() {
    let f = clone_of_origin();
    on_branch(&f);
    write(&f.dir, "a.txt", "a\n");
    git(&f.dir, &["add", "."]);
    git(&f.dir, &["commit", "-qm", "first", "-m", "Why it changed.\n\nA second paragraph."]);
    write(&f.dir, "b.txt", "b\n");
    git(&f.dir, &["add", "."]);
    git(&f.dir, &["commit", "-qm", "second"]);
    let changes = read(&f.dir, &target(Base::Branch));
    let read: Vec<_> = changes.commits.iter().map(|c| (c.subject.as_str(), c.body.as_str(), c.author.as_str())).collect();
    assert_eq!(read, vec![("second", "", "t"), ("first", "Why it changed.\n\nA second paragraph.", "t")]);
}

#[test]
fn a_merge_is_marked_and_shows_what_it_brought_into_the_branch() {
    let f = clone_of_origin();
    on_branch(&f);
    let commit = |name: &str| {
        write(&f.dir, name, "x\n");
        git(&f.dir, &["add", "."]);
        git(&f.dir, &["commit", "-qm", name]);
    };
    commit("first.txt");
    git(&f.dir, &["checkout", "-q", "-b", "side"]);
    commit("side.txt");
    git(&f.dir, &["checkout", "-q", "feature"]);
    commit("second.txt");
    git(&f.dir, &["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
    let branch = read(&f.dir, &target(Base::Branch));
    let listed: Vec<_> = branch.commits.iter().map(|c| (c.subject.as_str(), c.merge)).collect();
    assert_eq!(listed.len(), 4);
    assert_eq!(listed[0], ("merge side", true));
    assert_eq!(listed[3], ("first.txt", false), "a parent never comes before its child");
    assert!(!branch.more_commits);
    let merge = read(&f.dir, &Target { base: Base::Commit, against: None, commit: Some(branch.commits[0].id.clone()), ..Target::default() });
    assert_eq!(merge.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["side.txt"]);
}

#[test]
fn branch_with_no_merge_base_falls_back_and_lists_head_history() {
    let f = clone_of_origin();
    git(&f.dir, &["checkout", "-q", "--orphan", "lonely"]);
    write(&f.dir, "solo.txt", "s\n");
    git(&f.dir, &["add", "solo.txt"]);
    git(&f.dir, &["commit", "-qm", "solo"]);
    let changes = read(&f.dir, &target(Base::Branch));
    assert_eq!(changes.resolved.base, Base::Uncommitted);
    assert!(changes.fallback.as_deref().unwrap().contains("shares no history"));
    assert_eq!(changes.commits.len(), 1);
}

#[test]
fn branch_against_a_chosen_ref() {
    let f = clone_of_origin();
    git(&f.dir, &["checkout", "-q", "-b", "other"]);
    write(&f.dir, "other.txt", "o\n");
    git(&f.dir, &["add", "."]);
    git(&f.dir, &["commit", "-qm", "other"]);
    git(&f.dir, &["checkout", "-q", "-b", "feature"]);
    write(&f.dir, "feature.txt", "f\n");
    git(&f.dir, &["add", "."]);
    git(&f.dir, &["commit", "-qm", "feature"]);

    let chosen = Target { base: Base::Branch, against: Some("refs/heads/other".into()), commit: None, ..Target::default() };
    let changes = read(&f.dir, &chosen);
    assert_eq!(changes.resolved, chosen);
    assert_eq!(paths(&changes), vec![("feature.txt", FileStatus::Added)]);
    let default = read(&f.dir, &target(Base::Branch));
    assert_eq!(paths(&default), vec![("feature.txt", FileStatus::Added), ("other.txt", FileStatus::Added)]);
    assert_eq!(default.resolved.against, None);
}

#[test]
fn an_against_outside_heads_and_remotes_is_ignored() {
    let f = clone_of_origin();
    on_branch(&f);
    write(&f.dir, "new.txt", "n\n");
    git(&f.dir, &["add", "."]);
    git(&f.dir, &["commit", "-qm", "new"]);
    for against in ["--output=/tmp/x", "HEAD", "refs/tags/v1", "refs/heads/missing"] {
        let changes = read(&f.dir, &Target { base: Base::Branch, against: Some(against.into()), commit: None, ..Target::default() });
        assert_eq!(changes.resolved, target(Base::Branch), "{against}");
        assert_eq!(paths(&changes), vec![("new.txt", FileStatus::Added)]);
    }
}

#[test]
fn uncommitted_lists_tracked_changes_and_untracked_files() {
    let f = clone_of_origin();
    write(&f.dir, "keep.txt", "one\ntwo\nthree\nfour\nfive\n");
    std::fs::remove_file(f.dir.join("gone.txt")).unwrap();
    write(&f.dir, "fresh/new.txt", "a\nb\nc");
    write(&f.dir, "ignored.log", "x\n");
    write(&f.dir, ".gitignore", "*.log\n");
    let changes = read(&f.dir, &target(Base::Uncommitted));
    assert_eq!(paths(&changes), vec![(".gitignore", FileStatus::Untracked), ("fresh/new.txt", FileStatus::Untracked), ("gone.txt", FileStatus::Deleted), ("keep.txt", FileStatus::Modified)]);
    let keep = file(&changes, "keep.txt");
    assert_eq!((keep.additions, keep.deletions), (2, 0));
    assert_eq!(file(&changes, "gone.txt").deletions, 1);
    assert_eq!(file(&changes, "fresh/new.txt").additions, 3, "a last line without a newline still counts");
    assert_eq!(file(&changes, "fresh/new.txt").staged, Some(StageState::None));
}

#[test]
fn an_untracked_files_diff_from_its_bytes_is_the_one_file_diffs_reads() {
    let f = clone_of_origin();
    write(&f.dir, "fresh/new.txt", "a\nb\nc");
    write(&f.dir, "fresh/blob.bin", "a\0b");
    let (changes, range) = Repo::new(&f.dir).changes(&target(Base::Uncommitted)).unwrap();
    for path in ["fresh/new.txt", "fresh/blob.bin"] {
        let read = Repo::new(&f.dir).file_diffs(&range, &changes.files, &[path.into()]).remove(0);
        let bytes = std::fs::read(f.dir.join(path)).unwrap();
        assert_eq!(gitdiff::untracked_file_diff(file(&changes, path), &bytes), read, "{path}");
    }
    let big = vec![b'x'; gitdiff::MAX_UNTRACKED_BYTES + 1];
    assert_eq!(gitdiff::untracked_file_diff(file(&changes, "fresh/new.txt"), &big).state, FileState::Truncated);
}

#[test]
fn a_rename_lists_its_old_path_and_diffs_as_a_pure_rename() {
    let f = clone_of_origin();
    git(&f.dir, &["mv", "moved.txt", "renamed.txt"]);
    let (changes, range) = Repo::new(&f.dir).changes(&target(Base::Uncommitted)).unwrap();
    let renamed = file(&changes, "renamed.txt");
    assert_eq!((renamed.status, renamed.old_path.as_deref()), (FileStatus::Renamed, Some("moved.txt")));
    let diffs = Repo::new(&f.dir).file_diffs(&range, &changes.files, &["renamed.txt".into()]);
    assert_eq!(diffs[0].state, FileState::Text);
    assert!(diffs[0].hunks.is_empty());
}

#[test]
fn staged_and_unstaged_split_the_working_tree() {
    let f = clone_of_origin();
    write(&f.dir, "keep.txt", "ONE\ntwo\nthree\n");
    git(&f.dir, &["add", "keep.txt"]);
    write(&f.dir, "moved.txt", "a\nb\nc\nd\ne\nF\n");
    let staged = read(&f.dir, &target(Base::Staged));
    assert_eq!(paths(&staged), vec![("keep.txt", FileStatus::Modified)]);
    assert_eq!(file(&staged, "keep.txt").staged, None, "staged reads are not of the working tree");
    let unstaged = read(&f.dir, &target(Base::Unstaged));
    assert_eq!(paths(&unstaged), vec![("moved.txt", FileStatus::Modified)]);
}

#[test]
fn stage_state_is_none_partial_or_all() {
    let f = clone_of_origin();
    write(&f.dir, "keep.txt", "ONE\ntwo\nthree\n");
    git(&f.dir, &["add", "keep.txt"]);
    write(&f.dir, "moved.txt", "A\nb\nc\nd\ne\nf\n");
    git(&f.dir, &["add", "moved.txt"]);
    write(&f.dir, "moved.txt", "A\nb\nc\nd\ne\nF\n");
    write(&f.dir, "gone.txt", "changed\n");
    let changes = read(&f.dir, &target(Base::Uncommitted));
    assert_eq!(file(&changes, "keep.txt").staged, Some(StageState::All));
    assert_eq!(file(&changes, "moved.txt").staged, Some(StageState::Partial));
    assert_eq!(file(&changes, "gone.txt").staged, Some(StageState::None));
}

#[test]
fn last_commit_and_commit_show_one_commit_against_its_parent() {
    let f = clone_of_origin();
    write(&f.dir, "keep.txt", "one\ntwo\nthree\nfour\n");
    git(&f.dir, &["commit", "-qam", "second"]);
    let second = git(&f.dir, &["rev-parse", "HEAD"]);
    write(&f.dir, "dirty.txt", "ignored by commit reads\n");

    let last = read(&f.dir, &target(Base::LastCommit));
    assert_eq!(last.resolved, Target { base: Base::LastCommit, against: None, commit: Some(second.clone()), ..Target::default() });
    assert_eq!(paths(&last), vec![("keep.txt", FileStatus::Modified)]);

    let first = git(&f.dir, &["rev-parse", "HEAD~1"]);
    let chosen = read(&f.dir, &Target { base: Base::Commit, against: None, commit: Some(first.clone()), ..Target::default() });
    assert_eq!(chosen.resolved.commit.as_deref(), Some(first.as_str()));
    assert_eq!(chosen.files.len(), 3, "the root commit shows as additions");
    assert!(chosen.files.iter().all(|f| f.status == FileStatus::Added));
    assert!(chosen.files.iter().all(|f| f.staged.is_none()));
}

#[test]
fn a_commit_that_no_longer_resolves_reads_as_head() {
    let f = clone_of_origin();
    let head = git(&f.dir, &["rev-parse", "HEAD"]);
    for commit in ["0123456789012345678901234567890123456789", "--output=x", ""] {
        let changes = read(&f.dir, &Target { base: Base::Commit, against: None, commit: Some(commit.into()), ..Target::default() });
        assert_eq!(changes.resolved.commit.as_deref(), Some(head.as_str()), "{commit}");
    }
}

#[test]
fn a_repo_with_no_commits_reads_uncommitted_unstaged_and_staged() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    git(dir, &["init", "-q"]);
    write(dir, "added.txt", "a\nb\n");
    write(dir, "loose.txt", "l\n");
    git(dir, &["add", "added.txt"]);

    let uncommitted = read(dir, &target(Base::Uncommitted));
    assert_eq!(paths(&uncommitted), vec![("added.txt", FileStatus::Added), ("loose.txt", FileStatus::Untracked)]);
    assert_eq!(uncommitted.head, "");
    let staged = read(dir, &target(Base::Staged));
    assert_eq!(paths(&staged), vec![("added.txt", FileStatus::Added)]);
    let unstaged = read(dir, &target(Base::Unstaged));
    assert_eq!(paths(&unstaged), vec![("loose.txt", FileStatus::Untracked)]);
    let branch = read(dir, &target(Base::Branch));
    assert_eq!(branch.resolved.base, Base::Uncommitted);
    assert!(Repo::new(dir).changes(&target(Base::LastCommit)).is_err());
}

#[test]
fn a_repo_with_no_index_file_reads_as_empty() {
    let root = tempfile::tempdir().unwrap();
    git(root.path(), &["init", "-q"]);
    let changes = read(root.path(), &target(Base::Uncommitted));
    assert!(changes.files.is_empty());
}

/// A session may sit on a folder below the root: git names files from the root there, and takes a path from the folder.
#[test]
fn a_folder_below_the_root_reads_its_files_by_their_path_from_the_root() {
    let f = clone_of_origin();
    write(&f.dir, "sub/a.txt", "one\ntwo\n");
    git(&f.dir, &["add", "."]);
    git(&f.dir, &["commit", "-qm", "sub"]);
    write(&f.dir, "sub/a.txt", "one\nTWO\n");
    write(&f.dir, "sub/new.txt", "n\n");
    write(&f.dir, "outside.txt", "not listed: new files are the folder's own\n");
    let folder = f.dir.join("sub");
    let repo = Repo::new(&folder);
    let (changes, range) = repo.changes(&target(Base::Uncommitted)).unwrap();
    assert_eq!(paths(&changes), vec![("sub/a.txt", FileStatus::Modified), ("sub/new.txt", FileStatus::Untracked)]);
    assert_eq!(Path::new(&changes.root).canonicalize().unwrap(), f.dir.canonicalize().unwrap());
    assert_eq!(read(&f.dir, &target(Base::Uncommitted)).root, f.dir.to_string_lossy(), "a folder at the top stays as given");
    assert_eq!(file(&changes, "sub/new.txt").additions, 1);
    let diffs = repo.file_diffs(&range, &changes.files, &["sub/a.txt".into(), "sub/new.txt".into()]);
    let texts: Vec<Vec<&str>> = diffs.iter().map(|d| d.hunks.iter().flat_map(|h| &h.rows).map(|r| r.text.as_str()).collect()).collect();
    assert_eq!(texts, vec![vec!["one", "two", "TWO"], vec!["n"]], "{diffs:?}");
    let rows = repo.context(&range, &changes.files, "sub/a.txt", 1, 1).unwrap();
    assert_eq!(rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["one"]);
}

#[test]
fn a_folder_outside_git_is_not_a_repository() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(Repo::new(root.path()).changes(&target(Base::Branch)).unwrap_err(), GitError::NotARepository);
    assert_eq!(Repo::new(&root.path().join("nope")).changes(&target(Base::Branch)).unwrap_err(), GitError::NotARepository);
}

#[test]
fn text_diffs_carry_hunks_rows_and_a_version() {
    let f = clone_of_origin();
    write(&f.dir, "keep.txt", "one\nTWO\nthree\n");
    write(&f.dir, "fresh.txt", "x\ny\n");
    let repo = Repo::new(&f.dir);
    let (changes, range) = repo.changes(&target(Base::Uncommitted)).unwrap();
    let diffs = repo.file_diffs(&range, &changes.files, &["keep.txt".into(), "fresh.txt".into(), "nope.txt".into()]);
    assert_eq!(diffs.iter().map(|d| (d.path.as_str(), d.state)).collect::<Vec<_>>(), vec![("keep.txt", FileState::Text), ("fresh.txt", FileState::Text), ("nope.txt", FileState::Gone)]);
    let keep = &diffs[0];
    assert_eq!(keep.version.len(), 64);
    let rows: Vec<_> = keep.hunks[0].rows.iter().map(|r| (r.kind, r.old_line, r.new_line, r.text.as_str())).collect();
    assert_eq!(rows, vec![(RowKind::Context, 1, 1, "one"), (RowKind::Deletion, 2, 0, "two"), (RowKind::Addition, 0, 2, "TWO"), (RowKind::Context, 3, 3, "three")]);
    assert_eq!(diffs[1].hunks[0].header, "@@ -0,0 +1,2 @@");
    assert_eq!(diffs[2].version, "");

    write(&f.dir, "keep.txt", "one\nTWO!\nthree\n");
    let (changes2, range2) = repo.changes(&target(Base::Uncommitted)).unwrap();
    let again = repo.file_diffs(&range2, &changes2.files, &["keep.txt".into()]);
    assert_ne!(again[0].version, keep.version);
}

#[test]
fn binary_files_are_binary_tracked_or_not() {
    let f = clone_of_origin();
    std::fs::write(f.dir.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
    git(&f.dir, &["add", "blob.bin"]);
    git(&f.dir, &["commit", "-qm", "blob"]);
    std::fs::write(f.dir.join("blob.bin"), [0u8, 9, 9]).unwrap();
    std::fs::write(f.dir.join("loose.bin"), [0u8, 5]).unwrap();
    let repo = Repo::new(&f.dir);
    let (changes, range) = repo.changes(&target(Base::Uncommitted)).unwrap();
    assert!(file(&changes, "blob.bin").binary && file(&changes, "loose.bin").binary);
    let diffs = repo.file_diffs(&range, &changes.files, &["blob.bin".into(), "loose.bin".into()]);
    assert_eq!(diffs.iter().map(|d| d.state).collect::<Vec<_>>(), vec![FileState::Binary, FileState::Binary]);
}

#[test]
fn a_file_past_the_line_cap_is_truncated_before_its_patch_is_read() {
    let f = clone_of_origin();
    let big: String = (0..20_001).map(|i| format!("line {i}\n")).collect();
    write(&f.dir, "big.txt", &big);
    write(&f.dir, "tracked_big.txt", "x\n");
    git(&f.dir, &["add", "tracked_big.txt"]);
    git(&f.dir, &["commit", "-qm", "t"]);
    write(&f.dir, "tracked_big.txt", &big);
    let repo = Repo::new(&f.dir);
    let (changes, range) = repo.changes(&target(Base::Uncommitted)).unwrap();
    assert_eq!(file(&changes, "big.txt").additions, 20_001);
    let diffs = repo.file_diffs(&range, &changes.files, &["big.txt".into(), "tracked_big.txt".into(), "keep.txt".into()]);
    assert_eq!(diffs[0].state, FileState::Truncated);
    assert_eq!(diffs[1].state, FileState::Truncated);
    assert_eq!(diffs[2].state, FileState::Gone, "keep.txt is not in the list");
    assert!(diffs[0].hunks.is_empty());
}

#[test]
fn a_long_line_is_clipped() {
    let f = clone_of_origin();
    write(&f.dir, "wide.txt", &format!("{}\n", "é".repeat(5000)));
    let repo = Repo::new(&f.dir);
    let (changes, range) = repo.changes(&target(Base::Uncommitted)).unwrap();
    let diffs = repo.file_diffs(&range, &changes.files, &["wide.txt".into()]);
    let text = &diffs[0].hunks[0].rows[0].text;
    assert!(text.len() <= 4000 && !text.is_empty());
}

#[test]
fn a_file_reverted_after_the_list_reads_as_gone() {
    let f = clone_of_origin();
    write(&f.dir, "keep.txt", "one\nTWO\nthree\n");
    write(&f.dir, "loose.txt", "l\n");
    let repo = Repo::new(&f.dir);
    let (changes, range) = repo.changes(&target(Base::Uncommitted)).unwrap();
    git(&f.dir, &["checkout", "--", "keep.txt"]);
    std::fs::remove_file(f.dir.join("loose.txt")).unwrap();
    let diffs = repo.file_diffs(&range, &changes.files, &["keep.txt".into(), "loose.txt".into()]);
    assert_eq!(diffs.iter().map(|d| d.state).collect::<Vec<_>>(), vec![FileState::Gone, FileState::Gone]);
}

#[cfg(unix)]
#[test]
fn an_untracked_symlink_has_no_text() {
    let f = clone_of_origin();
    std::os::unix::fs::symlink("keep.txt", f.dir.join("link")).unwrap();
    let repo = Repo::new(&f.dir);
    let (changes, range) = repo.changes(&target(Base::Uncommitted)).unwrap();
    let diffs = repo.file_diffs(&range, &changes.files, &["link".into()]);
    assert_eq!(diffs[0].state, FileState::Unavailable);
}

#[test]
fn one_batch_answers_many_files_with_odd_names() {
    let f = clone_of_origin();
    write(&f.dir, "[id].vue", "a\n");
    write(&f.dir, "with space.txt", "a\n");
    git(&f.dir, &["add", "."]);
    git(&f.dir, &["commit", "-qm", "odd"]);
    write(&f.dir, "[id].vue", "b\n");
    write(&f.dir, "with space.txt", "b\n");
    write(&f.dir, "keep.txt", "k\n");
    let repo = Repo::new(&f.dir);
    let (changes, range) = repo.changes(&target(Base::Uncommitted)).unwrap();
    let all: Vec<String> = changes.files.iter().map(|f| f.path.clone()).collect();
    let diffs = repo.file_diffs(&range, &changes.files, &all);
    assert_eq!(diffs.len(), 3);
    for diff in &diffs {
        assert_eq!(diff.state, FileState::Text, "{}", diff.path);
        assert_eq!(diff.hunks.len(), 1, "{}", diff.path);
    }
}

#[test]
fn context_reads_the_whole_file_in_a_line_range() {
    let f = clone_of_origin();
    let lines: Vec<String> = (1..=30).map(|i| format!("l{i}")).collect();
    write(&f.dir, "long.txt", &(lines.join("\n") + "\n"));
    git(&f.dir, &["add", "."]);
    git(&f.dir, &["commit", "-qm", "long"]);
    let mut edited = lines.clone();
    edited[14] = "CHANGED".into();
    write(&f.dir, "long.txt", &(edited.join("\n") + "\n"));
    let repo = Repo::new(&f.dir);
    let (changes, range) = repo.changes(&target(Base::Uncommitted)).unwrap();
    let rows = repo.context(&range, &changes.files, "long.txt", 5, 8).unwrap();
    assert_eq!(rows.iter().map(|r| r.new_line).collect::<Vec<_>>(), vec![5, 6, 7, 8]);
    assert!(rows.iter().all(|r| r.kind == RowKind::Context));
    let around = repo.context(&range, &changes.files, "long.txt", 15, 15).unwrap();
    assert_eq!(around.iter().map(|r| (r.kind, r.old_line, r.new_line)).collect::<Vec<_>>(), vec![(RowKind::Deletion, 15, 0), (RowKind::Addition, 0, 15)]);
    assert!(repo.context(&range, &changes.files, "other.txt", 1, 2).is_err());
}

#[test]
fn branches_lists_full_refs_without_symbolic_ones() {
    let f = clone_of_origin();
    on_branch(&f);
    let refs = Repo::new(&f.dir).branches(100).unwrap();
    assert!(refs.contains(&"refs/heads/main".to_owned()));
    assert!(refs.contains(&"refs/heads/feature".to_owned()));
    assert!(refs.contains(&"refs/remotes/origin/main".to_owned()));
    assert!(!refs.iter().any(|r| r.ends_with("origin/HEAD")));
    assert_eq!(Repo::new(&f.dir).branches(1).unwrap().len(), 1);
}

#[test]
fn merge_base_prefers_the_remote_branch_over_a_stale_local_one() {
    let f = clone_of_origin();
    let base = git(&f.dir, &["rev-parse", "HEAD"]);
    on_branch(&f);
    write(&f.dir, "n.txt", "n\n");
    git(&f.dir, &["add", "."]);
    git(&f.dir, &["commit", "-qm", "n"]);
    // Local main moves ahead of origin/main: the merge base with it would be wrong.
    git(&f.dir, &["branch", "-f", "main", "HEAD"]);
    let repo = Repo::new(&f.dir);
    assert_eq!(repo.merge_base("main").as_deref(), Some(base.as_str()));
    assert_eq!(repo.default_branch().as_deref(), Some("main"));
    assert_eq!(repo.merge_base("missing"), None);
}

#[test]
fn a_read_leaves_the_index_alone_and_takes_no_lock() {
    let f = clone_of_origin();
    // Touching a file without changing it makes git want to refresh the index.
    let keep = f.dir.join("keep.txt");
    let contents = std::fs::read(&keep).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(&keep, contents).unwrap();
    write(&f.dir, "keep2.txt", "x\n");
    git(&f.dir, &["add", "keep2.txt"]);
    write(&f.dir, "keep2.txt", "y\n");

    let index = f.dir.join(".git/index");
    let (bytes, modified) = (std::fs::read(&index).unwrap(), std::fs::metadata(&index).unwrap().modified().unwrap());
    let repo = Repo::new(&f.dir);
    for base in [Base::Branch, Base::Uncommitted, Base::Staged, Base::Unstaged, Base::LastCommit] {
        let (changes, range) = repo.changes(&target(base)).unwrap();
        let all: Vec<String> = changes.files.iter().map(|f| f.path.clone()).collect();
        repo.file_diffs(&range, &changes.files, &all);
        assert!(!f.dir.join(".git/index.lock").exists());
    }
    assert_eq!(std::fs::read(&index).unwrap(), bytes);
    assert_eq!(std::fs::metadata(&index).unwrap().modified().unwrap(), modified);
    assert!(!f.dir.join(".git/index.lock").exists());
}

#[test]
fn a_read_does_not_fail_an_agents_own_git_command_holding_the_lock() {
    let f = clone_of_origin();
    write(&f.dir, "keep.txt", "one\nTWO\nthree\n");
    std::fs::write(f.dir.join(".git/index.lock"), "").unwrap();
    let (changes, _) = Repo::new(&f.dir).changes(&target(Base::Uncommitted)).unwrap();
    assert_eq!(paths(&changes), vec![("keep.txt", FileStatus::Modified)]);
}

#[test]
fn a_timeout_kills_the_read() {
    let f = clone_of_origin();
    let err = Repo::new(&f.dir).with_timeout(std::time::Duration::ZERO);
    // List reads keep their own limit, so only a diff read can time out: the file diff of a tracked file.
    write(&f.dir, "keep.txt", "one\nTWO\nthree\n");
    let (changes, range) = Repo::new(&f.dir).changes(&target(Base::Uncommitted)).unwrap();
    let diffs = err.file_diffs(&range, &changes.files, &["keep.txt".into()]);
    assert_eq!(diffs[0].state, FileState::Error);
    assert!(diffs[0].error.as_deref().unwrap().contains("timed out"));
}

#[test]
fn a_submodule_is_a_change_when_its_commit_moves_and_not_for_an_edit_inside_it() {
    let f = clone_of_origin();
    let lib = f.dir.join("lib");
    write(&lib, "f.txt", "one\n");
    git(&lib, &["init", "-q"]);
    git(&lib, &["add", "."]);
    git(&lib, &["commit", "-qm", "f"]);
    git(&f.dir, &["add", "lib"]);
    git(&f.dir, &["commit", "-qm", "add lib"]);
    write(&lib, "f.txt", "two\n");
    assert_eq!(paths(&read(&f.dir, &target(Base::Uncommitted))), []);

    git(&lib, &["commit", "-qam", "moved"]);
    assert_eq!(paths(&read(&f.dir, &target(Base::Uncommitted))), [("lib", FileStatus::Modified)]);
    git(&f.dir, &["add", "lib"]);
    assert_eq!(read(&f.dir, &target(Base::Uncommitted)).files[0].staged, Some(StageState::All));
}

#[test]
fn a_turn_shows_what_changed_between_two_snapshots_and_leaves_the_index_alone() {
    let f = clone_of_origin();
    write(&f.dir, "left.txt", "untracked before the turn\n");
    let repo = Repo::new(&f.dir);
    let from = repo.snapshot().unwrap();
    write(&f.dir, "keep.txt", "one\nTWO\nthree\n");
    write(&f.dir, "src/new.rs", "fn main() {}\n");
    std::fs::remove_file(f.dir.join("gone.txt")).unwrap();
    write(&f.dir, ".gitignore", "target/\n");
    write(&f.dir, "target/out.bin", "built\n");
    let to = repo.snapshot().unwrap();

    let turn = Target { base: Base::Turn, before: Some(from.clone()), after: Some(to.clone()), ..Target::default() };
    let (changes, range) = repo.changes(&turn).unwrap();
    assert_eq!(paths(&changes), vec![(".gitignore", FileStatus::Added), ("gone.txt", FileStatus::Deleted), ("keep.txt", FileStatus::Modified), ("src/new.rs", FileStatus::Added)]);
    assert_eq!((file(&changes, "keep.txt").additions, file(&changes, "keep.txt").deletions), (1, 1));
    assert_eq!(changes.resolved, turn);
    let diffs = repo.file_diffs(&range, &changes.files, &["keep.txt".to_owned()]);
    assert_eq!(diffs[0].state, FileState::Text);
    assert!(diffs[0].hunks[0].rows.iter().any(|r| r.kind == RowKind::Addition && r.text == "TWO"));

    assert_eq!(git(&f.dir, &["diff", "--cached", "--name-only"]), "", "nothing is staged in the real index");
    assert_eq!(git(&f.dir, &["ls-files", "--others", "--exclude-standard"]), ".gitignore\nleft.txt\nsrc/new.rs", "the new files stay untracked");
}

#[test]
fn a_turn_whose_snapshot_is_gone_says_so() {
    let f = clone_of_origin();
    let from = Repo::new(&f.dir).snapshot().unwrap();
    let turn = Target { base: Base::Turn, before: Some(from), after: Some("0".repeat(40)), ..Target::default() };
    match Repo::new(&f.dir).changes(&turn) {
        Err(GitError::Git(why)) => assert!(why.contains("snapshots of this turn are gone"), "{why}"),
        other => panic!("expected the snapshots to be gone, got {other:?}"),
    }
}

#[test]
fn a_folder_outside_git_has_no_snapshot() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(Repo::new(root.path()).snapshot(), Err(GitError::NotARepository));
}
