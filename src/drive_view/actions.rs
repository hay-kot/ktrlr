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
    /// The target is a Markdown document.
    pub markdown: bool,
    pub html: bool,
    /// The target is a document Ktrlr Cloud reads: Markdown or HTML.
    pub shareable: bool,
    /// The view has a document open, which Collapse to open document keeps in sight.
    pub open_document: bool,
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
    CopyShareLink,
    Send,
    EditTags,
    Delete,
    CollapseAll,
    ExpandAll,
    CollapseToOpen,
    ShowInTree,
    CopyRelativePath,
    OpenInTerminal,
    OpenInEditor,
    OpenInBrowser,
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
            Action::CopyShareLink => "copy-share-link",
            Action::Send => "send",
            Action::EditTags => "edit-tags",
            Action::Delete => "delete",
            Action::CollapseAll => "collapse-all",
            Action::ExpandAll => "expand-all",
            Action::CollapseToOpen => "collapse-to-open",
            Action::ShowInTree => "show-in-tree",
            Action::CopyRelativePath => "copy-relative-path",
            Action::OpenInTerminal => "open-in-terminal",
            Action::OpenInEditor => "open-in-editor",
            Action::OpenInBrowser => "open-in-browser",
        }
    }
}

const ALL: [Action; 19] = [
    Action::NewFolder,
    Action::Rename,
    Action::Move,
    Action::Reveal,
    Action::CopyPath,
    Action::CopyMarkdown,
    Action::SaveMarkdown,
    Action::CopyShareLink,
    Action::Send,
    Action::EditTags,
    Action::Delete,
    Action::CollapseAll,
    Action::ExpandAll,
    Action::CollapseToOpen,
    Action::ShowInTree,
    Action::CopyRelativePath,
    Action::OpenInTerminal,
    Action::OpenInEditor,
    Action::OpenInBrowser,
];

pub fn parse(id: &str) -> Option<Action> {
    ALL.into_iter().find(|a| a.id() == id)
}

pub const NO_ROOT: &str = "This machine's daemon is too old to give the path";
pub const NOT_EMPTY: &str = "Only an empty folder can be deleted";

/// The tree's own keys, as its menus show them: Cmd on a Mac, Ctrl elsewhere. The view reads them in `tree_key` and
/// `locate_key`.
pub fn collapse_all_keys() -> &'static str {
    if cfg!(target_os = "macos") { "Cmd+Left" } else { "Ctrl+Left" }
}

pub fn expand_all_keys() -> &'static str {
    if cfg!(target_os = "macos") { "Cmd+Right" } else { "Ctrl+Right" }
}

pub fn show_in_tree_keys() -> &'static str {
    if cfg!(target_os = "macos") { "Cmd+Alt+L" } else { "Ctrl+Alt+L" }
}

pub fn delete_keys() -> &'static str {
    if cfg!(target_os = "macos") { "Cmd+Delete" } else { "Delete" }
}

pub const NO_OPEN_DOCUMENT: &str = "No document is open";

/// "Show in Finder" on a Mac, the folder elsewhere: no other system selects a file.
pub fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Show in folder" }
}

pub fn browser_path(facts: &Facts, path: &str) -> Result<String, String> {
    if !facts.local {
        return Err(format!("This document is on {}", facts.machine));
    }
    let root = facts.root.as_deref().ok_or(NO_ROOT)?;
    Ok(join(root, path))
}

/// The reader top bar's two Markdown items show this for about this long after a pick.
pub const FLASH: std::time::Duration = std::time::Duration::from_millis(1500);

/// What the top bar's menu item says right after a pick, or None for an item that does not flash.
pub fn flash_label(action: Action) -> Option<&'static str> {
    match action {
        Action::CopyMarkdown => Some("Copied"),
        Action::SaveMarkdown => Some("Saved"),
        Action::CopyShareLink => Some("Copied"),
        _ => None,
    }
}

/// `label` for `entries` with `flashed`'s item showing its confirmation. The text is padded with no-break spaces
/// to the length of the label it replaces, so the menu keeps its width.
pub fn flashed(mut menu: Vec<MenuEntry>, flashed: Action) -> Vec<MenuEntry> {
    let Some(done) = flash_label(flashed) else { return menu };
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
        out.push(write(Action::Move, "Move to\u{2026}", None));
    }
    out.push(write(Action::EditTags, "Edit tags\u{2026}", None));
    out.push(MenuEntry::Separator);
    if top_bar && matches!(target, Target::Document(_)) {
        out.push(MenuEntry::item(Action::ShowInTree.id(), "Show in tree", None, false).hint(show_in_tree_keys()));
    }
    // The person's editor (settings.json editor) opens a document on any machine: a GUI editor through its ssh remote mode.
    if matches!(target, Target::Document(_)) {
        out.push(match facts.root {
            Some(_) => MenuEntry::item(Action::OpenInEditor.id(), "Open in editor", None, false),
            None => MenuEntry::disabled("Open in editor", None, NO_ROOT),
        });
    }
    if top_bar
        && facts.html
        && let Target::Document(path) = target
    {
        out.push(match browser_path(facts, path) {
            Ok(_) => MenuEntry::item(Action::OpenInBrowser.id(), "Open in browser", None, false),
            Err(why) => MenuEntry::disabled("Open in browser", None, why),
        });
    }
    // The file manager here cannot show another machine's files, so a remote item offers a terminal in its folder there.
    let open_in_terminal = || match facts.root {
        Some(_) => write(Action::OpenInTerminal, "Open in terminal", None),
        None => MenuEntry::disabled("Open in terminal", None, NO_ROOT),
    };
    out.push(match (facts.local, &facts.root) {
        (false, _) => open_in_terminal(),
        (true, Some(_)) => MenuEntry::item(Action::Reveal.id(), reveal_label(), None, false),
        (true, None) => MenuEntry::disabled(reveal_label(), None, NO_ROOT),
    });
    out.push(match facts.root {
        Some(_) => MenuEntry::item(Action::CopyPath.id(), "Copy path", None, false),
        None => MenuEntry::disabled("Copy path", None, NO_ROOT),
    });
    if *target != Target::Root {
        out.push(MenuEntry::item(Action::CopyRelativePath.id(), "Copy relative path", None, false));
    }
    // A terminal starts on the project's machine, in the folder there, so it needs the root and a machine that answers.
    if facts.local && !matches!(target, Target::Document(_)) {
        out.push(open_in_terminal());
    }
    if top_bar && facts.markdown && matches!(target, Target::Document(_)) {
        out.push(MenuEntry::item(Action::CopyMarkdown.id(), "Copy as Markdown", None, false));
        out.push(MenuEntry::item(Action::SaveMarkdown.id(), "Save as Markdown\u{2026}", None, false));
    }
    // The hub reads the document on its machine to push it, so an offline machine fades it like a write.
    if facts.shareable && matches!(target, Target::Document(_)) {
        out.push(write(Action::CopyShareLink, "Copy share link", None));
    }
    match target {
        Target::Root => {
            out.push(MenuEntry::Separator);
            out.push(MenuEntry::item(Action::CollapseAll.id(), "Collapse all", None, false).hint(collapse_all_keys()));
            out.push(MenuEntry::item(Action::ExpandAll.id(), "Expand all", None, false).hint(expand_all_keys()));
            out.push(if facts.open_document {
                MenuEntry::item(Action::CollapseToOpen.id(), "Collapse to open document", None, false)
            } else {
                MenuEntry::disabled("Collapse to open document", None, NO_OPEN_DOCUMENT)
            });
        }
        Target::Folder(_) => {
            out.push(MenuEntry::Separator);
            out.push(with_hint(write(Action::Delete, "Delete folder", facts.has_children.then_some(NOT_EMPTY)), delete_keys()));
        }
        Target::Document(_) => {
            out.push(match facts.root {
                Some(_) => MenuEntry::item(Action::Send.id(), "Send to agent\u{2026}", None, false),
                None => MenuEntry::disabled("Send to agent\u{2026}", None, NO_ROOT),
            });
            out.push(MenuEntry::Separator);
            out.push(with_hint(write(Action::Delete, "Delete", None), delete_keys()));
        }
    }
    out
}

/// A key hint on an item that can run now; a faded one keeps its reason alone.
fn with_hint(entry: MenuEntry, keys: &str) -> MenuEntry {
    match entry {
        item @ MenuEntry::Item { .. } => item.hint(keys.to_owned()),
        other => other,
    }
}

/// What the Send to agent dialog says about a row it cannot offer.
pub const WAITING: &str = "Waiting on a prompt";
pub const WORKING_NOTE: &str = "This agent is working. It reads this when its turn ends or mid-turn.";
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
    /// Why the row is suggested for this document ("Open beside", "Same project"); suggested rows come first.
    pub reason: Option<&'static str>,
}

/// What tells which agent a document is most likely for (t-wlio0z5o): the session whose space the reader sits in
/// (it was opened beside that agent, or by its `drive show`), then sessions of the document's own Drive project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Suggest {
    /// The id of the session whose space holds the reader.
    pub beside: Option<String>,
    /// The document's project: its machine, and the repo (`owner/name`) or agent workspace name it is the Drive of.
    pub project: Option<(String, SuggestProject)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SuggestProject {
    Repo(String),
    Workspace(String),
}

impl Suggest {
    pub const OPEN_BESIDE: &'static str = "Open beside";
    pub const SAME_PROJECT: &'static str = "Same project";

    fn reason(&self, id: &str, item: &Value, machine: &str) -> Option<&'static str> {
        if self.beside.as_deref() == Some(id) {
            return Some(Self::OPEN_BESIDE);
        }
        let (project_machine, project) = self.project.as_ref()?;
        let same = project_machine == machine
            && match project {
                SuggestProject::Repo(repo) => item["repo"].as_str().is_some_and(|r| r.eq_ignore_ascii_case(repo)),
                // `<machine>/workspace/<name>`, or `<plugin>:<name>` for a plugin's workspace.
                SuggestProject::Workspace(name) => item["workspace"].as_str().and_then(|w| w.rsplit('/').next()).is_some_and(|w| w.rsplit(':').next() == Some(name.as_str())),
            };
        same.then_some(Self::SAME_PROJECT)
    }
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
        None => crate::address::machine_name(id).to_owned(),
    }
}

/// The status of the session's agents that matters most to a sender: a prompt one waits on, then work, then rest. An agent in the
/// conversation view counts as one in a terminal.
fn agent_status(item: &Value) -> Option<&'static str> {
    let rank = |s: &str| ["blocked", "working", "idle", "done"].iter().position(|w| *w == s);
    crate::sessions::agents::of(item).iter().filter(|a| crate::sessions::agents::is_running(a)).filter_map(|a| crate::sessions::static_status(a["status"].as_str())).min_by_key(|s| rank(s))
}

/// The rows of Send to agent: the active sessions and chats of every machine, sessions first. A path means
/// something only on the document's machine, so with `path_machine` the rows of any other machine stay listed,
/// faded. Comments carry their quotes and take `None`: every machine's agent can act on them.
pub fn agent_choices(items: &BTreeMap<String, Value>, many_machines: bool, path_machine: Option<&str>, suggest: &Suggest) -> Vec<AgentChoice> {
    let mut rows: Vec<AgentChoice> = items
        .iter()
        .filter(|(_, item)| item["state"] == "active")
        .map(|(id, item)| {
            let machine = crate::daemon::machine_of(item);
            let status = agent_status(item);
            let disabled = match path_machine {
                Some(document_machine) if machine != document_machine => Some(format!("The document is on {document_machine}")),
                _ => (status == Some("blocked")).then(|| WAITING.to_owned()),
            };
            AgentChoice {
                id: id.clone(),
                name: item["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(id).to_owned(),
                chat: item["kind"] == "chat" || item["workspace"].as_str().is_some_and(|w| !w.is_empty()),
                machine: many_machines.then(|| crate::new_session::machine_label(machine).to_owned()),
                status,
                disabled,
                reason: suggest.reason(id, item, machine),
            }
        })
        .collect();
    // A machine label on every row says nothing when every session is on one machine (t-rb0s3yr9).
    let first = rows.first().map(|r| r.machine.clone());
    if rows.iter().all(|r| Some(&r.machine) == first.as_ref()) {
        rows.iter_mut().for_each(|r| r.machine = None);
    }
    let rank = |r: &AgentChoice| match r.reason {
        Some(Suggest::OPEN_BESIDE) => 0,
        Some(_) => 1,
        None => 2,
    };
    // Suggested rows: the most recently active first. The rest keep their order: code before chats, by name.
    let recent = |r: &AgentChoice| if r.reason.is_some() { items.get(&r.id).and_then(|i| i["updated_at"].as_str()).unwrap_or_default().to_owned() } else { String::new() };
    rows.sort_by_cached_key(|r| (rank(r), std::cmp::Reverse(recent(r)), r.chat, r.name.to_lowercase()));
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
/// into itself, so its subtree is left out; the op enforces that too, this only keeps the list honest. `entries` are in
/// `sort_tree`'s order, as the view keeps them.
pub fn move_choices(entries: &[Entry], moving: &Target, current_parent: &str, project_name: &str) -> Vec<FolderChoice> {
    let inside_moving = |path: &str| matches!(moving, Target::Folder(m) if path == m || path.strip_prefix(m.as_str()).is_some_and(|rest| rest.starts_with('/')));
    let root = FolderChoice { path: String::new(), label: project_name.to_owned(), depth: 0, current: current_parent.is_empty() };
    let folders = tree_rows(entries, &HashSet::new()).into_iter().filter(|e| e.kind == Kind::Dir && !inside_moving(&e.path)).map(|e| FolderChoice {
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
    Some(path_text(&facts.machine, facts.local, facts.root.as_deref()?, rel))
}

/// [`copy_path_text`] for a project of `machine` whose folder is `root` there.
pub fn path_text(machine: &str, local: bool, root: &str, rel: &str) -> String {
    let abs = join(root, rel);
    if local { abs } else { format!("{machine}:{abs}") }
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
        Facts {
            machine: "local".into(),
            local: true,
            root: Some("/srv/drive/hay-kot/ktrlr".into()),
            offline: None,
            has_children: false,
            markdown: false,
            html: false,
            shareable: false,
            open_document: true,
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
    fn the_root_offers_a_new_folder_tags_reveal_copy_path_and_the_folds_and_nothing_to_rename_or_delete() {
        let folds = ["Collapse all", "Expand all", "Collapse to open document"];
        let mut want = vec!["New folder here\u{2026}".to_owned(), "Edit tags\u{2026}".into(), "-".into(), reveal(), "Copy path".into(), "Open in terminal".into(), "-".into()];
        want.extend(folds.map(String::from));
        assert_eq!(labels(&entries(&Target::Root, &facts(), false)), want);
        let closed = labels(&entries(&Target::Root, &Facts { open_document: false, ..facts() }, false));
        assert_eq!(closed.last().map(String::as_str), Some("Collapse to open document (faded: No document is open)"), "with nothing open it stays, faded");
    }

    #[test]
    fn only_the_top_bar_offers_show_in_tree_for_its_document() {
        let shows = |target: Target, top_bar: bool| labels(&entries(&target, &facts(), top_bar)).contains(&"Show in tree".to_owned());
        assert!(shows(Target::Document("plans/a.md".into()), true));
        assert!(!shows(Target::Document("plans/a.md".into()), false), "a row is in the tree already");
        assert!(!shows(Target::Root, true) && !shows(Target::Folder("plans".into()), false));
    }

    #[test]
    fn a_folder_offers_everything_and_a_document_no_new_folder() {
        let folder = labels(&entries(&Target::Folder("plans".into()), &facts(), false));
        assert_eq!(folder, ["New folder here\u{2026}", "Rename", "Move to\u{2026}", "Edit tags\u{2026}", "-", &reveal(), "Copy path", "Copy relative path", "Open in terminal", "-", "Delete folder"]);
        let document = labels(&entries(&Target::Document("plans/a.md".into()), &facts(), false));
        assert_eq!(document, ["Rename", "Move to\u{2026}", "Edit tags\u{2026}", "-", "Open in editor", &reveal(), "Copy path", "Copy relative path", "Send to agent\u{2026}", "-", "Delete"]);
    }

    #[test]
    fn only_a_markdown_document_in_the_top_bar_offers_copy_and_save_as_markdown_after_copy_path() {
        let md = Facts { markdown: true, ..facts() };
        let document = Target::Document("plans/a.md".into());
        assert_eq!(
            labels(&entries(&document, &md, true)),
            [
                "Rename",
                "Move to\u{2026}",
                "Edit tags\u{2026}",
                "-",
                "Show in tree",
                "Open in editor",
                &reveal(),
                "Copy path",
                "Copy relative path",
                "Copy as Markdown",
                "Save as Markdown\u{2026}",
                "Send to agent\u{2026}",
                "-",
                "Delete"
            ]
        );
        assert!(!labels(&entries(&document, &md, false)).iter().any(|l| l.contains("as Markdown")), "the tree menu has neither");
        assert!(!labels(&entries(&document, &facts(), true)).iter().any(|l| l.contains("as Markdown")), "an HTML or other file has neither");
        for target in [Target::Root, Target::Folder("plans".into())] {
            assert!(!labels(&entries(&target, &md, true)).iter().any(|l| l.contains("as Markdown")), "{target:?}");
        }
    }

    #[test]
    fn the_confirmation_label_keeps_the_width_of_the_label_it_replaces() {
        let menu = entries(&Target::Document("a.md".into()), &Facts { markdown: true, ..facts() }, true);
        for (action, label, done) in [(Action::CopyMarkdown, "Copy as Markdown", "Copied"), (Action::SaveMarkdown, "Save as Markdown\u{2026}", "Saved")] {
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
            assert!(now.starts_with(done) && now.trim_end_matches('\u{a0}') == done, "{now:?}");
            assert_eq!(now.chars().count(), before.chars().count());
        }
    }

    #[test]
    fn an_html_document_opens_in_the_browser_from_the_top_bar_on_this_computer_only() {
        let html = Facts { html: true, ..facts() };
        let document = Target::Document("plans/page.html".into());
        let local = labels(&entries(&document, &html, true));
        assert_eq!(local.iter().filter(|label| *label == "Open in browser").count(), 1, "{local:?}");
        assert!(!labels(&entries(&document, &html, false)).iter().any(|label| label.contains("Open in browser")), "the tree menu keeps its old list");
        assert_eq!(browser_path(&html, "plans/page.html"), Ok(join("/srv/drive/hay-kot/ktrlr", "plans/page.html")));

        let remote = Facts { machine: "box".into(), local: false, ..html };
        assert!(labels(&entries(&document, &remote, true)).contains(&"Open in browser (faded: This document is on box)".to_owned()));
        assert_eq!(browser_path(&remote, "plans/page.html"), Err("This document is on box".into()));
    }

    #[test]
    fn rename_carries_the_f2_chip() {
        let menu = entries(&Target::Document("a.md".into()), &facts(), false);
        assert!(matches!(&menu[0], MenuEntry::Item { id, hint: Some(hint), .. } if id == "rename" && hint == "F2"));
    }

    #[test]
    fn another_machines_item_offers_a_terminal_there_in_place_of_reveal() {
        let remote = Facts { machine: "box".into(), local: false, ..facts() };
        let document = labels(&entries(&Target::Document("plans/a.md".into()), &remote, false));
        assert_eq!(document, ["Rename", "Move to…", "Edit tags…", "-", "Open in editor", "Open in terminal", "Copy path", "Copy relative path", "Send to agent…", "-", "Delete"]);
        let folder = labels(&entries(&Target::Folder("plans".into()), &remote, false));
        assert_eq!(folder.iter().filter(|l| *l == "Open in terminal").count(), 1, "once, where Reveal sits: {folder:?}");
        assert!(!folder.contains(&reveal()) && !document.contains(&reveal()));
    }

    #[test]
    fn writes_on_an_offline_machine_are_faded_with_its_state_and_reads_stay() {
        let offline = Facts { machine: "box".into(), local: false, offline: Some("box is offline".into()), ..facts() };
        let menu = labels(&entries(&Target::Folder("plans".into()), &offline, false));
        assert_eq!(
            menu,
            [
                "New folder here\u{2026} (faded: box is offline)",
                "Rename (faded: box is offline)",
                "Move to\u{2026} (faded: box is offline)",
                "Edit tags\u{2026} (faded: box is offline)",
                "-",
                "Open in terminal (faded: box is offline)",
                "Copy path",
                "Copy relative path",
                "-",
                "Delete folder (faded: box is offline)",
            ]
        );
    }

    #[test]
    fn a_folder_with_children_cannot_be_deleted_and_says_so() {
        let full = Facts { has_children: true, ..facts() };
        let menu = labels(&entries(&Target::Folder("plans".into()), &full, false));
        assert_eq!(menu.last().unwrap(), "Delete folder (faded: Only an empty folder can be deleted)");
        let document = labels(&entries(&Target::Document("plans/a.md".into()), &full, false));
        assert_eq!(document.last().unwrap(), "Delete", "children only matter to a folder");
    }

    #[test]
    fn a_machine_that_sends_no_root_fades_what_needs_the_path() {
        let old = Facts { root: None, ..facts() };
        let menu = labels(&entries(&Target::Document("a.md".into()), &old, false));
        assert!(menu.contains(&format!("{} (faded: {NO_ROOT})", reveal())), "{menu:?}");
        assert!(menu.contains(&format!("Copy path (faded: {NO_ROOT})")), "{menu:?}");
        assert!(menu.contains(&format!("Send to agent\u{2026} (faded: {NO_ROOT})")), "{menu:?}");
        assert_eq!(copy_path_text(&old, "a.md"), None);
    }

    fn session(id: &str, name: &str, machine: &str, state: &str, workspace: &str, status: &str) -> (String, Value) {
        let item = serde_json::json!({ "id": id, "name": name, "machine": machine, "state": state, "workspace": workspace, "terminals": [{ "role": "shell", "status": "blocked" }], "agents": [{ "name": "claude", "state": "running", "view": "terminal", "status": status }] });
        (id.to_owned(), item)
    }

    fn rows(list: Vec<(String, Value)>, many: bool) -> Vec<AgentChoice> {
        agent_choices(&list.into_iter().collect(), many, Some("local"), &Suggest::default())
    }

    #[test]
    fn agents_group_sessions_before_chats_by_name_and_skip_what_is_not_active() {
        let list = vec![
            session("s-2", "zeta", "local", "active", "", "idle"),
            session("c-1", "notes", "local", "active", "local/workspace/w", "idle"),
            session("s-1", "Alpha", "local", "active", "", "working"),
            session("s-3", "gone", "local", "stopped", "", "idle"),
            session("s-4", "new", "local", "creating", "", "idle"),
        ];
        let out = rows(list, false);
        assert_eq!(out.iter().map(|r| (r.name.as_str(), r.chat)).collect::<Vec<_>>(), [("Alpha", false), ("zeta", false), ("notes", true)]);
        assert!(out.iter().all(|r| r.machine.is_none()), "one machine shows no label");
    }

    /// t-wlio0z5o: the agent the reader is open beside comes first, then the document project's sessions and chats, the
    /// most recently active first, then the rest in their usual order.
    #[test]
    fn the_session_beside_the_reader_then_the_projects_sessions_come_first_with_a_reason() {
        let at = |(id, mut item): (String, Value), repo: &str, updated: &str| {
            item["repo"] = serde_json::json!(repo);
            item["updated_at"] = serde_json::json!(updated);
            (id, item)
        };
        let list = || {
            vec![
                at(session("s-1", "Alpha", "local", "active", "", "idle"), "acme/other", "2026-12-08T09:00:00Z"),
                at(session("s-2", "older", "local", "active", "", "idle"), "Acme/Recipes", "2026-12-08T07:00:00Z"),
                at(session("s-3", "newer", "local", "active", "", "idle"), "acme/recipes", "2026-12-08T08:00:00Z"),
                at(session("c-1", "Orchestrator", "local", "active", "local/workspace/orc:orchestration", "idle"), "", "2026-12-08T09:30:00Z"),
                at(session("c-2", "Recipes chat", "local", "active", "local/workspace/orc:orchestration", "idle"), "", "2026-12-08T06:00:00Z"),
                at(session("b-1", "remote", "box", "active", "", "idle"), "acme/recipes", "2026-12-08T09:59:00Z"),
            ]
        };
        let order = |suggest: &Suggest| agent_choices(&list().into_iter().collect(), false, None, suggest).iter().map(|r| (r.name.clone(), r.reason)).collect::<Vec<_>>();
        let repo = Some(("local".to_owned(), SuggestProject::Repo("acme/recipes".into())));
        let (beside, same) = (Some(Suggest::OPEN_BESIDE), Some(Suggest::SAME_PROJECT));
        let owned = |rows: &[(&str, Option<&'static str>)]| rows.iter().map(|(n, r)| ((*n).to_owned(), *r)).collect::<Vec<_>>();
        assert_eq!(
            order(&Suggest { beside: Some("c-2".into()), project: repo.clone() }),
            owned(&[("Recipes chat", beside), ("newer", same), ("older", same), ("Alpha", None), ("remote", None), ("Orchestrator", None)]),
            "beside first, then the project's by recent activity; a session of the repo on another machine is not the document's"
        );
        assert_eq!(order(&Suggest { beside: None, project: repo }), owned(&[("newer", same), ("older", same), ("Alpha", None), ("remote", None), ("Orchestrator", None), ("Recipes chat", None)]));
        let workspace = Some(("local".to_owned(), SuggestProject::Workspace("orchestration".into())));
        assert_eq!(order(&Suggest { beside: None, project: workspace })[..2], owned(&[("Orchestrator", same), ("Recipes chat", same)])[..], "a workspace's chats, plugin workspaces too");
        assert_eq!(order(&Suggest::default()), owned(&[("Alpha", None), ("newer", None), ("older", None), ("remote", None), ("Orchestrator", None), ("Recipes chat", None)]), "no hint: today's order");
    }

    #[test]
    fn a_blocked_agent_is_faded_waiting_and_a_working_one_can_be_picked() {
        let out = rows(vec![session("s-1", "a", "local", "active", "", "blocked"), session("s-2", "b", "local", "active", "", "working")], false);
        assert_eq!((out[0].status, out[0].disabled.as_deref()), (Some("blocked"), Some("Waiting on a prompt")));
        assert_eq!((out[1].status, out[1].disabled.as_deref()), (Some("working"), None));
        assert!(out[1].working());
    }

    #[test]
    fn a_session_on_another_machine_is_faded_with_the_documents_machine_and_labelled() {
        let out = rows(vec![session("box/s-1", "far", "box", "active", "", "idle"), session("s-2", "near", "local", "active", "", "idle")], true);
        let far = out.iter().find(|r| r.name == "far").unwrap();
        assert_eq!((far.machine.as_deref(), far.disabled.as_deref()), (Some("box"), Some("The document is on local")));
        let near = out.iter().find(|r| r.name == "near").unwrap();
        assert_eq!((near.machine.as_deref(), near.disabled.as_deref()), (Some("This computer"), None));
    }

    /// t-rb0s3yr9: "This computer" on every row said nothing when every session was local, though the app knew
    /// other machines.
    #[test]
    fn many_machines_label_no_row_while_every_session_is_on_one_of_them() {
        let out = rows(vec![session("s-1", "a", "local", "active", "", "idle"), session("c-1", "notes", "local", "active", "local/workspace/w", "idle")], true);
        assert!(out.iter().all(|r| r.machine.is_none()), "{out:?}");
    }

    #[test]
    fn the_session_machine_comes_from_the_item_or_the_id_prefix() {
        let items: BTreeMap<String, Value> = [session("box/s-1", "far", "box", "active", "", "idle")].into_iter().collect();
        assert_eq!(session_machine(&items, "box/s-1"), "box");
        assert_eq!(session_machine(&items, "lab/s-9"), "lab");
        assert_eq!(session_machine(&items, "s-2"), "local");
    }

    #[test]
    fn the_send_text_is_a_read_of_the_absolute_path() {
        assert_eq!(send_text("/srv/drive/a", "plans/x.md"), "Read /srv/drive/a/plans/x.md");
    }

    #[test]
    fn every_item_id_parses_back_to_its_action() {
        for action in ALL {
            assert_eq!(parse(action.id()), Some(action));
        }
        assert_eq!(parse("nope"), None);
    }

    #[test]
    fn a_markdown_or_html_document_offers_copy_share_link_after_its_copy_items_and_an_offline_machine_fades_it() {
        let doc = Target::Document("a.md".into());
        let shareable = Facts { markdown: true, shareable: true, ..facts() };
        let top = labels(&entries(&doc, &shareable, true));
        assert_eq!(&top[7..12], ["Copy path", "Copy relative path", "Copy as Markdown", "Save as Markdown\u{2026}", "Copy share link"], "{top:?}");
        assert!(labels(&entries(&doc, &shareable, false)).contains(&"Copy share link".to_owned()), "the row menu has it too");
        assert!(!labels(&entries(&doc, &facts(), false)).iter().any(|l| l.starts_with("Copy share link")), "an image or other file has nothing to share");
        assert!(!labels(&entries(&Target::Folder("plans".into()), &shareable, false)).iter().any(|l| l.starts_with("Copy share link")));
        let offline = Facts { machine: "box".into(), local: false, offline: Some("box is offline".into()), ..shareable };
        assert!(labels(&entries(&doc, &offline, false)).contains(&"Copy share link (faded: box is offline)".to_owned()));
        assert_eq!(parse("copy-share-link"), Some(Action::CopyShareLink));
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
        let entry = |path: &str, kind| Entry { path: path.into(), kind, title: None, modified: String::new(), tags: Vec::new() };
        assert_eq!(Target::of(&entry("plans", Kind::Dir)), Target::Folder("plans".into()));
        assert_eq!(Target::of(&entry("plans/a.md", Kind::Markdown)).path(), "plans/a.md");
        assert_eq!(Target::Root.path(), "");
    }

    fn dirs(paths: &[&str]) -> Vec<Entry> {
        let mut entries: Vec<Entry> = paths
            .iter()
            .map(|p| Entry { path: (*p).into(), kind: if p.ends_with('/') { Kind::Dir } else { Kind::Markdown }, title: None, modified: String::new(), tags: Vec::new() })
            .map(|mut e| {
                e.path = e.path.trim_end_matches('/').to_owned();
                e
            })
            .collect();
        crate::drive_view::data::sort_tree(&mut entries);
        entries
    }

    fn shown(choices: &[FolderChoice]) -> Vec<String> {
        choices.iter().map(|c| format!("{}{}{}", "  ".repeat(c.depth), c.label, if c.current { " (current)" } else { "" })).collect()
    }

    #[test]
    fn move_choices_list_the_project_first_then_folders_indented_by_depth_and_no_documents() {
        let entries = dirs(&["plans/", "plans/old/", "plans/a.md", "notes/", "z.md"]);
        let choices = move_choices(&entries, &Target::Document("z.md".into()), "", "ktrlr");
        assert_eq!(shown(&choices), ["ktrlr (current)", "  notes", "  plans", "    old"]);
        assert_eq!(choices[3].path, "plans/old");
    }

    #[test]
    fn move_choices_leave_out_the_moved_folders_own_subtree_but_not_a_sibling_that_shares_the_prefix() {
        let entries = dirs(&["plans/", "plans/old/", "plans/old/deep/", "plans/older/", "notes/"]);
        let choices = move_choices(&entries, &Target::Folder("plans/old".into()), "plans", "ktrlr");
        assert_eq!(shown(&choices), ["ktrlr", "  notes", "  plans (current)", "    older"]);
    }

    #[test]
    fn move_choices_flag_the_current_parent_wherever_it_is() {
        let entries = dirs(&["plans/", "plans/old/"]);
        let choices = move_choices(&entries, &Target::Document("plans/old/a.md".into()), "plans/old", "ktrlr");
        assert_eq!(choices.iter().filter(|c| c.current).map(|c| c.path.as_str()).collect::<Vec<_>>(), ["plans/old"]);
    }
}
