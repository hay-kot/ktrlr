use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::share::wire::{DiffFileState, HostMsg};
use gitdiff::{Base, DiffRange, FileDiff, Hunk, Repo, Row, RowKind, Target};
use ktrlr_ops::agent::share::ShareGuestState;

use super::*;
use crate::share::Guest;
use crate::share::gateway::{Out, Outbox};
use crate::share::tests::{endpoint_id, hosted_of, lost_guest};

const KEY: &str = "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA\n-----END RSA PRIVATE KEY-----\n";
const TOKEN: &str = "ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789";

struct Checkout {
    _temp: tempfile::TempDir,
    dir: PathBuf,
}

impl Checkout {
    /// A repo whose first commit holds `files`, and a.txt when none are given.
    fn with(files: &[(&str, &str)]) -> Checkout {
        let temp = tempfile::tempdir().unwrap();
        let dir = dunce::canonicalize(temp.path()).unwrap();
        let checkout = Checkout { _temp: temp, dir };
        checkout.git(&["init", "-b", "main"]);
        let files = if files.is_empty() { &[("a.txt", "one\n")][..] } else { files };
        for (path, text) in files {
            checkout.write(path, text);
        }
        checkout.git(&["add", "."]);
        checkout.git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-m", "first"]);
        checkout
    }

    fn new() -> Checkout {
        Checkout::with(&[])
    }

    fn git(&self, args: &[&str]) {
        let (ok, _, err) = crate::repo_info::git(self.dir.to_str().unwrap(), args).unwrap();
        assert!(ok, "git {args:?}: {err}");
    }

    fn write(&self, path: &str, text: &str) {
        let full = self.dir.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }

    fn remove(&self, path: &str) {
        std::fs::remove_file(self.dir.join(path)).unwrap();
    }

    /// What the worker hands take.
    fn read(&self, diff: &SharedDiff) -> Read {
        let (changes, range) = Repo::new(&self.dir).changes(&Target { base: Base::Uncommitted, ..Target::default() }).unwrap();
        read_of(diff, self.dir.clone(), changes, range)
    }
}

fn diff_on() -> SharedDiff {
    SharedDiff::new("sh-1".into(), "s-1".into(), true, None)
}

fn id_of(diff: &SharedDiff, path: &str) -> Option<String> {
    diff.listed()?.files().iter().find(|file| file.path == path).map(|file| file.id.clone())
}

fn held_paths(diff: &SharedDiff) -> Vec<String> {
    diff.held_back().into_iter().map(|file| file.path).collect()
}

fn state_of(msg: &HostMsg) -> DiffFileState {
    match msg {
        HostMsg::DiffFile { state, .. } => *state,
        other => panic!("not a file of the diff: {other:?}"),
    }
}

/// Lists the diff of `checkout`, reads `path` as a guest would, and answers what went out and what is held after.
fn read_as_a_guest(checkout: &Checkout, path: &str) -> (DiffFileState, Vec<String>) {
    let diff = diff_on();
    diff.take(checkout.read(&diff)).unwrap();
    let id = id_of(&diff, path).unwrap_or_else(|| panic!("{path} is listed, held: {:?}", held_paths(&diff)));
    let state = state_of(&diff.read(&[id], &read_files)[0]);
    (state, held_paths(&diff))
}

#[test]
fn a_guest_reads_only_the_files_the_list_gave_it_an_id_for() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\ntwo\n");
    checkout.write("src/new.rs", "fn main() {}\n");
    let diff = diff_on();
    diff.take(checkout.read(&diff)).unwrap();
    let a = id_of(&diff, "a.txt").expect("a changed file is listed");
    assert!(id_of(&diff, "src/new.rs").is_some(), "a new file that looks like no key is listed");
    let read = diff.read(&[a.clone(), "f-other".into(), "a.txt".into()], &read_files);
    let HostMsg::DiffFile { state: DiffFileState::Text, hunks, .. } = &read[0] else { panic!("{:?}", read[0]) };
    assert_eq!(hunks[0].rows.last().map(|row| row.text.as_str()), Some("two"));
    assert_eq!(state_of(&read[1]), DiffFileState::Gone, "an id of no file of this share");
    assert_eq!(state_of(&read[2]), DiffFileState::Gone, "a path is not an id");
    assert!(diff.may_send(&read[0]));
}

#[test]
fn off_takes_every_id_back_and_an_id_from_before_opens_nothing_after_a_later_on() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\ntwo\n");
    let diff = diff_on();
    diff.take(checkout.read(&diff)).unwrap();
    let a = id_of(&diff, "a.txt").unwrap();
    let read = diff.read(std::slice::from_ref(&a), &read_files);
    assert!(diff.switch(false));
    assert!(!diff.may_send(&read[0]), "a file read before the switch does not go out after it");
    assert!(diff.take(checkout.read(&diff)).is_none(), "nothing is listed while it is off");
    assert_eq!(state_of(&diff.read(std::slice::from_ref(&a), &read_files)[0]), DiffFileState::Gone);
    assert!(diff.switch(true));
    diff.take(checkout.read(&diff)).unwrap();
    assert_ne!(id_of(&diff, "a.txt").as_ref(), Some(&a), "a new on makes new ids");
    assert_eq!(state_of(&diff.read(&[a], &read_files)[0]), DiffFileState::Gone);
}

#[test]
fn a_new_file_named_like_a_key_is_held_until_a_person_says_yes_for_it_as_it_is() {
    let checkout = Checkout::new();
    checkout.write(".env", "TOKEN=1\n");
    let diff = diff_on();
    let moved = diff.take(checkout.read(&diff)).unwrap();
    assert!(moved.held_moved);
    assert_eq!(held_paths(&diff), [".env"]);
    assert_eq!(id_of(&diff, ".env"), None, "a held file is not listed, name and all");
    let version = diff.held_back()[0].version.clone();
    assert!(!diff.show(".env", "an older version"), "a yes for another version is a yes to nothing");
    assert!(diff.show(".env", &version));
    diff.take(checkout.read(&diff)).unwrap();
    assert!(id_of(&diff, ".env").is_some() && held_paths(&diff).is_empty());

    checkout.write(".env", "TOKEN=12345\n");
    diff.take(checkout.read(&diff)).unwrap();
    assert_eq!(held_paths(&diff), [".env"], "the file changed since the yes, so it is held again");
    assert_eq!(id_of(&diff, ".env"), None);
}

#[test]
fn a_modified_tracked_file_named_like_a_key_is_held() {
    let checkout = Checkout::with(&[(".env", "TOKEN=1\n")]);
    checkout.write(".env", "TOKEN=2\n");
    let diff = diff_on();
    diff.take(checkout.read(&diff)).unwrap();
    assert_eq!(held_paths(&diff), [".env"]);
}

#[test]
fn a_deleted_tracked_key_file_is_held_by_its_name_and_by_its_rows() {
    let checkout = Checkout::with(&[("deploy/prod.pem", KEY), ("notes/server.txt", KEY)]);
    checkout.remove("deploy/prod.pem");
    checkout.remove("notes/server.txt");
    let diff = diff_on();
    diff.take(checkout.read(&diff)).unwrap();
    assert_eq!(held_paths(&diff), ["deploy/prod.pem"], "held by name at list time");
    let id = id_of(&diff, "notes/server.txt").expect("a name that looks like no key is listed");
    assert_eq!(state_of(&diff.read(&[id], &read_files)[0]), DiffFileState::Gone, "its deletion rows hold the key");
    assert_eq!(held_paths(&diff), ["deploy/prod.pem", "notes/server.txt"]);
}

#[test]
fn a_token_on_a_deletion_row_holds_the_file() {
    let checkout = Checkout::with(&[("ci.txt", &format!("token {TOKEN}\nrest\n"))]);
    checkout.write("ci.txt", "rest\n");
    assert_eq!(read_as_a_guest(&checkout, "ci.txt"), (DiffFileState::Gone, vec!["ci.txt".to_owned()]));
}

#[test]
fn a_token_on_a_context_row_holds_the_file() {
    let checkout = Checkout::with(&[("ci.txt", &format!("token {TOKEN}\nrest\n"))]);
    checkout.write("ci.txt", &format!("token {TOKEN}\nrest\nmore\n"));
    assert_eq!(read_as_a_guest(&checkout, "ci.txt"), (DiffFileState::Gone, vec!["ci.txt".to_owned()]));
}

#[test]
fn a_token_in_a_hunk_header_holds_the_file() {
    // git ends a hunk header with the nearest line above the hunk that starts with a letter, which is the token's line here.
    let indented = "  x\n".repeat(10);
    let checkout = Checkout::with(&[("ci.txt", &format!("{TOKEN}\n{indented}"))]);
    checkout.write("ci.txt", &format!("{TOKEN}\n{indented}  y\n"));
    let diff = diff_on();
    diff.take(checkout.read(&diff)).unwrap();
    let id = id_of(&diff, "ci.txt").unwrap();
    let read = Repo::new(&checkout.dir);
    let (changes, range) = read.changes(&Target { base: Base::Uncommitted, ..Target::default() }).unwrap();
    let raw = read_files(&checkout.dir, &range, &changes.files);
    assert!(raw[0].hunks[0].header.contains(TOKEN), "the token is only in the header: {:?}", raw[0].hunks[0]);
    assert!(raw[0].hunks.iter().flat_map(|hunk| &hunk.rows).all(|row| !row.text.contains(TOKEN)));
    assert_eq!(state_of(&diff.read(&[id], &read_files)[0]), DiffFileState::Gone);
    assert_eq!(held_paths(&diff), ["ci.txt"]);
}

#[test]
fn a_new_file_whose_first_bytes_hold_a_key_is_held() {
    let checkout = Checkout::new();
    checkout.write("notes/deploy.txt", KEY);
    let diff = diff_on();
    diff.take(checkout.read(&diff)).unwrap();
    assert_eq!(held_paths(&diff), ["notes/deploy.txt"]);
    assert_eq!(diff.held_back()[0].why, "a private key");
}

#[test]
fn a_changed_file_whose_rows_hold_a_key_is_held_when_it_is_read_until_a_yes() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\ntwo\n");
    let diff = diff_on();
    diff.take(checkout.read(&diff)).unwrap();
    let a = id_of(&diff, "a.txt").unwrap();
    let before = diff.read(std::slice::from_ref(&a), &read_files);

    checkout.write("a.txt", &format!("one\n{KEY}"));
    let moved = diff.take(checkout.read(&diff)).unwrap();
    assert!(moved.touched.contains(&a), "a guest with it open gets it again");
    assert_eq!(state_of(&diff.read(std::slice::from_ref(&a), &read_files)[0]), DiffFileState::Gone, "the read held it and sent nothing of it");
    assert_eq!(held_paths(&diff), ["a.txt"]);
    assert!(!diff.may_send(&before[0]), "a read from before the key does not go out either");
    diff.take(checkout.read(&diff)).unwrap();
    assert_eq!(id_of(&diff, "a.txt"), None, "it stays held at the next read of the list");
    let version = diff.held_back()[0].version.clone();
    assert!(diff.show("a.txt", &version));
    diff.take(checkout.read(&diff)).unwrap();
    let a = id_of(&diff, "a.txt").expect("listed after the yes");
    assert_eq!(state_of(&diff.read(&[a], &read_files)[0]), DiffFileState::Text);
}

#[test]
fn a_file_too_large_for_one_frame_goes_as_too_big() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\ntwo\n");
    let diff = diff_on();
    diff.take(checkout.read(&diff)).unwrap();
    let a = id_of(&diff, "a.txt").unwrap();
    let huge = |_: &Path, _: &DiffRange, files: &[gitdiff::ChangedFile]| -> Vec<FileDiff> {
        let row = Row { kind: RowKind::Context, old_line: 1, new_line: 1, text: "\u{1}".repeat(3_000) };
        let hunk = Hunk { header: "@@ -1 +1 @@".into(), rows: vec![row; 400] };
        files.iter().map(|file| FileDiff { path: file.path.clone(), state: gitdiff::FileState::Text, version: "v".into(), hunks: vec![hunk.clone()], error: None }).collect()
    };
    assert_eq!(state_of(&diff.read(&[a], &huge)[0]), DiffFileState::TooBig);
}

#[test]
fn every_guest_let_in_gets_the_list_and_only_one_that_asked_for_a_file_gets_files_with_at_most_sixteen_open() {
    let checkout = Checkout::new();
    for n in 0..20 {
        checkout.write(&format!("f{n:02}.txt"), "x\n");
    }
    let diff = Arc::new(diff_on());
    let (older, mut older_queue) = Outbox::new(64);
    let (newer, mut newer_queue) = Outbox::new(64);
    let (waiting, mut waiting_queue) = Outbox::new(64);
    let endpoint = endpoint_id();
    let allowed = |id, out| Guest { state: ShareGuestState::Allowed, lost: None, out: Some(out), ..lost_guest(id, endpoint, ShareGuestState::Allowed, 0) };
    let requesting = Guest { state: ShareGuestState::Requesting, ..allowed(3, waiting) };
    let mut hosted = hosted_of("sh-1", "s-1", vec![allowed(1, older), allowed(2, newer), requesting]);
    hosted.diff = Some(diff.clone());
    let moved = diff.take(checkout.read(&diff)).unwrap();
    hosted.diff_moved(&moved);
    assert!(matches!(older_queue.frames.try_recv(), Ok(Out::DiffList(_))), "a guest needs the ids before it can ask; an older one skips the frame");
    assert!(matches!(newer_queue.frames.try_recv(), Ok(Out::DiffList(_))));
    assert!(waiting_queue.frames.try_recv().is_err());

    let ids: Vec<String> = diff.listed().unwrap().files().iter().map(|file| file.id.clone()).collect();
    hosted.guest_opens_diff(3, &ids);
    assert!(waiting_queue.frames.try_recv().is_err() && waiting_queue.diff_files.try_recv().is_err(), "a guest that is not let in gets nothing");
    hosted.guest_opens_diff(2, &ids);
    let mut asked = Vec::new();
    while let Ok(id) = newer_queue.diff_files.try_recv() {
        asked.push(id);
    }
    assert_eq!(asked, ids[..MAX_OPEN_DIFF_FILES], "past sixteen open files the rest is not taken");

    hosted.diff_moved(&moved);
    assert!(matches!(newer_queue.frames.try_recv(), Ok(Out::DiffList(_))));
    assert!(matches!(older_queue.frames.try_recv(), Ok(Out::DiffList(_))));
    assert!(older_queue.diff_files.try_recv().is_err(), "files only to a guest that asked for one");
}

/// A Branch read, as the worker makes it: `main` stands in for origin's default branch.
fn read_branch(checkout: &Checkout, diff: &SharedDiff) -> Read {
    let (changes, range) = Repo::new(&checkout.dir).changes(&Target { base: Base::Branch, ..Target::default() }).unwrap();
    read_of(diff, checkout.dir.clone(), changes, range)
}

fn commit(checkout: &Checkout, message: &str) {
    checkout.git(&["add", "-A"]);
    checkout.git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", message]);
}

fn head_of(checkout: &Checkout, rev: &str) -> String {
    let (_, out, _) = crate::repo_info::git(checkout.dir.to_str().unwrap(), &["rev-parse", rev]).unwrap();
    out.trim().to_owned()
}

#[test]
fn a_yes_covers_no_change_made_after_the_list_and_the_list_then_holds_the_new_version() {
    let checkout = Checkout::new();
    checkout.write(".env", "TOKEN=1\n");
    let (nudge, looks) = mpsc::channel();
    let diff = SharedDiff::new("sh-1".into(), "s-1".into(), true, Some(nudge));
    diff.take(checkout.read(&diff)).unwrap();
    let first = diff.held_back()[0].version.clone();
    assert!(diff.show(".env", &first));
    diff.take(checkout.read(&diff)).unwrap();
    let id = id_of(&diff, ".env").expect("listed after the yes");

    checkout.write(".env", &format!("TOKEN={TOKEN}\n"));
    assert_eq!(state_of(&diff.read(std::slice::from_ref(&id), &read_files)[0]), DiffFileState::Gone, "read before the list is read again");
    assert!(diff.rows_of(".env", &read_files).is_none(), "no thread quotes it either");
    assert!(matches!(looks.try_recv(), Ok(Look::Share(_))), "the worker reads the list again");
    diff.take(checkout.read(&diff)).unwrap();
    let held = diff.held_back();
    assert_eq!(held.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), [".env"]);
    assert_ne!(held[0].version, first, "the new list holds the new version for a new yes");
}

#[test]
fn the_version_of_a_tracked_file_names_the_commit_its_old_rows_come_from() {
    let checkout = Checkout::with(&[("a.txt", "one\n"), ("b.txt", "two\n")]);
    checkout.git(&["update-ref", "refs/remotes/origin/main", "main"]);
    checkout.git(&["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);
    checkout.git(&["checkout", "-q", "-b", "work"]);
    checkout.write("c.txt", "three\n");
    commit(&checkout, "work");
    checkout.write("a.txt", "one more\n");
    checkout.remove("b.txt");
    let diff = diff_on();
    let read = read_branch(&checkout, &diff);
    assert_eq!(read.changes.fallback, None, "a branch read: {:?}", read.versions);
    let base = head_of(&checkout, "main");
    let head = head_of(&checkout, "HEAD");
    assert_ne!(base, head);
    assert_eq!(read.base, base, "a branch read starts at the merge base");
    assert!(read.versions["a.txt"].ends_with(&format!("-{base}")), "{:?}", read.versions);
    assert_eq!(read.versions["b.txt"], format!("gone-{base}"), "a deleted file follows the merge base, not HEAD");
    assert!(!read.versions["c.txt"].contains(&base), "a new file has no old rows");

    checkout.git(&["checkout", "-q", "main"]);
    checkout.write("d.txt", "four\n");
    checkout.git(&["add", "d.txt"]);
    checkout.git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "main moves"]);
    checkout.git(&["update-ref", "refs/remotes/origin/main", "main"]);
    checkout.git(&["checkout", "-q", "work"]);
    checkout.git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "merge", "-q", "--no-edit", "main"]);
    let after = read_branch(&checkout, &diff);
    assert_ne!(after.versions["b.txt"], read.versions["b.txt"], "a new merge base is a new version, so an earlier yes no longer holds");
}

#[test]
fn a_list_that_moves_for_another_file_during_a_read_leaves_the_rows_of_an_unchanged_file() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\ntwo\n");
    let diff = diff_on();
    diff.take(checkout.read(&diff)).unwrap();
    let a = id_of(&diff, "a.txt").unwrap();
    let revision = diff.listed().unwrap().revision;
    let moving = |dir: &Path, range: &DiffRange, files: &[ChangedFile]| {
        checkout.write("b.txt", "new\n");
        diff.take(checkout.read(&diff)).unwrap();
        read_files(dir, range, files)
    };
    let read = diff.read(std::slice::from_ref(&a), &moving);
    let now = diff.listed().unwrap().revision;
    assert!(now > revision, "the list moved during the read");
    match &read[0] {
        HostMsg::DiffFile { state: DiffFileState::Text, revision, .. } => assert_eq!(*revision, now, "sent at the list as it is now, so the guest keeps it"),
        other => panic!("a.txt did not change, so its rows go: {other:?}"),
    }
}

#[tokio::test]
async fn a_read_that_fails_answers_at_the_list_revision_it_was_asked_at() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\ntwo\n");
    checkout.write("b.txt", "x\n");
    let diff = Arc::new(diff_on());
    diff.take(checkout.read(&diff)).unwrap();
    checkout.write("b.txt", "y\n");
    diff.take(checkout.read(&diff)).unwrap();
    let revision = diff.listed().unwrap().revision;
    assert!(revision > 1);
    let a = id_of(&diff, "a.txt").unwrap();
    let (asked_tx, asked) = tokio::sync::mpsc::unbounded_channel();
    let (to_writer, mut writer) = tokio::sync::mpsc::channel(1);
    fn broken(_: &Path, _: &DiffRange, _: &[ChangedFile]) -> Vec<FileDiff> {
        panic!("git failed")
    }
    tokio::spawn(feed_with(diff.clone(), asked, Arc::default(), to_writer, broken));
    asked_tx.send(a.clone()).unwrap();
    let got = writer.recv().await.unwrap();
    match &got.msgs[..] {
        [HostMsg::DiffFile { id, state: DiffFileState::Unavailable, revision: at, .. }] => assert_eq!((id, *at), (&a, revision)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_file_held_for_its_rows_leaves_the_list_at_once_and_stays_held_at_later_versions_until_its_rows_are_clean() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\ntwo\n");
    let diff = diff_on();
    diff.take(checkout.read(&diff)).unwrap();
    let a = id_of(&diff, "a.txt").unwrap();
    checkout.write("a.txt", &format!("one\ntoken {TOKEN}\n"));
    diff.take(checkout.read(&diff)).unwrap();
    assert_eq!(state_of(&diff.read(std::slice::from_ref(&a), &read_files)[0]), DiffFileState::Gone);
    assert_eq!(id_of(&diff, "a.txt"), None, "the list a guest gets next no longer names it, before the list is read again");
    let moved = diff.take(checkout.read(&diff)).unwrap();
    assert!(moved.held_moved && moved.gone.contains(&"a.txt".to_owned()), "the host's view and the threads hear of it");

    checkout.write("a.txt", &format!("one more\ntoken {TOKEN}\n"));
    diff.take(checkout.read(&diff)).unwrap();
    assert_eq!(id_of(&diff, "a.txt"), None, "an edit that keeps the key does not put the name back");
    assert_eq!(held_paths(&diff), ["a.txt"]);
    checkout.write("a.txt", "one more\n");
    diff.take(checkout.read(&diff)).unwrap();
    assert!(id_of(&diff, "a.txt").is_some() && held_paths(&diff).is_empty(), "rows that read clean are listed again");
}

#[test]
fn a_yes_is_for_the_content_so_a_swap_that_keeps_size_and_time_goes_nowhere() {
    let checkout = Checkout::new();
    checkout.write(".env", "TOKEN=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n");
    let diff = diff_on();
    diff.take(checkout.read(&diff)).unwrap();
    assert!(diff.show(".env", &diff.held_back()[0].version));
    diff.take(checkout.read(&diff)).unwrap();
    let id = id_of(&diff, ".env").expect("listed after the yes");
    let full = checkout.dir.join(".env");
    let when = std::fs::metadata(&full).unwrap().modified().unwrap();
    checkout.write(".env", &format!("TOKEN={TOKEN}\n"));
    std::fs::File::options().write(true).open(&full).unwrap().set_modified(when).unwrap();
    assert_eq!(std::fs::metadata(&full).unwrap().len(), "TOKEN=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n".len() as u64);
    diff.take(checkout.read(&diff)).unwrap();
    assert_eq!(state_of(&diff.read(&[id], &read_files)[0]), DiffFileState::Gone, "the rows are not the ones the yes was for");
    assert!(diff.rows_of(".env", &read_files).is_none());
}
