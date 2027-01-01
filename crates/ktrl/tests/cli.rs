mod common;

use common::Scratch;
use serde_json::json;

#[test]
fn tasks_round_trip_through_an_auto_started_daemon() {
    let s = Scratch::new();
    assert!(!s.dir.path().join("s.sock").exists());

    let epic = s.json(&["task", "create", "Ship it", "--type", "epic"]);
    assert!(s.dir.path().join("s.sock").exists(), "the first op starts the daemon");
    let epic_id = epic["id"].as_str().unwrap().to_string();

    let child = s.json(&["task", "create", "Write it", "--parent-id", &epic_id]);
    let child_id = child["id"].as_str().unwrap().to_string();
    assert_eq!(child["parent_id"], json!(epic_id));

    let listed = s.json(&["task", "list"]).to_string();
    assert!(listed.contains(&epic_id) && listed.contains(&child_id), "{listed}");

    assert_eq!(s.json(&["task", "show", &child_id])["task"]["id"], json!(child_id));

    let updated = s.json(&["task", "update", &child_id, "--status", "in_progress"]);
    assert_eq!(updated["status"], json!("in_progress"));

    let commented = s.json(&["task", "comment", &child_id, "looks fine to me"]).to_string();
    assert!(commented.contains("looks fine to me"), "{commented}");
}

#[test]
fn next_assigns_to_the_session_that_asks() {
    let s = Scratch::new();
    let epic_id = s.json(&["task", "create", "Epic", "--type", "epic"])["id"].as_str().unwrap().to_string();
    let child_id = s.json(&["task", "create", "Leaf", "--parent-id", &epic_id])["id"].as_str().unwrap().to_string();

    let output = s.run_as("s1", &["task", "next", &epic_id, "--assign"]);
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    let next = common::parse_line(&output.stdout).to_string();
    assert!(next.contains(&child_id) && next.contains("s1"), "{next}");
}

#[test]
fn props_survive_a_round_trip() {
    let s = Scratch::new();
    let task = s.json(&["task", "create", "With props", "--type", "epic", "--props", r#"{"acme.x":1}"#]);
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
    assert_eq!(bad.status.code(), Some(2), "{}", String::from_utf8_lossy(&bad.stderr));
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

#[cfg(unix)]
#[test]
fn mcp_header_prints_one_header_and_its_error_never_holds_the_output() {
    let s = Scratch::new();
    let ok = s.run(&["mcp-header", "Authorization", r#"printf '{"Authorization":"Bearer %s"}' s3cr3t"#]);
    assert_eq!(ok.status.code(), Some(0), "{}", String::from_utf8_lossy(&ok.stderr));
    assert_eq!(String::from_utf8_lossy(&ok.stdout), "Bearer s3cr3t\n");

    for helper in ["printf s3cr3t; echo s3cr3t >&2; exit 4", "printf s3cr3t", r#"printf '{"Authorization":"s3cr3t","X-Org":"s3cr3t"}'"#] {
        let out = s.run(&["mcp-header", "Authorization", helper]);
        assert_ne!(out.status.code(), Some(0));
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("s3cr3t"), "{}", String::from_utf8_lossy(&out.stderr));
    }
    assert!(!s.dir.path().join("s.sock").exists(), "it starts no daemon");
}

#[test]
fn daemon_status_and_stop() {
    let s = Scratch::new();
    let absent = s.run(&["daemon", "status"]);
    assert_eq!(absent.status.code(), Some(5));
    assert_eq!(common::parse_line(&absent.stderr)["kind"], json!("unavailable"));
    assert_eq!(s.json(&["daemon", "stop"]), json!({"stopped": false}));

    s.json(&["task", "create", "Start it", "--type", "epic"]);
    let status = s.json(&["daemon", "status"]);
    assert_eq!(status["socket"], json!(s.path("s.sock")));
    assert_eq!(status["data_home"], json!(s.path("data")));
    assert_eq!(status["config_home"], json!(s.path("config")));

    assert_eq!(s.json(&["daemon", "stop"]), json!({"stopped": true}));
    assert_eq!(s.run(&["daemon", "status"]).status.code(), Some(5));
}

#[test]
fn notify_takes_every_level_and_refuses_an_unknown_one() {
    let s = Scratch::new();
    for level in ["info", "needs", "error", "success"] {
        let row = s.json(&["notify", "--title", "Built", "--level", level]);
        assert_eq!(row["level"], json!(level), "{row}");
    }
    let loud = s.run(&["notify", "--title", "Built", "--level", "loud"]);
    assert_eq!(loud.status.code(), Some(2), "{}", String::from_utf8_lossy(&loud.stderr));
}

#[test]
fn an_ask_of_several_questions_is_one_ask_with_one_answer_for_all_of_them() {
    let s = Scratch::new();
    s.write_file(
        "questions.json",
        &json!({"questions": [
            {"question": "How should tags be stored?", "header": "Storage", "options": [{"label": "Join table", "description": "easy to filter"}, {"label": "JSON column"}]},
            {"question": "Which checks should run?", "multi": true, "options": [{"label": "Unit"}, {"label": "Box"}, {"label": "iOS"}]},
            {"question": "Add a migration?", "other": false, "options": [{"label": "Yes"}, {"label": "No"}]}]})
        .to_string(),
    );
    let input = s.path("questions.json");
    let made = s.json(&["ask", "create", "--input", input.to_str().unwrap(), "--wait", "0"]);
    assert_eq!(made["status"], "pending", "{made}");
    let asked: Vec<(&str, &str)> = made["questions"].as_array().unwrap().iter().map(|q| (q["id"].as_str().unwrap(), q["question"].as_str().unwrap())).collect();
    assert_eq!(asked, [("q1", "How should tags be stored?"), ("q2", "Which checks should run?"), ("q3", "Add a migration?")], "{made}");
    assert_eq!(s.json(&["ask", "list"])["asks"].as_array().unwrap().len(), 1, "three questions are one ask");
    let row = s.json(&["notification", "list", "--unread"])["notifications"].as_array().unwrap().iter().find(|row| row["source"] == "ask").cloned().expect("the ask's needs row");
    assert_eq!(row["title"], "An agent asks 3 questions", "{row}");

    let id = made["id"].as_str().unwrap();
    let one = s.run(&["ask", "answer", id, "Join table"]);
    assert_ne!(one.status.code(), Some(0), "an answer to one question of three is not sent");
    assert!(String::from_utf8_lossy(&one.stderr).contains("3 questions"), "{}", String::from_utf8_lossy(&one.stderr));
    assert_eq!(s.json(&["ask", "wait", id, "--wait", "0"])["status"], "pending");

    s.json(&["ask", "answer", id, "--to", "q1=a view", "--to", "q2=Unit", "--to", "q2=iOS", "--to", "q3=No"]);
    let answered = s.json(&["ask", "wait", id, "--wait", "0"]);
    assert_eq!(answered["status"], "answered", "{answered}");
    assert_eq!(
        answered["answers"],
        json!([
            {"id": "q1", "question": "How should tags be stored?", "header": "Storage", "picked": [], "other": "a view"},
            {"id": "q2", "question": "Which checks should run?", "picked": ["Unit", "iOS"]},
            {"id": "q3", "question": "Add a migration?", "picked": ["No"]}])
    );
}

#[test]
fn the_command_line_gives_an_ask_its_recommendation_links_and_body_and_sends_words_back() {
    let s = Scratch::new();
    let made = s.json(&[
        "ask",
        "create",
        "Ship it?",
        "--option",
        "Yes",
        "--option",
        "No",
        "--recommend",
        "No",
        "--body",
        "**Friday**",
        "--link",
        "https://example.com/a::b::Notes",
        "--link",
        "http://[::1]:8/x::Local",
        "--link",
        "https://example.com/bare",
        "--wait",
        "0",
    ]);
    assert_eq!(made["questions"][0]["options"], json!([{"label": "Yes"}, {"label": "No", "recommended": true}]), "{made}");
    let links = json!([{"url": "https://example.com/a", "title": "b::Notes"}, {"url": "http://[::1]:8/x", "title": "Local"}, {"url": "https://example.com/bare"}]);
    assert_eq!((&made["links"], made["body"].as_str()), (&links, Some("**Friday**")), "{made}");
    let id = made["id"].as_str().unwrap();
    let replied = s.json(&["ask", "reply", id, "Which branch?"]);
    assert_eq!((replied["status"].as_str(), replied["note"].as_str()), (Some("replied"), Some("Which branch?")), "{replied}");
    assert_eq!(s.json(&["ask", "wait", id, "--wait", "0"]), replied);

    let input = s.path("questions.json");
    std::fs::write(&input, json!([{"question": "Go?", "options": [{"label": "Yes", "recommended": true}, {"label": "No"}]}]).to_string()).unwrap();
    let made = s.json(&["ask", "create", "--input", input.to_str().unwrap(), "--link", "https://example.com/a", "--body", "why", "--wait", "0"]);
    assert_eq!((made["questions"][0]["options"][0]["recommended"].as_bool(), made["body"].as_str(), made["links"].as_array().map(Vec::len)), (Some(true), Some("why"), Some(1)), "{made}");
    let skipped = s.json(&["ask", "cancel", made["id"].as_str().unwrap(), "--note", "not now"]);
    assert_eq!(skipped["note"], "not now", "{skipped}");

    let made = s.json(&["ask", "create", "Sure?", "--option", "Yes", "--option", "No", "--wait", "0"]);
    let answered = s.json(&["ask", "answer", made["id"].as_str().unwrap(), "Yes", "--note", "go on"]);
    assert_eq!((answered["status"].as_str(), answered["note"].as_str()), (Some("answered"), Some("go on")), "{answered}");

    let refused = s.run(&["ask", "create", "Go?", "--option", "Yes", "--option", "No", "--link", "notes.md", "--wait", "0"]);
    assert!(!refused.status.success() && String::from_utf8_lossy(&refused.stderr).contains("http or https"), "{}", String::from_utf8_lossy(&refused.stderr));
}

#[test]
fn an_ask_of_one_question_keeps_its_input_and_its_answer() {
    let s = Scratch::new();
    let made = s.json(&["ask", "create", "Ship it?", "--option", "Yes", "--option", "No::wait a day", "--header", "Release", "--wait", "0"]);
    let options = json!([{"label": "Yes"}, {"label": "No", "description": "wait a day"}]);
    assert_eq!(made["questions"], json!([{"id": "q1", "question": "Ship it?", "header": "Release", "options": options, "other": true}]), "{made}");
    let answered = s.json(&["ask", "answer", made["id"].as_str().unwrap(), "No"]);
    assert_eq!((answered["status"].as_str(), answered["answers"][0]["picked"].clone()), (Some("answered"), json!(["No"])), "{answered}");
    assert_eq!(answered["answers"], json!([{"id": "q1", "question": "Ship it?", "header": "Release", "picked": ["No"]}]));
}

#[test]
fn an_ask_that_waits_is_not_stored_as_one_that_goes_on() {
    let s = Scratch::new();
    let made = s.json(&["ask", "create", "Sure?", "--option", "Yes", "--option", "No", "--wait", "0.2"]);
    assert_eq!(made["status"], "pending", "{made}");
    assert!(made.get("nonblocking").is_none(), "{made}");
}
