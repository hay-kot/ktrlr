//! `ktrlr-plugins.yaml`: the one list of a collection's plugins.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use serde_yaml::Mapping;
use serde_yaml::Value as Yaml;

use crate::problem::{Problem, kind};
use crate::{INDEX_FILE, SCHEMA};

/// The built-in plugin's name. No entry may take it.
pub const BUILT_IN: &str = "ktrlr";

pub(crate) const ENTRY_KEYS: [&str; 7] = ["name", "title", "folder", "path", "description", "version", "renamed_from"];

/// A plugin or collection name: `[a-z0-9-]`, no `--`, no leading or trailing `-`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

/// `MAJOR.MINOR.PATCH`, then optional `-pre` and `+build`, as semver.org has it.
pub fn valid_version(version: &str) -> bool {
    let (rest, build) = match version.split_once('+') {
        Some((rest, build)) => (rest, Some(build)),
        None => (version, None),
    };
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let numbers: Vec<&str> = core.split('.').collect();
    let number = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) && (part == "0" || !part.starts_with('0'));
    let identifiers = |list: &str, leading_zero_check: bool| {
        list.split('.').all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && (!leading_zero_check || !id.bytes().all(|b| b.is_ascii_digit()) || number(id)))
    };
    numbers.len() == 3 && numbers.iter().all(|part| number(part)) && pre.is_none_or(|pre| identifiers(pre, true)) && build.is_none_or(|build| identifiers(build, false))
}

/// `~` and `~/rest` against `home`; any other path as given.
pub fn expand_home(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix('~') {
        Some("") => home.to_path_buf(),
        Some(rest) if rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Index {
    pub name: String,
    /// The old `default:` line, when it names a plugin. Only the drop-default migration reads it, and nothing checks it: a collection
    /// that both Macs read keeps the line until every machine has migrated.
    pub legacy_default: Option<String>,
    pub entries: Vec<Parsed>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Parsed {
    Good(Entry),
    Bad(BadEntry),
}

/// One entry that passed its checks. Whether its folder exists is `scan`'s question.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    /// The name people read. The id stays `name`: state is keyed by it.
    pub title: Option<String>,
    pub location: Location,
    pub description: String,
    pub version: Option<String>,
    /// Kept for the rename primitive; nothing reads it yet.
    pub renamed_from: Vec<String>,
    /// The entry as the index wrote it, for `plugin.show`.
    pub raw: Value,
}

/// An entry that failed a check. It is named by its `name` when that is a string, else `plugins[<i>]`.
#[derive(Debug, Clone, PartialEq)]
pub struct BadEntry {
    pub label: String,
    /// The entry's `title` when it reads as one, so a broken entry still shows its name.
    pub title: Option<String>,
    pub description: Option<String>,
    pub problem: Problem,
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Location {
    /// Inside the collection, relative to it.
    Folder(PathBuf),
    /// Anywhere on the machine, absolute.
    Path(PathBuf),
}

impl Location {
    pub fn under(&self, collection: &Path) -> PathBuf {
        match self {
            Location::Folder(folder) => collection.join(folder),
            Location::Path(path) => path.clone(),
        }
    }
}

/// Reads `<dir>/ktrlr-plugins.yaml`. A failure is about the whole collection, so the caller keeps the last good index.
pub fn load(dir: &Path, home: &Path) -> Result<Index, Problem> {
    let file = dir.join(INDEX_FILE);
    let text = std::fs::read_to_string(&file).map_err(|e| Problem::new(kind::INDEX, format!("cannot read {}: {e}", file.display())))?;
    parse(&text, home).map_err(|reason| Problem::new(kind::INDEX, format!("{INDEX_FILE}: {reason}")))
}

/// Parses the index. `Err` is a collection-level failure; a bad entry is a `Parsed::Bad` and the rest load.
pub fn parse(text: &str, home: &Path) -> Result<Index, String> {
    let document: Yaml = serde_yaml::from_str(text).map_err(|e| format!("not valid YAML: {e}"))?;
    let Yaml::Mapping(top) = document else { return Err("must be a YAML mapping".into()) };
    match top.get("schema") {
        Some(Yaml::Number(n)) if n.as_u64() == Some(SCHEMA) => {}
        Some(other) => return Err(format!("schema must be {SCHEMA}, not {}", describe(other))),
        None => return Err(format!("schema is missing: write `schema: {SCHEMA}`")),
    }
    let name = match top.get("name") {
        Some(Yaml::String(name)) if valid_name(name) => name.clone(),
        Some(Yaml::String(name)) => return Err(format!("name {name:?} is not a collection name: use lowercase letters, digits and single '-'")),
        _ => return Err("name is missing: give the collection a name".into()),
    };
    let legacy_default = top.get("default").and_then(Yaml::as_str).filter(|name| valid_name(name)).map(str::to_owned);
    let list: &[Yaml] = match top.get("plugins") {
        None | Some(Yaml::Null) => &[],
        Some(Yaml::Sequence(list)) => list,
        Some(other) => return Err(format!("plugins must be a list, not {}", describe(other))),
    };
    let entries = list.iter().enumerate().map(|(at, entry)| parse_entry(at, entry, home)).collect();
    Ok(Index { name, legacy_default, entries })
}

fn describe(value: &Yaml) -> String {
    match value {
        Yaml::Null => "nothing".into(),
        Yaml::Bool(b) => b.to_string(),
        Yaml::Number(n) => n.to_string(),
        Yaml::String(s) => format!("{s:?}"),
        Yaml::Sequence(_) => "a list".into(),
        Yaml::Mapping(_) => "a mapping".into(),
        Yaml::Tagged(_) => "a tagged value".into(),
    }
}

fn parse_entry(at: usize, value: &Yaml, home: &Path) -> Parsed {
    let raw = serde_json::to_value(value).unwrap_or(Value::Null);
    let named = value.get("name").and_then(Yaml::as_str);
    let label = named.map_or_else(|| format!("plugins[{at}]"), str::to_owned);
    match check_entry(value, named, home, raw.clone()) {
        Ok(entry) => Parsed::Good(entry),
        Err(problem) => Parsed::Bad(BadEntry {
            label,
            title: value.get("title").and_then(Yaml::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned),
            description: value.get("description").and_then(Yaml::as_str).map(str::to_owned),
            problem,
            raw,
        }),
    }
}

fn entry_problem(message: impl Into<String>) -> Problem {
    Problem::new(kind::ENTRY, message)
}

fn check_entry(value: &Yaml, named: Option<&str>, home: &Path, raw: Value) -> Result<Entry, Problem> {
    let Yaml::Mapping(map) = value else { return Err(entry_problem("an entry must be a mapping")) };
    let name = named.ok_or_else(|| entry_problem("name is missing or not a string"))?;
    if name == BUILT_IN {
        return Err(Problem::new(kind::RESERVED, format!("{BUILT_IN:?} is reserved for the built-in plugin")));
    }
    if !valid_name(name) {
        return Err(entry_problem(format!("name {name:?} is not a plugin name: use lowercase letters, digits and single '-'")));
    }
    if let Some(unknown) = map.keys().find(|key| !key.as_str().is_some_and(|key| ENTRY_KEYS.contains(&key))) {
        let shown = unknown.as_str().map_or_else(|| describe(unknown), str::to_owned);
        return Err(entry_problem(format!("unknown key {shown:?}: an entry has {}", ENTRY_KEYS.join(", "))));
    }
    let location = location(map, home)?;
    let description = match map.get("description") {
        Some(Yaml::String(text)) if !text.trim().is_empty() => text.trim().to_owned(),
        _ => return Err(entry_problem("description is missing: say in one line what the plugin is for")),
    };
    let version = match map.get("version") {
        None | Some(Yaml::Null) => None,
        Some(Yaml::String(version)) if valid_version(version) => Some(version.clone()),
        Some(other) => return Err(entry_problem(format!("version {} is not MAJOR.MINOR.PATCH, for example \"0.2.0\" (quote it)", describe(other)))),
    };
    let title = match map.get("title") {
        None | Some(Yaml::Null) => None,
        Some(Yaml::String(title)) if !title.trim().is_empty() => Some(title.trim().to_owned()),
        Some(other) => return Err(entry_problem(format!("title must be a name to show, not {}", describe(other)))),
    };
    Ok(Entry { name: name.to_owned(), title, location, description, version, renamed_from: renamed_from(map)?, raw })
}

fn location(map: &Mapping, home: &Path) -> Result<Location, Problem> {
    let present = |key: &str| map.get(key).filter(|value| !value.is_null());
    match (present("folder"), present("path")) {
        (Some(_), Some(_)) => Err(entry_problem("give folder or path, not both")),
        (None, None) => Err(entry_problem("folder or path is missing: name the plugin's folder")),
        (Some(folder), None) => {
            let folder = folder.as_str().filter(|f| !f.trim().is_empty()).ok_or_else(|| entry_problem("folder must be a relative folder name"))?;
            let folder = Path::new(folder);
            if folder.components().any(|c| matches!(c, Component::ParentDir)) {
                return Err(entry_problem(format!("folder {} has '..': a folder stays inside its collection", folder.display())));
            }
            if folder.has_root() || folder.is_absolute() || folder.components().any(|c| matches!(c, Component::Prefix(_))) {
                return Err(entry_problem(format!("folder {} is absolute: use path for a folder outside the collection", folder.display())));
            }
            Ok(Location::Folder(folder.to_path_buf()))
        }
        (None, Some(path)) => {
            let path = path.as_str().filter(|p| !p.trim().is_empty()).ok_or_else(|| entry_problem("path must be an absolute path or start with ~"))?;
            let expanded = expand_home(path.trim(), home);
            if !expanded.is_absolute() {
                return Err(entry_problem(format!("path {path:?} is not absolute: write the whole path or start it with ~")));
            }
            Ok(Location::Path(expanded))
        }
    }
}

fn renamed_from(map: &Mapping) -> Result<Vec<String>, Problem> {
    match map.get("renamed_from") {
        None | Some(Yaml::Null) => Ok(Vec::new()),
        Some(Yaml::Sequence(list)) => list
            .iter()
            .map(|old| match old.as_str() {
                Some(old) if valid_name(old) => Ok(old.to_owned()),
                _ => Err(entry_problem(format!("renamed_from holds plugin names, not {}", describe(old)))),
            })
            .collect(),
        Some(other) => Err(entry_problem(format!("renamed_from must be a list of plugin names, not {}", describe(other)))),
    }
}

/// A home folder that is absolute on every platform: a path with no drive letter is not absolute on Windows.
#[cfg(test)]
pub(crate) const TEST_HOME: &str = if cfg!(windows) { "C:/home/me" } else { "/home/me" };

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = TEST_HOME;

    fn parse_ok(text: &str) -> Index {
        parse(text, Path::new(HOME)).unwrap_or_else(|e| panic!("{e}"))
    }

    fn bad(index: &Index, at: usize) -> &BadEntry {
        match &index.entries[at] {
            Parsed::Bad(bad) => bad,
            Parsed::Good(entry) => panic!("entry {at} is good: {entry:?}"),
        }
    }

    #[test]
    fn a_plugin_name_has_lowercase_words_joined_by_single_hyphens() {
        for good in ["a", "homelab", "3d-printing", "a-b-c", "x1"] {
            assert!(valid_name(good), "{good}");
        }
        for bad in ["", "-a", "a-", "a--b", "A", "a_b", "a b", "a/b", "é"] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_version_is_semver() {
        for good in ["0.0.0", "1.2.3", "10.20.30", "1.0.0-rc.1", "1.0.0-0.3.7", "1.0.0+build.5", "1.0.0-beta+exp.sha.5114f85"] {
            assert!(valid_version(good), "{good}");
        }
        for bad in ["", "1", "1.0", "1.0.0.0", "01.0.0", "1.0.0-", "1.0.0-01", "1.0.0+", "v1.0.0", "1.0.x", "1.0.0-a..b"] {
            assert!(!valid_version(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_good_index_parses_with_its_entries_in_order() {
        let index = parse_ok(
            "schema: 1\nname: personal\ndefault: scratch\nplugins:\n  - name: scratch\n    folder: scratch\n    description: Loose pieces.\n  - name: lab\n    title: Home Lab\n    path: ~/lab\n    description: Lab.\n    version: 0.2.0\n    renamed_from: [old-lab]\n",
        );
        assert_eq!((index.name.as_str(), index.legacy_default.as_deref()), ("personal", Some("scratch")));
        let Parsed::Good(scratch) = &index.entries[0] else { panic!("{:?}", index.entries[0]) };
        assert_eq!((scratch.location.clone(), scratch.version.clone()), (Location::Folder("scratch".into()), None));
        let Parsed::Good(lab) = &index.entries[1] else { panic!("{:?}", index.entries[1]) };
        assert_eq!((lab.location.clone(), lab.version.as_deref(), lab.renamed_from.clone()), (Location::Path(Path::new(HOME).join("lab")), Some("0.2.0"), vec!["old-lab".to_owned()]));
        assert_eq!(lab.raw["name"], "lab");
        assert_eq!((scratch.title.as_deref(), lab.title.as_deref()), (None, Some("Home Lab")));
    }

    #[test]
    fn a_top_level_failure_refuses_the_whole_index() {
        for (text, reason) in [
            ("", "mapping"),
            ("- a\n- b\n", "mapping"),
            ("a: [", "not valid YAML"),
            ("name: x\n", "schema is missing"),
            ("schema: 2\nname: x\n", "schema must be 1"),
            ("schema: one\nname: x\n", "schema must be 1"),
            ("schema: 1\n", "name is missing"),
            ("schema: 1\nname: Bad_Name\n", "not a collection name"),
            ("schema: 1\nname: x\nplugins: nope\n", "plugins must be a list"),
        ] {
            let error = parse(text, Path::new(HOME)).unwrap_err();
            assert!(error.contains(reason), "{text:?}: {error}");
        }
    }

    #[test]
    fn a_bad_entry_is_a_problem_on_it_and_the_others_load() {
        let index = parse_ok(
            "schema: 1\nname: c\nplugins:\n  - name: good\n    folder: good\n    description: Fine.\n  - name: Bad_Name\n    folder: x\n    description: d\n  - name: nodesc\n    folder: nodesc\n  - folder: noname\n    description: d\n  - just a string\n  - name: both\n    folder: a\n    path: /b\n    description: d\n  - name: neither\n    description: d\n  - name: dots\n    folder: ../out\n    description: d\n  - name: rooted\n    folder: /abs\n    description: d\n  - name: relpath\n    path: rel/dir\n    description: d\n  - name: extra\n    folder: e\n    description: d\n    colour: red\n  - name: badver\n    folder: v\n    description: d\n    version: 1.0\n  - name: badrename\n    folder: r\n    description: d\n    renamed_from: [Not Ok]\n  - name: badtitle\n    title: [x]\n    folder: t\n    description: d\n  - name: blanktitle\n    title: \"  \"\n    folder: t\n    description: d\n  - name: last\n    folder: last\n    description: Fine too.\n",
        );
        let outcome: Vec<(String, bool)> = index
            .entries
            .iter()
            .map(|e| match e {
                Parsed::Good(entry) => (entry.name.clone(), true),
                Parsed::Bad(bad) => (bad.label.clone(), false),
            })
            .collect();
        let names: Vec<(&str, bool)> = outcome.iter().map(|(n, ok)| (n.as_str(), *ok)).collect();
        assert_eq!(
            names,
            [
                ("good", true),
                ("Bad_Name", false),
                ("nodesc", false),
                ("plugins[3]", false),
                ("plugins[4]", false),
                ("both", false),
                ("neither", false),
                ("dots", false),
                ("rooted", false),
                ("relpath", false),
                ("extra", false),
                ("badver", false),
                ("badrename", false),
                ("badtitle", false),
                ("blanktitle", false),
                ("last", true)
            ]
        );
        assert!(bad(&index, 1).problem.message.contains("not a plugin name"));
        assert!(bad(&index, 2).problem.message.contains("description is missing"));
        assert!(bad(&index, 3).problem.message.contains("name is missing"));
        assert!(bad(&index, 5).problem.message.contains("not both"));
        assert!(bad(&index, 6).problem.message.contains("folder or path is missing"));
        assert!(bad(&index, 7).problem.message.contains("'..'"));
        assert!(bad(&index, 8).problem.message.contains("absolute"));
        assert!(bad(&index, 9).problem.message.contains("not absolute"));
        assert!(bad(&index, 10).problem.message.contains("unknown key \"colour\""));
        assert!(bad(&index, 11).problem.message.contains("MAJOR.MINOR.PATCH"));
        assert!(bad(&index, 12).problem.message.contains("renamed_from"));
        assert!(bad(&index, 13).problem.message.contains("title must be"));
        assert!(bad(&index, 14).problem.message.contains("title must be"));
        assert!(index.entries.iter().all(|e| match e {
            Parsed::Bad(bad) => bad.problem.kind == "entry",
            _ => true,
        }));
    }

    #[test]
    fn ktrlr_is_reserved_and_scratch_is_an_ordinary_name() {
        let index = parse_ok("schema: 1\nname: c\nplugins:\n  - name: ktrlr\n    folder: k\n    description: d\n  - name: scratch\n    folder: s\n    description: d\n");
        assert_eq!(bad(&index, 0).problem.kind, "reserved");
        assert!(bad(&index, 0).problem.message.contains("built-in"));
        assert!(matches!(index.entries[1], Parsed::Good(_)));
    }

    #[test]
    fn an_old_default_line_is_kept_for_the_migration_and_never_a_problem() {
        for (text, kept) in [
            ("schema: 1\nname: x\ndefault: core\nplugins: []\n", Some("core")),
            ("schema: 1\nname: x\ndefault: Not Ok\nplugins: []\n", None),
            ("schema: 1\nname: x\ndefault: [a]\nplugins: []\n", None),
            ("schema: 1\nname: x\nplugins: []\n", None),
        ] {
            assert_eq!(parse(text, Path::new(HOME)).unwrap().legacy_default.as_deref(), kept, "{text:?}");
        }
    }

    #[test]
    fn home_expands_only_a_leading_tilde() {
        let home = Path::new("/h");
        assert_eq!(expand_home("~", home), Path::new("/h"));
        assert_eq!(expand_home("~/a/b", home), Path::new("/h/a/b"));
        assert_eq!(expand_home("~other/a", home), Path::new("~other/a"));
        assert_eq!(expand_home("/x/~", home), Path::new("/x/~"));
    }
}
