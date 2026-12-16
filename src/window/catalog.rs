//! Reads the folders that layouts and mods come from: the app's home, the folders its links point into, and each
//! enabled plugin. Every one has a reader thread of its own and a time limit, since a plugin or a link's target can sit
//! in a cloud folder or on a mount that never answers (t-tmhqcmz2). One that does not answer keeps what it last showed and is not asked again until its read ends, so it
//! holds up neither the others nor a later refresh.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use super::layout_facts::{self, Catalog, LayoutFacts};
use crate::mods::{self, Adopted, Found, PluginRoot};

/// How long the start waits for the app's home. No window draws yet, and one without its mods is worse than a late one.
pub(super) const START_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 10 });
/// How long a refresh waits for a folder. A read that takes longer still counts: the next refresh shows it.
pub(super) const LIMIT: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 2 });

/// A place that is read on its own, since it can stop answering on its own.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    /// The app's home, without the links in its `mods/` and `layouts/`.
    Home,
    /// The home's links into this folder.
    Links(PathBuf),
    Plugin(PluginRoot),
}

impl Source {
    fn folders(&self) -> Vec<PathBuf> {
        match self {
            Source::Home => vec![mods::app_dir()],
            Source::Links(folder) => vec![folder.clone()],
            Source::Plugin(root) => [&root.mods, &root.layouts].into_iter().flatten().cloned().collect(),
        }
    }
}

/// The links in the home folder `dir`, by file name, with the folder each points into. Follows none of them.
fn links(dir: &Path) -> BTreeMap<String, PathBuf> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_symlink()));
    entries.filter_map(|e| Some((e.file_name().to_str()?.to_owned(), dir.join(std::fs::read_link(e.path()).ok()?).parent()?.to_owned()))).collect()
}

#[derive(Default)]
struct HomeLinks {
    mods: BTreeMap<String, PathBuf>,
    layouts: BTreeMap<String, PathBuf>,
}

impl HomeLinks {
    fn read() -> Self {
        Self { mods: links(&mods::mods_dir()), layouts: links(&super::file("layouts")) }
    }

    fn sources(&self) -> impl Iterator<Item = Source> {
        self.mods.values().chain(self.layouts.values()).cloned().collect::<BTreeSet<_>>().into_iter().map(Source::Links)
    }
}

/// What one source holds.
#[derive(Default)]
struct Part {
    layouts: BTreeMap<String, Option<Arc<LayoutFacts>>>,
    mods: BTreeMap<String, Found>,
    /// Ktrlr's own mods, with the home only.
    shipped: BTreeMap<String, Found>,
    /// Every name in its `mods/`, and whether it is a folder.
    folders: BTreeMap<String, bool>,
}

impl Part {
    fn read(source: &Source, previous: &BTreeMap<String, Found>) -> Part {
        let home = |into: Option<&PathBuf>| {
            let (links, mods_dir) = (HomeLinks::read(), mods::mods_dir());
            let takes_mod = |name: &str| links.mods.get(name) == into;
            Part {
                layouts: layout_facts::read_folder(&super::file("layouts"), "", |name| links.layouts.get(&format!("{name}.json")) == into),
                mods: mods::scan_dir(&mods_dir, "", takes_mod, previous),
                shipped: BTreeMap::new(),
                folders: mods::read_folders(&mods_dir, takes_mod),
            }
        };
        match source {
            Source::Home => {
                let mut part = home(None);
                part.mods.extend(mods::scan_frame(previous));
                Part { shipped: mods::scan_dir(&mods::shipped_mods_dir(), "", |_| true, previous), ..part }
            }
            Source::Links(folder) => home(Some(folder)),
            Source::Plugin(root) => Part {
                layouts: root.layouts.as_ref().map(|dir| layout_facts::read_folder(dir, &root.prefix(), mods::valid_name)).unwrap_or_default(),
                mods: root.mods.as_ref().map(|dir| mods::scan_dir(dir, &root.prefix(), |_| true, previous)).unwrap_or_default(),
                shipped: BTreeMap::new(),
                folders: root.mods.as_ref().map(|dir| mods::read_folders(dir, |_| true)).unwrap_or_default(),
            },
        }
    }
}

struct Reader {
    source: Source,
    running: bool,
    /// From its last read that ended, and when that read began.
    part: Option<(Instant, Arc<Part>)>,
}

static READERS: Mutex<Vec<Reader>> = Mutex::new(Vec::new());

fn readers() -> MutexGuard<'static, Vec<Reader>> {
    READERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Marks the reader idle when its thread ends, also by a panic.
struct Running(Source);

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(reader) = readers().iter_mut().find(|r| r.source == self.0) {
            reader.running = false;
        }
    }
}

/// Reads each of `sources` whose last read has ended, and waits for those until `limit`.
fn read_sources(sources: &[Source], previous: &Arc<BTreeMap<String, Found>>, limit: Duration) {
    let (working, ended) = mpsc::channel::<()>();
    let mut started = Vec::new();
    for source in sources {
        {
            let mut readers = readers();
            match readers.iter_mut().find(|r| r.source == *source) {
                Some(reader) if reader.running => continue,
                Some(reader) => reader.running = true,
                None => readers.push(Reader { source: source.clone(), running: true, part: None }),
            }
        }
        let (running, previous, working) = (Running(source.clone()), previous.clone(), working.clone());
        let thread = std::thread::Builder::new().name("catalog".into()).spawn(move || {
            let began = Instant::now();
            let part = Arc::new(Part::read(&running.0, &previous));
            if let Some(reader) = readers().iter_mut().find(|r| r.source == running.0) {
                reader.part = Some((began, part));
            }
            drop(running);
            drop(working);
        });
        match thread {
            Ok(_) => started.push(source),
            Err(e) => tracing::warn!("cannot read the layout and mod folders: {e}"),
        }
    }
    drop(working);
    // Ends early, when every thread has dropped its sender.
    let _ = ended.recv_timeout(limit);
    let readers = readers();
    for source in started {
        if readers.iter().any(|r| r.source == *source && r.running) {
            tracing::warn!(folders = ?source.folders(), limit_ms = limit.as_millis() as u64, "a layout and mod folder does not answer; its last known layouts and mods stay");
        }
    }
}

#[derive(Default)]
struct Adoption {
    running: bool,
    done: Adopted,
}

static ADOPTION: Mutex<Adoption> = Mutex::new(Adoption { running: false, done: Adopted { mods: Vec::new(), layouts: Vec::new() } });

fn adoption() -> MutexGuard<'static, Adoption> {
    ADOPTION.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `mods::adopt_plugin_links` for `roots`, leaving out links into `silent` folders. What a late run renamed comes with a later call.
fn adopt(roots: Vec<PluginRoot>, silent: Vec<PathBuf>, limit: Duration) -> Adopted {
    struct Ended;
    impl Drop for Ended {
        fn drop(&mut self) {
            adoption().running = false;
        }
    }
    let idle = !std::mem::replace(&mut adoption().running, true);
    if idle {
        let (working, ended) = mpsc::channel::<()>();
        let running = Ended;
        let thread = std::thread::Builder::new().name("adopt-links".into()).spawn(move || {
            let adopted = mods::adopt_plugin_links(&mods::app_dir(), &roots, &silent);
            let mut adoption = adoption();
            adoption.done.mods.extend(adopted.mods);
            adoption.done.layouts.extend(adopted.layouts);
            drop(adoption);
            drop(running);
            drop(working);
        });
        match thread {
            Ok(_) => drop(ended.recv_timeout(limit)),
            Err(e) => tracing::warn!("cannot look for links into plugins: {e}"),
        }
    }
    std::mem::take(&mut adoption().done)
}

/// Every layout and mod, as one picture.
#[derive(Default)]
pub(super) struct Snapshot {
    pub catalog: Catalog,
    pub mods: BTreeMap<String, Found>,
    pub assets: BTreeMap<String, PathBuf>,
    pub adopted: Adopted,
    /// When the read that gave each layout began: what the window wrote later is not in it.
    pub read_at: BTreeMap<String, Instant>,
    /// When the whole read began.
    pub began: Option<Instant>,
    /// A folder did not answer in time, so what it shows is from before, or nothing yet; or the links are still looked at.
    pub unanswered: bool,
}

/// Reads every source; blocking, for at most three times `limit`. `roots`: the enabled plugins' folders, None before
/// the daemon named them. `adopting`: first take over links into plugin folders (`mods::adopt_plugin_links`).
pub(super) fn read(roots: Option<Vec<PluginRoot>>, previous: BTreeMap<String, Found>, adopting: bool, limit: Duration) -> Snapshot {
    let began = Some(Instant::now());
    let previous = Arc::new(previous);
    let plugins = || roots.iter().flatten().cloned().map(Source::Plugin);
    let mut adopted = Adopted::default();
    if adopting {
        read_sources(&plugins().chain(HomeLinks::read().sources()).collect::<Vec<_>>(), &previous, limit);
        let silent: Vec<Source> = readers().iter().filter(|r| r.running).map(|r| r.source.clone()).collect();
        let live = roots.iter().flatten().filter(|root| !silent.contains(&Source::Plugin((*root).clone()))).cloned().collect();
        adopted = adopt(live, silent.iter().filter(|s| **s != Source::Home).flat_map(Source::folders).collect(), limit);
    }
    let links = HomeLinks::read();
    let sources: Vec<Source> = std::iter::once(Source::Home).chain(links.sources()).chain(plugins()).collect();
    read_sources(&sources, &previous, limit);
    let mut readers_now = readers();
    readers_now.retain(|r| r.running || sources.contains(&r.source));
    let parts: Vec<(Source, Option<(Instant, Arc<Part>)>)> = sources.iter().map(|source| (source.clone(), readers_now.iter().find(|r| r.source == *source).and_then(|r| r.part.clone()))).collect();
    let unanswered = sources.iter().any(|source| readers_now.iter().any(|r| r.source == *source && r.running));
    drop(readers_now);
    let unanswered = unanswered || adoption().running;
    Snapshot { adopted, unanswered, began, ..merge(roots.is_some(), &links, &parts) }
}

/// `parts`: the home first, then in the order that decides which plugin a bare asset name reads from.
fn merge(plugins_known: bool, links: &HomeLinks, parts: &[(Source, Option<(Instant, Arc<Part>)>)]) -> Snapshot {
    let plugins = || parts.iter().filter_map(|(source, part)| if let Source::Plugin(root) = source { Some((root, part.as_ref().map(|(_, part)| part))) } else { None });
    let own = || parts.iter().filter(|(source, _)| !matches!(source, Source::Plugin(_))).filter_map(|(_, part)| part.as_ref().map(|(_, part)| part));
    let mut folders: BTreeMap<String, bool> = own().flat_map(|part| part.folders.clone()).collect();
    let mut silent = BTreeSet::new();
    for source in parts.iter().filter(|(_, part)| part.is_none()).map(|(source, _)| source) {
        match source {
            Source::Home => _ = silent.insert(String::new()),
            Source::Plugin(root) => _ = silent.insert(root.plugin.clone()),
            Source::Links(folder) => {
                folders.extend(links.mods.iter().filter(|(_, into)| *into == folder).map(|(name, _)| (name.clone(), true)));
                silent.extend(links.layouts.iter().filter(|(_, into)| *into == folder).filter_map(|(file, _)| Some(file.strip_suffix(".json")?.to_owned())));
            }
        }
    }
    // A layout of a plugin's mods must not look broken before that plugin's folder is known.
    let missing = |name: &str| match name.split_once(':') {
        None => !folders.get(name).copied().unwrap_or_else(|| mods::ships(name)),
        Some((plugin, name)) => match plugins().find(|(root, _)| root.plugin == plugin) {
            Some((_, Some(part))) => part.folders.get(name) != Some(&true),
            Some((_, None)) => false,
            None => plugins_known,
        },
    };
    let read = || parts.iter().filter_map(|(_, part)| part.as_ref());
    let layouts = read().flat_map(|(_, part)| &part.layouts).map(|(name, facts)| {
        let gone = facts.iter().flat_map(|f| &f.mods).filter(|m| missing(m)).cloned().collect();
        (name.clone(), (facts.clone(), gone))
    });
    let mut found: BTreeMap<String, Found> = own().flat_map(|part| part.mods.clone()).collect();
    found = mods::with_shipped(found, own().flat_map(|part| part.shipped.clone()));
    found.extend(plugins().filter_map(|(_, part)| part).flat_map(|part| part.mods.clone()));
    Snapshot {
        catalog: Catalog { layouts: layouts.collect(), silent, plugins_known },
        mods: found,
        assets: mods::asset_folders(&folders, &mods::shipped_mods_dir(), plugins().filter_map(|(root, part)| Some((root, &part?.folders)))),
        adopted: Adopted::default(),
        read_at: read().flat_map(|(began, part)| part.layouts.keys().map(|name| (name.clone(), *began))).collect(),
        began: None,
        unanswered: false,
    }
}
