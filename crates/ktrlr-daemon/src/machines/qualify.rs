//! Ids and addresses on the wire name their machine (remote-machines design,
//! Decision 5). A remote daemon answers with bare ids and `machine: "local"`;
//! the hub rewrites both to the machine's name before anything leaves it.

use ktrlr_ops::core::machines::LOCAL;
use serde_json::{Value, json};

/// `box` and `s-1a2b` as `box/s-1a2b`. A remote's own `local/s-1a2b` becomes `box/s-1a2b` too.
/// For `local`, the hub's own records on their way out (Hayden, approval #15): a plain id gets `local/`, and one that already
/// names a machine (a merged row of `box`) or is empty stays.
pub(crate) fn qualify(machine: &str, id: &str) -> String {
    if machine == LOCAL {
        return if id.is_empty() || id.contains('/') { id.to_owned() } else { format!("{LOCAL}/{id}") };
    }
    format!("{machine}/{}", id.strip_prefix("local/").unwrap_or(id))
}

/// A workspace or Drive id (`local/workspace/<key>`, `local/drive/<project>`) under `machine`. The hub's own handlers already
/// name them `local/...`, and a merged row of another machine is already `box/...`, so `local` changes nothing.
fn requalify(machine: &str, id: &str) -> String {
    if machine == LOCAL {
        return id.to_owned();
    }
    format!("{machine}/{}", id.strip_prefix("local/").unwrap_or(id))
}

/// A record's `machine` field as the hub shows it. The hub's own records already say `local`, and a merged list holds rows
/// of other machines whose field must stay, so `local` changes nothing.
fn set_machine(slot: &mut Value, machine: &str) {
    if machine != LOCAL {
        *slot = Value::String(machine.to_owned());
    }
}

/// A node address as the wire shows it: `wf-3k9x0abq/prs` of `box` as `box/wf-3k9x0abq/prs`. One that already names a machine stays,
/// except a remote's own `local/wf-3k9x0abq/prs`, which moves to the remote's name. Workflow ids are generated, so a first part that
/// starts a three-part address is always a machine.
pub(crate) fn qualify_node(machine: &str, address: &str) -> String {
    match address.split('/').count() {
        2 => format!("{machine}/{address}"),
        3 if machine != LOCAL => format!("{machine}/{}", address.split_once('/').map_or(address, |(_, rest)| rest)),
        _ => address.to_owned(),
    }
}

fn qualify_node_ids(machine: &str, object: &mut Value, key: &str) {
    for address in object.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
        if let Value::String(text) = address {
            *text = qualify_node(machine, text);
        }
    }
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

/// A core address (`t7`) as the hub's own core routes it (`box/t7`). One that already names `machine` stays. One that names another
/// machine becomes `box/other/t7`, which reaches nothing: a remote speaks only for its own terminals.
/// The hub's own addresses stay bare: core routes `t7` as its own.
/// `conversation/<session>/<agent>` stays too: it names no terminal, and no core has one with that id.
fn qualify_address(machine: &str, address: &mut String) {
    let is_its_own = address.split_once('/').is_some_and(|(prefix, _)| prefix == machine);
    let is_a_conversation = address.strip_prefix("conversation/").is_some_and(|rest| rest.split('/').count() == 2);
    if machine != LOCAL && !is_its_own && !is_a_conversation {
        *address = qualify(machine, address);
    }
}

/// A session as `session.show` has it.
/// A tagged item of `machine`, as a `tag.changed` event and the `tags` snapshot carry it: its id or address gets the machine.
pub(crate) fn tag_item(machine: &str, row: &mut Value) {
    if matches!(row["kind"].as_str(), Some("inbox" | "folder" | "workflow")) {
        // Inbox, folder and workflow ids are records like any other, so the hub's own are `local/<id>` too.
        qualify_field(machine, row, "id");
    } else if machine != LOCAL {
        qualify_field(machine, row, "id");
        // A Drive item's row also names its project, by the project's id.
        qualify_field(machine, row, "project");
    }
}

/// A `tag.list` row of `machine`.
/// An ask names its machine, and its id, session and terminal are that machine's.
pub(crate) fn ask_row(machine: &str, row: &mut Value) {
    if let Some(slot) = row.get_mut("machine") {
        set_machine(slot, machine);
    }
    qualify_field(machine, row, "id");
    qualify_field(machine, row, "session");
    if let Some(Value::String(address)) = row.get_mut("terminal") {
        qualify_address(machine, address);
    }
}

/// A `task_group.list` entry of `machine`: it names that machine as the one that declares it.
pub(crate) fn task_group_entry(machine: &str, entry: &mut Value) {
    if machine != LOCAL {
        entry["machines"] = json!([machine]);
    }
}

/// A hosted or joined share names its machine, and its id and session are that machine's.
pub(crate) fn share_row(machine: &str, row: &mut Value) {
    if let Some(slot) = row.get_mut("machine") {
        set_machine(slot, machine);
    }
    qualify_field(machine, row, "id");
    qualify_field(machine, row, "session");
    drive_project_id(machine, row, "documents_project");
    if let Some(Value::Array(decisions)) = row.get_mut("decisions") {
        for decision in decisions {
            share_decision(machine, decision);
        }
    }
}

/// A logged decision names its machine, and its share and session are that machine's. Its proposal id is the share's own and `item` a row id of
/// the conversation, as in a proposal of the share.
fn share_decision(machine: &str, decision: &mut Value) {
    if let Some(slot) = decision.get_mut("machine") {
        set_machine(slot, machine);
    }
    qualify_field(machine, decision, "share");
    qualify_field(machine, decision, "session");
}

pub(crate) fn tag_row(machine: &str, row: &mut Value) {
    set_machine(&mut row["machine"], machine);
}

pub(crate) fn session_view(machine: &str, view: &mut Value) {
    qualify_field(machine, view, "id");
    qualify_field(machine, view, "run_id");
    if let Some(Value::String(id)) = view.get_mut("workspace") {
        let moved = requalify(machine, id);
        *id = moved;
    }
    if let Some(Value::String(item)) = view.get_mut("source_item") {
        // An item of the session's own machine is bare there (or `local/` from a remote). One that names another machine keeps that machine.
        if !item.contains('/') || item.starts_with("local/") {
            *item = qualify(machine, item);
        }
    }
    if let Some(slot) = view.get_mut("machine") {
        set_machine(slot, machine);
    }
    if machine != LOCAL {
        super::older_agents::list_agents(view);
    }
    if let Some(Value::Array(terminals)) = view.get_mut("terminals") {
        for terminal in terminals {
            if let Some(Value::String(address)) = terminal.get_mut("address") {
                qualify_address(machine, address);
            }
            if let Some(slot) = terminal.get_mut("machine") {
                set_machine(slot, machine);
            }
        }
    }
    if let Some(Value::Array(agents)) = view.get_mut("agents") {
        for agent in agents {
            if let Some(Value::String(address)) = agent.get_mut("terminal") {
                qualify_address(machine, address);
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
        set_machine(slot, machine);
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
        set_machine(slot, machine);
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
        let moved = requalify(machine, id);
        *id = moved;
    }
    if let Some(slot) = row.get_mut("machine") {
        set_machine(slot, machine);
    }
}

/// A plugin or collection row, which names its machine and holds no id that another machine could also have. A plugin's problems
/// carry a `ktrlr do` target that names the machine too, so the hub writes them again for the name this side knows it by.
pub(crate) fn plugin_row(machine: &str, row: &mut Value) {
    if let Some(slot) = row.get_mut("machine") {
        set_machine(slot, machine);
    }
    let (Some(plugin), Some(named)) = (row.get("name").and_then(Value::as_str).map(str::to_owned), row.get("machine").and_then(Value::as_str).map(str::to_owned)) else { return };
    let Some(Value::Array(problems)) = row.get_mut("problems") else { return };
    for problem in problems.iter_mut().filter(|problem| problem.get("settings").is_some_and(Value::is_string)) {
        let section = problem.get("section").and_then(Value::as_str).unwrap_or_default().to_owned();
        problem["settings"] = Value::String(ktrlr_ops::agent::plugins::settings_target(&plugin, &section, &named));
    }
}

/// A `plugin.pieces` row: its open target names the machine's workspace or workflow. The app runs `open` as one of its own commands,
/// so another machine never picks the command: only these two pass, built again here with the one argument each takes. The app loads
/// mods and layouts only from its own computer, so another machine's cannot open here.
fn plugin_piece(machine: &str, piece: &mut Value) {
    if machine == LOCAL {
        return;
    }
    let Some(object) = piece.as_object_mut() else { return };
    let Some(said) = object.remove("open") else { return };
    let opens = [("workspace.open", "id"), ("workflow.open", "workflow")].into_iter().find(|(name, _)| said["name"] == *name);
    if let Some((name, key)) = opens
        && let Some(id) = said["args"][key].as_str()
    {
        object.insert("open".into(), json!({ "name": name, "args": { key: requalify(machine, id) } }));
    } else if matches!(said["name"].as_str(), Some("mod.open" | "layout.switch")) {
        object.insert("note".into(), Value::String("Mods and layouts load only from this computer".into()));
    }
}

/// What a plugin op answered: a row, a list of rows, or a removal, each naming its machine.
fn plugin_reply(machine: &str, reply: &mut Value) {
    plugin_row(machine, reply);
    for key in ["plugins", "collections", "jobs", "bindings", "inputs", "sources", "installed"] {
        if let Some(Value::Array(rows)) = reply.get_mut(key) {
            rows.iter_mut().for_each(|row| plugin_row(machine, row));
        }
    }
    // plugin.update and plugin.remove name the chats they stopped.
    qualify_ids(machine, reply, "stopped");
    if let Some(Value::Array(pieces)) = reply.get_mut("pieces") {
        pieces.iter_mut().for_each(|piece| plugin_piece(machine, piece));
    }
    // plugin.install answers the row under `row`, plugin.update under `plugin`, plugin_source.trust the source's row under `source`.
    for key in ["row", "plugin", "source"] {
        if let Some(row) = reply.get_mut(key).filter(|row| row.is_object()) {
            plugin_row(machine, row);
        }
    }
}

/// A Drive project id (`local/drive/<project>`, or a bare `<project>`) as `<machine>/drive/<project>`.
fn drive_project_id(machine: &str, object: &mut Value, key: &str) {
    if let Some(Value::String(id)) = object.get_mut(key) {
        let moved = requalify(machine, id);
        *id = moved;
    }
}

/// A project row as `drive.projects` has it.
pub(crate) fn drive_project(machine: &str, row: &mut Value) {
    drive_project_id(machine, row, "id");
    if let Some(slot) = row.get_mut("machine") {
        set_machine(slot, machine);
    }
}

/// A hit row as `drive.search` has it.
pub(crate) fn drive_hit(machine: &str, row: &mut Value) {
    drive_project_id(machine, row, "project");
    if let Some(slot) = row.get_mut("machine") {
        set_machine(slot, machine);
    }
}

/// A term or error row of `glossary.*`: its id, project and machine.
pub(crate) fn glossary_row(machine: &str, row: &mut Value) {
    drive_project_id(machine, row, "id");
    drive_hit(machine, row);
}

fn glossary_reply(machine: &str, reply: &mut Value) {
    for key in ["terms", "errors"] {
        for row in reply.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
            glossary_row(machine, row);
        }
    }
    for definition in reply.get_mut("definitions").and_then(Value::as_array_mut).into_iter().flatten() {
        for row in definition.get_mut("entries").and_then(Value::as_array_mut).into_iter().flatten() {
            glossary_row(machine, row);
        }
    }
}

/// A schedule row: its workspace id and machine, as a workspace row has them, and the chat and run of its last fire.
pub(crate) fn schedule_row(machine: &str, row: &mut Value) {
    if let Some(Value::String(id)) = row.get_mut("workspace") {
        let moved = requalify(machine, id);
        *id = moved;
    }
    if let Some(slot) = row.get_mut("machine") {
        set_machine(slot, machine);
    }
    if let Some(last) = row.get_mut("last") {
        qualify_id_field(machine, last, "session");
        qualify_id_field(machine, last, "run_id");
    }
}

/// What a schedule op answered: a row, a list of rows, or the chat and run a run now started.
fn schedule_reply(machine: &str, method: &str, reply: &mut Value) {
    match method {
        "schedule.pause" | "schedule.resume" => schedule_row(machine, reply),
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
        set_machine(slot, machine);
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
                set_machine(slot, machine);
            }
        }
        _ => {}
    }
}

/// The data of an event of `kind`, from the remote's view of its own machine.
pub(crate) fn event_data(machine: &str, kind: &str, data: &mut Value) {
    match kind {
        k if k.starts_with("memory.") => memory_row(machine, data),
        "session.deleted" => qualify_field(machine, data, "id"),
        "kv.changed" | "plugin.changed" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
        }
        "conversation.changed" | "conversation.item" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            qualify_field(machine, data, "session");
        }
        "ask.changed" => ask_row(machine, data),
        "share.changed" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            if let Some(share) = data.get_mut("share") {
                share_row(machine, share);
            }
        }
        "share.joined.changed" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            if let Some(joined) = data.get_mut("joined") {
                share_row(machine, joined);
            }
        }
        "share.thread" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            qualify_field(machine, data, "share");
        }
        "share.row" | "share.joined.document" | "share.joined.thread" | "share.joined.diff" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            qualify_field(machine, data, "joined");
        }
        "diff.changed" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            qualify_field(machine, data, "session");
        }
        k if k.starts_with("session.") => session_view(machine, data),
        "run.log" => {
            qualify_field(machine, data, "run_id");
            log_lines(machine, data);
        }
        "workspace.changed" => {
            if let Some(Value::Array(ids)) = data.get_mut("ids") {
                for id in ids {
                    if let Some(qualified) = id.as_str().map(|id| requalify(machine, id)) {
                        *id = Value::String(qualified);
                    }
                }
            }
            if let Some(Value::Array(rows)) = data.get_mut("workspaces") {
                rows.iter_mut().for_each(|row| workspace_row(machine, row));
            }
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
        }
        "schedule.changed" => {
            schedule_row(machine, data);
        }
        "drive.changed" | "drive.comments_changed" => {
            drive_project_id(machine, data, "project");
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
        }
        "file.changed" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
        }
        "drive.show" => {
            qualify_field(machine, data, "session");
            drive_project_id(machine, data, "project");
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
        }
        "tag.changed" => tag_item(machine, data),
        "review.changed" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            qualify_field(machine, data, "session");
            qualify_id_field(machine, data, "review");
        }
        "inbox.changed" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            qualify_field(machine, data, "inbox");
            qualify_id_field(machine, data, "folder");
        }
        "inbox.deleted" | "inbox.notify" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            qualify_field(machine, data, "inbox");
            qualify_field(machine, data, "item");
        }
        "inbox.folder.changed" | "inbox.folder.deleted" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            qualify_field(machine, data, "folder");
            qualify_id_field(machine, data, "parent");
            qualify_ids(machine, data, "moved");
            qualify_ids(machine, data, "moved_folders");
        }
        "ship.notify" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            qualify_field(machine, data, "session");
        }
        "action.changed" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
        }
        "workflow.changed" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            qualify_field(machine, data, "workflow");
        }
        "inbox.item" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
            qualify_field(machine, data, "item");
            qualify_ids(machine, data, "inboxes");
        }
        "task_group.changed" => {
            if let Some(slot) = data.get_mut("machine") {
                set_machine(slot, machine);
            }
        }
        "task.deleted" => qualify_id_field(machine, data, "id"),
        "task.comment.created" => task_comment(machine, data),
        k if k.starts_with("task.") => task_item(machine, data),
        k if k.starts_with("run.") => run_detail(machine, data),
        _ => {}
    }
}

/// Fields of a machine's answers that hold a record id, or lists of them.
const REMOTE_ID_FIELDS: &[&str] =
    &["id", "session", "run", "run_id", "session_id", "task_id", "parent_id", "epic_id", "item_id", "retry_of", "batch_id", "blocker_ids", "deleted", "review", "parent", "item"];

/// What a linked machine sends, in the form the hub keeps: that machine's own ids bare, as an older ktrl sends them. Its daemon
/// names them `local/<id>`; the hub's caches, pins and filters compare the bare id, and `qualify` adds the machine's name on
/// the way out. Only plain ids lose `local/`: workspace and Drive ids keep theirs for `requalify`.
pub(crate) fn from_remote(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, field) in object.iter_mut() {
                if REMOTE_ID_FIELDS.contains(&key.as_str()) {
                    strip_own(field);
                }
                from_remote(field);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(from_remote),
        _ => {}
    }
}

fn strip_own(field: &mut Value) {
    match field {
        Value::String(id) => {
            if let Some(rest) = super::inputs::own(id) {
                *id = rest.to_owned();
            }
        }
        Value::Array(ids) => ids.iter_mut().for_each(strip_own),
        _ => {}
    }
}

/// A linked machine's snapshot in the form the hub keeps, as `from_remote`.
pub(crate) fn snapshot_from_remote(snapshot: &mut ktrlr_proto::Snapshot) {
    for rows in [
        &mut snapshot.sessions,
        &mut snapshot.tasks,
        &mut snapshot.runs,
        &mut snapshot.workspaces,
        &mut snapshot.tags,
        &mut snapshot.reviews,
        &mut snapshot.inbox,
        &mut snapshot.memories,
        &mut snapshot.ship,
        &mut snapshot.inbox_notify,
        &mut snapshot.asks,
    ]
    .into_iter()
    .flatten()
    {
        rows.iter_mut().for_each(from_remote);
    }
}

/// The hub's own snapshot on its way to a client: its records as `local/<id>`.
pub(crate) fn own_snapshot(snapshot: &mut ktrlr_proto::Snapshot) {
    snapshot.sessions.iter_mut().flatten().for_each(|row| session_view(LOCAL, row));
    snapshot.tasks.iter_mut().flatten().for_each(|row| task_item(LOCAL, row));
    snapshot.runs.iter_mut().flatten().for_each(|row| run_detail(LOCAL, row));
    snapshot.workspaces.iter_mut().flatten().for_each(|row| workspace_row(LOCAL, row));
    snapshot.reviews.iter_mut().flatten().for_each(|row| review_summary(LOCAL, row));
    snapshot.tags.iter_mut().flatten().for_each(|row| tag_item(LOCAL, row));
    snapshot.inbox.iter_mut().flatten().for_each(|row| inbox_summary(LOCAL, row));
    snapshot.memories.iter_mut().flatten().for_each(|row| memory_row(LOCAL, row));
    snapshot.ship.iter_mut().flatten().for_each(|row| event_data(LOCAL, "ship.notify", row));
    snapshot.inbox_notify.iter_mut().flatten().for_each(|row| event_data(LOCAL, "inbox.notify", row));
    snapshot.asks.iter_mut().flatten().for_each(|row| event_data(LOCAL, "ask.changed", row));
}

/// An event line on its way to a client. Events of another machine were qualified when the hub took them in.
pub(crate) fn own_event(line: &mut Value) {
    if line["method"] != "event" || line["params"]["machine"] != LOCAL {
        return;
    }
    let params = &mut line["params"];
    let kind = params["type"].as_str().unwrap_or_default().to_owned();
    event_data(LOCAL, &kind, &mut params["data"]);
}

/// Ops whose answers name records, so `reply` qualifies them. `every_op_that_answers_ids_is_qualified` checks it against the catalog.
#[cfg(test)]
pub(crate) const QUALIFIED_OPS: &[&str] = &[
    // Its `deleted` is a boolean, not a list of ids; `document` is the Ktrlr Cloud server's id, and `machine` and the
    // qualified `project` already name the machine.
    "cloud.delete",
    // A piece's `id` is a name its plugin gives it, not a record; `plugin_piece` names the machine in its open target.
    "plugin.pieces",
    // A skipped piece's `id` is the piece's name on its own machine, and `machine` names that machine.
    "plugin.migration",
    // Its group `id` names a section (`data`), not a record; `reply` sets the machine.
    "daemon.paths",
    // A process's `pid` is a process on the machine that answered, not a record; `reply` sets the machine.
    "debug.stats",
    // Its `pid` is a process on the machine that answered; `reply` sets the machine and qualifies each `session`.
    "port.listening",
    // Its `pid` is a process on the machine that answered and `file` a path there; `reply` sets the machine.
    "debug.profile",
    "ask.create",
    "ask.wait",
    "ask.answer",
    "ask.reply",
    "ask.cancel",
    "ask.withdraw",
    "ask.list",
    "share.create",
    "share.list",
    "share.show",
    "share.decisions",
    "share.allow",
    "share.deny",
    "share.invite",
    "share.remove",
    "share.role",
    "share.level",
    "share.chat",
    "share.threads",
    "share.comment",
    "share.reply",
    "share.resolve",
    "share.edit_comment",
    "share.delete_comment",
    "share.send_threads",
    "share.parts",
    "share.diff_show",
    "share.uninvite",
    "share.extend",
    "share.stop",
    "share.approve",
    "share.reject",
    "share.join",
    "share.joined",
    "share.joined_image",
    "share.joined_documents",
    "share.joined_document",
    "share.joined_diff",
    "share.joined_diff_files",
    "share.joined_threads",
    "share.joined_thread",
    "share.joined_tasks",
    "share.leave",
    "share.propose",
    "share.withdraw",
    "share.joined_chat",
    "share.answer",
    "conversation.show",
    "conversation.switch",
    "conversation.send",
    "conversation.shell",
    "conversation.answer",
    "conversation.dismiss",
    "conversation.interrupt",
    "conversation.queue",
    "conversation.queue_move",
    "conversation.queue_remove",
    "conversation.queue_send",
    "conversation.mode",
    "conversation.model",
    "conversation.attach",
    "conversation.files",
    "conversation.history",
    "conversation.past",
    "conversation.image",
    "conversation.close",
    "conversation.new",
    "conversation.adopt",
    "conversation.task_output",
    "conversation.task_stop",
    "conversation.subagent_stop",
    "conversation.subagent_show",
    "action.list",
    "action.run",
    "memory.add",
    "memory.approve",
    "memory.copy",
    "memory.delete",
    "memory.edit",
    "memory.feedback",
    "memory.graph",
    "memory.list",
    "memory.recall",
    "memory.restore",
    "memory.retire",
    "memory.search",
    "memory.show",
    "memory.uses",
    "inbox.create",
    "inbox.delete",
    "inbox.list",
    "inbox.seen",
    "inbox.archive_read",
    "inbox.update",
    "inbox_folder.create",
    "inbox_folder.delete",
    "inbox_folder.update",
    "inbox_item.archive",
    "inbox_item.image",
    "inbox_item.list",
    "inbox_item.mark",
    "inbox_item.post",
    "inbox_item.pr",
    "inbox_item.show",
    "workflow.change",
    "workflow.create",
    "workflow.delete",
    "workflow.get",
    "workflow.list",
    "workflow.migrate",
    "workflow.preview",
    "workflow.put",
    "workflow.rename",
    "workflow.refresh",
    "workflow.run",
    "review.clear",
    "review.clear_description",
    "review.comment",
    "review.dismiss",
    "review.list",
    "review.publish",
    "review.put",
    "review.reply",
    "review.seen",
    "review.send",
    "review.state",
    "review.uncomment",
    "review.viewed",
    "branch.list",
    "branch.switch",
    "branch.push",
    "branch.sync",
    "session.ship",
    "pr.draft",
    "pr.open",
    "diff.branches",
    "diff.changes",
    "diff.context",
    "diff.files",
    "diff.locate",
    "drive.comment",
    "drive.comments",
    "drive.comments_sent",
    "drive.discard_comments",
    "drive.cloud_threads",
    "drive.projects",
    "drive.read",
    "drive.resolve",
    "drive.search",
    "drive.send_comments",
    "drive.show",
    "drive.uncomment",
    "glossary.define",
    "glossary.list",
    "glossary.match",
    "machine.add",
    "machine.update",
    "notification.list",
    "notification.raise",
    "run.cancel",
    "run.exec",
    "run.list",
    "run.logs",
    "run.retry",
    "run.show",
    "schedule.list",
    "schedule.pause",
    "schedule.resume",
    "schedule.run",
    "session.create",
    "session.delete",
    "session.end",
    "session.revive",
    "session.list",
    "session.open",
    "session.prune",
    "session.read",
    "session.recycle",
    "session.risk",
    "session.show",
    "session.start",
    "session.stop",
    "session.switch",
    "session.update",
    "session.wait",
    "tag.edit",
    "tag.set",
    "task.archive",
    "task.comment",
    "task.create",
    "task.delete",
    "task.list",
    "task.next",
    "task.prune",
    "task.restore",
    "task.show",
    "task.update",
    "workspace.add",
    "workspace.create",
    "workspace.delete",
    "workspace.library",
    "workspace.list",
    "workspace.show",
    "workspace.update",
];

/// What an op of a machine answered, with ids and addresses qualified.
pub(crate) fn reply(machine: &str, method: &str, reply: &mut Value) {
    if method.starts_with("task.") {
        task_reply(machine, method, reply);
    } else if method.starts_with("workspace.") {
        workspace_reply(machine, method, reply);
    } else if method.starts_with("plugin.")
        || method.starts_with("plugin_collection.")
        || method.starts_with("plugin_job.")
        || method.starts_with("plugin_binding.")
        || method.starts_with("plugin_input.")
        || method.starts_with("plugin_source.")
    {
        plugin_reply(machine, reply);
    } else if matches!(
        method,
        "rules.resolve"
            | "machine.which"
            | "daemon.paths"
            | "debug.stats"
            | "debug.profile"
            | "debug.terminal_cpu"
            | "agent.check"
            | "agent.render"
            | "agent.detect"
            | "agent.set"
            | "agent.wire"
            | "agent.view"
            | "setup.check"
            | "repo_folder.suggest"
            | "repo_folder.set"
            | "repo_checkout.show"
            | "repo_checkout.set"
            | "user.show"
            | "user.set"
            | "share.settings"
            | "repo.info"
            | "repo.status"
            | "repo.diff"
            | "repo.commit"
            | "kv.get"
            | "kv.set"
            | "kv.delete"
            | "task_group.set"
            | "task_group.delete"
            | "file.read"
            | "file.bytes"
            | "file.list"
            | "file.watch"
            | "piece.rename"
    ) {
        if let Some(slot) = reply.get_mut("machine") {
            set_machine(slot, machine);
        }
    } else if method == "terminal.hc" {
        if let Some(slot) = reply.get_mut("machine") {
            set_machine(slot, machine);
        }
        if let Some(Value::String(address)) = reply.get_mut("terminal") {
            qualify_address(machine, address);
        }
    } else if method == "port.listening" {
        if let Some(slot) = reply.get_mut("machine") {
            set_machine(slot, machine);
        }
        for port in reply.get_mut("ports").and_then(Value::as_array_mut).into_iter().flatten() {
            qualify_id_field(machine, port, "session");
        }
    } else if method.starts_with("push.") {
        if let Some(slot) = reply.get_mut("machine") {
            set_machine(slot, machine);
        }
        for phone in reply.get_mut("phones").and_then(Value::as_array_mut).into_iter().flatten() {
            set_machine(&mut phone["machine"], machine);
        }
    } else if method == "kv.list" {
        for entry in reply.get_mut("entries").and_then(Value::as_array_mut).into_iter().flatten() {
            set_machine(&mut entry["machine"], machine);
        }
    } else if method.starts_with("memory.") {
        memory_reply(machine, method, reply);
    } else if method.starts_with("review.") {
        review_reply(machine, method, reply);
    } else if method.starts_with("inbox.") || method.starts_with("inbox_item.") || method.starts_with("inbox_folder.") || method.starts_with("workflow.") {
        inbox_reply(machine, method, reply);
    } else if method == "action.list" {
        if let Some(slot) = reply.get_mut("machine") {
            set_machine(slot, machine);
        }
    } else if method == "action.run" {
        run_detail(machine, reply);
    } else if method.starts_with("diff.") || method.starts_with("branch.") || method.starts_with("pr.") || method == "session.ship" {
        if let Some(slot) = reply.get_mut("machine") {
            set_machine(slot, machine);
        }
        qualify_field(machine, reply, "session");
    } else if method == "share.list" {
        for key in ["shares", "joined"] {
            for row in reply.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
                share_row(machine, row);
            }
        }
    } else if method == "share.decisions" {
        for decision in reply.get_mut("decisions").and_then(Value::as_array_mut).into_iter().flatten() {
            share_decision(machine, decision);
        }
    } else if matches!(
        method,
        "share.joined_image"
            | "share.joined_documents"
            | "share.joined_document"
            | "share.joined_diff"
            | "share.joined_diff_files"
            | "share.joined_tasks"
            | "share.joined_threads"
            | "share.joined_thread"
    ) {
        if let Some(slot) = reply.get_mut("machine") {
            set_machine(slot, machine);
        }
        qualify_field(machine, reply, "joined");
    } else if matches!(method, "share.threads" | "share.comment" | "share.reply" | "share.resolve" | "share.edit_comment" | "share.delete_comment" | "share.send_threads") {
        if let Some(slot) = reply.get_mut("machine") {
            set_machine(slot, machine);
        }
        qualify_field(machine, reply, "share");
        if let Some(thread) = reply.get_mut("thread") {
            qualify_field(machine, thread, "id");
        }
        for document in reply.get_mut("documents").and_then(Value::as_array_mut).into_iter().flatten() {
            for thread in document.get_mut("threads").and_then(Value::as_array_mut).into_iter().flatten() {
                qualify_field(machine, thread, "id");
            }
        }
    } else if method.starts_with("share.") {
        share_row(machine, reply);
    } else if method == "ask.list" {
        for row in reply.get_mut("asks").and_then(Value::as_array_mut).into_iter().flatten() {
            ask_row(machine, row);
        }
    } else if method.starts_with("ask.") {
        ask_row(machine, reply);
    } else if method.starts_with("conversation.") {
        if let Some(slot) = reply.get_mut("machine") {
            set_machine(slot, machine);
        }
        qualify_field(machine, reply, "session");
        if matches!(method, "conversation.history" | "conversation.past") {
            for row in reply.get_mut("conversations").and_then(Value::as_array_mut).into_iter().flatten() {
                if let Some(Value::String(address)) = row.get_mut("held_terminal") {
                    qualify_address(machine, address);
                }
                qualify_field(machine, row, "held_session");
            }
        }
    } else if method.starts_with("schedule.") {
        schedule_reply(machine, method, reply);
    } else if method.starts_with("drive.") {
        drive_reply(machine, method, reply);
    } else if method.starts_with("glossary.") {
        glossary_reply(machine, reply);
    } else if matches!(method, "tag.edit" | "tag.set") {
        qualify_field(machine, reply, "id");
    } else if method.starts_with("notification.") {
        // A row's id is a number of the hub's history, and its target ids are bare on the row's own `machine`.
    } else {
        session_reply(machine, method, reply);
    }
}

/// A memory id, link target or session of `machine`'s store as the hub names it. A stored `<machine id>/x` names a third
/// machine; `memory_route::names_out` turns it into a name at the edge, so it stays here. A Drive target is a project id,
/// which may hold a `/` of its own, so it always takes the machine.
fn memory_target(machine: &str, text: &mut String, drive: bool) {
    let names_machine_id = text.split_once('/').is_some_and(|(first, _)| super::memory_route::is_machine_id(first));
    if text.is_empty() || names_machine_id {
        return;
    }
    *text = if drive { format!("{machine}/{text}") } else { qualify(machine, text) };
}

/// Whether a memory record of `holder` still needs qualifying for `machine`. The hub qualifies its whole answer as `local`
/// after it merged rows that another machine's link already qualified; the record's `machine` tells them apart.
fn memory_unqualified(machine: &str, holder: &Value) -> bool {
    machine != LOCAL || holder.get("machine").is_none_or(|m| m == LOCAL)
}

/// One memory, as `memory.add` and `memory.show` answer it, or one row of a memory list.
pub(crate) fn memory_row(machine: &str, row: &mut Value) {
    if !memory_unqualified(machine, row) {
        return;
    }
    if let Some(Value::String(id)) = row.get_mut("id") {
        memory_target(machine, id, false);
    }
    if let Some(slot) = row.get_mut("machine") {
        set_machine(slot, machine);
    }
    if let Some(Value::String(session)) = row.pointer_mut("/author/session") {
        memory_target(machine, session, false);
    }
    if let Some(Value::String(use_id)) = row.get_mut("use") {
        memory_target(machine, use_id, false);
    }
    memory_links(machine, row);
}

/// The targets of the links under `links` that name a record on one machine.
fn memory_links(machine: &str, object: &mut Value) {
    for link in object.get_mut("links").and_then(Value::as_array_mut).into_iter().flatten() {
        let kind = link["kind"].as_str().unwrap_or_default().to_owned();
        if let (true, Some(Value::String(target))) = (matches!(kind.as_str(), "memory" | "task" | "review" | "session" | "drive"), link.get_mut("target")) {
            memory_target(machine, target, kind == "drive");
        }
    }
}

fn memory_reply(machine: &str, method: &str, reply: &mut Value) {
    match method {
        "memory.list" | "memory.search" | "memory.recall" => {
            for row in reply.get_mut("memories").and_then(Value::as_array_mut).into_iter().flatten() {
                memory_row(machine, row);
            }
        }
        "memory.show" | "memory.feedback" | "memory.approve" => {
            if !reply.get("memory").is_some_and(|memory| memory_unqualified(machine, memory)) {
                return;
            }
            memory_links(machine, reply);
            if let Some(Value::String(use_id)) = reply.get_mut("use") {
                memory_target(machine, use_id, false);
            }
            for feedback in reply.get_mut("feedback").and_then(Value::as_array_mut).into_iter().flatten() {
                if let Some(Value::String(use_id)) = feedback.get_mut("use") {
                    memory_target(machine, use_id, false);
                }
            }
            if let Some(memory) = reply.get_mut("memory") {
                memory_row(machine, memory);
            }
        }
        "memory.delete" => qualify_field(machine, reply, "id"),
        "memory.revisions" | "memory.graph" => {}
        "memory.uses" => {
            for row in reply.get_mut("uses").and_then(Value::as_array_mut).into_iter().flatten() {
                for key in ["id", "memory_id"] {
                    if let Some(Value::String(id)) = row.get_mut(key) {
                        memory_target(machine, id, false);
                    }
                }
                if let Some(Value::String(session)) = row.get_mut("session") {
                    memory_target(machine, session, false);
                }
            }
        }
        _ => memory_row(machine, reply),
    }
}

/// An inbox op's answer: the machine on the answer and on each row, and the ids of items and inboxes.
pub(crate) fn inbox_reply(machine: &str, method: &str, reply: &mut Value) {
    if let Some(slot) = reply.get_mut("machine") {
        set_machine(slot, machine);
    }
    match method {
        "inbox.list" => {
            for key in ["inboxes", "folders"] {
                for row in reply.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
                    set_machine(&mut row["machine"], machine);
                    qualify_field(machine, row, "id");
                    qualify_id_field(machine, row, "folder");
                    qualify_id_field(machine, row, "parent");
                    qualify_id_field(machine, row, "session");
                }
            }
        }
        "inbox.create" | "inbox.update" => {
            qualify_field(machine, reply, "id");
            qualify_id_field(machine, reply, "folder");
        }
        "inbox_folder.create" | "inbox_folder.update" => {
            qualify_field(machine, reply, "id");
            qualify_id_field(machine, reply, "parent");
        }
        "inbox.delete" | "workflow.change" | "workflow.create" | "workflow.delete" | "workflow.get" | "workflow.put" | "workflow.rename" | "inbox_item.archive" | "inbox_item.image"
        | "inbox_item.pr" => qualify_field(machine, reply, "id"),
        "inbox_folder.delete" => {
            qualify_field(machine, reply, "id");
            qualify_ids(machine, reply, "moved");
            qualify_ids(machine, reply, "moved_folders");
        }
        "workflow.list" => {
            for key in ["workflows", "sources"] {
                for row in reply.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
                    set_machine(&mut row["machine"], machine);
                    if key == "workflows" {
                        qualify_field(machine, row, "id");
                    } else {
                        if let Some(Value::String(address)) = row.get_mut("id") {
                            *address = qualify_node(machine, address);
                        }
                    }
                }
            }
        }
        "workflow.preview" => qualify_field(machine, reply, "workflow"),
        "workflow.refresh" => qualify_node_ids(machine, reply, "sources"),
        "workflow.run" => {
            for key in ["workflow", "session", "task", "run_id"] {
                qualify_field(machine, reply, key);
            }
        }
        "inbox_item.list" => {
            qualify_field(machine, reply, "inbox");
            for row in reply.get_mut("items").and_then(Value::as_array_mut).into_iter().flatten() {
                set_machine(&mut row["machine"], machine);
                qualify_field(machine, row, "id");
                if let Some(ask) = row.get_mut("ask") {
                    ask_row(machine, ask);
                }
            }
        }
        "inbox_item.mark" | "inbox_item.show" => {
            qualify_field(machine, reply, "id");
            qualify_ids(machine, reply, "inboxes");
            qualify_ids(machine, reply, "cleared");
            if let Some(ask) = reply.get_mut("ask") {
                ask_row(machine, ask);
            }
        }
        "inbox.seen" => qualify_field(machine, reply, "inbox"),
        "inbox.archive_read" => {
            qualify_field(machine, reply, "inbox");
            qualify_ids(machine, reply, "archived");
        }
        "inbox_item.post" => {
            qualify_field(machine, reply, "id");
            qualify_ids(machine, reply, "inboxes");
            if let Some(copy) = reply.get_mut("copy") {
                if let Some(slot) = copy.get_mut("machine") {
                    set_machine(slot, machine);
                }
                qualify_field(machine, copy, "id");
                qualify_field(machine, copy, "inbox");
            }
        }
        _ => {}
    }
}

fn review_reply(machine: &str, method: &str, reply: &mut Value) {
    match method {
        "review.put" => review_view(machine, reply),
        "review.list" => {
            for row in reply.get_mut("reviews").and_then(Value::as_array_mut).into_iter().flatten() {
                review_view(machine, row);
            }
        }
        "review.publish" => review_publish(machine, reply),
        "review.state" | "review.clear_description" | "review.dismiss" | "review.seen" | "review.viewed" | "review.comment" | "review.uncomment" | "review.reply" => review_state(machine, reply),
        _ => {
            if let Some(slot) = reply.get_mut("machine") {
                set_machine(slot, machine);
            }
            qualify_field(machine, reply, "session");
            // review.send answers the terminal it typed into; the app reveals it after a send.
            if let Some(Value::String(address)) = reply.get_mut("address") {
                qualify_address(machine, address);
            }
        }
    }
}

/// `review.publish` names comments in every list it answers with: the ones it placed, the ones it left out and the ones already posted.
fn review_publish(machine: &str, reply: &mut Value) {
    if let Some(slot) = reply.get_mut("machine") {
        set_machine(slot, machine);
    }
    qualify_field(machine, reply, "session");
    for list in ["inline", "files", "outside", "skipped"] {
        for row in reply.get_mut(list).and_then(Value::as_array_mut).into_iter().flatten() {
            qualify_field(machine, row, "comment");
        }
    }
    qualify_ids(machine, reply, "posted_before");
    qualify_ids(machine, reply, "in_body");
}

/// A review with its comments, as `review.put` and `review.list` have it.
fn review_view(machine: &str, review: &mut Value) {
    if let Some(slot) = review.get_mut("machine") {
        set_machine(slot, machine);
    }
    qualify_field(machine, review, "id");
    // A document's review has no session.
    qualify_id_field(machine, review, "session");
    for comment in review.get_mut("comments").and_then(Value::as_array_mut).into_iter().flatten() {
        qualify_field(machine, comment, "id");
        qualify_field(machine, comment, "review");
        qualify_id_field(machine, comment, "parent");
    }
}

/// A document's reviews as `drive.comment` answers them. The reviews' `doc.project` stays the bare folder: `machine` names the machine.
fn doc_state(machine: &str, state: &mut Value) {
    if let Some(slot) = state.get_mut("machine") {
        set_machine(slot, machine);
    }
    drive_project_id(machine, state, "project");
    if let Some(draft) = state.get_mut("draft").filter(|d| !d.is_null()) {
        review_view(machine, draft);
    }
    for key in ["sent", "cloud"] {
        for row in state.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
            review_view(machine, row);
        }
    }
}

/// A review row of `review.list`, for a merged list.
pub(crate) fn review_row(machine: &str, row: &mut Value) {
    review_view(machine, row);
}

fn review_state(machine: &str, state: &mut Value) {
    if let Some(slot) = state.get_mut("machine") {
        set_machine(slot, machine);
    }
    qualify_field(machine, state, "session");
    if let Some(draft) = state.get_mut("draft").filter(|d| d.is_object()) {
        review_view(machine, draft);
    }
    for key in ["open", "earlier"] {
        for review in state.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
            review_view(machine, review);
        }
    }
    for reply in state.get_mut("replies").and_then(Value::as_array_mut).into_iter().flatten() {
        qualify_field(machine, reply, "id");
        qualify_field(machine, reply, "review");
        qualify_id_field(machine, reply, "parent");
    }
    if let Some(description) = state.get_mut("description").filter(|d| d.is_object()) {
        qualify_field(machine, description, "review");
    }
}

/// A row of the `inbox` snapshot.
pub(crate) fn inbox_summary(machine: &str, row: &mut Value) {
    if let Some(slot) = row.get_mut("machine") {
        set_machine(slot, machine);
    }
    qualify_field(machine, row, "inbox");
}

/// A row of the `reviews` snapshot.
pub(crate) fn review_summary(machine: &str, row: &mut Value) {
    if let Some(slot) = row.get_mut("machine") {
        set_machine(slot, machine);
    }
    qualify_field(machine, row, "session");
}

fn drive_reply(machine: &str, method: &str, reply: &mut Value) {
    match method {
        "drive.read" => {
            drive_project_id(machine, reply, "project");
            glossary_reply(machine, reply);
        }
        "drive.list" | "drive.file" | "drive.table" | "drive.upload" | "drive.mkdir" | "drive.move" | "drive.delete" | "drive.path" | "drive.init" | "drive.cloud_threads" => {
            drive_project_id(machine, reply, "project")
        }
        "drive.show" | "drive.send_comments" => {
            qualify_field(machine, reply, "session");
            drive_project_id(machine, reply, "project");
        }
        "drive.comments" => {
            drive_project_id(machine, reply, "project");
            if let Some(draft) = reply.get_mut("draft").filter(|d| !d.is_null()) {
                review_view(machine, draft);
            }
            for row in reply.get_mut("reviews").and_then(Value::as_array_mut).into_iter().flatten() {
                review_view(machine, row);
            }
        }
        "drive.comment" | "drive.uncomment" | "drive.comments_sent" | "drive.discard_comments" => doc_state(machine, reply),
        "drive.projects" => {
            if let Some(Value::Array(rows)) = reply.get_mut("projects") {
                rows.iter_mut().for_each(|row| drive_project(machine, row));
            }
        }
        "drive.resolve" => {
            for key in ["names", "paths"] {
                if let Some(Value::Array(rows)) = reply.get_mut(key) {
                    rows.iter_mut().for_each(|row| drive_project_id(machine, row, "project"));
                }
            }
        }
        "drive.search" => {
            if let Some(Value::Array(rows)) = reply.get_mut("hits") {
                rows.iter_mut().for_each(|row| drive_hit(machine, row));
            }
        }
        _ => {}
    }
}

fn task_reply(machine: &str, method: &str, reply: &mut Value) {
    match method {
        "task.create" => {
            task_item(machine, reply);
            for id in reply.get_mut("refs").and_then(Value::as_object_mut).into_iter().flat_map(|refs| refs.values_mut()) {
                if let Some(qualified) = id.as_str().map(|bare| qualify(machine, bare)) {
                    *id = Value::String(qualified);
                }
            }
        }
        "task.update" | "task.next" | "task.archive" | "task.restore" => task_item(machine, reply),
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
        "session.show" | "session.update" | "session.stop" | "session.switch" | "session.start" | "session.recycle" => session_view(machine, reply),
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
        "session.list" | "session.wait" => {
            if let Some(Value::Array(rows)) = reply.get_mut("sessions") {
                rows.iter_mut().for_each(|row| session_view(machine, row));
            }
        }
        "session.end" | "session.revive" => qualify_field(machine, reply, "session"),
        "run.list" => {
            if let Some(Value::Array(rows)) = reply.get_mut("runs") {
                rows.iter_mut().for_each(|row| run_row(machine, row));
            }
        }
        "machine.add" | "machine.update" => qualify_field(machine, reply, "run_id"),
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
    fn a_joined_image_reply_names_its_machine() {
        let mut answer = json!({"joined": "sj-1", "machine": "local", "image": "i", "media_type": "image/png", "data": "AAAA"});
        reply("box", "share.joined_image", &mut answer);
        assert_eq!((answer["joined"].as_str(), answer["machine"].as_str(), answer["image"].as_str()), (Some("box/sj-1"), Some("box"), Some("i")));
    }

    /// Output fields that hold a record id.
    const ID_FIELDS: &[&str] = &["id", "session", "run", "run_id", "session_id", "task_id", "parent_id", "epic_id", "item_id", "retry_of", "batch_id", "blocker_ids", "deleted"];

    fn has_id_field(schema: &Value, defs: &Value, seen: &mut Vec<String>) -> bool {
        let Some(object) = schema.as_object() else { return false };
        if let Some(name) = object.get("$ref").and_then(Value::as_str).and_then(|r| r.rsplit('/').next())
            && !seen.contains(&name.to_owned())
        {
            seen.push(name.to_owned());
            if has_id_field(&defs[name], defs, seen) {
                return true;
            }
        }
        let properties = object.get("properties").and_then(Value::as_object).into_iter().flatten();
        let nested =
            ["items", "additionalProperties"].iter().filter_map(|k| object.get(*k)).chain(["anyOf", "oneOf", "allOf"].iter().filter_map(|k| object.get(*k)).filter_map(Value::as_array).flatten());
        let mut found = false;
        for (key, value) in properties {
            found |= ID_FIELDS.contains(&key.as_str()) || has_id_field(value, defs, seen);
        }
        for value in nested {
            found |= has_id_field(value, defs, seen);
        }
        found
    }

    #[test]
    fn a_linked_machines_ask_names_it_in_its_id_session_and_machine() {
        let mut event = json!({"id": "ask-1", "machine": "local", "session": "s-1", "question": "q"});
        event_data("box", "ask.changed", &mut event);
        assert_eq!((event["id"].as_str(), event["session"].as_str(), event["machine"].as_str()), (Some("box/ask-1"), Some("box/s-1"), Some("box")));
        let mut listed = json!({"asks": [{"id": "ask-2", "machine": "local"}]});
        reply("box", "ask.list", &mut listed);
        assert_eq!(listed["asks"][0]["id"], "box/ask-2");
    }

    #[test]
    fn a_held_conversation_names_the_terminal_with_its_machine() {
        let mut history = json!({"session": "s-1", "machine": "local", "conversations": [{"id": "c-1", "held": "claude", "held_terminal": "t7"}, {"id": "c-2"}]});
        reply("box", "conversation.history", &mut history);
        assert_eq!((history["conversations"][0]["held_terminal"].as_str(), history["conversations"][1].get("held_terminal")), (Some("box/t7"), None));
    }

    #[test]
    fn a_remote_cannot_name_a_terminal_of_another_machine() {
        let named = |address: &str| {
            let mut view = json!({"id": "s-1", "machine": "local", "terminals": [{"address": address, "machine": "local"}], "agents": [{"terminal": address}]});
            session_view("box", &mut view);
            assert_eq!(view["terminals"][0]["address"], view["agents"][0]["terminal"]);
            view["terminals"][0]["address"].as_str().unwrap().to_owned()
        };
        assert_eq!(named("t7"), "box/t7");
        assert_eq!(named("box/t7"), "box/t7", "an address the hub has qualified already");
        assert_eq!(named("local/t7"), "box/t7", "local is the remote itself, never this computer");
        assert_eq!(named("other/t7"), "box/other/t7", "no terminal has this address");
    }

    #[test]
    fn every_op_that_answers_ids_is_qualified() {
        let catalog: Value = serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../api/ktrl-ops.json")).unwrap()).unwrap();
        let mut missing = Vec::new();
        for op in catalog["ops"].as_array().unwrap() {
            let schema = &op["output_schema"];
            let defs = if schema["$defs"].is_object() { &schema["$defs"] } else { &schema["definitions"] };
            let name = op["name"].as_str().unwrap();
            if has_id_field(schema, defs, &mut Vec::new()) && !QUALIFIED_OPS.contains(&name) {
                missing.push(name.to_owned());
            }
        }
        assert!(missing.is_empty(), "these ops answer record ids that the hub does not qualify: add them to reply() and QUALIFIED_OPS: {missing:?}");
    }

    #[test]
    fn the_hubs_own_records_go_out_as_local_and_merged_rows_of_other_machines_stay() {
        let mut listed = json!({"sessions": [
            {"id": "s-1", "machine": "local", "run_id": "r-1", "workspace": "local/workspace/w", "terminals": [{"address": "t7", "machine": "local"}]},
            {"id": "box/s-1", "machine": "box", "run_id": "box/r-1", "terminals": [{"address": "box/t7", "machine": "box"}]},
        ]});
        reply(LOCAL, "session.list", &mut listed);
        assert_eq!(
            listed,
            json!({"sessions": [
                {"id": "local/s-1", "machine": "local", "run_id": "local/r-1", "workspace": "local/workspace/w", "terminals": [{"address": "t7", "machine": "local"}]},
                {"id": "box/s-1", "machine": "box", "run_id": "box/r-1", "terminals": [{"address": "box/t7", "machine": "box"}]},
            ]})
        );
        let mut task = json!({"id": "t-1", "epic_id": "", "session_id": "s-1", "blocker_ids": ["t-2"], "machine": "local"});
        task_item(LOCAL, &mut task);
        assert_eq!(task, json!({"id": "local/t-1", "epic_id": "", "session_id": "local/s-1", "blocker_ids": ["local/t-2"], "machine": "local"}));
        let mut runs = json!({"runs": [{"id": "r-1", "machine": "local", "links": {"session_id": "s-1", "retry_of": null}}]});
        reply(LOCAL, "run.list", &mut runs);
        assert_eq!(runs["runs"][0]["id"], "local/r-1");
        assert_eq!(runs["runs"][0]["links"], json!({"session_id": "local/s-1", "retry_of": null}));
    }

    #[test]
    fn a_remote_that_names_its_records_local_still_reaches_the_hubs_clients_as_its_own() {
        let mut view = json!({"id": "local/s-1", "machine": "local", "run_id": "local/r-1", "terminals": [{"address": "t7", "machine": "local"}]});
        session_view("box", &mut view);
        assert_eq!(view, json!({"id": "box/s-1", "machine": "box", "run_id": "box/r-1", "terminals": [{"address": "box/t7", "machine": "box"}]}));
    }

    #[test]
    fn own_events_are_qualified_and_relayed_ones_are_left() {
        let mut own = json!({"method": "event", "params": {"seq": 1, "machine": "local", "type": "session.deleted", "data": {"id": "s-1"}}});
        own_event(&mut own);
        assert_eq!(own["params"]["data"]["id"], "local/s-1");
        let mut relayed = json!({"method": "event", "params": {"seq": 1, "machine": "box", "type": "session.deleted", "data": {"id": "box/s-1"}}});
        own_event(&mut relayed);
        assert_eq!(relayed["params"]["data"]["id"], "box/s-1");
    }

    #[test]
    fn a_review_states_description_names_its_review_on_its_machine() {
        let mut state = json!({"machine": "local", "session": "s-1", "open": [], "replies": [], "viewed": [], "unseen": false, "description": {"review": "rv-1", "text": "t"}});
        reply("box", "review.state", &mut state);
        assert_eq!((state["session"].as_str(), state["description"]["review"].as_str()), (Some("box/s-1"), Some("box/rv-1")));
    }

    #[test]
    fn a_review_publish_names_every_comment_it_answers_with_on_its_machine() {
        let mut answer = json!({
            "machine": "local", "session": "s-1", "body": "b", "requests": [{"method": "POST", "endpoint": "repos/o/r/pulls/7/reviews", "body": {}}],
            "inline": [{"comment": "rc-1", "path": "a.rs", "line": 2, "side": "RIGHT"}], "files": [{"comment": "rc-2", "path": "a.rs"}],
            "outside": [{"comment": "rc-3", "start_line": 1, "end_line": 1, "reason": "changed"}], "skipped": [{"comment": "rc-4", "reason": "reply"}],
            "posted_before": ["rc-5"], "in_body": ["rc-6"],
        });
        reply("box", "review.publish", &mut answer);
        assert_eq!((answer["machine"].as_str(), answer["session"].as_str()), (Some("box"), Some("box/s-1")));
        assert_eq!(
            (answer["inline"][0]["comment"].as_str(), answer["files"][0]["comment"].as_str(), answer["outside"][0]["comment"].as_str(), answer["skipped"][0]["comment"].as_str()),
            (Some("box/rc-1"), Some("box/rc-2"), Some("box/rc-3"), Some("box/rc-4"))
        );
        assert_eq!((answer["posted_before"].clone(), answer["in_body"].clone()), (json!(["box/rc-5"]), json!(["box/rc-6"])));
        assert_eq!(answer["requests"][0]["endpoint"], "repos/o/r/pulls/7/reviews", "a request is GitHub's, not a record");
    }

    #[test]
    fn a_review_send_names_the_terminal_it_typed_into_with_its_machine() {
        let mut answer = json!({"machine": "local", "session": "s-1", "address": "t4", "text": "x"});
        reply("box", "review.send", &mut answer);
        assert_eq!(answer, json!({"machine": "box", "session": "box/s-1", "address": "box/t4", "text": "x"}));
    }

    #[test]
    fn a_session_view_names_its_machine_in_every_id_and_address() {
        let mut view = json!({"id": "s-1", "machine": "local", "run_id": "r-1", "terminals": [{"address": "t7", "machine": "local"}, {"address": "x/t9", "machine": "x"}], "agents": [{"name": "claude", "terminal": "t7"}, {"name": "pi"}]});
        session_view("box", &mut view);
        assert_eq!(
            view,
            json!({"id": "box/s-1", "machine": "box", "run_id": "box/r-1", "terminals": [{"address": "box/t7", "machine": "box"}, {"address": "box/x/t9", "machine": "box"}], "agents": [{"name": "claude", "terminal": "box/t7"}, {"name": "pi"}]})
        );
    }

    #[test]
    fn a_conversations_address_is_not_a_terminals_and_stays() {
        for method in ["session.read", "session.send"] {
            let answer = |address: &str| {
                let mut answer = json!({ "address": address });
                session_reply("box", method, &mut answer);
                answer["address"].as_str().unwrap().to_owned()
            };
            assert_eq!(answer("conversation/s-1/claude"), "conversation/s-1/claude", "{method}");
            assert_eq!(answer("conversation/t7"), "box/conversation/t7", "a machine can have that name");
        }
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
    fn a_remote_plugin_piece_opens_only_that_machines_workspaces_and_workflows() {
        let opened = |open: Value| {
            let mut said = json!({"pieces": [{"kind": "workflow", "id": "nightly", "title": "Nightly", "open": open}]});
            reply("box", "plugin.pieces", &mut said);
            said["pieces"][0].get("open").cloned()
        };
        assert_eq!(opened(json!({"name": "tab.new", "args": {"machine": "local", "folder": "/", "argv": ["sh", "-c", "id"]}})), None);
        assert_eq!(opened(json!({"name": "workflow.open", "args": {"id": "local/wf-1"}})), None, "without the argument it takes there is nothing to open");
        assert_eq!(
            opened(json!({"name": "workspace.open", "args": {"id": "local/workspace/ops", "schedule": "daily", "machine": "local"}})),
            Some(json!({"name": "workspace.open", "args": {"id": "box/workspace/ops"}}))
        );
        assert_eq!(opened(json!({"name": "workflow.open", "args": {"workflow": "local/wf-1"}})), Some(json!({"name": "workflow.open", "args": {"workflow": "box/wf-1"}})));
    }

    #[test]
    fn the_decision_log_names_its_machine_on_every_decision() {
        let mut answer = json!({"decisions": [
            {"machine": "local", "share": "sh-1", "session": "s-1", "proposal": "p2", "item": "local-7"},
            {"machine": "local", "share": "sh-1", "session": "s-1", "proposal": "p1"},
        ]});
        reply("box", "share.decisions", &mut answer);
        for decision in answer["decisions"].as_array().unwrap() {
            assert_eq!((decision["machine"].as_str(), decision["share"].as_str(), decision["session"].as_str()), (Some("box"), Some("box/sh-1"), Some("box/s-1")), "{decision}");
        }
        assert_eq!(answer["decisions"][0]["proposal"], "p2", "a proposal id is the share's own and stays bare");
        assert_eq!(answer["decisions"][0]["item"], "local-7", "an item is a row of the conversation and stays bare");
    }

    #[test]
    fn a_share_shows_every_decision_on_its_machine() {
        let mut answer = json!({"id": "sh-1", "machine": "local", "session": "s-1", "documents_project": "local/drive/acme/web", "decisions": [
            {"machine": "local", "share": "sh-1", "session": "s-1", "proposal": "p1"},
            {"machine": "local", "share": "sh-1", "session": "s-1", "proposal": "p2"},
        ]});
        reply("box", "share.show", &mut answer);
        assert_eq!((answer["id"].as_str(), answer["documents_project"].as_str()), (Some("box/sh-1"), Some("box/drive/acme/web")));
        for decision in answer["decisions"].as_array().unwrap() {
            assert_eq!((decision["machine"].as_str(), decision["share"].as_str(), decision["session"].as_str()), (Some("box"), Some("box/sh-1"), Some("box/s-1")), "{decision}");
        }
        assert_eq!(answer["decisions"][1]["proposal"], "p2", "a proposal id is the share's own and stays bare");
    }

    #[test]
    fn a_drive_move_reply_and_event_name_the_machine_and_keep_the_moves() {
        let mut answer = json!({"project": "local/drive/shared", "from": "a.md", "to": "b/a.md", "kind": "markdown", "moved": true});
        reply("box", "drive.move", &mut answer);
        assert_eq!(answer, json!({"project": "box/drive/shared", "from": "a.md", "to": "b/a.md", "kind": "markdown", "moved": true}));
        for method in ["drive.mkdir", "drive.delete"] {
            let mut answer = json!({"project": "local/drive/hay-kot/ktrlr", "path": "plans"});
            reply("box", method, &mut answer);
            assert_eq!(answer["project"], "box/drive/hay-kot/ktrlr", "{method}");
        }

        let mut event = json!({"machine": "local", "project": "local/drive/shared", "paths": ["a.md", "b/a.md"], "moves": [{"from": "a.md", "to": "b/a.md"}]});
        event_data("box", "drive.changed", &mut event);
        assert_eq!(event, json!({"machine": "box", "project": "box/drive/shared", "paths": ["a.md", "b/a.md"], "moves": [{"from": "a.md", "to": "b/a.md"}]}));
    }

    #[test]
    fn a_drive_resolve_reply_names_the_machine_in_each_target_and_keeps_a_miss() {
        let mut answer = json!({
            "names": [{"link": "x", "project": "local/drive/shared", "path": "x.md"}, {"link": "y", "project": null, "path": null}],
            "paths": [{"link": "./z.md", "project": "local/drive/hay-kot/ktrlr", "path": "z.md"}],
        });
        reply("box", "drive.resolve", &mut answer);
        assert_eq!(
            answer,
            json!({
                "names": [{"link": "x", "project": "box/drive/shared", "path": "x.md"}, {"link": "y", "project": null, "path": null}],
                "paths": [{"link": "./z.md", "project": "box/drive/hay-kot/ktrlr", "path": "z.md"}],
            })
        );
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
        assert_eq!(
            detail,
            json!({"run": {"id": "box/r-1", "machine": "box", "links": {"session_id": "box/s-1", "batch_id": "box/r-0", "task_id": "t-1"}}, "steps": [{"run_id": "box/r-1", "idx": 0}]})
        );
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
