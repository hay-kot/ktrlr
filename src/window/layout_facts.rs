//! What the page kinds need from a layout file, parsed once per version of the file.
//!
//! `pages::kinds()` runs several times per frame (the sessions filter, the
//! history key, the page bar), and each call read and parsed every layout
//! twice: milliseconds a frame in a debug build, more with large layouts.
//! A worker reads the catalog. Draw and input paths only see its last complete
//! snapshot, even when a plugin folder is stalled.

use super::Node;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime};

#[derive(Debug, Default, PartialEq)]
pub(super) struct LayoutFacts {
    pub text: Arc<str>,
    /// The layout's `page` object; Null when it has none.
    pub page: Value,
    /// The mods the layout needs, frame mods left out, before checking which are installed.
    pub mods: Vec<String>,
    /// The layout has a pane area (a block whose content is `tab`), where a session's terminals show.
    pub pane_area: bool,
}

type Stamp = (SystemTime, u64);

/// Shared by the reader threads: each refresh has new ones.
static CACHE: Mutex<BTreeMap<PathBuf, (Stamp, Arc<LayoutFacts>)>> = Mutex::new(BTreeMap::new());

thread_local! {
    static PUBLISHED: RefCell<Catalog> = RefCell::new(Catalog::default());
    /// The layouts the app wrote. A read that began before the write ended has the older text.
    static OWN_WRITES: RefCell<BTreeMap<String, OwnWrite>> = const { RefCell::new(BTreeMap::new()) };
}

struct OwnWrite {
    pending: usize,
    ended: Instant,
}

#[derive(Default, PartialEq)]
pub(super) struct Catalog {
    /// Each layout's facts (None: unreadable) and the mods it needs that are not there.
    pub layouts: BTreeMap<String, (Option<Arc<LayoutFacts>>, Vec<String>)>,
    /// What has not answered yet: enabled plugins, the app's own layouts that are links, and "" for the home.
    pub silent: BTreeSet<String>,
    /// The daemon has named the plugin folders.
    pub plugins_known: bool,
}

impl Catalog {
    /// Makes it what the window draws from; true when it differs from the one before. `read_at`: when the read of each
    /// layout began, `began` when the whole read did.
    pub(super) fn publish(mut self, read_at: &BTreeMap<String, Instant>, began: Instant) -> bool {
        PUBLISHED.with_borrow_mut(|published| {
            OWN_WRITES.with_borrow_mut(|writes| {
                writes.retain(|name, write| {
                    let newer = write.pending > 0 || *read_at.get(name).unwrap_or(&began) < write.ended;
                    if newer && let Some(own) = published.layouts.get(name) {
                        self.layouts.insert(name.clone(), own.clone());
                    }
                    newer
                });
            });
            let changed = *published != self;
            *published = self;
            changed
        })
    }
}

fn learn(name: &str, facts: Arc<LayoutFacts>) {
    PUBLISHED.with_borrow_mut(|catalog| {
        // Which mods the new text misses is for the next refresh to say.
        let gone = catalog.layouts.get(name).map(|(_, gone)| gone.iter().filter(|m| facts.mods.contains(m)).cloned().collect()).unwrap_or_default();
        catalog.layouts.insert(name.to_owned(), (Some(facts), gone));
    });
}

/// Whether the layout `name` has a file, readable or not.
pub(super) fn listed(name: &str) -> bool {
    PUBLISHED.with_borrow(|catalog| catalog.layouts.contains_key(name))
}

/// The app is about to write `text` as the layout `name`.
pub(super) fn writing(name: &str, text: &str) {
    learn(name, Arc::new(facts_of(text)));
    OWN_WRITES.with_borrow_mut(|writes| writes.entry(name.to_owned()).or_insert_with(|| OwnWrite { pending: 0, ended: Instant::now() }).pending += 1);
}

/// A write of `name` ended. When it was not `saved`, the file holds something else: the next refresh reads it.
pub(super) fn write_ended(name: &str, saved: bool) {
    OWN_WRITES.with_borrow_mut(|writes| {
        let Some(write) = writes.get_mut(name) else { return };
        write.pending = write.pending.saturating_sub(1);
        write.ended = Instant::now();
        if !saved && write.pending == 0 {
            writes.remove(name);
        }
    });
}

/// `facts` are what the file of the layout `name` holds now, newer than any read that runs.
pub(super) fn learned(name: &str, facts: Arc<LayoutFacts>) {
    learn(name, facts);
    OWN_WRITES.with_borrow_mut(|writes| writes.entry(name.to_owned()).or_insert_with(|| OwnWrite { pending: 0, ended: Instant::now() }).ended = Instant::now());
}

/// The layouts in `dir` whose name `takes` accepts, each name with `prefix` in front.
pub(super) fn read_folder(dir: &Path, prefix: &str, takes: impl Fn(&str) -> bool) -> BTreeMap<String, Option<Arc<LayoutFacts>>> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let names = files.filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").map(str::to_owned)).filter(|name| takes(name));
    names.map(|name| (format!("{prefix}{name}"), facts_at(&dir.join(format!("{name}.json"))))).collect()
}

pub(super) fn names() -> Vec<String> {
    PUBLISHED.with_borrow(|catalog| catalog.layouts.iter().filter(|(_, (_, gone))| gone.is_empty()).map(|(name, _)| name.clone()).collect())
}

pub(super) fn missing_mods(name: &str) -> Vec<String> {
    PUBLISHED.with_borrow(|catalog| catalog.layouts.get(name).map(|(_, gone)| gone.clone()).unwrap_or_default())
}

pub(super) fn layout_facts(name: &str) -> Option<Arc<LayoutFacts>> {
    PUBLISHED.with_borrow(|catalog| catalog.layouts.get(name)?.0.clone())
}

/// Whether the layout `name` was deleted, or its plugin is off. Not while the folder it comes from is unknown or has yet to answer.
pub(super) fn layout_gone(name: &str) -> bool {
    PUBLISHED.with_borrow(|catalog| {
        let waits = match name.split_once(':') {
            Some((plugin, _)) => !catalog.plugins_known || catalog.silent.contains(plugin),
            None => catalog.silent.contains(name) || catalog.silent.contains(""),
        };
        !catalog.layouts.contains_key(name) && !waits
    })
}

fn cache() -> MutexGuard<'static, BTreeMap<PathBuf, (Stamp, Arc<LayoutFacts>)>> {
    CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn facts_at(path: &Path) -> Option<Arc<LayoutFacts>> {
    let meta = std::fs::metadata(path).ok()?;
    let stamp = (meta.modified().ok()?, meta.len());
    if let Some((_, facts)) = cache().get(path).filter(|(s, _)| *s == stamp) {
        return Some(facts.clone());
    }
    let text = std::fs::read_to_string(path).ok()?;
    let facts = Arc::new(facts_of(&text));
    cache().insert(path.to_owned(), (stamp, facts.clone()));
    Some(facts)
}

pub(super) fn facts_of(text: &str) -> LayoutFacts {
    LayoutFacts { text: text.into(), ..parse(text) }
}

fn parse(text: &str) -> LayoutFacts {
    let Ok(mut layout) = serde_json::from_str::<Value>(text) else { return LayoutFacts::default() };
    crate::renames::migrate_layout_in_memory(&mut layout);
    LayoutFacts { page: layout["page"].clone(), mods: needed_mods(text, &layout), pane_area: has_pane_area(&layout), ..Default::default() }
}

fn has_pane_area(v: &Value) -> bool {
    match v {
        Value::Object(o) => o.get("content").is_some_and(|c| c.get("panes").is_some()) || o.values().any(has_pane_area),
        Value::Array(a) => a.iter().any(has_pane_area),
        _ => false,
    }
}

fn needed_mods(text: &str, layout: &Value) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(o) => o.iter().for_each(|(k, v)| match v {
                Value::String(s) if k == "mod" => out.push(s.clone()),
                _ => walk(v, out),
            }),
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut used = Vec::new();
    if layout["options"].as_object().is_some_and(|options| options.values().any(|option| matches!(option["kind"].as_str(), Some("switch" | "choice")) && option.get("set").is_some())) {
        // Let the layout reader report an invalid set before checking its mods.
        let Ok(parsed) = serde_json::from_str::<Node>(text) else { return vec![] };
        if parsed.has_option_sets() {
            used.extend(parsed.required_option_mods().map(str::to_owned));
        } else {
            walk(layout, &mut used);
        }
    } else {
        walk(layout, &mut used);
    }
    used.retain(|m| !m.starts_with("frame-"));
    used.sort();
    used.dedup();
    used
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_is_parsed_again_only_after_it_changes() {
        let dir = std::env::temp_dir().join(format!("ktrlr-layout-facts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mine.json");
        std::fs::write(&path, r#"{ "id": "root", "page": { "title": "Mine" }, "mod": "a" }"#).unwrap();
        let first = facts_at(&path).unwrap();
        assert_eq!((first.page["title"].as_str(), first.mods.as_slice()), (Some("Mine"), ["a".to_owned()].as_slice()));
        assert!(Arc::ptr_eq(&first, &facts_at(&path).unwrap()), "an unchanged file is not read again");

        std::fs::write(&path, r#"{ "id": "root", "page": { "title": "Renamed" }, "mod": "frame-x" }"#).unwrap();
        let second = facts_at(&path).unwrap();
        assert_eq!((second.page["title"].as_str(), second.mods.len()), (Some("Renamed"), 0), "a write is seen at once");

        std::fs::remove_file(&path).unwrap();
        assert!(facts_at(&path).is_none());
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn a_read_from_before_a_write_does_not_bring_the_old_layout_back() {
        let shown = || layout_facts("mine").unwrap().text.to_string();
        let read = |text: &str, began: Instant| {
            let layouts = BTreeMap::from([("mine".to_owned(), (Some(Arc::new(facts_of(text))), Vec::new()))]);
            Catalog { layouts, ..Default::default() }.publish(&BTreeMap::from([("mine".to_owned(), began)]), began);
        };
        let before = Instant::now();
        read("old", before);
        writing("mine", "new");
        read("old", Instant::now());
        assert_eq!(shown(), "new", "the write has not ended");
        write_ended("mine", true);
        read("old", before);
        assert_eq!(shown(), "new", "the read began before the write ended");
        read("theirs", Instant::now());
        assert_eq!(shown(), "theirs");
        writing("mine", "lost");
        write_ended("mine", false);
        read("theirs", before);
        assert_eq!(shown(), "theirs", "a write that failed changed nothing");
    }

    #[test]
    fn a_folder_gives_its_json_files_with_a_usable_name() {
        let dir = std::env::temp_dir().join(format!("ktrlr-layout-folder-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["board.json", "bad name.json", "notes.md"] {
            std::fs::write(dir.join(name), "{}").unwrap();
        }
        assert_eq!(read_folder(&dir, "lab:", crate::mods::valid_name).into_keys().collect::<Vec<_>>(), ["lab:board"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_layout_has_a_pane_area_when_a_block_shows_the_active_tab() {
        let chats = parse(
            r#"{ "id": "root", "type": "row", "children": [
            { "id": "side", "type": "block", "content": { "view": "chats" } },
            { "id": "main", "type": "block", "content": { "panes": "active", "pane": {} } } ] }"#,
        );
        assert!(chats.pane_area);
        let old = parse(r#"{ "id": "root", "type": "row", "children": [{ "id": "main", "type": "block", "content": { "tab": "active" } }] }"#);
        assert!(old.pane_area, "a plugin layout with the old word is seen like a new one");
        let tasks = parse(r#"{ "id": "root", "type": "block", "content": { "view": "tasks" }, "props": { "tab": "x" } }"#);
        assert!(!tasks.pane_area, "a tab key outside a block's content is not a pane area");
    }
}
