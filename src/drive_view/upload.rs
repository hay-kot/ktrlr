//! Copying files from this computer into Drive: dropped from Finder onto a folder, or pasted. The app reads the files
//! and sends each through `drive.upload`, which writes it on the project's machine, so a remote project takes them too.
//! A dropped folder is made with `drive.mkdir` and its files follow. Nothing is replaced: a name that is taken gets a
//! number (`notes 2.md`), as Finder does.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::*;

use super::DriveView;
use super::data::Backend;
use super::child_path;
use crate::settings::{self, color as c};

/// `drive.upload`'s limit for one file.
const MAX_FILE: u64 = 8 * 1024 * 1024;

/// What a drop or a paste makes: folders first, parents before their children, then each file and where it goes.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Plan {
    pub dirs: Vec<String>,
    pub files: Vec<(PathBuf, String)>,
}

/// The plan for copying `paths` into `folder` (empty: the project's top). `taken` holds every path in the project and
/// gets the new ones, so two dropped files with one name both land. Hidden files inside a dropped folder stay behind:
/// Drive takes no hidden names.
pub(super) fn plan(paths: &[PathBuf], folder: &str, taken: &mut HashSet<String>) -> Plan {
    let mut plan = Plan::default();
    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let target = free_path(taken, folder, name, path.is_dir());
        add(path, target, taken, &mut plan);
    }
    plan
}

fn add(path: &Path, target: String, taken: &mut HashSet<String>, plan: &mut Plan) {
    taken.insert(target.clone());
    if !path.is_dir() {
        plan.files.push((path.to_owned(), target));
        return;
    }
    plan.dirs.push(target.clone());
    let Ok(read) = std::fs::read_dir(path) else { return };
    let mut children: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
    children.sort();
    for child in children {
        let Some(name) = child.file_name().and_then(|n| n.to_str()).filter(|n| !n.starts_with('.')) else { continue };
        add(&child, child_path(&target, name), taken, plan);
    }
}

/// `name` in `folder`, or the first `stem 2.ext`, `stem 3.ext`... that is free. A folder keeps its whole name.
fn free_path(taken: &HashSet<String>, folder: &str, name: &str, dir: bool) -> String {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !dir && !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    std::iter::once(name.to_owned())
        .chain((2..).map(|n| format!("{stem} {n}{ext}")))
        .map(|name| child_path(folder, &name))
        .find(|path| !taken.contains(path))
        .expect("an unbounded range finds a free name")
}

/// What a copy did: the Drive paths written, and each file that failed with why.
#[derive(Debug, Default)]
pub(super) struct Copied {
    pub files: Vec<String>,
    pub failed: Vec<(String, String)>,
}

/// Runs a plan: the folders, then each file. A failed folder fails the files in it, not the rest.
fn copy(backend: &Arc<dyn Backend>, project: &str, plan: Plan) -> Copied {
    let mut copied = Copied::default();
    let mut missing: Vec<String> = Vec::new();
    for dir in &plan.dirs {
        if missing.iter().any(|m| dir.starts_with(&format!("{m}/"))) {
            continue;
        }
        if let Err(e) = backend.mkdir(project, dir) {
            copied.failed.push((dir.clone(), e.message));
            missing.push(dir.clone());
        }
    }
    for (source, target) in plan.files {
        if missing.iter().any(|m| target.starts_with(&format!("{m}/"))) {
            continue;
        }
        let read = match std::fs::metadata(&source) {
            Ok(meta) if meta.len() > MAX_FILE => Err(format!("it is {} MB; Drive takes files up to 8 MB", meta.len().div_ceil(1024 * 1024))),
            _ => std::fs::read(&source).map_err(|e| e.to_string()),
        };
        match read.and_then(|bytes| backend.upload(project, &target, &bytes).map_err(|e| e.message)) {
            Ok(path) => copied.files.push(path),
            Err(why) => copied.failed.push((target, why)),
        }
    }
    copied
}

impl DriveView {
    /// A folder (empty: the project's top) that takes files dropped from outside the app.
    pub(super) fn file_drop_target(&self, target: Stateful<Div>, folder: String, cx: &mut Context<Self>) -> Stateful<Div> {
        target
            .drag_over::<ExternalPaths>(|style, _, _, _| style.border_1().border_color(c(settings::DRAG)))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| this.copy_in(paths.paths().to_vec(), folder.clone(), window, cx)))
    }

    /// Copies files from this computer into `folder` of the shown project, then says what it did. One file opens.
    pub(super) fn copy_in(&mut self, paths: Vec<PathBuf>, folder: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else { return };
        if paths.is_empty() {
            return;
        }
        let mut taken: HashSet<String> = match &self.entries {
            crate::ui::Load::Ready(entries) => entries.iter().map(|e| e.path.clone()).collect(),
            _ => HashSet::new(),
        };
        let asked = project.clone();
        let place = if folder.is_empty() { "the top of the project".to_owned() } else { folder.clone() };
        self.load(
            window,
            cx,
            move |backend| {
                let plan = plan(&paths, &folder, &mut taken);
                let made_dirs = !plan.dirs.is_empty();
                (copy(&backend, &project, plan), made_dirs)
            },
            move |this, (copied, made_dirs): (Copied, bool), window, cx| {
                if this.project.as_deref() != Some(asked.as_str()) {
                    return;
                }
                this.load_entries(window, cx);
                let count = crate::confirm::count(copied.files.len(), "file");
                if copied.failed.is_empty() {
                    match copied.files.as_slice() {
                        [one] if !made_dirs => this.open(Some(asked), Some(one.clone()), window, cx),
                        _ => this.notice(&format!("Copied {count} to {place}"), "", false, cx),
                    }
                    return;
                }
                let why: Vec<String> = copied.failed.iter().map(|(path, why)| format!("{path}: {why}")).collect();
                let title = if copied.files.is_empty() { format!("Couldn't copy into {place}") } else { format!("Copied {count}; {} failed", copied.failed.len()) };
                this.notice(&title, &why.join("\n"), true, cx);
            },
        );
    }

    /// Cmd+V with files on the clipboard copies them into the open document's folder, or the top of the project.
    /// Answers false when the clipboard holds no files, so the paste goes on to an image.
    pub(super) fn paste_files(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.project.is_none() || self.file.is_some() {
            return false;
        }
        let Some(paths) = cx.read_from_clipboard().and_then(|item| {
            item.into_entries().find_map(|entry| match entry {
                ClipboardEntry::ExternalPaths(paths) => Some(paths.paths().to_vec()),
                _ => None,
            })
        }) else {
            return false;
        };
        let folder = self.path.as_deref().and_then(|p| p.rsplit_once('/')).map(|(dir, _)| dir.to_owned()).unwrap_or_default();
        self.copy_in(paths, folder, window, cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{free_path, plan};

    fn taken(paths: &[&str]) -> HashSet<String> {
        paths.iter().map(|p| (*p).to_owned()).collect()
    }

    #[test]
    fn a_taken_name_gets_the_next_free_number_and_a_folder_keeps_its_dots() {
        let held = taken(&["notes/a.md", "notes/a 2.md", "v1.2"]);
        assert_eq!(free_path(&held, "notes", "a.md", false), "notes/a 3.md");
        assert_eq!(free_path(&held, "notes", "b.md", false), "notes/b.md");
        assert_eq!(free_path(&held, "", "v1.2", true), "v1.2 2", "a folder's dot is part of its name");
        assert_eq!(free_path(&taken(&[".env"]), "", ".env", false), ".env 2", "a name that is all extension keeps it whole");
    }

    #[test]
    fn a_dropped_folder_is_made_before_its_files_and_hidden_files_stay_behind() {
        let dir = crate::test_tmp().join(format!("ktrlr-drive-drop-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shots = dir.join("shots");
        std::fs::create_dir_all(shots.join("old")).unwrap();
        std::fs::write(shots.join("a.png"), b"png").unwrap();
        std::fs::write(shots.join("old/b.png"), b"png").unwrap();
        std::fs::write(shots.join(".DS_Store"), b"x").unwrap();
        let note = dir.join("a.md");
        std::fs::write(&note, b"# a").unwrap();
        let mut held = taken(&["plans", "plans/a.md"]);
        let made = plan(&[shots.clone(), note.clone()], "plans", &mut held);
        assert_eq!(made.dirs, ["plans/shots", "plans/shots/old"]);
        assert_eq!(made.files, [(shots.join("a.png"), "plans/shots/a.png".to_owned()), (shots.join("old/b.png"), "plans/shots/old/b.png".to_owned()), (note, "plans/a 2.md".to_owned())]);
        assert!(held.contains("plans/a 2.md"), "a second drop of the same file picks the next number");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
