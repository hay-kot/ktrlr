//! Ids and addresses on the wire name their machine (remote-machines design,
//! Decision 5). A remote daemon answers with bare ids and `machine: "local"`;
//! the hub rewrites both to the machine's name before anything leaves it.

use serde_json::Value;

/// `box` and `s-1a2b` as `box/s-1a2b`.
pub(crate) fn qualify(machine: &str, id: &str) -> String {
    format!("{machine}/{id}")
}

fn qualify_field(machine: &str, object: &mut Value, key: &str) {
    if let Some(Value::String(id)) = object.get_mut(key) {
        *id = qualify(machine, id);
    }
}

/// Like `qualify_field`, but a field that holds no id (an epic's `epic_id`, an unassigned `session_id`) stays empty.
fn qualify_id_field(machine: &str, object: &mut Value, key: &str) {
    if let Some(Value::String(id)) = object.get_mut(key).filter(|id| id.as_str().is_some_and(|id| !id.is_empty())) {
        *id = qualify(machine, id);
    }
}

/// Every id in the array under `key`.
fn qualify_ids(machine: &str, object: &mut Value, key: &str) {
    for id in object.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
        if let Value::String(text) = id {
            *text = qualify(machine, text);
        }
    }
}

/// A core address (`t7`) as the hub's own core routes it (`box/t7`). One that already names a machine stays.
fn qualify_address(machine: &str, address: &mut String) {
    if !address.contains('/') {
        *address = qualify(machine, address);
    }
}

/// A session as `session.show` has it.
pub(crate) fn session_view(machine: &str, view: &mut Value) {
    qualify_field(machine, view, "id");
    qualify_field(machine, view, "run_id");
    if let Some(Value::String(id)) = view.get_mut("workspace") {
        let rest = id.strip_prefix("local/").unwrap_or(id).to_owned();
        *id = qualify(machine, &rest);
    }
    if let Some(slot) = view.get_mut("machine") {
        *slot = Value::String(machine.to_owned());
    }
    if let Some(Value::Array(terminals)) = view.get_mut("terminals") {
        for terminal in terminals {
            if let Some(Value::String(address)) = terminal.get_mut("address") {
                qualify_address(machine, address);
            }
            if let Some(slot) = terminal.get_mut("machine") {
                *slot = Value::String(machine.to_owned());
            }
        }
    }
}

/// A task or an epic as `task.show` has it.
pub(crate) fn task_item(machine: &str, item: &mut Value) {
    for key in ["id", "epic_id", "parent_id", "session_id"] {
        qualify_id_field(machine, item, key);
    }
    if let Some(Value::Array(blockers)) = item.get_mut("blocker_ids") {
        for blocker in blockers {
            if let Some(id) = blocker.as_str().filter(|id| !id.is_empty()).map(|id| qualify(machine, id)) {
                *blocker = Value::String(id);
            }
        }
    }
    if let Some(slot) = item.get_mut("machine") {
        *slot = Value::String(machine.to_owned());
    }
}

/// A task comment.
pub(crate) fn task_comment(machine: &str, comment: &mut Value) {
    qualify_id_field(machine, comment, "id");
    qualify_id_field(machine, comment, "item_id");
}

/// A run row, as `run.list` and the run inside a detail have it.
pub(crate) fn run_row(machine: &str, run: &mut Value) {
    qualify_field(machine, run, "id");
    if let Some(slot) = run.get_mut("machine") {
        *slot = Value::String(machine.to_owned());
    }
    if let Some(links) = run.get_mut("links") {
        for key in ["session_id", "retry_of", "batch_id"] {
            qualify_field(machine, links, key);
        }
    }
}

/// A run as `run.show` has it: `{run, steps}`. The answers of `run.cancel`, `run.retry` and `run.exec` have no `steps`.
pub(crate) fn run_detail(machine: &str, detail: &mut Value) {
    if let Some(run) = detail.get_mut("run") {
        run_row(machine, run);
    }
    if let Some(Value::Array(steps)) = detail.get_mut("steps") {
        for step in steps {
            qualify_field(machine, step, "run_id");
        }
    }
}

/// A workspace row as `workspace.list` has it: the remote's `local/workspace/<key>` becomes `<machine>/workspace/<key>`.
pub(crate) fn workspace_row(machine: &str, row: &mut Value) {
    if let Some(Value::String(id)) = row.get_mut("id") {
        let rest = id.strip_prefix("local/").unwrap_or(id).to_owned();
        *id = qualify(machine, &rest);
    }
    if let Some(slot) = row.get_mut("machine") {
        *slot = Value::String(machine.to_owned());
    }
}

/// A Drive project id (`local/drive/<project>`, or a bare `<project>`) as `<machine>/drive/<project>`.
fn drive_project_id(machine: &str, object: &mut Value, key: &str) {
    if let Some(Value::String(id)) = object.get_mut(key) {
        let rest = id.strip_prefix("local/").unwrap_or(id).to_owned();
        *id = qualify(machine, &rest);
    }
}

/// A project row as `drive.projects` has it.
pub(crate) fn drive_project(machine: &str, row: &mut Value) {
    drive_project_id(machine, row, "id");
    if let Some(slot) = row.get_mut("machine") {
        *slot = Value::String(machine.to_owned());
    }
}

/// A schedule row: its workspace id and machine, as a workspace row has them, and the chat and run of its last fire.
pub(crate) fn schedule_row(machine: &str, row: &mut Value) {
    if let Some(Value::String(id)) = row.get_mut("workspace") {
        let rest = id.strip_prefix("local/").unwrap_or(id).to_owned();
        *id = qualify(machine, &rest);
    }
    if let Some(slot) = row.get_mut("machine") {
        *slot = Value::String(machine.to_owned());
    }
    if let Some(last) = row.get_mut("last") {
        qualify_id_field(machine, last, "session");
        qualify_id_field(machine, last, "run_id");
    }
}

/// What a schedule op answered: a row, a list of rows, or the chat and run a run now started.
fn schedule_reply(machine: &str, method: &str, reply: &mut Value) {
    match method {
        "schedule.pause" | "schedule.resume" | "schedule.own" => schedule_row(machine, reply),
        "schedule.list" => {
            if let Some(Value::Array(rows)) = reply.get_mut("schedules") {
                rows.iter_mut().for_each(|row| schedule_row(machine, row));
            }
        }
        "schedule.run" => {
            qualify_field(machine, reply, "session");
            qualify_field(machine, reply, "run_id");
        }
        _ => {}
    }
}

/// Log lines name their run.
fn log_lines(machine: &str, lines: &mut Value) {
    if let Some(Value::Array(lines)) = lines.get_mut("lines") {
        for line in lines {
            qualify_field(machine, line, "run_id");
        }
    }
}

/// A repository row. A remote names its own machine `local`.
pub(crate) fn repo_row(machine: &str, repo: &mut Value) {
    if let Some(slot) = repo.get_mut("machine") {
        *slot = Value::String(machine.to_owned());
    }
}

/// What a workspace op answered: a row (or a delete result, which has the same `id` and `machine`), a list of rows, or a library, which names no id.
fn workspace_reply(machine: &str, method: &str, reply: &mut Value) {
    match method {
        "workspace.show" | "workspace.create" | "workspace.update" | "workspace.add" | "workspace.delete" => workspace_row(machine, reply),
        "workspace.list" => {
            if let Some(Value::Array(rows)) = reply.get_mut("workspaces") {
                rows.iter_mut().for_each(|row| workspace_row(machine, row));
            }
        }
        "workspace.library" => {
            if let Some(slot) = reply.get_mut("machine") {
                *slot = Value::String(machine.to_owned());
            }
        }
        _ => {}
    }
}

/// The data of an event of `kind`, from the remote's view of its own machine.
pub(crate) fn event_data(machine: &str, kind: &str, data: &mut Value) {
    match kind {
        "session.deleted" => qualify_field(machine, data, "id"),
        k if k.starts_with("session.") => session_view(machine, data),
        "run.log" => {
            qualify_field(machine, data, "run_id");
            log_lines(machine, data);
        }
        "workspace.changed" => {
            if let Some(Value::Array(ids)) = data.get_mut("ids") {
                for id in ids {
                    if let Some(qualified) = id.as_str().map(|id| qualify(machine, id.strip_prefix("local/").unwrap_or(id))) {
                        *id = Value::String(qualified);
                    }
                }
            }
            if let Some(Value::Array(rows)) = data.get_mut("workspaces") {
                rows.iter_mut().for_each(|row| workspace_row(machine, row));
            }
            if let Some(slot) = data.get_mut("machine") {
                *slot = Value::String(machine.to_owned());
            }
        }
        "schedule.changed" => {
            schedule_row(machine, data);
        }
        "drive.changed" => {
            drive_project_id(machine, data, "project");
            if let Some(slot) = data.get_mut("machine") {
                *slot = Value::String(machine.to_owned());
            }
        }
        "drive.show" => {
            qualify_field(machine, data, "session");
            drive_project_id(machine, data, "project");
            if let Some(slot) = data.get_mut("machine") {
                *slot = Value::String(machine.to_owned());
            }
        }
        "task.deleted" => qualify_id_field(machine, data, "id"),
        "task.comment.created" => task_comment(machine, data),
        k if k.starts_with("task.") => task_item(machine, data),
        k if k.starts_with("run.") => run_detail(machine, data),
        _ => {}
    }
}

/// What an op of a machine answered, with ids and addresses qualified.
pub(crate) fn reply(machine: &str, method: &str, reply: &mut Value) {
    if method.starts_with("task.") {
        task_reply(machine, method, reply);
    } else if method.starts_with("workspace.") {
        workspace_reply(machine, method, reply);
    } else if matches!(method, "rules.resolve" | "machine.which" | "repo.info" | "repo.status" | "repo.diff" | "repo.commit" | "kv.get" | "kv.set" | "kv.delete") {
        if let Some(slot) = reply.get_mut("machine") {
            *slot = Value::String(machine.to_owned());
        }
    } else if method == "kv.list" {
        for entry in reply.get_mut("entries").and_then(Value::as_array_mut).into_iter().flatten() {
            entry["machine"] = Value::String(machine.to_owned());
        }
    } else if method.starts_with("schedule.") {
        schedule_reply(machine, method, reply);
    } else if method.starts_with("drive.") {
        drive_reply(machine, method, reply);
    } else {
        session_reply(machine, method, reply);
    }
}

fn drive_reply(machine: &str, method: &str, reply: &mut Value) {
    match method {
        "drive.list" | "drive.read" | "drive.file" => drive_project_id(machine, reply, "project"),
        "drive.show" => {
            qualify_field(machine, reply, "session");
            drive_project_id(machine, reply, "project");
        }
        "drive.projects" => {
            if let Some(Value::Array(rows)) = reply.get_mut("projects") {
                rows.iter_mut().for_each(|row| drive_project(machine, row));
            }
        }
        _ => {}
    }
}

fn task_reply(machine: &str, method: &str, reply: &mut Value) {
    match method {
        "task.create" | "task.update" | "task.next" => task_item(machine, reply),
        "task.delete" => qualify_id_field(machine, reply, "id"),
        "task.prune" => qualify_ids(machine, reply, "deleted"),
        "task.comment" => task_comment(machine, reply),
        "task.show" => {
            if let Some(task) = reply.get_mut("task") {
                task_item(machine, task);
            }
            if let Some(Value::Array(comments)) = reply.get_mut("comments") {
                comments.iter_mut().for_each(|comment| task_comment(machine, comment));
            }
        }
        "task.list" => {
            if let Some(Value::Array(rows)) = reply.get_mut("tasks") {
                rows.iter_mut().for_each(|row| task_item(machine, row));
            }
        }
        _ => {}
    }
}

/// What a session op answered, by op, with ids and addresses qualified.
pub(crate) fn session_reply(machine: &str, method: &str, reply: &mut Value) {
    match method {
        "session.show" | "session.update" | "session.stop" | "session.start" | "session.recycle" => session_view(machine, reply),
        "session.open" => {
            if let Some(session) = reply.get_mut("session") {
                session_view(machine, session);
            }
            if let Some(Value::String(address)) = reply.get_mut("terminal") {
                qualify_address(machine, address);
            }
        }
        "session.risk" => qualify_field(machine, reply, "session"),
        "session.delete" => qualify_field(machine, reply, "id"),
        "session.prune" => {
            qualify_ids(machine, reply, "deleted");
            for skip in reply.get_mut("skipped").and_then(Value::as_array_mut).into_iter().flatten() {
                qualify_field(machine, skip, "id");
            }
        }
        "session.read" => {
            qualify_field(machine, reply, "session");
            if let Some(Value::String(address)) = reply.get_mut("address") {
                qualify_address(machine, address);
            }
        }
        "session.send" => {
            if let Some(Value::String(address)) = reply.get_mut("address") {
                qualify_address(machine, address);
            }
        }
        "session.list" => {
            if let Some(Value::Array(rows)) = reply.get_mut("sessions") {
                rows.iter_mut().for_each(|row| session_view(machine, row));
            }
        }
        "run.show" | "run.cancel" | "run.retry" | "run.exec" => run_detail(machine, reply),
        "run.logs" => log_lines(machine, reply),
        "session.create" => {
            if reply.get("results").is_some() {
                qualify_field(machine, reply, "batch_id");
                if let Some(Value::Array(results)) = reply.get_mut("results") {
                    for result in results {
                        if let Some(session) = result.get_mut("session") {
                            session_view(machine, session);
                        }
                        qualify_field(machine, result, "run_id");
                    }
                }
            } else {
                session_view(machine, reply);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_session_view_names_its_machine_in_every_id_and_address() {
        let mut view = json!({"id": "s-1", "machine": "local", "run_id": "r-1", "terminals": [{"address": "t7", "machine": "local"}, {"address": "x/t9", "machine": "x"}]});
        session_view("box", &mut view);
        assert_eq!(view, json!({"id": "box/s-1", "machine": "box", "run_id": "box/r-1", "terminals": [{"address": "box/t7", "machine": "box"}, {"address": "x/t9", "machine": "box"}]}));
    }

    #[test]
    fn a_schedule_row_names_its_machine_in_the_workspace_and_the_last_fire() {
        let mut row = json!({"workspace": "local/workspace/same", "machine": "local", "id": "daily", "last": {"session": "s-1", "run_id": "r-1"}});
        schedule_row("box", &mut row);
        assert_eq!(row, json!({"workspace": "box/workspace/same", "machine": "box", "id": "daily", "last": {"session": "box/s-1", "run_id": "box/r-1"}}));
        let mut none = json!({"workspace": "local/workspace/same", "machine": "local", "id": "daily"});
        schedule_row("box", &mut none);
        assert_eq!(none["workspace"], "box/workspace/same");
    }

    #[test]
    fn a_workspace_row_swaps_local_for_its_machine_and_keeps_an_external_path() {
        let mut row = json!({"id": "local/workspace//srv/gtm", "machine": "local", "key": "/srv/gtm"});
        workspace_row("box", &mut row);
        assert_eq!(row, json!({"id": "box/workspace//srv/gtm", "machine": "box", "key": "/srv/gtm"}));

        let mut event = json!({"machine": "local", "ids": ["local/workspace/a"], "workspaces": [{"id": "local/workspace/a", "machine": "local"}]});
        event_data("box", "workspace.changed", &mut event);
        assert_eq!(event, json!({"machine": "box", "ids": ["box/workspace/a"], "workspaces": [{"id": "box/workspace/a", "machine": "box"}]}));
    }

    #[test]
    fn a_drive_change_names_its_machine_in_the_project_and_keeps_a_null_one() {
        let mut event = json!({"machine": "local", "project": "local/drive/hay-kot/ktrlr", "paths": ["plans/x.md"]});
        event_data("box", "drive.changed", &mut event);
        assert_eq!(event, json!({"machine": "box", "project": "box/drive/hay-kot/ktrlr", "paths": ["plans/x.md"]}));
        let mut root = json!({"machine": "local", "project": null, "paths": ["*"]});
        event_data("box", "drive.changed", &mut root);
        assert_eq!(root, json!({"machine": "box", "project": null, "paths": ["*"]}));
    }

    #[test]
    fn a_drive_file_reply_names_its_machine_in_the_project() {
        let mut answer = json!({"project": "local/drive/shared", "path": "img/a.png", "mime": "image/png", "size": 3, "modified": "2026-12-05T00:00:00Z", "data": "AAEC"});
        reply("box", "drive.file", &mut answer);
        assert_eq!(answer["project"], "box/drive/shared");
        assert_eq!(answer["data"], "AAEC");
    }

    #[test]
    fn a_drive_show_names_its_machine_in_the_session_and_the_project() {
        let mut event = json!({"machine": "local", "session": "s-1", "project": "local/drive/hay-kot/ktrlr", "path": "plans/x.md", "title": "X plan"});
        event_data("box", "drive.show", &mut event);
        assert_eq!(event, json!({"machine": "box", "session": "box/s-1", "project": "box/drive/hay-kot/ktrlr", "path": "plans/x.md", "title": "X plan"}));
        let mut answer = json!({"session": "s-1", "project": "local/drive/shared", "path": "a.md", "title": null});
        reply("box", "drive.show", &mut answer);
        assert_eq!(answer, json!({"session": "box/s-1", "project": "box/drive/shared", "path": "a.md", "title": null}));
    }

    #[test]
    fn a_task_names_its_machine_in_every_id_and_leaves_empty_ones_empty() {
        let mut item = json!({"id": "t-1", "machine": "local", "epic_id": "", "parent_id": "t-0", "session_id": "", "blocker_ids": ["t-2", "t-3"], "title": "x"});
        task_item("box", &mut item);
        assert_eq!(item, json!({"id": "box/t-1", "machine": "box", "epic_id": "", "parent_id": "box/t-0", "session_id": "", "blocker_ids": ["box/t-2", "box/t-3"], "title": "x"}));

        let mut assigned = json!({"id": "t-1", "machine": "local", "epic_id": "t-0", "parent_id": "t-0", "session_id": "s-1", "blocker_ids": []});
        task_item("box", &mut assigned);
        assert_eq!((assigned["epic_id"].as_str(), assigned["session_id"].as_str()), (Some("box/t-0"), Some("box/s-1")));
    }

    #[test]
    fn a_task_comment_names_its_machine_in_its_item() {
        let mut comment = json!({"id": "tc-1", "item_id": "t-1", "message": "hi"});
        task_comment("box", &mut comment);
        assert_eq!(comment, json!({"id": "box/tc-1", "item_id": "box/t-1", "message": "hi"}));
    }

    #[test]
    fn task_replies_and_events_are_qualified_by_their_shape() {
        let mut shown = json!({"task": {"id": "t-1", "machine": "local", "epic_id": "", "blocker_ids": []}, "comments": [{"id": "tc-1", "item_id": "t-1"}]});
        reply("box", "task.show", &mut shown);
        assert_eq!((shown["task"]["id"].as_str(), shown["task"]["machine"].as_str(), shown["comments"][0]["item_id"].as_str()), (Some("box/t-1"), Some("box"), Some("box/t-1")));

        let mut deleted = json!({"id": "t-1"});
        reply("box", "task.delete", &mut deleted);
        assert_eq!(deleted, json!({"id": "box/t-1"}));

        let mut listed = json!({"tasks": [{"id": "t-1", "machine": "local", "blocker_ids": []}]});
        reply("box", "task.list", &mut listed);
        assert_eq!(listed["tasks"][0]["id"], "box/t-1");

        let mut event = json!({"id": "t-1"});
        event_data("box", "task.deleted", &mut event);
        assert_eq!(event["id"], "box/t-1");
        let mut event = json!({"id": "tc-1", "item_id": "t-1"});
        event_data("box", "task.comment.created", &mut event);
        assert_eq!(event, json!({"id": "box/tc-1", "item_id": "box/t-1"}));
        let mut event = json!({"id": "t-1", "machine": "local", "parent_id": "t-0", "blocker_ids": []});
        event_data("box", "task.updated", &mut event);
        assert_eq!((event["id"].as_str(), event["parent_id"].as_str(), event["machine"].as_str()), (Some("box/t-1"), Some("box/t-0"), Some("box")));
    }

    #[test]
    fn a_run_names_its_machine_in_its_links_and_steps() {
        let mut detail = json!({"run": {"id": "r-1", "machine": "local", "links": {"session_id": "s-1", "batch_id": "r-0", "task_id": "t-1"}}, "steps": [{"run_id": "r-1", "idx": 0}]});
        run_detail("box", &mut detail);
        assert_eq!(detail, json!({"run": {"id": "box/r-1", "machine": "box", "links": {"session_id": "box/s-1", "batch_id": "box/r-0", "task_id": "t-1"}}, "steps": [{"run_id": "box/r-1", "idx": 0}]}));
    }

    #[test]
    fn a_batch_create_qualifies_its_batch_and_each_result() {
        let mut reply = json!({"batch_id": "r-9", "results": [{"index": 0, "session": {"id": "s-1", "machine": "local", "terminals": []}, "run_id": "r-1"}, {"index": 1, "error": "x"}]});
        session_reply("box", "session.create", &mut reply);
        assert_eq!(reply["batch_id"], "box/r-9");
        assert_eq!((reply["results"][0]["session"]["id"].as_str(), reply["results"][0]["run_id"].as_str()), (Some("box/s-1"), Some("box/r-1")));
    }

    #[test]
    fn a_run_op_reply_and_its_log_lines_name_their_machine() {
        let mut shown = json!({"run": {"id": "r-1", "machine": "local", "links": {"retry_of": "r-0"}}, "steps": []});
        reply("box", "run.retry", &mut shown);
        assert_eq!((shown["run"]["id"].as_str(), shown["run"]["links"]["retry_of"].as_str()), (Some("box/r-1"), Some("box/r-0")));
        let mut logs = json!({"lines": [{"id": 4, "run_id": "r-1"}], "next": 4, "finished": false});
        reply("box", "run.logs", &mut logs);
        assert_eq!(logs["lines"][0]["run_id"], "box/r-1");
        let mut event = json!({"run_id": "r-1", "lines": [{"id": 4, "run_id": "r-1"}]});
        event_data("box", "run.log", &mut event);
        assert_eq!((event["run_id"].as_str(), event["lines"][0]["run_id"].as_str()), (Some("box/r-1"), Some("box/r-1")));
    }
}
