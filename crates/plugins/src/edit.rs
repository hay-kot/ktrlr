//! Edits of `ktrlr-plugins.yaml` that ops make. People write the index by hand too, so an edit keeps their comments, order and
//! layout: an entry is added as lines after the last one and removed as its own lines. Only a `plugins` list written in flow style
//! (`plugins: [...]`) is written again whole, which drops its comments.

use serde_yaml::{Mapping, Value as Yaml};

/// Where a new entry's plugin is: a folder in the collection or a path outside it, written as given (`~` stays).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Folder(String),
    Path(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEntry {
    pub name: String,
    pub title: Option<String>,
    pub place: Place,
    pub description: String,
}

impl NewEntry {
    fn to_yaml(&self) -> Yaml {
        let mut entry = Mapping::new();
        entry.insert("name".into(), self.name.clone().into());
        if let Some(title) = &self.title {
            entry.insert("title".into(), title.clone().into());
        }
        match &self.place {
            Place::Folder(folder) => entry.insert("folder".into(), folder.clone().into()),
            Place::Path(path) => entry.insert("path".into(), path.clone().into()),
        };
        entry.insert("description".into(), self.description.clone().into());
        Yaml::Mapping(entry)
    }

    /// The entry as block lines under `indent`. Values are JSON strings, which YAML reads as double-quoted scalars.
    fn lines(&self, indent: &str) -> String {
        let quote = |text: &str| serde_json::to_string(text).expect("a string is JSON");
        let (key, value) = match &self.place {
            Place::Folder(folder) => ("folder", folder),
            Place::Path(path) => ("path", path),
        };
        let title = self.title.as_ref().map(|title| format!("{indent}  title: {}\n", quote(title))).unwrap_or_default();
        format!("{indent}- name: {}\n{title}{indent}  {key}: {}\n{indent}  description: {}\n", quote(&self.name), quote(value), quote(&self.description))
    }
}

/// The lines of the top-level `plugins:` block, when it is written in block style: the index of the `plugins:` line and the end of
/// the block (exclusive). `None` when the list is missing, empty or written in flow style.
fn block(lines: &[&str]) -> Option<(usize, usize)> {
    let start = lines.iter().position(|line| line.trim_end() == "plugins:" || (line.starts_with("plugins:") && line["plugins:".len()..].trim_start().starts_with('#')))?;
    let end = lines[start + 1..]
        .iter()
        .position(|line| {
            let trimmed = line.trim_start();
            line.len() == trimmed.len() && !trimmed.is_empty() && !trimmed.starts_with('#') && !trimmed.starts_with('-')
        })
        .map_or(lines.len(), |at| start + 1 + at);
    Some((start, end))
}

/// The indent of the list's items, from its first item.
fn item_indent(lines: &[&str]) -> Option<String> {
    lines.iter().find(|line| line.trim_start().starts_with("- ") || line.trim() == "-").map(|line| line[..line.len() - line.trim_start().len()].to_owned())
}

fn reparse(text: &str) -> Result<Mapping, String> {
    match serde_yaml::from_str::<Yaml>(text).map_err(|e| format!("not valid YAML: {e}"))? {
        Yaml::Mapping(top) => Ok(top),
        _ => Err("must be a YAML mapping".into()),
    }
}

fn rewrite(text: &str, change: impl FnOnce(&mut Vec<Yaml>) -> Result<(), String>) -> Result<String, String> {
    let mut top = reparse(text)?;
    let mut list = match top.get("plugins") {
        None | Some(Yaml::Null) => Vec::new(),
        Some(Yaml::Sequence(list)) => list.clone(),
        Some(_) => return Err("plugins must be a list".into()),
    };
    change(&mut list)?;
    top.insert("plugins".into(), Yaml::Sequence(list));
    serde_yaml::to_string(&top).map_err(|e| e.to_string())
}

/// The index with `entry` added as the last plugin.
pub fn append_entry(text: &str, entry: &NewEntry) -> Result<String, String> {
    reparse(text)?;
    let lines: Vec<&str> = text.lines().collect();
    let Some((start, end)) = block(&lines) else {
        return rewrite(text, |list| {
            list.push(entry.to_yaml());
            Ok(())
        });
    };
    let body = &lines[start + 1..end];
    let indent = item_indent(body).unwrap_or_else(|| "  ".to_owned());
    // After the last line of an item: a comment at column 0 after the list reads as the next part's.
    let in_item = |line: &&str| !line.trim().is_empty() && (line.starts_with([' ', '\t', '-']));
    let last = body.iter().rposition(in_item).map_or(start + 1, |at| start + 1 + at + 1);
    let mut out: Vec<String> = lines[..last].iter().map(|line| (*line).to_owned()).collect();
    out.push(entry.lines(&indent).trim_end_matches('\n').to_owned());
    out.extend(lines[last..].iter().map(|line| (*line).to_owned()));
    let mut written = out.join("\n");
    written.push('\n');
    Ok(written)
}

/// The index without the plugin `name`. `Err` when no entry has that name.
pub fn remove_entry(text: &str, name: &str) -> Result<String, String> {
    reparse(text)?;
    let missing = || format!("the index has no entry {name:?}");
    let lines: Vec<&str> = text.lines().collect();
    let Some((start, end)) = block(&lines) else {
        return rewrite(text, |list| {
            let before = list.len();
            list.retain(|item| item.get("name").and_then(Yaml::as_str) != Some(name));
            if list.len() == before { Err(missing()) } else { Ok(()) }
        });
    };
    let body = &lines[start + 1..end];
    let indent = item_indent(body).ok_or_else(missing)?;
    let starts: Vec<usize> = body.iter().enumerate().filter(|(_, line)| line.starts_with(&format!("{indent}-")) && line[indent.len()..].starts_with('-')).map(|(at, _)| at).collect();
    for (n, &from) in starts.iter().enumerate() {
        let to = starts.get(n + 1).copied().unwrap_or(body.len());
        let item = body[from..to].iter().map(|line| line.strip_prefix(indent.as_str()).unwrap_or(line)).collect::<Vec<_>>().join("\n");
        let named = serde_yaml::from_str::<Yaml>(&item).ok().and_then(|parsed| parsed.as_sequence()?.first()?.get("name")?.as_str().map(str::to_owned));
        if named.as_deref() == Some(name) {
            // The blank and comment lines that end the item belong to what follows it.
            let kept_tail = body[from..to].iter().rev().take_while(|line| line.trim().is_empty() || line.trim_start().starts_with('#')).count();
            let mut out: Vec<&str> = lines[..start + 1 + from].to_vec();
            out.extend(&lines[start + 1 + to - kept_tail..]);
            let mut written = out.join("\n");
            written.push('\n');
            return Ok(written);
        }
    }
    Err(missing())
}

/// The index with the `title` of plugin `name` set, or removed when `title` is empty. A block entry keeps its comments and layout; an
/// entry in flow style (`- { name: x, ... }`) is written again with the whole list. `Err` when no entry has that name.
pub fn set_title(text: &str, name: &str, title: &str) -> Result<String, String> {
    let title = title.trim();
    reparse(text)?;
    let missing = || format!("the index has no entry {name:?}");
    let lines: Vec<&str> = text.lines().collect();
    let flow = |list: &mut Vec<Yaml>| {
        let entry = list.iter_mut().find(|item| item.get("name").and_then(Yaml::as_str) == Some(name)).ok_or_else(missing)?;
        let map = entry.as_mapping_mut().ok_or_else(missing)?;
        if title.is_empty() {
            map.remove("title")
        } else {
            map.insert("title".into(), title.to_owned().into())
        };
        Ok(())
    };
    let Some((start, end)) = block(&lines) else { return rewrite(text, flow) };
    let body = &lines[start + 1..end];
    let indent = item_indent(body).ok_or_else(missing)?;
    let dash = format!("{indent}-");
    let starts: Vec<usize> = body.iter().enumerate().filter(|(_, line)| line.starts_with(&dash)).map(|(at, _)| at).collect();
    for (n, &from) in starts.iter().enumerate() {
        let to = starts.get(n + 1).copied().unwrap_or(body.len());
        let item = body[from..to].iter().map(|line| line.strip_prefix(indent.as_str()).unwrap_or(line)).collect::<Vec<_>>().join("\n");
        let named = serde_yaml::from_str::<Yaml>(&item).ok().and_then(|parsed| parsed.as_sequence()?.first()?.get("name")?.as_str().map(str::to_owned));
        if named.as_deref() != Some(name) {
            continue;
        }
        let first = body[from][indent.len() + 1..].trim_start();
        if first.starts_with('{') {
            return rewrite(text, flow);
        }
        let key_column = body[from].len() - first.len();
        let pad = " ".repeat(key_column);
        let key_of = |at: usize| -> Option<&str> {
            let line = if at == from { first } else { body[at].strip_prefix(pad.as_str())? };
            let key = line.split_once(':')?.0;
            (!key.is_empty() && !key.starts_with([' ', '#', '-'])).then_some(key)
        };
        let quoted = serde_json::to_string(title).expect("a string is JSON");
        let at_key = |wanted: &str| (from..to).find(|&at| key_of(at) == Some(wanted));
        let mut out: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
        let abs = |at: usize| start + 1 + at;
        match (at_key("title"), title.is_empty()) {
            (Some(at), false) => out[abs(at)] = if at == from { format!("{indent}- title: {quoted}") } else { format!("{pad}title: {quoted}") },
            (Some(at), true) => {
                if at == from {
                    return rewrite(text, flow);
                }
                let after = (at + 1..to).find(|&next| key_of(next).is_some() || !body[next].starts_with(&format!("{pad} "))).unwrap_or(to);
                out.drain(abs(at)..abs(after));
            }
            (None, true) => return Ok(text.to_owned()),
            (None, false) => {
                let name_at = at_key("name").ok_or_else(missing)?;
                let after = (name_at + 1..to).find(|&next| key_of(next).is_some() || !body[next].starts_with(&format!("{pad} "))).unwrap_or(to);
                out.insert(abs(after), format!("{pad}title: {quoted}"));
            }
        }
        let mut written = out.join("\n");
        written.push('\n');
        return Ok(written);
    }
    Err(missing())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::index::{Location, Parsed, TEST_HOME, parse};

    const HAND_WRITTEN: &str = "# my plugins\nschema: 1\nname: personal\ndefault: scratch\nplugins:\n  # loose pieces\n  - { name: scratch, folder: scratch, description: Loose. }\n  - name: lab\n    folder: lab   # the lab\n    description: Lab things.\n\n# the end\n";

    fn names(text: &str) -> Vec<String> {
        parse(text, Path::new(TEST_HOME))
            .unwrap()
            .entries
            .iter()
            .map(|entry| match entry {
                Parsed::Good(entry) => entry.name.clone(),
                Parsed::Bad(bad) => format!("bad:{}", bad.label),
            })
            .collect()
    }

    fn gtm() -> NewEntry {
        NewEntry { name: "recipinned-gtm".into(), title: None, place: Place::Path("~/code/repos/recipinned/workspaces/gtm".into()), description: "Recipinned GTM: \"go\"".into() }
    }

    #[test]
    fn an_added_entry_keeps_the_comments_and_layout_of_a_hand_written_index() {
        let written = append_entry(HAND_WRITTEN, &gtm()).unwrap();
        assert_eq!(names(&written), ["scratch", "lab", "recipinned-gtm"]);
        assert!(
            written.starts_with("# my plugins\nschema: 1\n") && written.contains("  # loose pieces\n") && written.contains("folder: lab   # the lab\n") && written.ends_with("\n# the end\n"),
            "{written}"
        );
        let index = parse(&written, Path::new(TEST_HOME)).unwrap();
        let Parsed::Good(entry) = &index.entries[2] else { panic!() };
        assert_eq!((entry.location.clone(), entry.description.as_str()), (Location::Path(Path::new(TEST_HOME).join("code/repos/recipinned/workspaces/gtm")), "Recipinned GTM: \"go\""));
    }

    #[test]
    fn an_entry_is_added_to_lists_at_column_zero_empty_and_in_flow_style() {
        let column_zero = "schema: 1\nname: c\nplugins:\n- name: a\n  folder: a\n  description: A.\nother: 1\n";
        let written = append_entry(column_zero, &gtm()).unwrap();
        assert_eq!(names(&written), ["a", "recipinned-gtm"]);
        assert!(written.ends_with("other: 1\n"), "{written}");
        for empty in ["schema: 1\nname: c\n", "schema: 1\nname: c\nplugins:\n", "schema: 1\nname: c\nplugins: []\n", "schema: 1\nname: c\nplugins: [{name: a, folder: a, description: A.}]\n"] {
            let written = append_entry(empty, &gtm()).unwrap();
            assert_eq!(names(&written).last().map(String::as_str), Some("recipinned-gtm"), "{empty} -> {written}");
        }
        assert!(append_entry("schema: [1\n", &gtm()).is_err());
    }

    fn title_of(text: &str, name: &str) -> Option<String> {
        match parse(text, Path::new(TEST_HOME)).unwrap().entries.iter().find_map(|entry| match entry {
            Parsed::Good(entry) if entry.name == name => Some(entry.title.clone()),
            _ => None,
        }) {
            Some(title) => title,
            None => panic!("no entry {name}"),
        }
    }

    #[test]
    fn a_title_is_set_changed_and_removed_in_place() {
        let titled = set_title(HAND_WRITTEN, "lab", "Home Lab").unwrap();
        assert_eq!(title_of(&titled, "lab").as_deref(), Some("Home Lab"));
        assert!(titled.contains("  - name: lab\n    title: \"Home Lab\"\n    folder: lab   # the lab\n") && titled.contains("  # loose pieces\n") && titled.ends_with("\n# the end\n"), "{titled}");
        let changed = set_title(&titled, "lab", "Lab").unwrap();
        assert_eq!(title_of(&changed, "lab").as_deref(), Some("Lab"));
        assert_eq!(set_title(&changed, "lab", "  ").unwrap(), HAND_WRITTEN);
        assert_eq!(set_title(HAND_WRITTEN, "lab", "").unwrap(), HAND_WRITTEN, "no title to remove");
        assert!(set_title(HAND_WRITTEN, "nope", "x").unwrap_err().contains("no entry"));
    }

    #[test]
    fn a_title_is_set_on_flow_entries_and_first_line_keys() {
        let titled = set_title(HAND_WRITTEN, "scratch", "Loose").unwrap();
        assert_eq!((title_of(&titled, "scratch").as_deref(), title_of(&titled, "lab")), (Some("Loose"), None));
        assert_eq!(title_of(&set_title(&titled, "scratch", "").unwrap(), "scratch"), None);
        let flow = "schema: 1\nname: c\nplugins: [{name: a, folder: a, description: A.}]\n";
        assert_eq!(title_of(&set_title(flow, "a", "Aye").unwrap(), "a").as_deref(), Some("Aye"));
        let first = "schema: 1\nname: c\nplugins:\n  - title: Old\n    name: a\n    folder: a\n    description: A.\n  - name: b\n    folder: b\n    description: B.\n";
        let moved = set_title(first, "a", "New").unwrap();
        assert_eq!((title_of(&moved, "a").as_deref(), title_of(&moved, "b")), (Some("New"), None), "{moved}");
        let cleared = set_title(first, "a", "").unwrap();
        assert_eq!(title_of(&cleared, "a"), None, "{cleared}");
        assert!(title_of(&cleared, "b").is_none());
    }

    #[test]
    fn a_new_entry_can_carry_a_title() {
        let titled = NewEntry { title: Some("GTM \"go\"".into()), ..gtm() };
        let written = append_entry(HAND_WRITTEN, &titled).unwrap();
        assert_eq!(title_of(&written, "recipinned-gtm").as_deref(), Some("GTM \"go\""));
        let flow = append_entry("schema: 1\nname: c\nplugins: []\n", &titled).unwrap();
        assert_eq!(title_of(&flow, "recipinned-gtm").as_deref(), Some("GTM \"go\""));
    }

    #[test]
    fn a_removed_entry_takes_only_its_own_lines() {
        let both = append_entry(HAND_WRITTEN, &gtm()).unwrap();
        let back = remove_entry(&both, "recipinned-gtm").unwrap();
        assert_eq!(back, HAND_WRITTEN);
        let without_lab = remove_entry(HAND_WRITTEN, "lab").unwrap();
        assert_eq!(names(&without_lab), ["scratch"]);
        assert!(without_lab.ends_with("  - { name: scratch, folder: scratch, description: Loose. }\n\n# the end\n"), "{without_lab}");
        let without_scratch = remove_entry(HAND_WRITTEN, "scratch").unwrap();
        assert!(without_scratch.contains("  # loose pieces\n  - name: lab\n"), "a comment before an item stays: {without_scratch}");
        assert!(remove_entry(HAND_WRITTEN, "nope").unwrap_err().contains("no entry"));
        let flow = "schema: 1\nname: c\nplugins: [{name: a, folder: a, description: A.}, {name: b, folder: b, description: B.}]\n";
        assert_eq!(names(&remove_entry(flow, "a").unwrap()), ["b"]);
    }
}
