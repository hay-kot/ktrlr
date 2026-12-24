use std::collections::HashSet;

use clap::Command;
use serde_json::{Value, json};

use crate::{Catalog, Layer, cli, mcp};

fn root() -> Command {
    // The binary declares `daemon` by hand, with its own about.
    cli::command(&Catalog::all(), Command::new("ktrl").subcommand(Command::new("daemon").about("Run and inspect the ktrl daemon")))
}

fn input(args: &[&str]) -> Result<Value, ktrlr_proto::RpcError> {
    let catalog = Catalog::all();
    let matches = root().try_get_matches_from(std::iter::once("ktrl").chain(args.iter().copied())).expect("args parse");
    cli::matched(&catalog, &matches).expect("an op matched").map(|(_, value)| value)
}

#[test]
fn op_names_are_resource_verb_with_unique_cli_paths() {
    let catalog = Catalog::all();
    let mut paths = HashSet::new();
    for op in catalog.iter() {
        let (resource, verb) = op.spec.name.split_once('.').expect("<resource>.<verb>");
        assert!(!resource.is_empty() && !verb.is_empty() && !verb.contains('.'), "{}", op.spec.name);
        assert!(paths.insert(cli::cli_path(op.spec.name)), "duplicate cli path for {}", op.spec.name);
    }
}

#[test]
fn schemas_are_objects() {
    for op in Catalog::all().iter() {
        assert_eq!((op.input_schema)()["type"], "object", "{} input", op.spec.name);
        assert_eq!((op.output_schema)()["type"], "object", "{} output", op.spec.name);
    }
}

#[test]
fn select_filters_by_toolset() {
    let catalog = Catalog::all();
    assert_eq!(catalog.select(&["tasks".to_string()]).unwrap().iter().count(), 13);
    assert!(catalog.select(&["nope".to_string()]).is_err());
}

#[test]
fn clap_command_is_consistent() {
    root().debug_assert();
}

#[test]
fn task_inputs_build_from_the_command_line() {
    for (args, want) in [
        (&["task", "create", "x", "--type", "epic", "--tag", "a", "--tag", "b"][..], json!({ "title": "x", "type": "epic", "tags": ["a", "b"] })),
        (&["task", "create", "x", "--parent-id", "t-1"], json!({ "title": "x", "parent_id": "t-1" })),
        (&["task", "comment", "t-1", "hi there"], json!({ "id": "t-1", "message": "hi there" })),
        (&["task", "list"], json!({})),
        (&["task", "list", "t-1", "--status", "in_progress", "--tag", "a"], json!({ "epic_id": "t-1", "status": "in_progress", "tags": ["a"] })),
        (&["task", "show", "t-1"], json!({ "id": "t-1" })),
        (&["task", "next", "--assign"], json!({ "assign": true })),
        (&["task", "update", "t-1", "--status", "done", "--add-tag", "x", "--add-blocker", "t-2"], json!({ "id": "t-1", "status": "done", "add_blocker": "t-2", "add_tag": ["x"] })),
    ] {
        assert_eq!(input(args).unwrap(), want, "{args:?}");
    }
}

#[test]
fn a_task_group_builds_from_the_command_line() {
    assert_eq!(
        input(&["task", "group", "set", "stage", "todo:To do", "doing", "--machine", "box"]).unwrap(),
        json!({ "namespace": "stage", "values": [{ "value": "todo", "label": "To do" }, { "value": "doing" }], "machine": "box" })
    );
    assert_eq!(input(&["task", "group", "delete", "stage"]).unwrap(), json!({ "namespace": "stage", "machine": "local" }));
    assert_eq!(input(&["task", "group", "list"]).unwrap(), json!({}));
}

#[test]
fn bad_command_lines_are_invalid() {
    for args in [&["task", "group", "set", "a/b", "x"][..], &["task", "group", "set", "stage", "a,b"], &["task", "group", "set", "stage", "x/y"], &["task", "group", "delete", "a,b"]] {
        assert_eq!(input(args).unwrap_err().kind(), ktrlr_proto::ErrorKind::Invalid, "{args:?}");
    }
    for args in [
        &["task", "create", "  ", "--type", "epic"][..],
        &["task", "create", "x"],
        &["task", "update", "t-1"],
        &["task", "update", "t-1", "--assign", "--unassign"],
        &["task", "update", "t-1", "--add-blocker", "a", "--remove-blocker", "b"],
        &["task", "update", "t-1", "--title", ""],
        &["session", "create", "x"],
        &["session", "create", "x", "--path", "/w", "--remote", "r"],
        &["session", "create", "x", "--path", "/w", "--no-agent", "--prompt", "p"],
        &["session", "create", "x", "--path", "/w", "--terminal", "a b"],
        &["session", "update", "s-1"],
        &["session", "update", "s-1", "--name", "a?b"],
        &["session", "send", "s-1"],
        &["session", "send", "s-1", "hi", "--key", "enter"],
        &["session", "send", "s-1", "--key", "enter", "--wait"],
        &["terminal", "send", "t1", "hi", "--if", "blocked"],
        &["terminal", "list", "--label", "nokey"],
    ] {
        assert_eq!(input(args).unwrap_err().kind(), ktrlr_proto::ErrorKind::Invalid, "{args:?}");
    }
}

#[test]
fn mcp_tools_follow_protocol_version() {
    let catalog = Catalog::all();
    let old = mcp::tools(&catalog, "2024-11-05");
    assert_eq!(old.len(), catalog.iter().count());
    for tool in &old {
        assert!(tool.get("title").is_none());
    }
    let new = mcp::tools(&catalog, "2025-06-18");
    assert!(new.iter().all(|t| t.get("outputSchema").is_none()), "no tool carries an output schema");
    let create = new.iter().find(|t| t["name"] == "task_create").unwrap();
    assert_eq!(create["title"], "Create a task or an epic");
    assert_eq!(create["annotations"]["readOnlyHint"], false);
    assert_eq!(new.iter().find(|t| t["name"] == "task_list").unwrap()["annotations"]["readOnlyHint"], true);
    assert!(mcp::tool_op(&catalog, "task_comment").is_some());
    assert!(mcp::tool_op(&catalog, "task.comment").is_none());
}

#[test]
fn update_help_lists_flags() {
    let mut command = root();
    let update = command.find_subcommand_mut("task").unwrap().find_subcommand_mut("update").unwrap();
    let help = update.render_long_help().to_string();
    assert!(help.contains("--add-tag"));
}

#[test]
fn select_accepts_layer_names() {
    // Checked against each op's declared layer, not a count: a count went stale with nearly every new op, and two
    // pushes that each added one set the same number (f5bfcd28, a2fc8849, 43934750). api/ktrl-ops.json locks the catalog.
    let catalog = Catalog::all();
    let mut selected = 0;
    for layer in Layer::ALL {
        let names: Vec<&str> = catalog.select(&[layer.as_str().to_string()]).unwrap().iter().map(|op| op.spec.name).collect();
        let declared: Vec<&str> = catalog.iter().filter(|op| op.spec.layer == layer).map(|op| op.spec.name).collect();
        assert!(!names.is_empty(), "the {} layer selects no op", layer.as_str());
        assert_eq!(names, declared, "the {} layer selects other ops than declare it", layer.as_str());
        selected += names.len();
    }
    assert_eq!(selected, catalog.iter().count(), "every op is in one layer");
}

#[test]
fn props_flag_parses_a_json_object() {
    assert_eq!(input(&["task", "comment", "t-1", "m", "--props", r#"{"acme.k":1}"#]).unwrap(), json!({ "id": "t-1", "message": "m", "props": { "acme.k": 1 } }));
    assert_eq!(input(&["task", "update", "t-1", "--props", r#"{"a":null}"#]).unwrap(), json!({ "id": "t-1", "props": { "a": null } }));
    for bad in ["[1]", "3", "nope"] {
        let err = root().try_get_matches_from(["ktrl", "task", "update", "t-1", "--props", bad]).unwrap_err();
        assert!(err.to_string().contains("props"), "{err}");
    }
    let schema = (Catalog::all().get("task.create").unwrap().input_schema)();
    assert!(schema["properties"]["props"].to_string().contains("object"), "{schema}");
}

#[test]
fn describe_is_sorted_and_deterministic() {
    let catalog = Catalog::all();
    let described = catalog.describe();
    assert_eq!(described, catalog.describe());
    let names: Vec<&str> = described.as_array().unwrap().iter().map(|op| op["name"].as_str().unwrap()).collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted);
    let comment = described.as_array().unwrap().iter().find(|op| op["name"] == "task.comment").unwrap();
    assert_eq!((comment["layer"].as_str(), comment["effect"].as_str(), comment["toolset"].as_str()), (Some("core"), Some("write"), Some("tasks")));
}

#[test]
fn session_and_terminal_inputs_build_from_the_command_line() {
    assert_eq!(
        input(&["session", "create", "fix menu", "--remote", "git@github.com:a/b.git", "--terminal", "api", "--terminal", "ui"]).unwrap(),
        json!({"name": "fix menu", "remote": "git@github.com:a/b.git", "terminal": ["api", "ui"]})
    );
    assert_eq!(input(&["session", "send", "s-1", "go on", "--wait", "--if", "idle"]).unwrap(), json!({"session": "s-1", "text": "go on", "wait": true, "if": "idle"}));
    assert_eq!(input(&["session", "send", "s-1", "--key", "escape"]).unwrap(), json!({"session": "s-1", "key": ["escape"]}));
    assert_eq!(input(&["terminal", "keys", "t1", "up", "enter"]).unwrap(), json!({"terminal": "t1", "keys": ["up", "enter"]}));
    assert_eq!(
        input(&["session", "update", "s-1", "--name", "new", "--props", r#"{"ktrlr.color":"red","old":null}"#]).unwrap(),
        json!({"id": "s-1", "name": "new", "props": {"ktrlr.color": "red", "old": null}})
    );
    assert_eq!(input(&["terminal", "list", "--label", "ktrlr.session=s-1"]).unwrap(), json!({"label": ["ktrlr.session=s-1"]}));
}

#[test]
fn run_exec_takes_the_command_line_as_argv() {
    assert_eq!(input(&["run", "exec", "--title", "build", "--cwd", "/w", "git", "fetch", "--all"]).unwrap(), json!({"title": "build", "cwd": "/w", "argv": ["git", "fetch", "--all"]}));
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
    assert_eq!(input(&["session", "create", "s", "--path", "/w", "--tag", "x", "--tag", "y"]).unwrap(), json!({ "name": "s", "path": "/w", "tags": ["x", "y"] }));
    assert_eq!(input(&["session", "update", "s-1", "--add-tag", "x", "--remove-tag", "y"]).unwrap(), json!({ "id": "s-1", "add_tags": ["x"], "remove_tags": ["y"] }));
    assert_eq!(input(&["session", "list", "--tags", "a", "--tags", "b"]).unwrap(), json!({ "tags": ["a", "b"] }));
    assert_eq!(input(&["session", "list", "--tag", "a"]).unwrap(), json!({ "tags": ["a"] }));
    assert!(input(&["session", "update", "s-1", "--add-tag", "a,b"]).is_err());
}

#[test]
fn pin_commands_take_a_kind_a_target_and_a_machine() {
    assert_eq!(input(&["pin", "add", "session", "s-1a2b", "--machine", "box"]).unwrap(), json!({ "machine": "box", "kind": "session", "target": "s-1a2b" }));
    assert_eq!(input(&["pin", "move", "terminal", "t7", "--before", "session:s-1a2b"]).unwrap(), json!({ "machine": "local", "kind": "terminal", "target": "t7", "before": "session:s-1a2b" }));
    assert!(input(&["pin", "add", "terminal", "box/t7"]).is_ok(), "a target with its machine");
    assert!(input(&["pin", "add", "terminal", "box/t7", "--machine", "vps"]).is_err(), "two machines");
    assert!(input(&["pin", "add", "terminal", "t7", "--before", "terminal:t7"]).is_err());
}

fn group_paths(command: &Command, prefix: &[String], out: &mut Vec<(String, bool)>) {
    for sub in command.get_subcommands().filter(|sub| sub.get_subcommands().next().is_some()) {
        let path = [prefix, &[sub.get_name().to_string()]].concat();
        out.push((path.join(" "), sub.get_about().is_some()));
        group_paths(sub, &path, out);
    }
}

#[test]
fn every_command_group_has_a_description_and_no_description_is_stale() {
    let mut groups = Vec::new();
    group_paths(&root(), &[], &mut groups);
    let without: Vec<_> = groups.iter().filter(|(_, has_about)| !has_about).map(|(path, _)| path.as_str()).collect();
    assert!(without.is_empty(), "command groups without an about, add them to cli::GROUP_ABOUT: {without:?}");
    let stale: Vec<_> = cli::GROUP_ABOUT.iter().map(|(key, _)| *key).filter(|key| !groups.iter().any(|(path, _)| path == key)).collect();
    assert!(stale.is_empty(), "cli::GROUP_ABOUT keys that match no group: {stale:?}");
}

#[test]
fn every_op_command_says_its_own_summary() {
    let root = root();
    let wrong: Vec<_> = Catalog::all()
        .iter()
        .filter_map(|op| {
            let command = cli::cli_path(op.spec.name).iter().try_fold(&root, |command, part| command.find_subcommand(part))?;
            let about = command.get_about().map(|about| about.to_string());
            (about.as_deref() != Some(op.spec.summary)).then(|| format!("{}: {about:?}", op.spec.name))
        })
        .collect();
    assert!(wrong.is_empty(), "op commands whose about is not the op's summary: {wrong:?}");
}

#[test]
fn no_op_input_schema_has_a_description_of_its_own() {
    // The op's summary describes it. A description here comes from the doc
    // comment of a struct the input flattens, which several ops share.
    let described: Vec<_> = Catalog::all().iter().filter(|op| (op.input_schema)().get("description").is_some()).map(|op| op.spec.name).collect();
    assert!(described.is_empty(), "op input schemas with a top-level description: {described:?}");
}

#[test]
fn field_paths_follow_nested_refs_and_stop_at_a_recursive_one() {
    let schema = json!({
        "properties": {"a": {"$ref": "#/$defs/A"}},
        "$defs": {
            "A": {"properties": {"b": {"$ref": "#/$defs/B"}, "again": {"$ref": "#/$defs/A"}}},
            "B": {"properties": {"c": {"type": "string"}}},
        },
    });
    assert_eq!(super::field_paths(&schema), ["a", "a.again", "a.b", "a.b.c"]);
}

#[test]
fn every_op_is_callable_through_op_call() {
    let catalog = Catalog::all();
    for op in catalog.iter() {
        let tool = op.spec.name.replace('.', "_");
        assert_eq!(mcp::find_op(&catalog, op.spec.name).map(|o| o.spec.name), Some(op.spec.name));
        assert_eq!(mcp::find_op(&catalog, &tool).map(|o| o.spec.name), Some(op.spec.name));
        assert_eq!(mcp::tool_op(&catalog, &tool).map(|o| o.spec.name), Some(op.spec.name), "op_call and tools/call resolve alike");
        let first = mcp::search(&catalog, op.spec.name, None, Some(1)).unwrap();
        assert_eq!(first[0].spec.name, op.spec.name, "an exact op name ranks first");
    }
    assert!(mcp::find_op(&catalog, "memory.nope").is_none());
    assert_eq!(mcp::nearest_ops(&catalog, "memory_ad")[0], "memory.add");
}

#[test]
fn op_search_finds_ask_create_for_asking_the_person() {
    let catalog = Catalog::all();
    let anchors = [
        ("ask the person a question", "ask.create"),
        ("need a decision from the user", "ask.create"),
        ("ask the person for approval", "ask.create"),
        ("approval", "memory.approve"),
        ("remember a lesson", "memory.add"),
        ("post the review to GitHub", "review.publish"),
        ("comment on a task", "task.comment"),
        ("open a document beside the session", "drive.show"),
    ];
    let mut misses = Vec::new();
    for (query, op) in anchors {
        let hits: Vec<&str> = mcp::search(&catalog, query, None, Some(5)).unwrap().iter().map(|o| o.spec.name).collect();
        if hits.first() != Some(&op) {
            misses.push(format!("{query:?}: wanted {op}, got {hits:?}"));
        }
    }
    assert!(misses.is_empty(), "{misses:#?}");
}

#[test]
fn op_search_keeps_to_a_toolset_and_its_limit() {
    let catalog = Catalog::all();
    let hits = mcp::search(&catalog, "list", Some("memories"), Some(3)).unwrap();
    assert!(!hits.is_empty() && hits.len() <= 3, "{}", hits.len());
    assert!(hits.iter().all(|o| o.spec.toolset == "memories"));
    assert_eq!(mcp::search(&catalog, "list", None, Some(50)).unwrap().len(), 10, "the limit caps at 10");
    assert!(mcp::search(&catalog, "", None, None).is_err());
    assert!(mcp::search(&catalog, "list", Some("nope"), None).is_err());
    assert!(mcp::search(&catalog, "zzqx", None, None).unwrap().is_empty());
}

#[test]
fn the_default_set_names_real_ops_and_selects_by_name() {
    let catalog = Catalog::all();
    for op in mcp::DEFAULT_OPS {
        assert!(mcp::find_op(&catalog, op).is_some(), "{op} is not an op");
    }
    let default: Vec<&str> = catalog.select(&["default".to_owned()]).unwrap().iter().map(|o| o.spec.name).collect();
    assert_eq!(default.len(), mcp::DEFAULT_OPS.len());
    assert_eq!(catalog.select(&["all".to_owned()]).unwrap().iter().count(), catalog.iter().count());
}

#[test]
fn an_invite_never_carries_editor_but_share_role_takes_it() {
    use crate::Validate;
    use crate::agent::share::{ShareCreateIn, ShareInviteIn, ShareRole, ShareRoleIn};
    let link = json!({"uses": 2, "expires": "one_hour"});
    let create = |extra: serde_json::Value| -> ShareCreateIn {
        serde_json::from_value(
            json!({"session": "s-1", "role": "editor"}).as_object().unwrap().iter().chain(extra.as_object().unwrap()).map(|(k, v)| (k.clone(), v.clone())).collect::<serde_json::Value>(),
        )
        .unwrap()
    };
    let invite = |extra: serde_json::Value| -> ShareInviteIn {
        serde_json::from_value(
            json!({"share": "sh-1", "role": "editor"}).as_object().unwrap().iter().chain(extra.as_object().unwrap()).map(|(k, v)| (k.clone(), v.clone())).collect::<serde_json::Value>(),
        )
        .unwrap()
    };
    for refusal in [
        create(json!({})).validate().unwrap_err(),
        create(json!({"link": link})).validate().unwrap_err(),
        invite(json!({})).validate().unwrap_err(),
        invite(json!({"link": link})).validate().unwrap_err(),
    ] {
        assert!(refusal.to_string().contains("never editor"), "{refusal}");
    }
    assert!(ShareRole::Editor.check_for_invite().is_err() && ShareRole::Viewer.check_for_invite().is_ok() && ShareRole::Participant.check_for_invite().is_ok());
    let role: ShareRoleIn = serde_json::from_value(json!({"share": "sh-1", "guest": 1, "role": "editor"})).unwrap();
    assert!(role.validate().is_ok(), "the host raises a guest to editor by hand");
}

#[test]
fn an_invite_link_is_made_only_when_a_link_flag_is_given() {
    let none = input(&["share", "create", "s-1"]).unwrap();
    assert!(none.get("link").is_none(), "{none}");

    let uses = input(&["share", "invite", "sh-1", "--link-uses", "2"]).unwrap();
    assert_eq!(uses["link"], json!({"uses": 2, "expires": "one_hour"}));

    let expires = input(&["share", "create", "s-1", "--link-expires", "with_share"]).unwrap();
    assert_eq!(expires["link"], json!({"uses": 4, "expires": "with_share"}));

    assert!(input(&["share", "invite", "sh-1", "--link-uses", "5"]).is_err(), "a link lets in four guests at most");
    assert!(input(&["share", "invite", "sh-1", "--link-uses", "0"]).is_err());
}

#[test]
fn the_link_answer_stays_out_of_debug_output() {
    let out = crate::agent::share::ShareLinkOut { link: "ktrlr://join#invite-abcdefghijklmnop".into() };
    assert!(!format!("{out:?}").contains("abcdefghij"), "{out:?}");
}
