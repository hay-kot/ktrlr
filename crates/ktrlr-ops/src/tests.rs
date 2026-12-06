use std::collections::HashSet;

use clap::Command;
use serde_json::{Value, json};

use crate::{Catalog, Layer, cli, mcp};

fn root() -> Command {
    cli::command(&Catalog::all(), Command::new("ktrl"))
}

fn input(args: &[&str]) -> Result<Value, ktrlr_proto::RpcError> {
    let catalog = Catalog::all();
    let matches = root()
        .try_get_matches_from(std::iter::once("ktrl").chain(args.iter().copied()))
        .expect("args parse");
    cli::matched(&catalog, &matches)
        .expect("an op matched")
        .map(|(_, value)| value)
}

#[test]
fn op_names_are_resource_verb_with_unique_cli_paths() {
    let catalog = Catalog::all();
    let mut paths = HashSet::new();
    for op in catalog.iter() {
        let (resource, verb) = op.spec.name.split_once('.').expect("<resource>.<verb>");
        assert!(
            !resource.is_empty() && !verb.is_empty() && !verb.contains('.'),
            "{}",
            op.spec.name
        );
        assert!(
            paths.insert(cli::cli_path(op.spec.name)),
            "duplicate cli path for {}",
            op.spec.name
        );
    }
}

#[test]
fn schemas_are_objects() {
    for op in Catalog::all().iter() {
        assert_eq!(
            (op.input_schema)()["type"],
            "object",
            "{} input",
            op.spec.name
        );
        assert_eq!(
            (op.output_schema)()["type"],
            "object",
            "{} output",
            op.spec.name
        );
    }
}

#[test]
fn select_filters_by_toolset() {
    let catalog = Catalog::all();
    assert_eq!(
        catalog
            .select(&["tasks".to_string()])
            .unwrap()
            .iter()
            .count(),
        10
    );
    assert!(catalog.select(&["nope".to_string()]).is_err());
}

#[test]
fn clap_command_is_consistent() {
    root().debug_assert();
}

#[test]
fn create_input_omits_unset_options() {
    assert_eq!(
        input(&[
            "task", "create", "x", "--type", "epic", "--tag", "a", "--tag", "b"
        ])
        .unwrap(),
        json!({ "title": "x", "type": "epic", "tags": ["a", "b"] })
    );
    assert_eq!(
        input(&["task", "create", "x", "--parent-id", "t-1"]).unwrap(),
        json!({ "title": "x", "parent_id": "t-1" })
    );
}

#[test]
fn comment_message_is_one_argument() {
    assert_eq!(
        input(&["task", "comment", "t-1", "hi there"]).unwrap(),
        json!({ "id": "t-1", "message": "hi there" })
    );
}

#[test]
fn other_ops_build_minimal_input() {
    assert_eq!(input(&["task", "list"]).unwrap(), json!({}));
    assert_eq!(
        input(&[
            "task",
            "list",
            "t-1",
            "--status",
            "in_progress",
            "--tag",
            "a"
        ])
        .unwrap(),
        json!({ "epic_id": "t-1", "status": "in_progress", "tags": ["a"] })
    );
    assert_eq!(
        input(&["task", "show", "t-1"]).unwrap(),
        json!({ "id": "t-1" })
    );
    assert_eq!(
        input(&["task", "next", "--assign"]).unwrap(),
        json!({ "assign": true })
    );
    assert_eq!(
        input(&[
            "task",
            "update",
            "t-1",
            "--status",
            "done",
            "--add-tag",
            "x",
            "--add-blocker",
            "t-2"
        ])
        .unwrap(),
        json!({ "id": "t-1", "status": "done", "add_blocker": "t-2", "add_tag": ["x"] })
    );
}

#[test]
fn validation_errors_are_invalid() {
    for args in [
        &["task", "create", "  ", "--type", "epic"][..],
        &["task", "create", "x"],
        &["task", "update", "t-1"],
        &["task", "update", "t-1", "--assign", "--unassign"],
        &[
            "task",
            "update",
            "t-1",
            "--add-blocker",
            "a",
            "--remove-blocker",
            "b",
        ],
        &["task", "update", "t-1", "--title", ""],
    ] {
        assert_eq!(
            input(args).unwrap_err().kind(),
            ktrlr_proto::ErrorKind::Invalid,
            "{args:?}"
        );
    }
}

#[test]
fn mcp_tools_follow_protocol_version() {
    let catalog = Catalog::all();
    let old = mcp::tools(&catalog, "2024-11-05");
    assert_eq!(old.len(), catalog.iter().count());
    for tool in &old {
        assert!(tool.get("outputSchema").is_none() && tool.get("title").is_none());
    }
    let new = mcp::tools(&catalog, "2025-06-18");
    let create = new.iter().find(|t| t["name"] == "task_create").unwrap();
    assert!(create["outputSchema"].is_object());
    assert_eq!(create["title"], "Create a task or an epic");
    assert_eq!(create["annotations"]["readOnlyHint"], false);
    assert_eq!(
        new.iter().find(|t| t["name"] == "task_list").unwrap()["annotations"]["readOnlyHint"],
        true
    );
    assert!(mcp::tool_op(&catalog, "task_comment").is_some());
    assert!(mcp::tool_op(&catalog, "task.comment").is_none());
}

#[test]
fn update_help_lists_flags() {
    let mut command = root();
    let update = command
        .find_subcommand_mut("task")
        .unwrap()
        .find_subcommand_mut("update")
        .unwrap();
    let help = update.render_long_help().to_string();
    assert!(help.contains("--add-tag"));
}

#[test]
fn select_accepts_layer_names() {
    let catalog = Catalog::all();
    assert_eq!(
        catalog
            .select(&["core".to_string()])
            .unwrap()
            .iter()
            .count(),
        55
    );
    assert_eq!(
        catalog
            .select(&["agent".to_string()])
            .unwrap()
            .iter()
            .count(),
        73
    );
    assert_eq!(catalog.layer(Layer::Core).iter().count(), 55);
    assert_eq!(catalog.layer(Layer::Agent).iter().count(), 73);
}

#[test]
fn props_flag_parses_a_json_object() {
    assert_eq!(
        input(&["task", "comment", "t-1", "m", "--props", r#"{"acme.k":1}"#]).unwrap(),
        json!({ "id": "t-1", "message": "m", "props": { "acme.k": 1 } })
    );
    assert_eq!(
        input(&["task", "update", "t-1", "--props", r#"{"a":null}"#]).unwrap(),
        json!({ "id": "t-1", "props": { "a": null } })
    );
    for bad in ["[1]", "3", "nope"] {
        let err = root()
            .try_get_matches_from(["ktrl", "task", "update", "t-1", "--props", bad])
            .unwrap_err();
        assert!(err.to_string().contains("props"), "{err}");
    }
    let schema = (Catalog::all().get("task.create").unwrap().input_schema)();
    assert!(
        schema["properties"]["props"].to_string().contains("object"),
        "{schema}"
    );
}

#[test]
fn describe_is_sorted_and_deterministic() {
    let catalog = Catalog::all();
    let described = catalog.describe();
    assert_eq!(described, catalog.describe());
    let names: Vec<&str> = described
        .as_array()
        .unwrap()
        .iter()
        .map(|op| op["name"].as_str().unwrap())
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted);
    let comment = described
        .as_array()
        .unwrap()
        .iter()
        .find(|op| op["name"] == "task.comment")
        .unwrap();
    assert_eq!(
        (
            comment["layer"].as_str(),
            comment["effect"].as_str(),
            comment["toolset"].as_str()
        ),
        (Some("core"), Some("write"), Some("tasks"))
    );
}

#[test]
fn session_and_terminal_inputs_build_from_the_command_line() {
    assert_eq!(
        input(&["session", "create", "fix menu", "--remote", "git@github.com:a/b.git", "--terminal", "api", "--terminal", "ui"]).unwrap(),
        json!({"name": "fix menu", "remote": "git@github.com:a/b.git", "terminal": ["api", "ui"]})
    );
    assert_eq!(
        input(&["session", "send", "s-1", "go on", "--wait", "--if", "idle"]).unwrap(),
        json!({"session": "s-1", "text": "go on", "wait": true, "if": "idle"})
    );
    assert_eq!(input(&["session", "send", "s-1", "--key", "escape"]).unwrap(), json!({"session": "s-1", "key": ["escape"]}));
    assert_eq!(input(&["terminal", "keys", "t1", "up", "enter"]).unwrap(), json!({"terminal": "t1", "keys": ["up", "enter"]}));
    assert_eq!(
        input(&["session", "update", "s-1", "--name", "new", "--props", r#"{"ktrlr.color":"red","old":null}"#]).unwrap(),
        json!({"id": "s-1", "name": "new", "props": {"ktrlr.color": "red", "old": null}})
    );
    assert_eq!(input(&["terminal", "list", "--label", "ktrlr.session=s-1"]).unwrap(), json!({"label": ["ktrlr.session=s-1"]}));
}

#[test]
fn session_and_terminal_inputs_are_checked() {
    let kind = |args: &[&str]| input(args).unwrap_err().kind();
    assert_eq!(kind(&["session", "create", "x"]), ktrlr_proto::ErrorKind::Invalid, "remote or path");
    assert_eq!(kind(&["session", "create", "x", "--path", "/w", "--remote", "r"]), ktrlr_proto::ErrorKind::Invalid);
    assert_eq!(kind(&["session", "create", "x", "--path", "/w", "--no-agent", "--prompt", "p"]), ktrlr_proto::ErrorKind::Invalid);
    assert_eq!(kind(&["session", "create", "x", "--path", "/w", "--terminal", "a b"]), ktrlr_proto::ErrorKind::Invalid);
    assert_eq!(kind(&["session", "update", "s-1"]), ktrlr_proto::ErrorKind::Invalid, "nothing to change");
    assert_eq!(kind(&["session", "update", "s-1", "--name", "a?b"]), ktrlr_proto::ErrorKind::Invalid);
    assert_eq!(kind(&["session", "send", "s-1"]), ktrlr_proto::ErrorKind::Invalid);
    assert_eq!(kind(&["session", "send", "s-1", "hi", "--key", "enter"]), ktrlr_proto::ErrorKind::Invalid);
    assert_eq!(kind(&["session", "send", "s-1", "--key", "enter", "--wait"]), ktrlr_proto::ErrorKind::Invalid);
    assert_eq!(kind(&["terminal", "send", "t1", "hi", "--if", "blocked"]), ktrlr_proto::ErrorKind::Invalid);
    assert_eq!(kind(&["terminal", "list", "--label", "nokey"]), ktrlr_proto::ErrorKind::Invalid);
}

#[test]
fn run_exec_takes_the_command_line_as_argv() {
    assert_eq!(
        input(&["run", "exec", "--title", "build", "--cwd", "/w", "git", "fetch", "--all"]).unwrap(),
        json!({"title": "build", "cwd": "/w", "argv": ["git", "fetch", "--all"]})
    );
}

#[test]
fn run_inputs_are_checked() {
    use crate::Validate;
    use crate::core::runs::{RunExecIn, RunListIn, RunLogsIn};
    let exec = |argv: &[&str]| RunExecIn { title: None, cwd: None, machine: None, argv: argv.iter().map(|a| a.to_string()).collect() };
    assert!(exec(&["ls"]).validate().is_ok());
    assert!(exec(&[]).validate().is_err());
    assert!(exec(&[" "]).validate().is_err());
    let list = |limit| RunListIn { session: None, batch: None, kind: None, status: None, machine: None, limit };
    assert!(list(Some(500)).validate().is_ok());
    assert!(list(Some(0)).validate().is_err());
    assert!(list(Some(501)).validate().is_err());
    let logs = |after| RunLogsIn { run: "r-1".into(), after, limit: None };
    assert!(logs(Some(0)).validate().is_ok());
    assert!(logs(Some(-1)).validate().is_err());
}

#[test]
fn session_tag_flags_build_the_tag_fields() {
    assert_eq!(
        input(&["session", "create", "s", "--path", "/w", "--tag", "x", "--tag", "y"]).unwrap(),
        json!({ "name": "s", "path": "/w", "tags": ["x", "y"] })
    );
    assert_eq!(
        input(&["session", "update", "s-1", "--add-tag", "x", "--remove-tag", "y"]).unwrap(),
        json!({ "id": "s-1", "add_tags": ["x"], "remove_tags": ["y"] })
    );
    assert_eq!(
        input(&["session", "list", "--tags", "a", "--tags", "b"]).unwrap(),
        json!({ "tags": ["a", "b"] })
    );
    assert_eq!(input(&["session", "list", "--tag", "a"]).unwrap(), json!({ "tags": ["a"] }));
    assert!(input(&["session", "update", "s-1", "--add-tag", "a,b"]).is_err());
    assert!(input(&["session", "update", "s-1"]).is_err());
}

#[test]
fn pin_commands_take_a_kind_a_target_and_a_machine() {
    assert_eq!(
        input(&["pin", "add", "session", "s-1a2b", "--machine", "box"]).unwrap(),
        json!({ "machine": "box", "kind": "session", "target": "s-1a2b" })
    );
    assert_eq!(
        input(&["pin", "move", "terminal", "t7", "--before", "session:s-1a2b"]).unwrap(),
        json!({ "machine": "local", "kind": "terminal", "target": "t7", "before": "session:s-1a2b" })
    );
    assert!(input(&["pin", "add", "terminal", "box/t7"]).is_ok(), "a target with its machine");
    assert!(input(&["pin", "add", "terminal", "box/t7", "--machine", "vps"]).is_err(), "two machines");
    assert!(input(&["pin", "add", "terminal", "t7", "--before", "terminal:t7"]).is_err());
}
