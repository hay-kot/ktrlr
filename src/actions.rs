//! The app's view of `actions.yml`: the actions `action.list` gives for inbox items, and the checks the inputs dialog makes
//! before `action.run`. The daemon owns the file and runs the actions; nothing here reads the file or starts a process.

use serde_json::{Map, Value, json};

pub const LAUNCH_SESSION: &str = "launch-session";

#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    pub name: String,
    pub label: String,
    /// `text`, `select` or `multiline`.
    pub kind: String,
    pub options: Vec<String>,
    pub placeholder: Option<String>,
    pub required: bool,
    pub default: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub id: String,
    pub label: String,
    /// `shell` or `launch-session`.
    pub kind: String,
    /// Lowercase item kinds; empty applies to every item.
    pub applies_to: Vec<String>,
    pub icon: Option<String>,
    pub inputs: Vec<Input>,
}

impl Input {
    fn from_row(row: &Value) -> Option<Input> {
        let text = |key: &str| row[key].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        Some(Input {
            name: text("name")?,
            label: text("label").or_else(|| text("name"))?,
            kind: text("type").unwrap_or_else(|| "text".into()),
            options: row["options"].as_array().into_iter().flatten().filter_map(|o| o.as_str().map(str::to_owned)).collect(),
            placeholder: text("placeholder"),
            required: row["required"].as_bool().unwrap_or(false),
            default: text("default"),
        })
    }
}

impl Action {
    pub fn from_row(row: &Value) -> Option<Action> {
        let text = |key: &str| row[key].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        Some(Action {
            id: text("id")?,
            label: text("label").or_else(|| text("id"))?,
            kind: text("type").unwrap_or_else(|| "shell".into()),
            applies_to: row["applies_to"].as_array().into_iter().flatten().filter_map(|k| k.as_str().map(str::to_lowercase)).collect(),
            icon: text("icon"),
            inputs: row["inputs"].as_array().into_iter().flatten().filter_map(Input::from_row).collect(),
        })
    }

    pub fn applies(&self, kind: &str) -> bool {
        self.applies_to.is_empty() || self.applies_to.iter().any(|k| k.eq_ignore_ascii_case(kind))
    }

    /// An action with inputs, or one that starts a session (the person picks its machine), asks first; any other runs at once.
    pub fn asks(&self) -> bool {
        !self.inputs.is_empty() || self.kind == LAUNCH_SESSION
    }

    /// The icon of its menu row: the file's, else one for its type.
    pub fn menu_icon(&self) -> &str {
        self.icon.as_deref().unwrap_or(if self.kind == LAUNCH_SESSION { "play" } else { "terminal" })
    }
}

/// The item actions of this machine's `actions.yml`. Item actions run on the machine where the person clicks.
pub fn fetch_item_actions() -> Result<Vec<Action>, String> {
    let reply = crate::daemon::call("action.list", json!({ "target": "item" })).map_err(|e| e.message)?;
    Ok(reply["actions"].as_array().into_iter().flatten().filter_map(Action::from_row).collect())
}

/// The inputs `action.run` takes, from what the person typed by input name: trimmed, empty ones left out.
/// The daemon checks them again; this names the first missing or wrong one before the dialog closes.
pub fn check_inputs(inputs: &[Input], values: &[(String, String)]) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    for input in inputs {
        let value = values.iter().find(|(name, _)| *name == input.name).map(|(_, v)| v.trim()).unwrap_or_default();
        if value.is_empty() {
            if input.required {
                return Err(format!("{} is required", input.label));
            }
            continue;
        }
        if input.kind == "select" && !input.options.iter().any(|o| o == value) {
            return Err(format!("{} must be one of: {}", input.label, input.options.join(", ")));
        }
        out.insert(input.name.clone(), Value::String(value.to_owned()));
    }
    Ok(out)
}

/// The `action.run` call: `run_on` only for a session launch on another machine than this one.
pub fn run_params(action: &str, item: &str, inputs: Map<String, Value>, run_on: Option<&str>) -> Value {
    let mut params = json!({ "action": action, "item": item });
    if !inputs.is_empty() {
        params["inputs"] = Value::Object(inputs);
    }
    if let Some(machine) = run_on.filter(|m| *m != crate::daemon::LOCAL_MACHINE) {
        params["run_on"] = json!(machine);
    }
    params
}

#[cfg(test)]
mod tests {
    use super::{Action, check_inputs, run_params};
    use serde_json::json;

    fn action() -> Action {
        Action::from_row(&json!({
            "id": "review", "label": "Review", "type": "launch-session", "targets": ["item"], "applies_to": ["pr"], "icon": null,
            "inputs": [
                {"name": "notes", "label": "Notes", "type": "multiline", "options": [], "placeholder": null, "required": false, "default": null},
                {"name": "depth", "label": "Depth", "type": "select", "options": ["quick", "deep"], "placeholder": null, "required": true, "default": "quick"},
            ],
        }))
        .unwrap()
    }

    #[test]
    fn actions_read_the_daemons_rows_and_match_kinds_without_case() {
        let review = action();
        assert!(review.applies("PR") && !review.applies("issue"));
        assert!(review.asks(), "a launch asks for its machine");
        assert_eq!(review.menu_icon(), "play");
        let open = Action::from_row(&json!({"id": "open", "label": "Open", "type": "shell", "applies_to": [], "inputs": []})).unwrap();
        assert!(open.applies("issue") && !open.asks(), "no inputs and no session: it runs at once");
        assert_eq!(open.menu_icon(), "terminal");
        assert!(Action::from_row(&json!({"label": "no id"})).is_none());
    }

    #[test]
    fn the_inputs_check_names_a_missing_required_one_and_a_select_value_outside_its_options() {
        let inputs = action().inputs;
        let values = |pairs: &[(&str, &str)]| pairs.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect::<Vec<_>>();
        assert_eq!(check_inputs(&inputs, &values(&[("notes", "  ")])), Err("Depth is required".into()));
        assert_eq!(check_inputs(&inputs, &values(&[("depth", "huge")])), Err("Depth must be one of: quick, deep".into()));
        let ok = check_inputs(&inputs, &values(&[("depth", "deep"), ("notes", " look at auth ")])).unwrap();
        assert_eq!(serde_json::Value::Object(ok), json!({"depth": "deep", "notes": "look at auth"}));
    }

    #[test]
    fn a_run_names_its_machine_only_when_it_is_not_this_one() {
        assert_eq!(run_params("open", "box/i-1", Default::default(), Some("local")), json!({"action": "open", "item": "box/i-1"}));
        let inputs = [("notes".to_owned(), json!("x"))].into_iter().collect();
        assert_eq!(run_params("review", "local/i-2", inputs, Some("box")), json!({"action": "review", "item": "local/i-2", "inputs": {"notes": "x"}, "run_on": "box"}));
    }
}
