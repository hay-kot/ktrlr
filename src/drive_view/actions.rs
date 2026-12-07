//! The Drive row menu as data: what each target offers, which items are faded and why, and the text
//! Copy path gives. The view draws it and runs what a pick names; nothing here touches the window.

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use super::data::{Entry, Kind, tree_rows};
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
        if entry.kind == Kind::Dir {
            Target::Folder(entry.path.clone())
        } else {
            Target::Document(entry.path.clone())
        }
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
    /// The target is a Markdown document.
    pub markdown: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    NewFolder,
    Rename,
    Move,
    Reveal,
    CopyPath,
    CopyMarkdown,
    SaveMarkdown,
    Send,
    EditTags,
    Delete,
}

impl Action {
    fn id(self) -> &'static str {
        match self {
            Action::NewFolder => "new-folder",
            Action::Rename => "rename",
            Action::Move => "move",
            Action::Reveal => "reveal",
            Action::CopyPath => "copy-path",
            Action::CopyMarkdown => "copy-markdown",
            Action::SaveMarkdown => "save-markdown",
            Action::Send => "send",
            Action::EditTags => "edit-tags",
            Action::Delete => "delete",
        }
    }
}

const ALL: [Action; 10] = [
    Action::NewFolder,
    Action::Rename,
    Action::Move,
    Action::Reveal,
    Action::CopyPath,
    Action::CopyMarkdown,
    Action::SaveMarkdown,
    Action::Send,
    Action::EditTags,
    Action::Delete,
];

pub fn parse(id: &str) -> Option<Action> {
    ALL.into_iter().find(|a| a.id() == id)
}

pub const NO_ROOT: &str = "This machine's daemon is too old to give the path";
const NOT_EMPTY: &str = "Only an empty folder can be deleted";

/// "Show in Finder" on a Mac, the folder elsewhere: no other system selects a file.
pub fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else {
        "Show in folder"
    }
}

/// The reader top bar's two Markdown items show this for about this long after a pick.
pub const FLASH: std::time::Duration = std::time::Duration::from_millis(1500);

/// What the top bar's menu item says right after a pick, or None for an item that does not flash.
pub fn flash_label(action: Action) -> Option<&'static str> {
    match action {
        Action::CopyMarkdown => Some("Copied"),
        Action::SaveMarkdown => Some("Saved"),
        _ => None,
    }
}

/// `label` for `entries` with `flashed`'s item showing its confirmation. The text is padded with no-break spaces
/// to the length of the label it replaces, so the menu keeps its width.
pub fn flashed(mut menu: Vec<MenuEntry>, flashed: Action) -> Vec<MenuEntry> {
    let Some(done) = flash_label(flashed) else {
        return menu;
    };
    for entry in &mut menu {
        if let MenuEntry::Item { id, label, .. } = entry
            && id.as_ref() == flashed.id()
        {
            let pad = label.chars().count().saturating_sub(done.chars().count());
            *label = format!("{done}{}", "\u{a0}".repeat(pad)).into();
        }
    }
    menu
}

/// The menu for `target`, in Hive's order. An item that can never apply to the target is not listed; one
/// that cannot apply now stays, faded, and its tooltip says why. `top_bar` is the reader's More actions menu,
/// the only one with the Markdown items.
pub fn entries(target: &Target, facts: &Facts, top_bar: bool) -> Vec<MenuEntry> {
    let write = |action: Action, label: &str, blocked: Option<&str>| match facts
        .offline
        .as_deref()
        .or(blocked)
    {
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
        out.push(write(Action::Move, "Move to\u{2026}", None));
    }
    out.push(write(Action::EditTags, "Edit tags\u{2026}", None));
    out.push(MenuEntry::Separator);
    let reveal_blocked = if !facts.local {
        Some(format!("On {}", facts.machine))
    } else {
        facts.root.is_none().then(|| NO_ROOT.to_owned())
    };
    out.push(match reveal_blocked {
        Some(why) => MenuEntry::disabled(reveal_label(), None, why),
        None => MenuEntry::item(Action::Reveal.id(), reveal_label(), None, false),
    });
    out.push(match facts.root {
        Some(_) => MenuEntry::item(Action::CopyPath.id(), "Copy path", None, false),
        None => MenuEntry::disabled("Copy path", None, NO_ROOT),
    });
    if top_bar && facts.markdown && matches!(target, Target::Document(_)) {
        out.push(MenuEntry::item(
            Action::CopyMarkdown.id(),
            "Copy as Markdown",
            None,
            false,
        ));
        out.push(MenuEntry::item(
            Action::SaveMarkdown.id(),
            "Save as Markdown\u{2026}",
            None,
            false,
        ));
    }
    match target {
        Target::Root => {}
        Target::Folder(_) => {
            out.push(MenuEntry::Separator);
            out.push(write(
                Action::Delete,
                "Delete folder",
                facts.has_children.then_some(NOT_EMPTY),
            ));
        }
        Target::Document(_) => {
            out.push(match facts.root {
                Some(_) => MenuEntry::item(Action::Send.id(), "Send to agent\u{2026}", None, false),
                None => MenuEntry::disabled("Send to agent\u{2026}", None, NO_ROOT),
            });
            out.push(MenuEntry::Separator);
            out.push(write(Action::Delete, "Delete", None));
        }
    }
    out
}

/// What the Send to agent dialog says about a row it cannot offer.
pub const WAITING: &str = "Waiting on a prompt";
pub const WORKING_NOTE: &str =
    "This agent is working. It reads this when its turn ends or mid-turn.";
pub const NO_AGENTS: &str = "No agents are running.";

/// One row of Send to agent: a running coding session or chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentChoice {
    /// The session's id as the hub qualifies it (`box/s-1a2b` on another machine), which `session.send` routes by.
    pub id: String,
    pub name: String,
    /// A chat (it belongs to a workspace) and not a coding session.
    pub chat: bool,
    /// The machine's label, only when the rows are on more than one machine.
    pub machine: Option<String>,
    /// The agent's status word: blocked, working, idle or done.
    pub status: Option<&'static str>,
    /// Why the row cannot be picked.
    pub disabled: Option<String>,
}

impl AgentChoice {
    pub fn working(&self) -> bool {
        self.status == Some("working")
    }
}

/// The machine a session id belongs to: `box/s-1a2b` is on `box`, a bare id on this computer.
pub fn session_machine(items: &BTreeMap<String, Value>, id: &str) -> String {
    match items.get(id) {
        Some(item) => crate::daemon::machine_of(item).to_owned(),
        None => id
            .split_once('/')
            .map_or(crate::daemon::LOCAL_MACHINE, |(machine, _)| machine)
            .to_owned(),
    }
}

/// The agent terminal's status that matters most to a sender: a prompt it waits on, then work, then rest.
fn agent_status(item: &Value) -> Option<&'static str> {
    let rank = |s: &str| {
        ["blocked", "working", "idle", "done"]
            .iter()
            .position(|w| *w == s)
    };
    item["terminals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["role"] == "agent")
        .filter_map(|t| crate::sessions::static_status(t["status"].as_str()))
        .min_by_key(|s| rank(s))
}

/// The rows of Send to agent: the active sessions and chats of every machine, sessions first. A path means
/// something only on the document's machine, so with `path_machine` the rows of any other machine stay listed,
/// faded. Comments carry their quotes and take `None`: every machine's agent can act on them.
pub fn agent_choices(
    items: &BTreeMap<String, Value>,
    many_machines: bool,
    path_machine: Option<&str>,
) -> Vec<AgentChoice> {
    let mut rows: Vec<AgentChoice> = items
        .iter()
        .filter(|(_, item)| item["state"] == "active")
        .map(|(id, item)| {
            let machine = crate::daemon::machine_of(item);
            let status = agent_status(item);
            let disabled = match path_machine {
                Some(document_machine) if machine != document_machine => {
                    Some(format!("The document is on {document_machine}"))
                }
                _ => (status == Some("blocked")).then(|| WAITING.to_owned()),
            };
            AgentChoice {
                id: id.clone(),
                name: item["name"]
                    .as_str()
                    .filter(|n| !n.is_empty())
                    .unwrap_or(id)
                    .to_owned(),
                chat: item["kind"] == "chat"
                    || item["workspace"].as_str().is_some_and(|w| !w.is_empty()),
                machine: many_machines
                    .then(|| crate::new_session::machine_label(machine).to_owned()),
                status,
                disabled,
            }
        })
        .collect();
    // A machine label on every row says nothing when every session is on one machine (t-rb0s3yr9).
    let first = rows.first().map(|r| r.machine.clone());
    if rows.iter().all(|r| Some(&r.machine) == first.as_ref()) {
        rows.iter_mut().for_each(|r| r.machine = None);
    }
    rows.sort_by_cached_key(|r| (r.chat, r.name.to_lowercase()));
    rows
}

/// The line an agent receives: the document's path on its own machine, where the session runs too.
pub fn send_text(root: &str, path: &str) -> String {
    format!("Read {}", join(root, path))
}

/// One row of the Move to list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderChoice {
    /// The folder, relative to the project; empty for the project folder.
    pub path: String,
    /// The folder's own name, or the project's name for the project folder.
    pub label: String,
    pub depth: usize,
    /// The item is in this folder already: shown, not selectable.
    pub current: bool,
}

/// The folders Move to offers, project folder first and then the tree's own order. A folder that moves cannot go
/// into itself, so its subtree is left out; the op enforces that too, this only keeps the list honest.
pub fn move_choices(
    entries: &[Entry],
    moving: &Target,
    current_parent: &str,
    project_name: &str,
) -> Vec<FolderChoice> {
    let inside_moving = |path: &str| matches!(moving, Target::Folder(m) if path == m || path.strip_prefix(m.as_str()).is_some_and(|rest| rest.starts_with('/')));
    let root = FolderChoice {
        path: String::new(),
        label: project_name.to_owned(),
        depth: 0,
        current: current_parent.is_empty(),
    };
    let folders = tree_rows(entries, &HashSet::new())
        .into_iter()
        .filter(|e| e.kind == Kind::Dir && !inside_moving(&e.path))
        .map(|e| FolderChoice {
            path: e.path.clone(),
            label: e.path.rsplit('/').next().unwrap_or(&e.path).to_owned(),
            depth: e.path.matches('/').count() + 1,
            current: e.path == current_parent,
        });
    std::iter::once(root).chain(folders).collect()
}

/// What Copy path puts on the clipboard: the absolute path on the project's machine, with the machine in
/// front when that is another one, so the text never reads as a path of this computer.
pub fn copy_path_text(facts: &Facts, rel: &str) -> Option<String> {
    let abs = join(facts.root.as_deref()?, rel);
    Some(if facts.local {
        abs
    } else {
        format!("{}:{abs}", facts.machine)
    })
}

/// `rel` under `root`, with the separator `root` was written with: a Windows daemon sends `C:\...`.
pub fn join(root: &str, rel: &str) -> String {
    if rel.is_empty() {
        return root.to_owned();
    }
    let windows = root.contains('\\') && !root.contains('/');
    let sep = if windows { '\\' } else { '/' };
    let rel = if windows {
        rel.replace('/', "\\")
    } else {
        rel.to_owned()
    };
    format!("{}{sep}{rel}", root.trim_end_matches(sep))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            machine: "local".into(),
            local: true,
            root: Some("/srv/drive/hay-kot/ktrlr".into()),
            offline: None,
            has_children: false,
            markdown: false,
        }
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
    fn the_root_offers_a_new_folder_tags_reveal_and_copy_path_and_nothing_to_rename_or_delete() {
        assert_eq!(
            labels(&entries(&Target::Root, &facts(), false)),
            [
                "New folder here\u{2026}",
                "Edit tags\u{2026}",
                "-",
                &reveal(),
                "Copy path"
            ]
        );
    }

    #[test]
    fn a_folder_offers_everything_and_a_document_no_new_folder() {
        let folder = labels(&entries(&Target::Folder("plans".into()), &facts(), false));
        assert_eq!(
            folder,
            [
                "New folder here\u{2026}",
                "Rename",
                "Move to\u{2026}",
                "Edit tags\u{2026}",
                "-",
                &reveal(),
                "Copy path",
                "-",
                "Delete folder"
            ]
        );
        let document = labels(&entries(
            &Target::Document("plans/a.md".into()),
            &facts(),
            false,
        ));
        assert_eq!(
            document,
            [
                "Rename",
                "Move to\u{2026}",
                "Edit tags\u{2026}",
                "-",
                &reveal(),
                "Copy path",
                "Send to agent\u{2026}",
                "-",
                "Delete"
            ]
        );
    }

    #[test]
    fn only_a_markdown_document_in_the_top_bar_offers_copy_and_save_as_markdown_after_copy_path() {
        let md = Facts {
            markdown: true,
            ..facts()
        };
        let document = Target::Document("plans/a.md".into());
        assert_eq!(
            labels(&entries(&document, &md, true)),
            [
                "Rename",
                "Move to\u{2026}",
                "Edit tags\u{2026}",
                "-",
                &reveal(),
                "Copy path",
                "Copy as Markdown",
                "Save as Markdown\u{2026}",
                "Send to agent\u{2026}",
                "-",
                "Delete"
            ]
        );
        assert!(
            !labels(&entries(&document, &md, false))
                .iter()
                .any(|l| l.contains("as Markdown")),
            "the tree menu has neither"
        );
        assert!(
            !labels(&entries(&document, &facts(), true))
                .iter()
                .any(|l| l.contains("as Markdown")),
            "an HTML or other file has neither"
        );
        for target in [Target::Root, Target::Folder("plans".into())] {
            assert!(
                !labels(&entries(&target, &md, true))
                    .iter()
                    .any(|l| l.contains("as Markdown")),
                "{target:?}"
            );
        }
    }

    #[test]
    fn the_confirmation_label_keeps_the_width_of_the_label_it_replaces() {
        let menu = entries(
            &Target::Document("a.md".into()),
            &Facts {
                markdown: true,
                ..facts()
            },
            true,
        );
        for (action, label, done) in [
            (Action::CopyMarkdown, "Copy as Markdown", "Copied"),
            (Action::SaveMarkdown, "Save as Markdown\u{2026}", "Saved"),
        ] {
            let after = flashed(menu.clone(), action);
            let text = |m: &[MenuEntry], id: &str| {
                m.iter()
                    .find_map(|e| match e {
                        MenuEntry::Item { id: i, label, .. } if i == id => Some(label.to_string()),
                        _ => None,
                    })
                    .unwrap()
            };
            let (before, now) = (text(&menu, action.id()), text(&after, action.id()));
            assert_eq!(before, label);
            assert!(
                now.starts_with(done) && now.trim_end_matches('\u{a0}') == done,
                "{now:?}"
            );
            assert_eq!(now.chars().count(), before.chars().count());
        }
    }

    #[test]
    fn rename_carries_the_f2_chip() {
        let menu = entries(&Target::Document("a.md".into()), &facts(), false);
        assert!(
            matches!(&menu[0], MenuEntry::Item { id, hint: Some(hint), .. } if id == "rename" && hint == "F2")
        );
    }

    #[test]
    fn reveal_is_faded_off_the_local_machine_and_names_the_machine() {
        let remote = Facts {
            machine: "box".into(),
            local: false,
            ..facts()
        };
        let menu = labels(&entries(&Target::Document("a.md".into()), &remote, false));
        assert!(
            menu.contains(&format!("{} (faded: On box)", reveal())),
            "{menu:?}"
        );
        assert!(
            menu.contains(&"Copy path".to_owned()),
            "copy path still works for another machine"
        );
    }

    #[test]
    fn writes_on_an_offline_machine_are_faded_with_its_state_and_reads_stay() {
        let offline = Facts {
            machine: "box".into(),
            local: false,
            offline: Some("box is offline".into()),
            ..facts()
        };
        let menu = labels(&entries(&Target::Folder("plans".into()), &offline, false));
        assert_eq!(
            menu,
            [
                "New folder here\u{2026} (faded: box is offline)",
                "Rename (faded: box is offline)",
                "Move to\u{2026} (faded: box is offline)",
                "Edit tags\u{2026} (faded: box is offline)",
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
        let full = Facts {
            has_children: true,
            ..facts()
        };
        let menu = labels(&entries(&Target::Folder("plans".into()), &full, false));
        assert_eq!(
            menu.last().unwrap(),
            "Delete folder (faded: Only an empty folder can be deleted)"
        );
        let document = labels(&entries(
            &Target::Document("plans/a.md".into()),
            &full,
            false,
        ));
        assert_eq!(
            document.last().unwrap(),
            "Delete",
            "children only matter to a folder"
        );
    }

    #[test]
    fn a_machine_that_sends_no_root_fades_what_needs_the_path() {
        let old = Facts {
            root: None,
            ..facts()
        };
        let menu = labels(&entries(&Target::Document("a.md".into()), &old, false));
        assert!(
            menu.contains(&format!("{} (faded: {NO_ROOT})", reveal())),
            "{menu:?}"
        );
        assert!(
            menu.contains(&format!("Copy path (faded: {NO_ROOT})")),
            "{menu:?}"
        );
        assert!(
            menu.contains(&format!("Send to agent\u{2026} (faded: {NO_ROOT})")),
            "{menu:?}"
        );
        assert_eq!(copy_path_text(&old, "a.md"), None);
    }

    fn session(
        id: &str,
        name: &str,
        machine: &str,
        state: &str,
        workspace: &str,
        status: &str,
    ) -> (String, Value) {
        let item = serde_json::json!({ "id": id, "name": name, "machine": machine, "state": state, "workspace": workspace, "terminals": [{ "role": "shell", "status": "blocked" }, { "role": "agent", "status": status }] });
        (id.to_owned(), item)
    }

    fn rows(list: Vec<(String, Value)>, many: bool) -> Vec<AgentChoice> {
        agent_choices(&list.into_iter().collect(), many, Some("local"))
    }

    #[test]
    fn agents_group_sessions_before_chats_by_name_and_skip_what_is_not_active() {
        let list = vec![
            session("s-2", "zeta", "local", "active", "", "idle"),
            session(
                "c-1",
                "notes",
                "local",
                "active",
                "local/workspace/w",
                "idle",
            ),
            session("s-1", "Alpha", "local", "active", "", "working"),
            session("s-3", "gone", "local", "stopped", "", "idle"),
            session("s-4", "new", "local", "creating", "", "idle"),
        ];
        let out = rows(list, false);
        assert_eq!(
            out.iter()
                .map(|r| (r.name.as_str(), r.chat))
                .collect::<Vec<_>>(),
            [("Alpha", false), ("zeta", false), ("notes", true)]
        );
        assert!(
            out.iter().all(|r| r.machine.is_none()),
            "one machine shows no label"
        );
    }

    #[test]
    fn a_blocked_agent_is_faded_waiting_and_a_working_one_can_be_picked() {
        let out = rows(
            vec![
                session("s-1", "a", "local", "active", "", "blocked"),
                session("s-2", "b", "local", "active", "", "working"),
            ],
            false,
        );
        assert_eq!(
            (out[0].status, out[0].disabled.as_deref()),
            (Some("blocked"), Some("Waiting on a prompt"))
        );
        assert_eq!(
            (out[1].status, out[1].disabled.as_deref()),
            (Some("working"), None)
        );
        assert!(out[1].working());
    }

    #[test]
    fn a_session_on_another_machine_is_faded_with_the_documents_machine_and_labelled() {
        let out = rows(
            vec![
                session("box/s-1", "far", "box", "active", "", "idle"),
                session("s-2", "near", "local", "active", "", "idle"),
            ],
            true,
        );
        let far = out.iter().find(|r| r.name == "far").unwrap();
        assert_eq!(
            (far.machine.as_deref(), far.disabled.as_deref()),
            (Some("box"), Some("The document is on local"))
        );
        let near = out.iter().find(|r| r.name == "near").unwrap();
        assert_eq!(
            (near.machine.as_deref(), near.disabled.as_deref()),
            (Some("This computer"), None)
        );
    }

    /// t-rb0s3yr9: "This computer" on every row said nothing when every session was local, though the app knew
    /// other machines.
    #[test]
    fn many_machines_label_no_row_while_every_session_is_on_one_of_them() {
        let out = rows(
            vec![
                session("s-1", "a", "local", "active", "", "idle"),
                session(
                    "c-1",
                    "notes",
                    "local",
                    "active",
                    "local/workspace/w",
                    "idle",
                ),
            ],
            true,
        );
        assert!(out.iter().all(|r| r.machine.is_none()), "{out:?}");
    }

    #[test]
    fn the_session_machine_comes_from_the_item_or_the_id_prefix() {
        let items: BTreeMap<String, Value> =
            [session("box/s-1", "far", "box", "active", "", "idle")]
                .into_iter()
                .collect();
        assert_eq!(session_machine(&items, "box/s-1"), "box");
        assert_eq!(session_machine(&items, "lab/s-9"), "lab");
        assert_eq!(session_machine(&items, "s-2"), "local");
    }

    #[test]
    fn the_send_text_is_a_read_of_the_absolute_path() {
        assert_eq!(
            send_text("/srv/drive/a", "plans/x.md"),
            "Read /srv/drive/a/plans/x.md"
        );
    }

    #[test]
    fn every_item_id_parses_back_to_its_action() {
        for action in ALL {
            assert_eq!(parse(action.id()), Some(action));
        }
        assert_eq!(parse("nope"), None);
    }

    #[test]
    fn copy_path_gives_the_absolute_path_and_names_another_machine() {
        assert_eq!(
            copy_path_text(&facts(), "plans/a.md").as_deref(),
            Some("/srv/drive/hay-kot/ktrlr/plans/a.md")
        );
        assert_eq!(
            copy_path_text(&facts(), "").as_deref(),
            Some("/srv/drive/hay-kot/ktrlr"),
            "the root is the project folder"
        );
        let remote = Facts {
            machine: "box".into(),
            local: false,
            root: Some("/srv/drive/shared".into()),
            ..facts()
        };
        assert_eq!(
            copy_path_text(&remote, "a.md").as_deref(),
            Some("box:/srv/drive/shared/a.md")
        );
    }

    #[test]
    fn join_keeps_the_separator_of_the_root() {
        assert_eq!(join("/srv/drive", "a/b.md"), "/srv/drive/a/b.md");
        assert_eq!(join("/srv/drive/", "a.md"), "/srv/drive/a.md");
        assert_eq!(
            join(r"C:\drive\proj", "plans/a.md"),
            r"C:\drive\proj\plans\a.md"
        );
        assert_eq!(join(r"C:\drive\proj\", "a.md"), r"C:\drive\proj\a.md");
        assert_eq!(join(r"C:\drive\proj", ""), r"C:\drive\proj");
    }

    #[test]
    fn a_target_comes_from_its_entry() {
        let entry = |path: &str, kind| Entry {
            path: path.into(),
            kind,
            title: None,
            modified: String::new(),
            tags: Vec::new(),
        };
        assert_eq!(
            Target::of(&entry("plans", Kind::Dir)),
            Target::Folder("plans".into())
        );
        assert_eq!(
            Target::of(&entry("plans/a.md", Kind::Markdown)).path(),
            "plans/a.md"
        );
        assert_eq!(Target::Root.path(), "");
    }

    fn dirs(paths: &[&str]) -> Vec<Entry> {
        paths
            .iter()
            .map(|p| Entry {
                path: (*p).into(),
                kind: if p.ends_with('/') {
                    Kind::Dir
                } else {
                    Kind::Markdown
                },
                title: None,
                modified: String::new(),
                tags: Vec::new(),
            })
            .map(|mut e| {
                e.path = e.path.trim_end_matches('/').to_owned();
                e
            })
            .collect()
    }

    fn shown(choices: &[FolderChoice]) -> Vec<String> {
        choices
            .iter()
            .map(|c| {
                format!(
                    "{}{}{}",
                    "  ".repeat(c.depth),
                    c.label,
                    if c.current { " (current)" } else { "" }
                )
            })
            .collect()
    }

    #[test]
    fn move_choices_list_the_project_first_then_folders_indented_by_depth_and_no_documents() {
        let entries = dirs(&["plans/", "plans/old/", "plans/a.md", "notes/", "z.md"]);
        let choices = move_choices(&entries, &Target::Document("z.md".into()), "", "ktrlr");
        assert_eq!(
            shown(&choices),
            ["ktrlr (current)", "  notes", "  plans", "    old"]
        );
        assert_eq!(choices[3].path, "plans/old");
    }

    #[test]
    fn move_choices_leave_out_the_moved_folders_own_subtree_but_not_a_sibling_that_shares_the_prefix()
     {
        let entries = dirs(&[
            "plans/",
            "plans/old/",
            "plans/old/deep/",
            "plans/older/",
            "notes/",
        ]);
        let choices = move_choices(
            &entries,
            &Target::Folder("plans/old".into()),
            "plans",
            "ktrlr",
        );
        assert_eq!(
            shown(&choices),
            ["ktrlr", "  notes", "  plans (current)", "    older"]
        );
    }

    #[test]
    fn move_choices_flag_the_current_parent_wherever_it_is() {
        let entries = dirs(&["plans/", "plans/old/"]);
        let choices = move_choices(
            &entries,
            &Target::Document("plans/old/a.md".into()),
            "plans/old",
            "ktrlr",
        );
        assert_eq!(
            choices
                .iter()
                .filter(|c| c.current)
                .map(|c| c.path.as_str())
                .collect::<Vec<_>>(),
            ["plans/old"]
        );
    }
}
