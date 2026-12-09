//! What a plugin's `plugin.yaml` declares for each machine to bind: its inputs, its inboxes and its Drive folders (plugin design doc,
//! "Bindings and inputs"). Each entry is read on its own: a bad one is a problem on the plugin and leaves the others in force.

use serde::Serialize;
use serde_json::Value;

use crate::MANIFEST_FILE;
use crate::manifest::Manifest;
use crate::problem::{Problem, kind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputType {
    String,
    Number,
    Bool,
    /// A cron expression. The daemon checks it where a cron node reads it.
    Cron,
}

impl InputType {
    /// The words `type` takes in `plugin.yaml`, in the order of the variants.
    pub const NAMES: [&'static str; 4] = ["string", "number", "bool", "cron"];

    pub(crate) fn parse(text: &str) -> Option<Self> {
        Some(match Self::NAMES.iter().position(|name| *name == text)? {
            0 => InputType::String,
            1 => InputType::Number,
            2 => InputType::Bool,
            _ => InputType::Cron,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            InputType::String => Self::NAMES[0],
            InputType::Number => Self::NAMES[1],
            InputType::Bool => Self::NAMES[2],
            InputType::Cron => Self::NAMES[3],
        }
    }

    /// Whether `value` is a value of this type.
    pub fn accepts(self, value: &Value) -> bool {
        match self {
            InputType::String | InputType::Cron => value.is_string(),
            InputType::Number => value.is_number(),
            InputType::Bool => value.is_boolean(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Input {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: InputType,
    pub title: Option<String>,
    /// A line under the title that says what the input is for.
    pub about: Option<String>,
    pub default: Option<Value>,
    /// The only values it takes, for a string or number input. Empty: any value of its type.
    pub options: Vec<Value>,
    /// The bounds of a number input, both inclusive.
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl Input {
    /// Whether the input takes `value`: its type, one of its options when it has any, and inside its bounds. The error says why not.
    pub fn check(&self, value: &Value) -> Result<(), String> {
        if !self.kind.accepts(value) {
            return Err(format!("{value} is not a {}", self.kind.name()));
        }
        // 15 typed as text reads back as the float 15.0, which serde_json does not equal to the integer 15 of plugin.yaml.
        let same = |option: &Value| option == value || option.as_f64().is_some_and(|n| Some(n) == value.as_f64());
        if !self.options.is_empty() && !self.options.iter().any(same) {
            let options: Vec<String> = self.options.iter().map(Value::to_string).collect();
            return Err(format!("{value} is not one of {}", options.join(", ")));
        }
        let Some(n) = value.as_f64() else { return Ok(()) };
        match (self.min, self.max) {
            (Some(min), _) if n < min => Err(format!("{n} is below the minimum {min}")),
            (_, Some(max)) if n > max => Err(format!("{n} is above the maximum {max}")),
            _ => Ok(()),
        }
    }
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
    /// In the order plugin.yaml writes them.
    pub inputs: Vec<Input>,
    pub inboxes: Vec<InboxSpec>,
    pub drive: Vec<DriveSpec>,
    /// Executables in the plugin's folder (`bin/orc`) that its processes, and the chats of workspaces that use it, find on PATH.
    pub bin: Vec<String>,
    pub requires: crate::requires::Requires,
}

impl Provides {
    pub fn input(&self, key: &str) -> Option<&Input> {
        self.inputs.iter().find(|input| input.key == key)
    }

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

/// The env prefix an input reaches a process under.
pub const ENV_PREFIX: &str = "KTRLR_INPUT_";

/// An input key: `[a-z][a-z0-9_]*`, so its env name `KTRLR_INPUT_<KEY>` is a plain shell name.
pub fn valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z')) && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The env name an input reaches a process under: `stale_days` is `KTRLR_INPUT_STALE_DAYS`.
pub fn env_name(key: &str) -> String {
    format!("{ENV_PREFIX}{}", key.to_ascii_uppercase())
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
    const FIELDS: [&str; 7] = ["type", "title", "about", "default", "options", "min", "max"];
    if let Some(unknown) = fields.keys().find(|field| !FIELDS.contains(&field.as_str())) {
        return Err(format!("inputs.{key}: unknown field {unknown:?}: an input has {}", FIELDS.join(", ")));
    }
    let Some(kind) = fields.get("type").and_then(Value::as_str).and_then(InputType::parse) else {
        return Err(format!("inputs.{key}: type is string, number, bool or cron"));
    };
    let default = fields.get("default").filter(|value| !value.is_null()).cloned();
    match &default {
        Some(value) if !kind.accepts(value) => return Err(format!("inputs.{key}: the default is not a {}", kind.name())),
        _ => {}
    }
    let options = match fields.get("options") {
        None | Some(Value::Null) => Vec::new(),
        Some(_) if !matches!(kind, InputType::String | InputType::Number) => return Err(format!("inputs.{key}: only a string or number input takes options")),
        Some(Value::Array(options)) if !options.is_empty() => {
            if let Some(bad) = options.iter().find(|option| !kind.accepts(option)) {
                return Err(format!("inputs.{key}: the option {bad} is not a {}", kind.name()));
            }
            if let Some((i, _)) = options.iter().enumerate().find(|(i, option)| options[..*i].contains(option)) {
                return Err(format!("inputs.{key}: the option {} is listed twice", options[i]));
            }
            options.clone()
        }
        Some(_) => return Err(format!("inputs.{key}: options must be a list of values")),
    };
    let bound = |name: &str| match fields.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(_) if kind != InputType::Number => Err(format!("inputs.{key}: only a number input takes {name}")),
        Some(value) => value.as_f64().map(Some).ok_or_else(|| format!("inputs.{key}: {name} must be a number")),
    };
    let (min, max) = (bound("min")?, bound("max")?);
    if let (Some(min), Some(max)) = (min, max) {
        if min > max {
            return Err(format!("inputs.{key}: min {min} is above max {max}"));
        }
    }
    let input = Input { key: key.to_owned(), kind, title: text(fields.get("title")), about: text(fields.get("about")), default, options, min, max };
    if let Some(default) = &input.default {
        input.check(default).map_err(|why| format!("inputs.{key}: the default {why}"))?;
    }
    Ok(input)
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
pub fn read(manifest: &Manifest) -> (Provides, Vec<Problem>) {
    let mut provides = Provides::default();
    let mut problems = Vec::new();
    match manifest.get("inputs") {
        None | Some(Value::Null) => {}
        Some(Value::Object(inputs)) => {
            let written = manifest.input_order.iter().filter_map(|key| inputs.get(key).map(|value| (key, value)));
            for (key, value) in written {
                match key_of("inputs", Some(key), &[]).and_then(|key| input(&key, value)) {
                    Ok(input) => provides.inputs.push(input),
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
            "schema: 1\ninputs:\n  gitea_repo: { type: string, default: hay-kot/infra }\n  stale_days: { type: number, default: 15, title: Days }\n  token_url: { type: string, title: Token URL }\ninboxes:\n  - { key: alerts, title: Alerts, folder: Homelab }\n  - { key: log, title: Log }\ndrive:\n  - { key: reports, project: shared, path: graveyard }\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(provides.input("gitea_repo").unwrap().default, Some(json!("hay-kot/infra")));
        assert_eq!((provides.input("stale_days").unwrap().kind, provides.input("stale_days").unwrap().title.as_deref()), (InputType::Number, Some("Days")));
        assert_eq!(provides.input("token_url").unwrap().kind, InputType::String);
        assert_eq!(provides.inbox("alerts"), Some(&InboxSpec { key: "alerts".into(), title: "Alerts".into(), folder: Some("Homelab".into()) }));
        assert_eq!(provides.inbox("log").unwrap().folder, None);
        assert_eq!(provides.drive("reports"), Some(&DriveSpec { key: "reports".into(), project: "shared".into(), path: Some("graveyard".into()) }));
    }

    #[test]
    fn a_bad_entry_is_a_problem_and_the_good_ones_stay() {
        let (provides, problems) = read_yaml(
            "inputs:\n  Bad-Key: { type: string }\n  when: { type: clock }\n  token: { type: secret }\n  days: { type: number, default: soon }\n  repo: { type: string }\ninboxes:\n  - { key: a, title: A }\n  - { key: a, title: Again }\n  - { key: b }\n  - just text\ndrive:\n  - { key: d, project: ../etc }\n  - { key: e, project: shared, path: /abs }\n  - { key: f, project: workspaces/lab }\n",
        );
        assert_eq!(provides.inputs.iter().map(|input| input.key.as_str()).collect::<Vec<_>>(), ["repo"]);
        assert_eq!(provides.inboxes.iter().map(|inbox| inbox.key.as_str()).collect::<Vec<_>>(), ["a"]);
        assert_eq!(provides.drive.iter().map(|drive| drive.key.as_str()).collect::<Vec<_>>(), ["f"]);
        for reason in [
            "inputs.Bad-Key",
            "inputs.when: type",
            "inputs.token: type",
            "inputs.days: the default is not a number",
            "inboxes.a: the key is listed twice",
            "inboxes.b: give the inbox a title",
            "inboxes: an entry must be a mapping",
            "drive.d: project",
            "drive.e: path",
        ] {
            assert!(problems.iter().any(|problem| problem.contains(reason)), "{reason}: {problems:?}");
        }
        assert!(problems.iter().all(|problem| problem.starts_with("plugin.yaml: ")));
    }

    #[test]
    fn an_input_reads_its_about_options_and_bounds_and_its_default_must_fit_them() {
        let (provides, problems) = read_yaml(
            "inputs:\n  region: { type: string, about: Where the lab runs, options: [eu, us], default: eu }\n  days: { type: number, min: 1, max: 30, default: 7 }\n  size: { type: number, options: [1, 2.5] }\n  far: { type: string, options: [eu], default: mars }\n  late: { type: number, max: 5, default: 9 }\n  flip: { type: bool, options: [true] }\n  word: { type: string, min: 1 }\n  upside: { type: number, min: 5, max: 1 }\n  twice: { type: string, options: [a, a] }\n  none: { type: string, options: [] }\n  mixed: { type: number, options: [1, two] }\n",
        );
        let region = &provides.input("region").unwrap();
        assert_eq!((region.about.as_deref(), region.options.clone()), (Some("Where the lab runs"), vec![json!("eu"), json!("us")]));
        assert_eq!((provides.input("days").unwrap().min, provides.input("days").unwrap().max), (Some(1.0), Some(30.0)));
        assert_eq!(provides.inputs.iter().map(|input| input.key.as_str()).collect::<Vec<_>>(), ["region", "days", "size"], "in the order the file writes them");
        for reason in [
            "inputs.far: the default \"mars\" is not one of \"eu\"",
            "inputs.late: the default 9 is above the maximum 5",
            "inputs.flip: only a string or number input takes options",
            "inputs.word: only a number input takes min",
            "inputs.upside: min 5 is above max 1",
            "inputs.twice: the option \"a\" is listed twice",
            "inputs.none: options must be a list of values",
            "inputs.mixed: the option \"two\" is not a number",
        ] {
            assert!(problems.iter().any(|problem| problem.contains(reason)), "{reason}: {problems:?}");
        }
    }

    #[test]
    fn an_input_checks_a_value_against_its_type_options_and_bounds() {
        let (provides, _) = read_yaml("inputs:\n  days: { type: number, min: 1, max: 30 }\n  size: { type: number, options: [15, 30] }\n  region: { type: string, options: [eu, us] }\n");
        let days = &provides.input("days").unwrap();
        assert!(days.check(&json!(1)).is_ok() && days.check(&json!(30.0)).is_ok());
        assert_eq!(days.check(&json!(0.5)), Err("0.5 is below the minimum 1".into()));
        assert_eq!(days.check(&json!(31)), Err("31 is above the maximum 30".into()));
        assert_eq!(days.check(&json!("7")), Err("\"7\" is not a number".into()));
        assert!(provides.input("size").unwrap().check(&json!(15.0)).is_ok(), "a number typed as text reads back as a float");
        assert_eq!(provides.input("region").unwrap().check(&json!("mars")), Err("\"mars\" is not one of \"eu\", \"us\"".into()));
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
