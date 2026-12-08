//! What a plugin's `plugin.yaml` declares for each machine to bind: its inputs, its inboxes and its Drive folders (plugin design doc,
//! "Bindings, inputs and secrets"). Each entry is read on its own: a bad one is a problem on the plugin and leaves the others in force.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::MANIFEST_FILE;
use crate::problem::{Problem, kind};
use crate::secrets::valid_key;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputType {
    String,
    Number,
    Bool,
    /// A cron expression. The daemon checks it where a cron node reads it.
    Cron,
    /// Kept in the machine's secret store and never written to a file or a prompt.
    Secret,
}

impl InputType {
    /// The words `type` takes in `plugin.yaml`, in the order of the variants.
    pub const NAMES: [&'static str; 5] = ["string", "number", "bool", "cron", "secret"];

    pub(crate) fn parse(text: &str) -> Option<Self> {
        Some(match Self::NAMES.iter().position(|name| *name == text)? {
            0 => InputType::String,
            1 => InputType::Number,
            2 => InputType::Bool,
            3 => InputType::Cron,
            _ => InputType::Secret,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            InputType::String => Self::NAMES[0],
            InputType::Number => Self::NAMES[1],
            InputType::Bool => Self::NAMES[2],
            InputType::Cron => Self::NAMES[3],
            InputType::Secret => Self::NAMES[4],
        }
    }

    /// Whether `value` is a value of this type. A secret has no value outside the store.
    pub fn accepts(self, value: &Value) -> bool {
        match self {
            InputType::String | InputType::Cron => value.is_string(),
            InputType::Number => value.is_number(),
            InputType::Bool => value.is_boolean(),
            InputType::Secret => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Input {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: InputType,
    pub title: Option<String>,
    pub default: Option<Value>,
}

/// An inbox the plugin delivers to. Each machine binds the key to an inbox of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InboxSpec {
    pub key: String,
    pub title: String,
    /// The title of the folder the inbox sits in. None: the top level.
    pub folder: Option<String>,
}

/// A Drive folder the plugin writes to: `project` is a Drive project of the machine (`shared`, `workspaces/<name>`), `path` a folder in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DriveSpec {
    pub key: String,
    pub project: String,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Provides {
    /// By key.
    pub inputs: BTreeMap<String, Input>,
    pub inboxes: Vec<InboxSpec>,
    pub drive: Vec<DriveSpec>,
    /// Executables in the plugin's folder (`bin/orc`) that its processes, and the chats of workspaces that use it, find on PATH.
    pub bin: Vec<String>,
    pub requires: crate::requires::Requires,
}

impl Provides {
    pub fn inbox(&self, key: &str) -> Option<&InboxSpec> {
        self.inboxes.iter().find(|inbox| inbox.key == key)
    }

    pub fn drive(&self, key: &str) -> Option<&DriveSpec> {
        self.drive.iter().find(|drive| drive.key == key)
    }
}

fn problem(message: String) -> Problem {
    Problem::new(kind::PLUGIN_YAML, format!("{MANIFEST_FILE}: {message}"))
}

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

/// A relative folder with no `..`, `.` or empty part, written with `/`.
fn relative_folder(text: &str) -> bool {
    !text.starts_with('/') && !text.contains('\\') && text.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

fn key_of(section: &str, key: Option<&str>, seen: &[String]) -> Result<String, String> {
    let Some(key) = key else { return Err(format!("{section}: an entry has no key")) };
    if !valid_key(key) {
        return Err(format!("{section}.{key}: a key is a lowercase letter, then lowercase letters, digits and _"));
    }
    if seen.iter().any(|held| held == key) {
        return Err(format!("{section}.{key}: the key is listed twice"));
    }
    Ok(key.to_owned())
}

fn input(key: &str, value: &Value) -> Result<Input, String> {
    let Some(fields) = value.as_object() else { return Err(format!("inputs.{key}: must be a mapping with a type")) };
    if let Some(unknown) = fields.keys().find(|field| !["type", "title", "default"].contains(&field.as_str())) {
        return Err(format!("inputs.{key}: unknown field {unknown:?}: an input has type, title and default"));
    }
    let Some(kind) = fields.get("type").and_then(Value::as_str).and_then(InputType::parse) else {
        return Err(format!("inputs.{key}: type is string, number, bool, cron or secret"));
    };
    let default = fields.get("default").filter(|value| !value.is_null()).cloned();
    match &default {
        Some(_) if kind == InputType::Secret => return Err(format!("inputs.{key}: a secret has no default: set it with ktrl plugin secret set")),
        Some(value) if !kind.accepts(value) => return Err(format!("inputs.{key}: the default is not a {}", kind.name())),
        _ => {}
    }
    Ok(Input { key: key.to_owned(), kind, title: text(fields.get("title")), default })
}

fn inbox(value: &Value, seen: &[String]) -> Result<InboxSpec, String> {
    let fields = value.as_object().ok_or("inboxes: an entry must be a mapping with key and title")?;
    let key = key_of("inboxes", fields.get("key").and_then(Value::as_str), seen)?;
    if let Some(unknown) = fields.keys().find(|field| !["key", "title", "folder"].contains(&field.as_str())) {
        return Err(format!("inboxes.{key}: unknown field {unknown:?}: an inbox has key, title and folder"));
    }
    let title = text(fields.get("title")).ok_or_else(|| format!("inboxes.{key}: give the inbox a title"))?;
    Ok(InboxSpec { key, title, folder: text(fields.get("folder")) })
}

fn drive(value: &Value, seen: &[String]) -> Result<DriveSpec, String> {
    let fields = value.as_object().ok_or("drive: an entry must be a mapping with key and project")?;
    let key = key_of("drive", fields.get("key").and_then(Value::as_str), seen)?;
    if let Some(unknown) = fields.keys().find(|field| !["key", "project", "path"].contains(&field.as_str())) {
        return Err(format!("drive.{key}: unknown field {unknown:?}: a Drive folder has key, project and path"));
    }
    let project = text(fields.get("project")).ok_or_else(|| format!("drive.{key}: give the Drive project (shared, workspaces/<name>)"))?;
    if !relative_folder(&project) {
        return Err(format!("drive.{key}: project {project:?} is a Drive project such as shared or workspaces/<name>"));
    }
    let path = text(fields.get("path"));
    if let Some(path) = &path
        && !relative_folder(path)
    {
        return Err(format!("drive.{key}: path {path:?} is a folder inside the project, with no .. and no leading /"));
    }
    Ok(DriveSpec { key, project, path })
}

fn bin(value: &Value, seen: &[String]) -> Result<String, String> {
    let Some(entry) = text(Some(value)) else { return Err("bin: an entry is the path of a file in the plugin's folder, such as bin/tool".into()) };
    if !relative_folder(&entry) {
        return Err(format!("bin: {entry:?} is a path inside the plugin's folder, with no .. and no leading /"));
    }
    let name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_owned();
    if let Some(held) = seen.iter().find(|held| name(held) == name(&entry)) {
        return Err(format!("bin: {entry} and {held} both go on PATH as {}", name(&entry)));
    }
    Ok(entry)
}

fn list<'a>(manifest: &'a Value, section: &str, problems: &mut Vec<Problem>) -> &'a [Value] {
    match manifest.get(section) {
        None | Some(Value::Null) => &[],
        Some(Value::Array(entries)) => entries,
        Some(_) => {
            problems.push(problem(format!("{section}: must be a list")));
            &[]
        }
    }
}

/// Reads the declarations of a `plugin.yaml` that passed [`crate::manifest::check`]. Every bad entry is a problem; good ones are kept.
pub fn read(manifest: &Value) -> (Provides, Vec<Problem>) {
    let mut provides = Provides::default();
    let mut problems = Vec::new();
    match manifest.get("inputs") {
        None | Some(Value::Null) => {}
        Some(Value::Object(inputs)) => {
            for (key, value) in inputs {
                match key_of("inputs", Some(key), &[]).and_then(|key| input(&key, value)) {
                    Ok(input) => {
                        provides.inputs.insert(input.key.clone(), input);
                    }
                    Err(message) => problems.push(problem(message)),
                }
            }
        }
        Some(_) => problems.push(problem("inputs: must be a mapping of key to { type, title, default }".to_owned())),
    }
    for value in list(manifest, "inboxes", &mut problems) {
        let seen: Vec<String> = provides.inboxes.iter().map(|inbox| inbox.key.clone()).collect();
        match inbox(value, &seen) {
            Ok(inbox) => provides.inboxes.push(inbox),
            Err(message) => problems.push(problem(message)),
        }
    }
    for value in list(manifest, "bin", &mut problems) {
        match bin(value, &provides.bin) {
            Ok(entry) => provides.bin.push(entry),
            Err(message) => problems.push(problem(message)),
        }
    }
    for value in list(manifest, "drive", &mut problems) {
        let seen: Vec<String> = provides.drive.iter().map(|drive| drive.key.clone()).collect();
        match drive(value, &seen) {
            Ok(drive) => provides.drive.push(drive),
            Err(message) => problems.push(problem(message)),
        }
    }
    let (requires, requires_problems) = crate::requires::read(manifest);
    provides.requires = requires;
    problems.extend(requires_problems);
    (provides, problems)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read_yaml(text: &str) -> (Provides, Vec<String>) {
        let manifest = crate::manifest::check(text).unwrap();
        let (provides, problems) = read(&manifest);
        (provides, problems.into_iter().map(|problem| problem.message).collect())
    }

    #[test]
    fn inputs_inboxes_and_drive_folders_are_read_with_their_defaults() {
        let (provides, problems) = read_yaml(
            "schema: 1\ninputs:\n  gitea_repo: { type: string, default: hay-kot/infra }\n  stale_days: { type: number, default: 15, title: Days }\n  token: { type: secret, title: Token }\ninboxes:\n  - { key: alerts, title: Alerts, folder: Homelab }\n  - { key: log, title: Log }\ndrive:\n  - { key: reports, project: shared, path: graveyard }\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(provides.inputs["gitea_repo"].default, Some(json!("hay-kot/infra")));
        assert_eq!((provides.inputs["stale_days"].kind, provides.inputs["stale_days"].title.as_deref()), (InputType::Number, Some("Days")));
        assert_eq!(provides.inputs["token"].kind, InputType::Secret);
        assert_eq!(provides.inbox("alerts"), Some(&InboxSpec { key: "alerts".into(), title: "Alerts".into(), folder: Some("Homelab".into()) }));
        assert_eq!(provides.inbox("log").unwrap().folder, None);
        assert_eq!(provides.drive("reports"), Some(&DriveSpec { key: "reports".into(), project: "shared".into(), path: Some("graveyard".into()) }));
    }

    #[test]
    fn a_bad_entry_is_a_problem_and_the_good_ones_stay() {
        let (provides, problems) = read_yaml(
            "inputs:\n  Bad-Key: { type: string }\n  when: { type: clock }\n  token: { type: secret, default: abc }\n  days: { type: number, default: soon }\n  repo: { type: string }\ninboxes:\n  - { key: a, title: A }\n  - { key: a, title: Again }\n  - { key: b }\n  - just text\ndrive:\n  - { key: d, project: ../etc }\n  - { key: e, project: shared, path: /abs }\n  - { key: f, project: workspaces/lab }\n",
        );
        assert_eq!(provides.inputs.keys().collect::<Vec<_>>(), ["repo"]);
        assert_eq!(provides.inboxes.iter().map(|inbox| inbox.key.as_str()).collect::<Vec<_>>(), ["a"]);
        assert_eq!(provides.drive.iter().map(|drive| drive.key.as_str()).collect::<Vec<_>>(), ["f"]);
        for reason in ["inputs.Bad-Key", "inputs.when: type", "a secret has no default", "inputs.days: the default is not a number", "inboxes.a: the key is listed twice", "inboxes.b: give the inbox a title", "inboxes: an entry must be a mapping", "drive.d: project", "drive.e: path"] {
            assert!(problems.iter().any(|problem| problem.contains(reason)), "{reason}: {problems:?}");
        }
        assert!(problems.iter().all(|problem| problem.starts_with("plugin.yaml: ")));
    }

    #[test]
    fn bin_entries_are_paths_inside_the_folder_with_one_name_each() {
        let (provides, problems) = read_yaml("bin: [bin/orc, ../x, /abs, tools/orc, 3, bin/feed]\n");
        assert_eq!(provides.bin, ["bin/orc", "bin/feed"]);
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!(problems.iter().any(|problem| problem.contains("tools/orc and bin/orc both go on PATH as orc")), "{problems:?}");
    }

    #[test]
    fn sections_of_the_wrong_shape_are_problems() {
        let (provides, problems) = read_yaml("inputs: [a]\ninboxes: { key: a }\ndrive: x\nbin: bin/orc\n");
        assert_eq!(provides, Provides::default());
        assert_eq!(problems.len(), 4, "{problems:?}");
    }
}
