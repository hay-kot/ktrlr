#![cfg(unix)]

mod common;

use common::Scratch;
use serde_json::json;

#[test]
fn tasks_round_trip_through_an_auto_started_daemon() {
    let s = Scratch::new();
    assert!(!s.dir.path().join("s.sock").exists());

    let epic = s.json(&["task", "create", "Ship it", "--type", "epic"]);
    assert!(
        s.dir.path().join("s.sock").exists(),
        "the first op starts the daemon"
    );
    let epic_id = epic["id"].as_str().unwrap().to_string();

    let child = s.json(&["task", "create", "Write it", "--parent-id", &epic_id]);
    let child_id = child["id"].as_str().unwrap().to_string();
    assert_eq!(child["parent_id"], json!(epic_id));

    let listed = s.json(&["task", "list"]).to_string();
    assert!(
        listed.contains(&epic_id) && listed.contains(&child_id),
        "{listed}"
    );

    assert_eq!(s.json(&["task", "show", &child_id])["task"]["id"], json!(child_id));

    let updated = s.json(&["task", "update", &child_id, "--status", "in_progress"]);
    assert_eq!(updated["status"], json!("in_progress"));

    let commented = s
        .json(&["task", "comment", &child_id, "looks fine to me"])
        .to_string();
    assert!(commented.contains("looks fine to me"), "{commented}");
}

#[test]
fn next_assigns_to_the_session_that_asks() {
    let s = Scratch::new();
    let epic_id = s.json(&["task", "create", "Epic", "--type", "epic"])["id"]
        .as_str()
        .unwrap()
        .to_string();
    let child_id = s.json(&["task", "create", "Leaf", "--parent-id", &epic_id])["id"]
        .as_str()
        .unwrap()
        .to_string();

    let output = s.run_as("s1", &["task", "next", &epic_id, "--assign"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let next = common::parse_line(&output.stdout).to_string();
    assert!(next.contains(&child_id) && next.contains("s1"), "{next}");
}

#[test]
fn props_survive_a_round_trip() {
    let s = Scratch::new();
    let task = s.json(&[
        "task",
        "create",
        "With props",
        "--type",
        "epic",
        "--props",
        r#"{"acme.x":1}"#,
    ]);
    let shown = s.json(&["task", "show", task["id"].as_str().unwrap()]);
    assert_eq!(shown["task"]["props"]["acme.x"], json!(1), "{shown}");
}

#[test]
fn errors_exit_with_their_kind() {
    let s = Scratch::new();
    let missing = s.run(&["task", "show", "t-nope0000"]);
    assert_eq!(missing.status.code(), Some(3));
    let error = common::parse_line(&missing.stderr);
    assert_eq!(error["kind"], json!("not_found"));
    assert!(error["hint"].is_string());

    let bad = s.run(&["task", "create", "Orphan"]);
    assert_eq!(
        bad.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&bad.stderr)
    );
    assert_eq!(common::parse_line(&bad.stderr)["kind"], json!("invalid"));

    let usage = s.run(&["task", "create"]);
    assert_eq!(usage.status.code(), Some(2));
}

#[test]
fn session_create_input_checks_a_list_before_any_daemon_starts() {
    let s = Scratch::new();
    let file = s.dir.path().join("sessions.json");
    std::fs::write(&file, r#"[{"name":"a","remote":"r"},{"name":"b"},{"name":"c","path":"/x","remote":"r"}]"#).unwrap();
    let out = s.run(&["session", "create", "--input", file.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    let report = common::parse_line(&out.stderr);
    assert_eq!(report["kind"], json!("invalid"));
    let indexes: Vec<u64> = report["detail"].as_array().unwrap().iter().map(|d| d["index"].as_u64().unwrap()).collect();
    assert_eq!(indexes, [1, 2]);
    assert!(!s.dir.path().join("s.sock").exists(), "a bad input starts no daemon");

    let both = s.run(&["session", "create", "x", "--input", file.to_str().unwrap()]);
    assert_eq!(common::parse_line(&both.stderr)["kind"], json!("invalid"));
}

#[test]
fn task_create_input_makes_a_tree_with_blockers() {
    let s = Scratch::new();
    let file = s.dir.path().join("tree.json");
    std::fs::write(&file, r#"{"title":"Ship","type":"epic","children":[{"ref":"a","title":"Design"},{"ref":"b","title":"Build","blockers":["a"]}]}"#).unwrap();
    let epic = s.json(&["task", "create", "--input", file.to_str().unwrap()]);
    assert_eq!(epic["title"], json!("Ship"));
    let build = s.json(&["task", "show", epic["refs"]["b"].as_str().unwrap()]);
    assert_eq!(build["task"]["blocker_ids"], json!([epic["refs"]["a"]]));

    let both = s.run(&["task", "create", "x", "--input", file.to_str().unwrap()]);
    assert_eq!(common::parse_line(&both.stderr)["kind"], json!("invalid"), "a title flag next to --input is a mistake");
}

#[test]
fn daemon_status_and_stop() {
    let s = Scratch::new();
    let absent = s.run(&["daemon", "status"]);
    assert_eq!(absent.status.code(), Some(5));
    assert_eq!(
        common::parse_line(&absent.stderr)["kind"],
        json!("unavailable")
    );
    assert_eq!(s.json(&["daemon", "stop"]), json!({"stopped": false}));

    s.json(&["task", "create", "Start it", "--type", "epic"]);
    let status = s.json(&["daemon", "status"]);
    let root = s.dir.path().to_str().unwrap();
    assert_eq!(status["socket"], json!(format!("{root}/s.sock")));
    assert_eq!(status["data_home"], json!(format!("{root}/data")));
    assert_eq!(status["config_home"], json!(format!("{root}/config")));

    assert_eq!(s.json(&["daemon", "stop"]), json!({"stopped": true}));
    assert_eq!(s.run(&["daemon", "status"]).status.code(), Some(5));
}

#[test]
fn hive_import_dry_run_reports_the_merge_and_writes_nothing() {
    let s = Scratch::new();
    s.write_file(
        "hive.yaml",
        "agents:\n  default: claude\n  claude:\n    command: claude\n    flags: [\"--x\"]\nrules:\n  - pattern: \".*[:/]acme/.*\"\n    commands: [\"mise trust\"]\n    max_recycled: 2\n",
    );
    let file = s.path("hive.yaml");
    let out = s.run(&["hive", "import", "--groups", "agents,rules", "--file", file.to_str().unwrap(), "--dry-run"]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let printed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(printed["dry_run"], true);
    assert_eq!(printed["results"][0], json!({"key": "agents", "added": ["claude", "default claude"], "kept": [], "skipped": []}));
    assert_eq!(printed["results"][1]["added"], json!(["acme/*"]));
    assert!(printed["dropped"][0].as_str().unwrap().contains("max_recycled"), "{printed}");
    assert!(!s.path("config/daemon.json").exists(), "a dry run writes no config");

    let missing = s.run(&["hive", "import", "--groups", "agents", "--file", "/nonexistent/hive.yaml", "--dry-run"]);
    assert_eq!(missing.status.code(), Some(2), "{}", String::from_utf8_lossy(&missing.stderr));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("/nonexistent/hive.yaml"));
    let look = s.run(&["hive", "import", "--groups", "look", "--file", file.to_str().unwrap()]);
    assert_eq!(look.status.code(), Some(2));
}
