//! The plugins of a machine: every collection's index checked against the disk.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::index::{Entry, Index, Location, Parsed};
use crate::manifest;
use crate::problem::{Problem, kind};
use crate::provides::{self, Provides};

/// One collection the machine lists, as its caller read it. `index` is the newest one that read, which can be older than the file when
/// the file does not read now: then `problems` says so. A collection that never read has none, and no plugins.
#[derive(Debug, Clone)]
pub struct Source {
    pub path: PathBuf,
    pub index: Option<Index>,
    pub problems: Vec<Problem>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Collection {
    /// The index's name, else the folder's.
    pub name: String,
    pub path: PathBuf,
    /// The first collection of the list: the person's own.
    pub own: bool,
    /// The index's old `default:` plugin. Only the drop-default migration reads it.
    pub legacy_default: Option<String>,
    pub problems: Vec<Problem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// In the person's own collection, or at an outside path it lists.
    Mine,
    /// In another collection the machine loads live.
    Collection,
    /// A pinned, read-only copy fetched from a source into the machine's `plugins.installed` folder.
    Installed,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Mine => "mine",
            Origin::Collection => "collection",
            Origin::Installed => "installed",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plugin {
    pub name: String,
    /// The index entry's `title`: the name people read.
    pub title: Option<String>,
    pub collection: String,
    pub collection_path: PathBuf,
    pub origin: Origin,
    /// Where the plugin's folder is, or would be.
    pub folder: PathBuf,
    pub description: String,
    pub version: Option<String>,
    pub problems: Vec<Problem>,
    /// No problem that blocks it. A plugin that is not loadable has no pieces.
    pub loadable: bool,
    /// The index entry as written.
    pub entry: Value,
    /// `plugin.yaml` as data, when the folder has a valid one.
    pub manifest: Option<Value>,
    /// The inputs, inboxes and Drive folders `plugin.yaml` declares. Entries that do not read are problems and are left out.
    pub provides: Provides,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Registry {
    pub collections: Vec<Collection>,
    /// Collection order, then entry order.
    pub plugins: Vec<Plugin>,
}

impl Registry {
    /// The plugin an id names: the one that loads, else the first row of that name. A duplicate id names the first holder, and an entry
    /// that took a reserved name (and so never loads) does not hide a later entry that may hold it.
    pub fn plugin(&self, name: &str) -> Option<&Plugin> {
        let mut named = self.plugins.iter().filter(|plugin| plugin.name == name);
        named.clone().find(|plugin| plugin.loadable).or_else(|| named.next())
    }
}

/// A plugin this machine installed from a source: its own copy of one plugin folder. The caller reads these from its records.
#[derive(Debug, Clone, PartialEq)]
pub struct Installed {
    /// The plugin's id on this machine: its name in the source, or the one it was installed as.
    pub name: String,
    /// The source's collection name, as its index had it at install.
    pub collection: String,
    /// The copy's folder.
    pub folder: PathBuf,
    pub description: String,
    pub version: Option<String>,
    /// The source's index entry as it was at install, for `plugin.show`.
    pub entry: Value,
}

/// Checks a plugin's folder: where it should be, and that it is there and can be read. A `path` in a collection that is not the
/// person's own is refused: a fetched collection cannot reach outside its clone.
pub fn resolve(collection: &Path, entry: &Entry, own: bool) -> Result<PathBuf, Problem> {
    let folder = entry.location.under(collection);
    let (missing, label) = match &entry.location {
        Location::Path(_) if !own => return Err(Problem::new(kind::OUTSIDE_PATH, format!("outside path {} in a collection that is not yours", folder.display()))),
        Location::Path(_) => (kind::PATH_MISSING, "path"),
        Location::Folder(_) => (kind::FOLDER_MISSING, "folder"),
    };
    match std::fs::metadata(&folder) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(Problem::new(missing, format!("{label} {} is not a folder", folder.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Problem::new(missing, format!("{label} missing: {}", folder.display()))),
        Err(e) => return Err(Problem::new(kind::UNREADABLE, format!("unreadable {label}: {e}"))),
    }
    std::fs::read_dir(&folder).map_err(|e| Problem::new(kind::UNREADABLE, format!("unreadable folder: {e}")))?;
    Ok(folder)
}

fn collection_name(source: &Source) -> String {
    source.index.as_ref().map_or_else(|| source.path.file_name().map_or_else(|| source.path.display().to_string(), |name| name.to_string_lossy().into_owned()), |index| index.name.clone())
}

/// Reads every collection's plugins against the disk. The first source is the person's own. A plugin id taken twice belongs to the
/// first holder, in collection order and then entry order; the later one gets a problem and does not load.
pub fn scan(sources: &[Source]) -> Registry {
    scan_all(sources, &[])
}

/// [`scan`], then the installed plugins after every collection's. An installed plugin whose id a collection took gets the duplicate
/// problem, as a later collection's would.
pub fn scan_all(sources: &[Source], installed: &[Installed]) -> Registry {
    let mut registry = Registry::default();
    let mut holders: BTreeMap<String, String> = BTreeMap::new();
    let mut collection_names: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (at, source) in sources.iter().enumerate() {
        let own = at == 0;
        let name = collection_name(source);
        let mut problems = source.problems.clone();
        if source.index.is_some() {
            if let Some(first) = collection_names.get(&name) {
                problems.push(Problem::new(kind::DUPLICATE, format!("collection name {name:?} is taken by {}", first.display())));
            } else {
                collection_names.insert(name.clone(), source.path.clone());
            }
        }
        registry.collections.push(Collection { name: name.clone(), path: source.path.clone(), own, legacy_default: source.index.as_ref().and_then(|index| index.legacy_default.clone()), problems });
        let Some(index) = &source.index else { continue };
        for parsed in &index.entries {
            registry.plugins.push(match parsed {
                Parsed::Bad(bad) => Plugin {
                    name: bad.label.clone(),
                    title: bad.title.clone(),
                    collection: name.clone(),
                    collection_path: source.path.clone(),
                    origin: origin(own),
                    folder: PathBuf::new(),
                    description: bad.description.clone().unwrap_or_default(),
                    version: None,
                    problems: vec![bad.problem.clone()],
                    loadable: false,
                    entry: bad.raw.clone(),
                    manifest: None,
                    provides: Provides::default(),
                },
                Parsed::Good(entry) => good_plugin(&source.path, &name, own, entry, &mut holders),
            });
        }
    }
    for copy in installed {
        registry.plugins.push(installed_plugin(copy, &mut holders));
    }
    registry
}

fn installed_plugin(copy: &Installed, holders: &mut BTreeMap<String, String>) -> Plugin {
    let mut plugin = Plugin {
        name: copy.name.clone(),
        title: copy.entry.get("title").and_then(Value::as_str).map(str::to_owned),
        collection: copy.collection.clone(),
        collection_path: copy.folder.parent().map(Path::to_path_buf).unwrap_or_default(),
        origin: Origin::Installed,
        folder: copy.folder.clone(),
        description: copy.description.clone(),
        version: copy.version.clone(),
        problems: Vec::new(),
        loadable: true,
        entry: copy.entry.clone(),
        manifest: None,
        provides: Provides::default(),
    };
    if let Some(holder) = holders.get(&copy.name) {
        plugin.problems.push(Problem::new(kind::DUPLICATE, format!("id taken by {holder}")));
    } else {
        holders.insert(copy.name.clone(), format!("{}/{} (installed)", copy.collection, copy.name));
        let resolved =
            if copy.folder.is_dir() { Ok(copy.folder.clone()) } else { Err(Problem::new(kind::FOLDER_MISSING, format!("the installed copy is missing: {}; install it again", copy.folder.display()))) };
        read_folder(&mut plugin, resolved);
    }
    plugin.loadable = !plugin.problems.iter().any(Problem::blocks);
    plugin
}

fn read_folder(plugin: &mut Plugin, resolved: Result<PathBuf, Problem>) {
    let folder = match resolved {
        Ok(folder) => folder,
        Err(problem) => return plugin.problems.push(problem),
    };
    match manifest::read(&folder) {
        Ok(manifest) => {
            if let Some(manifest) = &manifest {
                let (mut provides, problems) = provides::read(manifest);
                plugin.problems.extend(problems);
                provides.bin.retain(|entry| match runnable(&folder.join(entry)) {
                    Ok(()) => true,
                    Err(why) => {
                        plugin.problems.push(Problem::new(kind::PLUGIN_YAML, format!("{}: bin: {entry} {why}", crate::MANIFEST_FILE)));
                        false
                    }
                });
                plugin.provides = provides;
            }
            plugin.manifest = manifest.map(|manifest| manifest.document);
        }
        Err(problem) => plugin.problems.push(problem),
    }
}

fn origin(own: bool) -> Origin {
    if own { Origin::Mine } else { Origin::Collection }
}

fn good_plugin(collection_path: &Path, collection: &str, own: bool, entry: &Entry, holders: &mut BTreeMap<String, String>) -> Plugin {
    let mut plugin = Plugin {
        name: entry.name.clone(),
        title: entry.title.clone(),
        collection: collection.to_owned(),
        collection_path: collection_path.to_owned(),
        origin: origin(own),
        folder: entry.location.under(collection_path),
        description: entry.description.clone(),
        version: entry.version.clone(),
        problems: Vec::new(),
        loadable: true,
        entry: entry.raw.clone(),
        manifest: None,
        provides: Provides::default(),
    };
    if let Some(holder) = holders.get(&entry.name) {
        plugin.problems.push(Problem::new(kind::DUPLICATE, format!("id taken by {holder}")));
    } else {
        holders.insert(entry.name.clone(), format!("{collection}/{}", entry.name));
        read_folder(&mut plugin, resolve(collection_path, entry, own));
    }
    plugin.loadable = !plugin.problems.iter().any(Problem::blocks);
    plugin
}

/// Whether `path` is a file a process can run.
fn runnable(path: &Path) -> Result<(), &'static str> {
    let meta = std::fs::metadata(path).map_err(|_| "is not a file in the plugin's folder")?;
    if !meta.is_file() {
        return Err("is not a file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err("is not executable: chmod +x it");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index;

    fn source(dir: &Path, text: &str) -> Source {
        Source { path: dir.to_path_buf(), index: Some(index::parse(text, Path::new("/home/me")).unwrap()), problems: Vec::new() }
    }

    fn plugin<'a>(registry: &'a Registry, collection: &str, name: &str) -> &'a Plugin {
        registry
            .plugins
            .iter()
            .find(|p| p.collection == collection && p.name == name)
            .unwrap_or_else(|| panic!("no {collection}/{name} in {:?}", registry.plugins.iter().map(|p| &p.name).collect::<Vec<_>>()))
    }

    fn kinds(plugin: &Plugin) -> Vec<&str> {
        plugin.problems.iter().map(|p| p.kind.as_str()).collect()
    }

    #[test]
    fn a_folder_is_resolved_inside_its_collection_and_a_missing_one_says_so() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("here")).unwrap();
        let registry = scan(&[source(dir.path(), "schema: 1\nname: c\nplugins:\n  - {name: here, folder: here, description: d}\n  - {name: gone, folder: gone, description: d}\n")]);
        let here = plugin(&registry, "c", "here");
        assert_eq!((here.loadable, here.problems.clone(), here.origin), (true, vec![], Origin::Mine));
        assert_eq!(here.folder, dir.path().join("here"));
        let gone = plugin(&registry, "c", "gone");
        assert_eq!((gone.loadable, kinds(gone)), (false, vec!["folder_missing"]));
        assert!(gone.problems[0].message.contains("folder missing"), "{:?}", gone.problems);
    }

    #[test]
    fn an_outside_path_is_checked_in_the_first_collection_and_refused_in_another() {
        let (mine, theirs, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (present, absent) = (outside.path().to_str().unwrap(), outside.path().join("nothing"));
        let text =
            |c: &str| format!("schema: 1\nname: {c}\nplugins:\n  - {{name: {c}-ok, path: \"{present}\", description: d}}\n  - {{name: {c}-gone, path: \"{}\", description: d}}\n", absent.display());
        let registry = scan(&[source(mine.path(), &text("mine")), source(theirs.path(), &text("theirs"))]);
        assert_eq!((plugin(&registry, "mine", "mine-ok").loadable, plugin(&registry, "mine", "mine-ok").origin), (true, Origin::Mine));
        let gone = plugin(&registry, "mine", "mine-gone");
        assert_eq!(kinds(gone), ["path_missing"]);
        assert!(gone.problems[0].message.contains("path missing"));
        for name in ["theirs-ok", "theirs-gone"] {
            let refused = plugin(&registry, "theirs", name);
            assert_eq!((kinds(refused), refused.origin, refused.loadable), (vec!["outside_path"], Origin::Collection, false), "{name}");
            assert!(refused.problems[0].message.contains("collection that is not yours"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_exists_but_cannot_be_read_is_unreadable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let cannot_read = std::fs::read_dir(&locked).is_err();
        let registry = scan(&[source(dir.path(), "schema: 1\nname: c\nplugins:\n  - {name: locked, folder: locked, description: d}\n")]);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        if !cannot_read {
            return;
        }
        let locked = plugin(&registry, "c", "locked");
        assert_eq!((kinds(locked), locked.loadable), (vec!["unreadable"], false));
        assert!(locked.problems[0].message.starts_with("unreadable folder:"), "{:?}", locked.problems);
    }

    #[test]
    fn a_broken_plugin_yaml_is_a_problem_but_does_not_stop_the_plugin_loading() {
        let dir = tempfile::tempdir().unwrap();
        for (folder, manifest) in [("broken", "schema: 9\n"), ("fine", "schema: 1\nbin: [bin/x]\n")] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
            std::fs::write(dir.path().join(folder).join("plugin.yaml"), manifest).unwrap();
        }
        runnable_file(&dir.path().join("fine/bin/x"));
        let registry = scan(&[source(dir.path(), "schema: 1\nname: c\nplugins:\n  - {name: broken, folder: broken, description: d}\n  - {name: fine, folder: fine, description: d}\n")]);
        let broken = plugin(&registry, "c", "broken");
        assert_eq!((kinds(broken), broken.loadable, broken.manifest.clone()), (vec!["plugin_yaml"], true, None));
        let fine = plugin(&registry, "c", "fine");
        assert_eq!((fine.problems.len(), fine.manifest.as_ref().map(|m| m["bin"].clone())), (0, Some(serde_json::json!(["bin/x"]))));
    }

    fn runnable_file(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn a_bin_entry_that_is_not_a_runnable_file_is_a_problem_and_the_others_stay() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("p")).unwrap();
        std::fs::write(dir.path().join("p/plugin.yaml"), "bin: [bin/ok, bin/gone, bin/plain]\n").unwrap();
        runnable_file(&dir.path().join("p/bin/ok"));
        std::fs::write(dir.path().join("p/bin/plain"), "x").unwrap();
        let registry = scan(&[source(dir.path(), "schema: 1\nname: c\nplugins:\n  - {name: p, folder: p, description: d}\n")]);
        let plugin = plugin(&registry, "c", "p");
        let unix = cfg!(unix);
        assert_eq!(plugin.provides.bin, if unix { vec!["bin/ok"] } else { vec!["bin/ok", "bin/plain"] });
        assert!(plugin.loadable);
        assert!(plugin.problems.iter().any(|problem| problem.message.contains("bin: bin/gone is not a file")), "{:?}", plugin.problems);
        assert_eq!(plugin.problems.iter().any(|problem| problem.message.contains("bin/plain is not executable")), unix);
    }

    #[test]
    fn the_first_holder_of_an_id_wins_across_collections_and_the_later_one_names_it() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for dir in [&a, &b] {
            std::fs::create_dir(dir.path().join("same")).unwrap();
        }
        let text = |c: &str| format!("schema: 1\nname: {c}\nplugins:\n  - {{name: same, folder: same, description: d}}\n  - {{name: same, folder: same, description: again}}\n");
        let registry = scan(&[source(a.path(), &text("first")), source(b.path(), &text("second"))]);
        let ids: Vec<(&str, &str, bool)> = registry.plugins.iter().map(|p| (p.collection.as_str(), p.description.as_str(), p.loadable)).collect();
        assert_eq!(ids, [("first", "d", true), ("first", "again", false), ("second", "d", false), ("second", "again", false)]);
        assert_eq!(registry.plugins[1].problems[0], Problem::new("duplicate", "id taken by first/same"));
        assert_eq!(registry.plugins[2].problems[0], Problem::new("duplicate", "id taken by first/same"));
        assert_eq!(registry.plugin("same").unwrap().collection, "first");
    }

    #[test]
    fn a_bad_entry_is_a_row_that_does_not_load_and_a_source_without_an_index_has_no_plugins() {
        let dir = tempfile::tempdir().unwrap();
        let broken = Source { path: dir.path().join("lost"), index: None, problems: vec![Problem::new("index", "cannot read it")] };
        let registry = scan(&[broken, source(dir.path(), "schema: 1\nname: c\nplugins:\n  - {name: Bad_Name, folder: x, description: d}\n  - {folder: x, description: d}\n")]);
        assert_eq!(registry.collections.iter().map(|c| (c.name.as_str(), c.own, c.problems.len())).collect::<Vec<_>>(), [("lost", true, 1), ("c", false, 0)]);
        assert_eq!(registry.plugins.iter().map(|p| (p.name.as_str(), p.loadable, p.description.as_str())).collect::<Vec<_>>(), [("Bad_Name", false, "d"), ("plugins[1]", false, "d")]);
    }

    #[test]
    fn an_installed_copy_loads_after_the_collections_and_loses_an_id_a_collection_holds() {
        let (mine, installed) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir(mine.path().join("lab")).unwrap();
        for name in ["graveyard", "lab"] {
            std::fs::create_dir_all(installed.path().join("hay-kot").join(name)).unwrap();
        }
        std::fs::write(installed.path().join("hay-kot/graveyard/plugin.yaml"), "schema: 1\ninboxes:\n  - { key: log, title: Graveyard }\n").unwrap();
        let copy = |name: &str| Installed {
            name: name.into(),
            collection: "hay-kot".into(),
            folder: installed.path().join("hay-kot").join(name),
            description: "d".into(),
            version: Some("0.1.0".into()),
            entry: serde_json::json!({"name": name}),
        };
        let gone = Installed { folder: installed.path().join("nowhere"), ..copy("gone") };
        let registry = scan_all(&[source(mine.path(), "schema: 1\nname: mine\nplugins:\n  - {name: lab, folder: lab, description: d}\n")], &[copy("graveyard"), copy("lab"), gone]);
        let graveyard = plugin(&registry, "hay-kot", "graveyard");
        assert_eq!((graveyard.origin, graveyard.loadable, graveyard.provides.inboxes.len()), (Origin::Installed, true, 1));
        assert_eq!(graveyard.collection_path, installed.path().join("hay-kot"));
        let lab = plugin(&registry, "hay-kot", "lab");
        assert_eq!((kinds(lab), lab.loadable), (vec!["duplicate"], false));
        assert_eq!(lab.problems[0].message, "id taken by mine/lab");
        assert_eq!(registry.plugin("lab").unwrap().origin, Origin::Mine);
        let gone = plugin(&registry, "hay-kot", "gone");
        assert_eq!(kinds(gone), ["folder_missing"]);
        assert!(gone.problems[0].message.contains("install it again"));
    }

    #[test]
    fn a_collection_name_taken_twice_is_a_problem_on_the_later_one() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let registry = scan(&[source(a.path(), "schema: 1\nname: same\n"), source(b.path(), "schema: 1\nname: same\n")]);
        assert_eq!((registry.collections[0].problems.len(), registry.collections[1].problems[0].kind.as_str()), (0, "duplicate"));
    }
}
