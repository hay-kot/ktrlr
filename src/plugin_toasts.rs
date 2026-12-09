//! One toast per plugin problem that appears while the app runs, with an action that opens the plugin's Settings page at the
//! section that fixes it, on the problem's machine. The daemon names that section; the app maps nothing itself.

use std::collections::BTreeSet;

use serde_json::{Value, json};

/// A problem as the app tells it apart: machine, plugin, kind, piece and message.
type Key = (String, String, String, String, String);

/// The problems already seen, per machine. A machine's first answer is taken in quietly: what was wrong before the app started, or
/// before the machine connected, shows on the Settings badges and in Needs you, not as a burst of toasts.
#[derive(Default)]
pub struct Seen {
    machines: BTreeSet<String>,
    problems: BTreeSet<Key>,
}

impl Seen {
    /// Takes a `plugin.list` answer and returns a toast for each problem that is new since the last one. A problem that goes and
    /// comes back toasts again.
    pub fn toasts(&mut self, listed: &Value) -> Vec<Value> {
        let rows = listed["plugins"].as_array().map(Vec::as_slice).unwrap_or_default();
        let answered: BTreeSet<String> = listed["machines"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter(|m| m["state"] == "connected")
            .filter_map(|m| m["name"].as_str().map(str::to_owned))
            .chain(rows.iter().filter_map(|row| row["machine"].as_str().map(str::to_owned)))
            .collect();
        let now: Vec<(Key, Value)> = rows
            .iter()
            .flat_map(|row| {
                let problems = row["problems"].as_array().map(Vec::as_slice).unwrap_or_default();
                problems.iter().map(move |problem| (key(row, problem), toast(row, problem)))
            })
            .collect();
        let toasts = now.iter().filter(|((machine, ..), _)| self.machines.contains(machine)).filter(|(key, _)| !self.problems.contains(key)).map(|(_, toast)| toast.clone()).collect();
        // A machine that did not answer keeps what was seen of it, so it doesn't toast again when it comes back.
        self.problems.retain(|(machine, ..)| !answered.contains(machine));
        self.problems.extend(now.into_iter().map(|(key, _)| key));
        self.machines.extend(answered);
        toasts
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn key(row: &Value, problem: &Value) -> Key {
    (text(&row["machine"]), text(&row["name"]), text(&problem["kind"]), text(&problem["piece"]), text(&problem["message"]))
}

fn toast(row: &Value, problem: &Value) -> Value {
    let (machine, plugin) = (text(&row["machine"]), text(&row["name"]));
    let label = row["title"].as_str().map_or_else(|| plugin.clone(), str::to_owned);
    let title = if machine == "local" { format!("{label} has a problem") } else { format!("{label} has a problem on {machine}") };
    let message = text(&problem["message"]);
    let body = match problem["piece"].as_str() {
        Some(piece) => format!("{piece}: {message}"),
        None => message,
    };
    let mut args = json!({ "section": format!("plugin:{plugin}"), "machine": machine });
    if let Some(section) = problem["section"].as_str().filter(|s| !s.is_empty()) {
        args["anchor"] = json!(section);
    }
    json!({
        "title": title,
        "body": body,
        "level": "error",
        "actions": [
            { "label": format!("Open {label}"), "name": "app.settings", "args": args },
            { "label": "Dismiss" },
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(rows: Value) -> Value {
        json!({ "plugins": rows, "machines": [{ "name": "local", "state": "connected" }, { "name": "box", "state": "connected" }] })
    }

    fn row(machine: &str, name: &str, problems: Value) -> Value {
        json!({ "machine": machine, "name": name, "problems": problems })
    }

    fn job(message: &str) -> Value {
        json!({ "kind": "job", "message": message, "piece": "workflow:digest", "section": "jobs" })
    }

    #[test]
    fn a_problem_that_appears_toasts_once_with_an_action_that_opens_its_section_on_its_machine() {
        let mut seen = Seen::default();
        assert!(seen.toasts(&listed(json!([row("local", "standup", json!([job("old")]))]))).is_empty(), "the first answer is taken in quietly");
        let toasts = seen.toasts(&listed(json!([row("local", "standup", json!([job("old")])), row("box", "homelab", json!([job("panicked")]))])));
        assert_eq!(toasts.len(), 1, "{toasts:?}");
        assert_eq!(toasts[0]["title"], "homelab has a problem on box");
        assert_eq!(toasts[0]["body"], "workflow:digest: panicked");
        assert_eq!(toasts[0]["actions"][0], json!({ "label": "Open homelab", "name": "app.settings", "args": { "section": "plugin:homelab", "anchor": "jobs", "machine": "box" } }));
        assert!(seen.toasts(&listed(json!([row("box", "homelab", json!([job("panicked")]))]))).is_empty(), "it toasts once");
        assert!(seen.toasts(&listed(json!([row("box", "homelab", json!([]))]))).is_empty());
        assert_eq!(seen.toasts(&listed(json!([row("box", "homelab", json!([job("panicked")]))]))).len(), 1, "one that comes back toasts again");
    }

    #[test]
    fn a_machine_that_connects_late_brings_its_old_problems_in_quietly() {
        let mut seen = Seen::default();
        let only_local = json!({ "plugins": [], "machines": [{ "name": "local", "state": "connected" }, { "name": "box", "state": "unreachable" }] });
        assert!(seen.toasts(&only_local).is_empty());
        assert!(seen.toasts(&listed(json!([row("box", "homelab", json!([job("old")]))]))).is_empty(), "box's first answer");
        let back = seen.toasts(&listed(json!([
            row("box", "homelab", json!([job("old")])),
            json!({ "machine": "local", "name": "scratch", "title": "Scratch", "problems": [{ "kind": "folder_missing", "message": "folder missing", "section": "source" }] })
        ])));
        assert_eq!(back.len(), 1, "{back:?}");
        assert_eq!((back[0]["title"].as_str(), back[0]["actions"][0]["args"]["anchor"].as_str()), (Some("Scratch has a problem"), Some("source")));
    }

    #[test]
    fn a_machine_that_drops_out_keeps_its_problems_and_does_not_toast_them_on_return() {
        let mut seen = Seen::default();
        seen.toasts(&listed(json!([])));
        assert_eq!(seen.toasts(&listed(json!([row("box", "homelab", json!([job("panicked")]))]))).len(), 1);
        let gone = json!({ "plugins": [], "machines": [{ "name": "local", "state": "connected" }, { "name": "box", "state": "unreachable" }] });
        assert!(seen.toasts(&gone).is_empty());
        assert!(seen.toasts(&listed(json!([row("box", "homelab", json!([job("panicked")]))]))).is_empty());
    }
}
