//! The Drive row menu as data: what each target offers, which items are faded and why, and the text
//! Copy path gives. The view draws it and runs what a pick names; nothing here touches the window.

use super::data::{Entry, Kind};
use crate::ui::MenuEntry;

/// What a menu is about: the project's root (the Files heading), a folder or a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Root,
    Folder(String),
    Document(String),
}

impl Target {
    pub fn of(entry: &Entry) -> Target {
        if entry.kind == Kind::Dir { Target::Folder(entry.path.clone()) } else { Target::Document(entry.path.clone()) }
    }

    /// Relative to the project; empty for the root.
    pub fn path(&self) -> &str {
        match self {
            Target::Root => "",
            Target::Folder(path) | Target::Document(path) => path,
        }
    }
}

/// What the menu needs to know about the target's project.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    pub machine: String,
    /// The project is on the computer the person sits at.
    pub local: bool,
    /// The project folder's absolute path on its own machine; an older daemon sends none.
    pub root: Option<String>,
    /// Why the project's machine takes no writes now.
    pub offline: Option<String>,
    /// The folder has something listed in it.
    pub has_children: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    NewFolder,
    Rename,
    Reveal,
    CopyPath,
    Delete,
}

impl Action {
    fn id(self) -> &'static str {
        match self {
            Action::NewFolder => "new-folder",
            Action::Rename => "rename",
            Action::Reveal => "reveal",
            Action::CopyPath => "copy-path",
            Action::Delete => "delete",
        }
    }
}

pub fn parse(id: &str) -> Option<Action> {
    [Action::NewFolder, Action::Rename, Action::Reveal, Action::CopyPath, Action::Delete].into_iter().find(|a| a.id() == id)
}

pub const NO_ROOT: &str = "This machine's daemon is too old to give the path";
const NOT_EMPTY: &str = "Only an empty folder can be deleted";

/// "Show in Finder" on a Mac, the folder elsewhere: no other system selects a file.
pub fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Show in folder" }
}

/// The menu for `target`, in Hive's order. An item that can never apply to the target is not listed; one
/// that cannot apply now stays, faded, and its tooltip says why.
pub fn entries(target: &Target, facts: &Facts) -> Vec<MenuEntry> {
    let write = |action: Action, label: &str, blocked: Option<&str>| match facts.offline.as_deref().or(blocked) {
        Some(why) => MenuEntry::disabled(label.to_owned(), None, why.to_owned()),
        None => MenuEntry::item(action.id(), label.to_owned(), None, false),
    };
    let mut out = Vec::new();
    if !matches!(target, Target::Document(_)) {
        out.push(write(Action::NewFolder, "New folder here\u{2026}", None));
    }
    if *target != Target::Root {
        out.push(match write(Action::Rename, "Rename", None) {
            item @ MenuEntry::Item { .. } => item.hint("F2"),
            other => other,
        });
    }
    if !out.is_empty() {
        out.push(MenuEntry::Separator);
    }
    let reveal_blocked = if !facts.local { Some(format!("On {}", facts.machine)) } else { facts.root.is_none().then(|| NO_ROOT.to_owned()) };
    out.push(match reveal_blocked {
        Some(why) => MenuEntry::disabled(reveal_label(), None, why),
        None => MenuEntry::item(Action::Reveal.id(), reveal_label(), None, false),
    });
    out.push(match facts.root {
        Some(_) => MenuEntry::item(Action::CopyPath.id(), "Copy path", None, false),
        None => MenuEntry::disabled("Copy path", None, NO_ROOT),
    });
    match target {
        Target::Root => {}
        Target::Folder(_) => {
            out.push(MenuEntry::Separator);
            out.push(write(Action::Delete, "Delete folder", facts.has_children.then_some(NOT_EMPTY)));
        }
        Target::Document(_) => {
            out.push(MenuEntry::Separator);
            out.push(write(Action::Delete, "Delete", None));
        }
    }
    out
}

/// What Copy path puts on the clipboard: the absolute path on the project's machine, with the machine in
/// front when that is another one, so the text never reads as a path of this computer.
pub fn copy_path_text(facts: &Facts, rel: &str) -> Option<String> {
    let abs = join(facts.root.as_deref()?, rel);
    Some(if facts.local { abs } else { format!("{}:{abs}", facts.machine) })
}

/// `rel` under `root`, with the separator `root` was written with: a Windows daemon sends `C:\...`.
pub fn join(root: &str, rel: &str) -> String {
    if rel.is_empty() {
        return root.to_owned();
    }
    let windows = root.contains('\\') && !root.contains('/');
    let sep = if windows { '\\' } else { '/' };
    let rel = if windows { rel.replace('/', "\\") } else { rel.to_owned() };
    format!("{}{sep}{rel}", root.trim_end_matches(sep))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts { machine: "local".into(), local: true, root: Some("/srv/drive/hay-kot/ktrlr".into()), offline: None, has_children: false }
    }

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match e {
                MenuEntry::Item { label, .. } => label.to_string(),
                MenuEntry::Disabled { label, why, .. } => format!("{label} (faded: {why})"),
                MenuEntry::Separator => "-".into(),
                MenuEntry::Label(l) => l.to_string(),
            })
            .collect()
    }

    fn reveal() -> String {
        reveal_label().to_owned()
    }

    #[test]
    fn the_root_offers_a_new_folder_reveal_and_copy_path_and_nothing_to_rename_or_delete() {
        assert_eq!(labels(&entries(&Target::Root, &facts())), ["New folder here\u{2026}", "-", &reveal(), "Copy path"]);
    }

    #[test]
    fn a_folder_offers_everything_and_a_document_no_new_folder() {
        let folder = labels(&entries(&Target::Folder("plans".into()), &facts()));
        assert_eq!(folder, ["New folder here\u{2026}", "Rename", "-", &reveal(), "Copy path", "-", "Delete folder"]);
        let document = labels(&entries(&Target::Document("plans/a.md".into()), &facts()));
        assert_eq!(document, ["Rename", "-", &reveal(), "Copy path", "-", "Delete"]);
    }

    #[test]
    fn rename_carries_the_f2_chip() {
        let menu = entries(&Target::Document("a.md".into()), &facts());
        assert!(matches!(&menu[0], MenuEntry::Item { id, hint: Some(hint), .. } if id == "rename" && hint == "F2"));
    }

    #[test]
    fn reveal_is_faded_off_the_local_machine_and_names_the_machine() {
        let remote = Facts { machine: "box".into(), local: false, ..facts() };
        let menu = labels(&entries(&Target::Document("a.md".into()), &remote));
        assert!(menu.contains(&format!("{} (faded: On box)", reveal())), "{menu:?}");
        assert!(menu.contains(&"Copy path".to_owned()), "copy path still works for another machine");
    }

    #[test]
    fn writes_on_an_offline_machine_are_faded_with_its_state_and_reads_stay() {
        let offline = Facts { machine: "box".into(), local: false, offline: Some("box is offline".into()), ..facts() };
        let menu = labels(&entries(&Target::Folder("plans".into()), &offline));
        assert_eq!(
            menu,
            [
                "New folder here\u{2026} (faded: box is offline)",
                "Rename (faded: box is offline)",
                "-",
                &format!("{} (faded: On box)", reveal()),
                "Copy path",
                "-",
                "Delete folder (faded: box is offline)",
            ]
        );
    }

    #[test]
    fn a_folder_with_children_cannot_be_deleted_and_says_so() {
        let full = Facts { has_children: true, ..facts() };
        let menu = labels(&entries(&Target::Folder("plans".into()), &full));
        assert_eq!(menu.last().unwrap(), "Delete folder (faded: Only an empty folder can be deleted)");
        let document = labels(&entries(&Target::Document("plans/a.md".into()), &full));
        assert_eq!(document.last().unwrap(), "Delete", "children only matter to a folder");
    }

    #[test]
    fn a_machine_that_sends_no_root_fades_what_needs_the_path() {
        let old = Facts { root: None, ..facts() };
        let menu = labels(&entries(&Target::Document("a.md".into()), &old));
        assert!(menu.contains(&format!("{} (faded: {NO_ROOT})", reveal())), "{menu:?}");
        assert!(menu.contains(&format!("Copy path (faded: {NO_ROOT})")), "{menu:?}");
        assert_eq!(copy_path_text(&old, "a.md"), None);
    }

    #[test]
    fn every_item_id_parses_back_to_its_action() {
        for action in [Action::NewFolder, Action::Rename, Action::Reveal, Action::CopyPath, Action::Delete] {
            assert_eq!(parse(action.id()), Some(action));
        }
        assert_eq!(parse("nope"), None);
    }

    #[test]
    fn copy_path_gives_the_absolute_path_and_names_another_machine() {
        assert_eq!(copy_path_text(&facts(), "plans/a.md").as_deref(), Some("/srv/drive/hay-kot/ktrlr/plans/a.md"));
        assert_eq!(copy_path_text(&facts(), "").as_deref(), Some("/srv/drive/hay-kot/ktrlr"), "the root is the project folder");
        let remote = Facts { machine: "box".into(), local: false, root: Some("/srv/drive/shared".into()), ..facts() };
        assert_eq!(copy_path_text(&remote, "a.md").as_deref(), Some("box:/srv/drive/shared/a.md"));
    }

    #[test]
    fn join_keeps_the_separator_of_the_root() {
        assert_eq!(join("/srv/drive", "a/b.md"), "/srv/drive/a/b.md");
        assert_eq!(join("/srv/drive/", "a.md"), "/srv/drive/a.md");
        assert_eq!(join(r"C:\drive\proj", "plans/a.md"), r"C:\drive\proj\plans\a.md");
        assert_eq!(join(r"C:\drive\proj\", "a.md"), r"C:\drive\proj\a.md");
        assert_eq!(join(r"C:\drive\proj", ""), r"C:\drive\proj");
    }

    #[test]
    fn a_target_comes_from_its_entry() {
        let entry = |path: &str, kind| Entry { path: path.into(), kind, title: None, modified: String::new() };
        assert_eq!(Target::of(&entry("plans", Kind::Dir)), Target::Folder("plans".into()));
        assert_eq!(Target::of(&entry("plans/a.md", Kind::Markdown)).path(), "plans/a.md");
        assert_eq!(Target::Root.path(), "");
    }
}
