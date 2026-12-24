//! The app's view of `actions.yml`: the actions `action.list` gives for inbox items and sessions, and the checks the inputs dialog makes
//! before `action.run`. The daemon owns the file and runs the actions; nothing here reads the file or starts a process.

use serde_json::{Map, Value, json};

pub const LAUNCH_SESSION: &str = "launch-session";
pub const OPEN: &str = "open";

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
    /// `item`, `session`, `statusbar`.
    pub targets: Vec<String>,
    /// Lowercase item kinds; empty applies to every item.
    pub applies_to: Vec<String>,
    pub icon: Option<String>,
    /// The icon file `icon` names, as the action's daemon read it: a data URL that `svg` draws.
    pub icon_svg: Option<String>,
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
            targets: row["targets"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_owned)).collect(),
            applies_to: row["applies_to"].as_array().into_iter().flatten().filter_map(|k| k.as_str().map(str::to_lowercase)).collect(),
            icon: text("icon"),
            icon_svg: text("icon_svg").filter(|url| url.starts_with("data:image/svg+xml;base64,")),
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

    /// The icon of its menu row: the file's `icon`, else one by its type. The daemon refuses a name outside the shipped `icons/ui`
    /// set, but a newer daemon on another machine may know an icon this app does not have, and that one would draw nothing.
    /// An icon file comes as the data URL itself, which the menu draws in place of a name.
    pub fn menu_icon(&self) -> &str {
        if let Some(url) = &self.icon_svg {
            return url;
        }
        match self.icon.as_deref() {
            Some(icon) if ktrlr_proto::icons::is_ui_icon(icon) => icon,
            _ if self.kind == LAUNCH_SESSION => "play",
            _ if self.kind == OPEN => "globe",
            _ => "terminal",
        }
    }
}

/// What an action acts on: an inbox item, or a session (from its row menu or the status bar).
#[derive(Clone, Debug, PartialEq)]
pub enum Subject {
    Item(String),
    Session(String),
}

impl Subject {
    /// The machine whose `actions.yml` lists the action: an item's action runs where the person clicks, a session's on the session's machine.
    pub fn machine(&self) -> &str {
        match self {
            Subject::Item(_) => crate::daemon::LOCAL_MACHINE,
            Subject::Session(id) => id.split_once('/').map_or(crate::daemon::LOCAL_MACHINE, |(machine, _)| machine),
        }
    }

    /// Whether `action` can act on this subject.
    pub fn takes(&self, action: &Action) -> bool {
        let has = |target: &str| action.targets.iter().any(|t| t == target);
        match self {
            Subject::Item(_) => has("item"),
            Subject::Session(_) => has("session") || has("statusbar"),
        }
    }
}

/// The item actions of this machine's `actions.yml`. Item actions run on the machine where the person clicks.
pub fn fetch_item_actions() -> Result<Vec<Action>, String> {
    fetch_actions(crate::daemon::LOCAL_MACHINE, Some("item"))
}

pub fn fetch_actions(machine: &str, target: Option<&str>) -> Result<Vec<Action>, String> {
    let mut params = json!({ "machine": machine });
    if let Some(target) = target {
        params["target"] = json!(target);
    }
    let reply = crate::daemon::call("action.list", params).map_err(|e| e.message)?;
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

/// The page an `open` action's `action.run` answers with, when it is one the app opens: http, https or mailto. The daemon checks
/// the same, but the answer may come from another machine's daemon, and a `file:` or app link must never open from it.
fn page_to_open(reply: &Value) -> Option<&str> {
    let url = reply["url"].as_str()?.trim();
    (crate::links::is_page(url) && !url.contains(char::is_whitespace)).then_some(url)
}

/// The `action.run` call: `run_on` only for a session launch on another machine than this one. A session's call needs no
/// `machine`: the daemon runs it on the session's machine.
pub fn run_params(action: &str, subject: &Subject, inputs: Map<String, Value>, run_on: Option<&str>) -> Value {
    let mut params = match subject {
        Subject::Item(item) => json!({ "action": action, "item": item }),
        Subject::Session(session) => json!({ "action": action, "session": session }),
    };
    if !inputs.is_empty() {
        params["inputs"] = Value::Object(inputs);
    }
    if let Some(machine) = run_on.filter(|m| *m != crate::daemon::LOCAL_MACHINE) {
        params["run_on"] = json!(machine);
    }
    params
}

/// Opens the page an `open` action answered with. A port in it is one of the machine whose `actions.yml` made the address.
pub fn open_page(reply: &Value, subject: &Subject, cx: &mut gpui::App) {
    if let Some(url) = page_to_open(reply) {
        crate::links::open_url_from(url, Some(subject.machine()), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, Subject, check_inputs, open_page, page_to_open, run_params};
    use crate::links::click_tests::{Opened, PREVIEW_HERE, opened_by};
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
        let globe = Action::from_row(&json!({"id": "web", "label": "Web", "type": "shell", "icon": "globe"})).unwrap();
        assert_eq!(globe.menu_icon(), "globe", "the file's icon wins");
        let newer = Action::from_row(&json!({"id": "web", "label": "Web", "type": "launch-session", "icon": "not-in-this-app"})).unwrap();
        assert_eq!(newer.menu_icon(), "play", "an icon this app lacks falls back to the type's");
        let url = "data:image/svg+xml;base64,PHN2Zy8+";
        let file = Action::from_row(&json!({"id": "gh", "label": "GitHub", "type": "shell", "icon": "./gh.svg", "icon_svg": url})).unwrap();
        assert_eq!(file.menu_icon(), url, "an icon file draws as the data URL its daemon sent");
        assert!(Action::from_row(&json!({"label": "no id"})).is_none());
        let page = Action::from_row(&json!({"id": "web", "label": "Web", "type": "open"})).unwrap();
        assert!(!page.asks(), "an open action with no inputs runs at once");
        assert_eq!(page.menu_icon(), "globe");
    }

    #[test]
    fn only_a_web_or_mail_page_from_an_answer_opens() {
        assert_eq!(page_to_open(&json!({"run": {}, "url": " https://github.com/acme/api "})), Some("https://github.com/acme/api"));
        assert_eq!(page_to_open(&json!({"url": "mailto:a@example.com"})), Some("mailto:a@example.com"));
        for refused in [json!({"run": {}}), json!({"url": "file:///etc/passwd"}), json!({"url": "ktrlr://x"}), json!({"url": "https://a b"}), json!({"url": 7})] {
            assert_eq!(page_to_open(&refused), None, "{refused}");
        }
    }

    #[gpui::test]
    fn an_answered_page_opens_on_the_machine_whose_action_it_is(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let mut open = |url: &str, subject: Subject| opened_by(cx, |cx| cx.update(|_, cx| open_page(&json!({ "url": url }), &subject, cx)));
        assert_eq!(open("http://127.1:3000/x", Subject::Session("box/s-1".into())), Opened::On("box".into(), 3000));
        assert_eq!(open("http://127.1:3000/x", Subject::Item("box/i-1".into())), Opened::Here(PREVIEW_HERE.into()), "an item's action is this computer's");
        assert_eq!(open("http://example.com\\@localhost/x", Subject::Session("s-1".into())), Opened::Here("http://example.com/@localhost/x".into()), "the address that was checked");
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
        let item = |id: &str| Subject::Item(id.into());
        assert_eq!(run_params("open", &item("box/i-1"), Default::default(), Some("local")), json!({"action": "open", "item": "box/i-1"}));
        let inputs = [("notes".to_owned(), json!("x"))].into_iter().collect();
        assert_eq!(run_params("review", &item("local/i-2"), inputs, Some("box")), json!({"action": "review", "item": "local/i-2", "inputs": {"notes": "x"}, "run_on": "box"}));
        assert_eq!(run_params("restart", &Subject::Session("box/s-1".into()), Default::default(), None), json!({"action": "restart", "session": "box/s-1"}));
    }

    #[test]
    fn a_session_names_its_machine_and_takes_session_and_status_bar_actions() {
        let session = Subject::Session("box/s-1".into());
        assert_eq!((session.machine(), Subject::Session("s-2".into()).machine(), Subject::Item("box/i-1".into()).machine()), ("box", "local", "local"));
        let with = |targets: serde_json::Value| Action::from_row(&json!({"id": "a", "label": "A", "targets": targets})).unwrap();
        assert!(session.takes(&with(json!(["statusbar"]))) && session.takes(&with(json!(["session"]))) && !session.takes(&with(json!(["item"]))));
        assert!(Subject::Item("i".into()).takes(&with(json!(["item", "session"]))));
    }
}
