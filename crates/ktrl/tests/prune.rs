#![cfg(unix)]

mod common;

use common::Scratch;
use serde_json::Value;

fn create(s: &Scratch, args: &[&str]) -> String {
    let mut all = vec!["task", "create"];
    all.extend_from_slice(args);
    s.json(&all)["id"].as_str().unwrap().to_owned()
}

fn finish(s: &Scratch, id: &str, status: &str) {
    s.json(&["task", "update", id, "--status", status]);
}

fn ids(answer: &Value) -> Vec<&str> {
    answer["deleted"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect()
}

#[test]
fn task_prune_takes_finished_items_and_whole_epics_only() {
    let s = Scratch::new();
    let open_epic = create(&s, &["Open epic", "--type", "epic"]);
    let done_under_open = create(&s, &["a", "--parent-id", &open_epic]);
    create(&s, &["b", "--parent-id", &open_epic]);
    let done_epic = create(&s, &["Done epic", "--type", "epic"]);
    let c = create(&s, &["c", "--parent-id", &done_epic]);
    let d = create(&s, &["d", "--parent-id", &done_epic]);
    let lone = create(&s, &["g", "--type", "epic"]);
    create(&s, &["h", "--type", "epic"]);
    finish(&s, &done_under_open, "done");
    finish(&s, &c, "done");
    finish(&s, &d, "cancelled");
    finish(&s, &lone, "done");
    finish(&s, &done_epic, "done");

    assert!(ids(&s.json(&["task", "prune"])).is_empty(), "nothing is a week old");
    let planned = s.json(&["task", "prune", "--older-than", "0s", "--dry-run"]);
    let mut expected = vec![done_under_open.as_str(), c.as_str(), d.as_str(), lone.as_str()];
    expected.sort();
    let mut leaves: Vec<&str> = ids(&planned)[..4].to_vec();
    leaves.sort();
    assert_eq!((leaves, ids(&planned)[4]), (expected, done_epic.as_str()), "the epic goes after its tasks: {planned}");
    assert_eq!(s.json(&["task", "list", "--status", "all"])["tasks"].as_array().unwrap().len(), 8, "a dry run deletes nothing");

    let done_only = s.json(&["task", "prune", "--older-than", "0s", "--status", "done"]);
    assert!(!ids(&done_only).contains(&d.as_str()) && !ids(&done_only).contains(&done_epic.as_str()), "a cancelled task keeps its done epic: {done_only}");
    let pruned = s.json(&["task", "prune", "--older-than", "0s"]);
    assert_eq!(ids(&pruned), [d.as_str(), done_epic.as_str()]);
    let left: Vec<String> = s.json(&["task", "list", "--status", "all"])["tasks"].as_array().unwrap().iter().map(|t| t["title"].as_str().unwrap().to_owned()).collect();
    assert_eq!(left.len(), 3, "the open epic, its open task and h stay: {left:?}");
    assert_ne!(s.run(&["task", "prune", "--older-than", "7w"]).status.code(), Some(0));
}

#[test]
fn session_prune_deletes_old_recycled_sessions_and_never_active_ones() {
    let s = Scratch::new();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().to_string_lossy().into_owned();
    s.seed_session("s-recy0001", "old", &path, sessions::State::Recycled);
    s.seed_session("s-fail0001", "broken", &path, sessions::State::Failed);
    s.seed_session("s-live0001", "live", &path, sessions::State::Active);

    let planned = s.json(&["session", "prune", "--older-than", "0s", "--dry-run"]);
    assert_eq!(ids(&planned), ["local/s-recy0001"], "{planned}");
    let pruned = s.json(&["session", "prune", "--older-than", "0s", "--state", "recycled", "--state", "failed"]);
    let mut gone = ids(&pruned);
    gone.sort();
    assert_eq!(gone, ["local/s-fail0001", "local/s-recy0001"], "{pruned}");
    let left = s.json(&["session", "list", "--state", "all"]);
    let ids_left: Vec<&str> = left["sessions"].as_array().unwrap().iter().map(|v| v["id"].as_str().unwrap()).collect();
    assert_eq!(ids_left, ["local/s-live0001"]);
    assert!(folder.path().is_dir(), "a folder the daemon did not make is never removed");
}
