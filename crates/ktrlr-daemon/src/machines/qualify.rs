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

/// A run as `run.show` has it: `{run, steps}`.
pub(crate) fn run_detail(machine: &str, detail: &mut Value) {
    if let Some(run) = detail.get_mut("run") {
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
    if let Some(Value::Array(steps)) = detail.get_mut("steps") {
        for step in steps {
            qualify_field(machine, step, "run_id");
        }
    }
}

/// The data of an event of `kind`, from the remote's view of its own machine.
pub(crate) fn event_data(machine: &str, kind: &str, data: &mut Value) {
    match kind {
        "session.deleted" => qualify_field(machine, data, "id"),
        k if k.starts_with("session.") => session_view(machine, data),
        "run.log" => qualify_field(machine, data, "run_id"),
        k if k.starts_with("run.") => run_detail(machine, data),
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
}
