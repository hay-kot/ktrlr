//! What the page kinds need from a layout file, parsed once per version of the file.
//!
//! `pages::kinds()` runs several times per frame (the sessions filter, the
//! history key, the page bar), and each call read and parsed every layout
//! twice: milliseconds a frame in a debug build, more with large layouts.
//! The cache is keyed by the file's modification time and size, so any write
//! (the window's own, a mod's, an editor's) is seen on the next call without
//! anyone having to invalidate it.

use super::{Node, layout_path};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

#[derive(Debug, Default, PartialEq)]
pub(super) struct LayoutFacts {
    /// The layout's `page` object; Null when it has none.
    pub page: Value,
    /// The mods the layout needs, frame mods left out, before checking which are installed.
    pub mods: Vec<String>,
    /// The layout has a pane area (a block whose content is `tab`), where a session's terminals show.
    pub pane_area: bool,
}

type Stamp = (SystemTime, u64);

thread_local! {
    static CACHE: RefCell<HashMap<PathBuf, (Stamp, Rc<LayoutFacts>)>> = RefCell::new(HashMap::new());
}

/// The facts of layouts/<name>.json as it is on disk now; None when it can't be read.
pub(super) fn layout_facts(name: &str) -> Option<Rc<LayoutFacts>> {
    facts_at(&layout_path(name))
}

fn facts_at(path: &Path) -> Option<Rc<LayoutFacts>> {
    let meta = std::fs::metadata(path).ok()?;
    let stamp = (meta.modified().ok()?, meta.len());
    if let Some(facts) = CACHE.with_borrow(|c| {
        c.get(path)
            .filter(|(s, _)| *s == stamp)
            .map(|(_, f)| f.clone())
    }) {
        return Some(facts);
    }
    let text = std::fs::read_to_string(path).ok()?;
    let facts = Rc::new(parse(&text));
    CACHE.with_borrow_mut(|c| c.insert(path.to_owned(), (stamp, facts.clone())));
    Some(facts)
}

fn parse(text: &str) -> LayoutFacts {
    let Ok(layout) = serde_json::from_str::<Value>(text) else {
        return LayoutFacts::default();
    };
    LayoutFacts {
        page: layout["page"].clone(),
        mods: needed_mods(text, &layout),
        pane_area: has_pane_area(&layout),
    }
}

fn has_pane_area(v: &Value) -> bool {
    match v {
        Value::Object(o) => {
            o.get("content").is_some_and(|c| c.get("tab").is_some())
                || o.values().any(has_pane_area)
        }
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
    if layout["options"].as_object().is_some_and(|options| {
        options.values().any(|option| {
            matches!(option["kind"].as_str(), Some("switch" | "choice"))
                && option.get("set").is_some()
        })
    }) {
        // Let the layout reader report an invalid set before checking its mods.
        let Ok(parsed) = serde_json::from_str::<Node>(text) else {
            return vec![];
        };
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
        std::fs::write(
            &path,
            r#"{ "id": "root", "page": { "title": "Mine" }, "mod": "a" }"#,
        )
        .unwrap();
        let first = facts_at(&path).unwrap();
        assert_eq!(
            (first.page["title"].as_str(), first.mods.as_slice()),
            (Some("Mine"), ["a".to_owned()].as_slice())
        );
        assert!(
            Rc::ptr_eq(&first, &facts_at(&path).unwrap()),
            "an unchanged file is not read again"
        );

        std::fs::write(
            &path,
            r#"{ "id": "root", "page": { "title": "Renamed" }, "mod": "frame-x" }"#,
        )
        .unwrap();
        let second = facts_at(&path).unwrap();
        assert_eq!(
            (second.page["title"].as_str(), second.mods.len()),
            (Some("Renamed"), 0),
            "a write is seen at once"
        );

        std::fs::remove_file(&path).unwrap();
        assert!(facts_at(&path).is_none());
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn a_layout_has_a_pane_area_when_a_block_shows_the_active_tab() {
        let chats = parse(
            r#"{ "id": "root", "type": "row", "children": [
            { "id": "side", "type": "block", "content": { "view": "chats" } },
            { "id": "main", "type": "block", "content": { "tab": "active", "pane": {} } } ] }"#,
        );
        assert!(chats.pane_area);
        let tasks = parse(
            r#"{ "id": "root", "type": "block", "content": { "view": "tasks" }, "props": { "tab": "x" } }"#,
        );
        assert!(
            !tasks.pane_area,
            "a tab key outside a block's content is not a pane area"
        );
    }
}
