//! `requires` in `plugin.yaml`: the ktrlr a plugin needs (`ktrlr: ">=0.2.0"`) and the plugins it needs beside it (`plugins: [feed,
//! feed@hay-kot]`). A ktrlr that is too old keeps the plugin from loading. A missing plugin is only a problem row that says how to
//! install it: the pieces that name it carry their own missing-piece problems, and the rest of the plugin works.

use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use crate::fetch;
use crate::index::{BUILT_IN, valid_name};
use crate::problem::{Problem, kind};
use crate::scan::Registry;
use crate::{MANIFEST_FILE, manifest};

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Requires {
    /// The version range of ktrlr, as written.
    pub ktrlr: Option<String>,
    pub plugins: Vec<Required>,
}

/// A plugin another plugin needs. `spec` is set when the entry says where it comes from (`feed@hay-kot`), so a machine without it can
/// offer the install.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Required {
    pub name: String,
    pub spec: Option<String>,
}

fn problem(message: String) -> Problem {
    Problem::new(kind::PLUGIN_YAML, format!("{MANIFEST_FILE}: requires.{message}"))
}

/// Reads `requires` from a manifest that passed [`manifest::check`]. A bad part is a problem and is left out.
pub fn read(manifest: &Value) -> (Requires, Vec<Problem>) {
    let mut requires = Requires::default();
    let mut problems = Vec::new();
    let fields = match manifest.get("requires") {
        None | Some(Value::Null) => return (requires, problems),
        Some(Value::Object(fields)) => fields,
        Some(_) => return (requires, vec![Problem::new(kind::PLUGIN_YAML, format!("{MANIFEST_FILE}: requires: must be a mapping with ktrlr and plugins"))]),
    };
    for key in fields.keys().filter(|key| !["ktrlr", "plugins"].contains(&key.as_str())) {
        problems.push(problem(format!("{key}: unknown key: requires has ktrlr and plugins")));
    }
    match fields.get("ktrlr") {
        None | Some(Value::Null) => {}
        Some(Value::String(range)) if semver::VersionReq::parse(range).is_ok() => requires.ktrlr = Some(range.clone()),
        Some(other) => problems.push(problem(format!("ktrlr: {other} is not a version range such as \">=0.2.0\""))),
    }
    let entries = match fields.get("plugins") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(entries)) => entries.as_slice(),
        Some(_) => {
            problems.push(problem("plugins: must be a list of plugin names, such as [feed] or [feed@hay-kot]".to_owned()));
            &[][..]
        }
    };
    for entry in entries {
        match required(entry) {
            Ok(needed) if requires.plugins.iter().any(|held| held.name == needed.name) => problems.push(problem(format!("plugins: {} is listed twice", needed.name))),
            Ok(needed) => requires.plugins.push(needed),
            Err(message) => problems.push(problem(format!("plugins: {message}"))),
        }
    }
    (requires, problems)
}

fn required(entry: &Value) -> Result<Required, String> {
    let Some(text) = entry.as_str().map(str::trim) else { return Err(format!("{entry} is not a plugin name")) };
    if text.contains('@') {
        let spec = fetch::parse_spec(text)?;
        return Ok(Required { name: spec.plugin, spec: Some(text.to_owned()) });
    }
    if !valid_name(text) {
        return Err(format!("{text:?} is not a plugin name: lowercase letters, digits and -"));
    }
    Ok(Required { name: text.to_owned(), spec: None })
}

/// Why a ktrlr at `running` cannot load the plugin, when its range leaves that version out. A version that does not read as semver
/// (a dev build named otherwise) passes.
pub fn ktrlr_refusal(requires: &Requires, running: &str) -> Option<String> {
    let range = requires.ktrlr.as_deref()?;
    let wanted = semver::VersionReq::parse(range).ok()?;
    let version = semver::Version::parse(running).ok()?;
    (!wanted.matches(&version)).then(|| format!("needs ktrlr {range}; this machine runs {running}"))
}

/// [`ktrlr_refusal`] for the plugin in `folder`, before it is installed. A manifest that does not read refuses nothing here: the scan
/// reports it.
pub fn folder_refusal(folder: &Path, running: &str) -> Option<String> {
    let manifest = manifest::read(folder).ok().flatten()?;
    ktrlr_refusal(&read(&manifest).0, running)
}

/// Adds the `requires` problems of every plugin. A ktrlr outside a plugin's range blocks it; a missing or broken plugin it needs is a
/// problem that does not block. The ktrlr pass runs first, so a plugin that needs one that is blocked says so.
pub fn check(registry: &mut Registry, running: &str) {
    for plugin in &mut registry.plugins {
        if let Some(why) = ktrlr_refusal(&plugin.provides.requires, running) {
            plugin.problems.push(Problem::new(kind::REQUIRES_KTRLR, why));
            plugin.loadable = false;
        }
    }
    let mut missing: Vec<(usize, Problem)> = Vec::new();
    for (at, plugin) in registry.plugins.iter().enumerate().filter(|(_, plugin)| plugin.loadable) {
        let needs = plugin.provides.requires.plugins.iter().filter(|needed| needed.name != plugin.name);
        missing.extend(needs.filter_map(|needed| missing_problem(registry, needed)).map(|problem| (at, problem)));
    }
    for (at, problem) in missing {
        registry.plugins[at].problems.push(problem);
    }
}

fn missing_problem(registry: &Registry, needed: &Required) -> Option<Problem> {
    if needed.name == BUILT_IN {
        return None;
    }
    let message = match registry.plugin(&needed.name) {
        Some(plugin) if plugin.loadable => return None,
        Some(_) => format!("needs plugin {}, which does not load here: see its problems", needed.name),
        None => match &needed.spec {
            Some(spec) => format!("needs plugin {}: install it with ktrl plugin install {spec}", needed.name),
            None => format!("needs plugin {}, which this machine does not have", needed.name),
        },
    };
    Some(Problem::new(kind::REQUIRES_PLUGIN, message).piece(needed.name.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{Source, scan};

    fn read_yaml(text: &str) -> (Requires, Vec<String>) {
        let (requires, problems) = read(&manifest::check(text).unwrap());
        (requires, problems.into_iter().map(|problem| problem.message).collect())
    }

    #[test]
    fn requires_reads_a_ktrlr_range_and_plugin_names_with_or_without_a_source() {
        let (requires, problems) = read_yaml("requires:\n  ktrlr: \">=0.2.0\"\n  plugins: [feed, lab@github.com/me/lab:1.0.0]\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(requires.ktrlr.as_deref(), Some(">=0.2.0"));
        assert_eq!(requires.plugins, [Required { name: "feed".into(), spec: None }, Required { name: "lab".into(), spec: Some("lab@github.com/me/lab:1.0.0".into()) }]);
    }

    #[test]
    fn a_bad_part_of_requires_is_a_plugin_yaml_problem_and_the_rest_stays() {
        let (requires, problems) = read_yaml("requires:\n  ktrlr: soon\n  plugins: [feed, Feed, feed, 3, x@]\n  colour: red\n");
        assert_eq!((requires.ktrlr, requires.plugins.len()), (None, 1));
        for reason in
            ["requires.colour: unknown key", "requires.ktrlr: \"soon\" is not a version range", "\"Feed\" is not a plugin name", "feed is listed twice", "3 is not a plugin name", "requires.plugins: "]
        {
            assert!(problems.iter().any(|problem| problem.contains(reason)), "{reason}: {problems:?}");
        }
        assert_eq!(read_yaml("requires: [feed]\n").1.len(), 1);
        assert_eq!(read_yaml("requires: { plugins: feed }\n").1.len(), 1);
    }

    #[test]
    fn a_ktrlr_outside_the_range_is_refused_and_one_inside_or_unreadable_passes() {
        let requires = |range: &str| Requires { ktrlr: Some(range.into()), plugins: Vec::new() };
        assert_eq!(ktrlr_refusal(&requires(">=0.2.0"), "0.1.162").as_deref(), Some("needs ktrlr >=0.2.0; this machine runs 0.1.162"));
        assert_eq!(ktrlr_refusal(&requires(">=0.1.100"), "0.1.162"), None);
        assert_eq!(ktrlr_refusal(&requires(">=0.2.0"), "dev"), None);
        assert_eq!(ktrlr_refusal(&Requires::default(), "0.1.0"), None);
    }

    fn registry(plugins: &[(&str, &str)]) -> (tempfile::TempDir, Registry) {
        let dir = tempfile::tempdir().unwrap();
        let mut index = String::from("schema: 1\nname: c\nplugins:\n");
        for (name, manifest) in plugins {
            std::fs::create_dir(dir.path().join(name)).unwrap();
            std::fs::write(dir.path().join(name).join(MANIFEST_FILE), manifest).unwrap();
            index.push_str(&format!("  - {{name: {name}, folder: {name}, description: d}}\n"));
        }
        let source = Source { path: dir.path().to_path_buf(), index: Some(crate::index::parse(&index, Path::new("/home/me")).unwrap()), problems: Vec::new() };
        (dir, scan(&[source]))
    }

    fn problems_of<'a>(registry: &'a Registry, name: &str) -> Vec<(&'a str, &'a str)> {
        registry.plugin(name).unwrap().problems.iter().map(|p| (p.kind.as_str(), p.message.as_str())).collect()
    }

    #[test]
    fn a_too_old_ktrlr_blocks_the_plugin_and_a_missing_plugin_is_a_row_that_says_how_to_install_it() {
        let (_dir, mut registry) = registry(&[
            ("new", "requires: { ktrlr: \">=9.0.0\" }\n"),
            ("needy", "requires: { plugins: [feed@github.com/me/feed, gone, new, ok, ktrlr, needy] }\n"),
            ("ok", "requires: { ktrlr: \">=0.1.0\" }\n"),
        ]);
        check(&mut registry, "0.1.162");
        assert_eq!(problems_of(&registry, "new"), [(kind::REQUIRES_KTRLR, "needs ktrlr >=9.0.0; this machine runs 0.1.162")]);
        assert!(!registry.plugin("new").unwrap().loadable);
        assert_eq!(
            problems_of(&registry, "needy"),
            [
                (kind::REQUIRES_PLUGIN, "needs plugin feed: install it with ktrl plugin install feed@github.com/me/feed"),
                (kind::REQUIRES_PLUGIN, "needs plugin gone, which this machine does not have"),
                (kind::REQUIRES_PLUGIN, "needs plugin new, which does not load here: see its problems"),
            ]
        );
        assert!(registry.plugin("needy").unwrap().loadable, "a missing plugin does not block");
        assert_eq!(registry.plugin("needy").unwrap().problems[0].piece.as_deref(), Some("feed"));
        assert!(problems_of(&registry, "ok").is_empty());
    }

    #[test]
    fn a_folder_is_refused_before_install_when_its_ktrlr_range_leaves_this_one_out() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(folder_refusal(dir.path(), "0.1.0"), None);
        std::fs::write(dir.path().join(MANIFEST_FILE), "requires: { ktrlr: \"^0.2\" }\n").unwrap();
        assert_eq!(folder_refusal(dir.path(), "0.1.0").as_deref(), Some("needs ktrlr ^0.2; this machine runs 0.1.0"));
        assert_eq!(folder_refusal(dir.path(), "0.2.5"), None);
    }
}
