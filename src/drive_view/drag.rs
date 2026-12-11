//! Moving documents and folders in the Drive tree by dragging a row onto a folder, or onto the Files heading for the
//! project's top. It takes Move to's rules: the same project, and never a folder into itself. The daemon checks the
//! rest (nothing is overwritten) and its refusal shows as a toast.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::json;

use super::data::{Backend, Entry, FileError, Kind};
use super::{DriveEvent, DriveView, Write, Wrote, child_path};
use crate::settings::{self, color as c};
use crate::ui::{self, file_tree};

/// A Drive row in hand. Its own type, so no other tree or pane takes it.
#[derive(Clone)]
pub(super) struct DriveDrag {
    project: String,
    path: String,
    dir: bool,
    label: SharedString,
    width: Option<Pixels>,
    outside: Outside,
}

/// What a row's drag hands the system when it leaves the window, for Finder or another app to copy. The system takes
/// a real path, so another machine's file is fetched into a copy here while the drag is under way.
#[derive(Clone)]
pub(super) enum Outside {
    /// The file or folder itself, on this computer; the flag says it is a folder.
    Here(PathBuf, bool),
    /// A document of another machine.
    There(Arc<Fetch>),
    /// Nothing: another machine's folder, or a project whose daemon gave no root.
    Nothing,
}

/// How long a drag that leaves the window waits for another machine's file before it offers nothing.
const FETCH_WAIT: Duration = Duration::from_secs(2);

/// Copies older than this go when the next fetch starts: the app that took the drop has its own copy by then.
const KEEP_COPIES: Duration = Duration::from_secs(60 * 60);

/// Another machine's document, fetched (`drive.file` through the backend) into a copy under the app's own folder.
pub(super) struct Fetch {
    backend: Arc<dyn Backend>,
    project: String,
    path: String,
    started: AtomicBool,
    copy: Mutex<Option<Result<PathBuf, String>>>,
    done: Condvar,
}

impl Fetch {
    pub(super) fn new(backend: Arc<dyn Backend>, project: String, path: String) -> Arc<Fetch> {
        Arc::new(Fetch { backend, project, path, started: AtomicBool::new(false), copy: Mutex::new(None), done: Condvar::new() })
    }

    /// Starts the fetch once, off the UI thread.
    pub(super) fn start(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let fetch = self.clone();
        std::thread::spawn(move || {
            let copy = fetch.fetch();
            if let Err(e) = &copy {
                tracing::warn!("drag out of {}/{}: {e}", fetch.project, fetch.path);
            }
            *fetch.copy.lock().unwrap_or_else(|e| e.into_inner()) = Some(copy);
            fetch.done.notify_all();
        });
    }

    fn fetch(&self) -> Result<PathBuf, String> {
        let bytes = self.backend.file(&self.project, &self.path).map_err(|e| match e {
            FileError::NotFound(m) | FileError::Invalid(m) | FileError::Unavailable(m) => m,
        })?;
        let root = crate::mods::app_dir().join("drag-out");
        remove_old_copies(&root);
        static COPIES: AtomicU64 = AtomicU64::new(0);
        let dir = root.join(format!("{}-{}", std::process::id(), COPIES.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = self.path.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("file");
        let copy = dir.join(name);
        std::fs::write(&copy, bytes.bytes).map_err(|e| format!("{}: {e}", copy.display()))?;
        Ok(copy)
    }

    /// The copy, once fetched; waits up to `within` for it. None when it failed or is not there in time.
    pub(super) fn wait(&self, within: Duration) -> Option<PathBuf> {
        let copy = self.copy.lock().unwrap_or_else(|e| e.into_inner());
        let (copy, _) = self.done.wait_timeout_while(copy, within, |c| c.is_none()).unwrap_or_else(|e| e.into_inner());
        copy.as_ref().and_then(|c| c.as_ref().ok()).cloned()
    }
}

fn remove_old_copies(root: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > KEEP_COPIES);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

impl DriveDrag {
    /// What the drag offers outside the window: the file itself here, else another machine's copy, if it arrives.
    fn external(&self) -> Option<ExternalDragPayload> {
        let entry = match &self.outside {
            Outside::Here(path, dir) => (path.clone(), *dir),
            Outside::There(fetch) => (fetch.wait(FETCH_WAIT)?, false),
            Outside::Nothing => return None,
        };
        Some(ExternalDragPayload::Files(FileDragPaths::new([entry])))
    }
}

impl Render for DriveDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let name = self.path.rsplit('/').next().unwrap_or(&self.path);
        let icon = if self.dir { file_tree::for_folder(name, false) } else { file_tree::for_file(name) };
        let row = ui::tree::FILES
            .row(0, self.dir.then_some(false), file_tree::row_icon(icon), self.label.clone())
            .debug_selector(|| "drive-drag".into())
            .when_some(self.width, |d, w| d.w(w))
            .text_color(c("foreground"));
        ui::lifted_row(row)
    }
}

/// Where `path` lands when it is dropped on `folder` (empty: the project's top), or None when the drop would not move
/// it (it is in that folder already) or would put a folder inside itself.
pub(super) fn landing(path: &str, folder: &str) -> Option<String> {
    let into_itself = folder == path || folder.starts_with(&format!("{path}/"));
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    (!into_itself && parent != folder).then(|| child_path(folder, name))
}

impl DriveView {
    /// Makes a tree row draggable; a folder row also takes drops.
    pub(super) fn draggable(&self, row: Stateful<Div>, entry: &Entry, cx: &mut Context<Self>) -> Stateful<Div> {
        let Some(project) = self.project.clone() else { return row };
        let anchor = format!("drive-drag-{}", entry.path);
        let dir = entry.kind == Kind::Dir;
        let outside = self.outside(&project, &entry.path, dir);
        let drag = DriveDrag { project: project.clone(), path: entry.path.clone(), dir, label: entry.label().to_owned().into(), width: None, outside };
        let anchors = self.anchors.clone();
        let tracked = anchor.clone();
        let row = row
            .child(self.anchors.track(anchor))
            .on_drag(drag, move |drag, _, _, cx| {
                // Another machine's file starts on its way here as the drag starts, so it is ready when the drag leaves.
                if let Outside::There(fetch) = &drag.outside {
                    fetch.start();
                }
                let width = anchors.bounds(&tracked).map(|b| b.size.width);
                cx.new(|_| DriveDrag { width, ..drag.clone() })
            })
            .external_drag_payload(|drag: &DriveDrag, _, _| drag.external());
        if entry.kind != Kind::Dir {
            return row;
        }
        let row = self.file_drop_target(row, entry.path.clone(), cx);
        self.drop_target(row, project, entry.path.clone(), cx)
    }

    /// What a row dragged out of the window gives the system (Finder copies it, never moves it).
    fn outside(&self, project: &str, path: &str, dir: bool) -> Outside {
        let facts = self.facts(project, false);
        match (facts.local, facts.root) {
            (true, Some(root)) => Outside::Here(PathBuf::from(super::actions::join(&root, path)), dir),
            (false, Some(_)) if !dir => Outside::There(Fetch::new(self.backend.clone(), project.to_owned(), path.to_owned())),
            _ => Outside::Nothing,
        }
    }

    /// A folder (empty: the project's top) that takes a dragged row: a `drag` border while one it can take is over it.
    pub(super) fn drop_target(&self, target: Stateful<Div>, project: String, folder: String, cx: &mut Context<Self>) -> Stateful<Div> {
        let (over_project, over_folder) = (project.clone(), folder.clone());
        target
            .drag_over::<DriveDrag>(
                move |style, drag, _, _| {
                    if drag.project == over_project && landing(&drag.path, &over_folder).is_some() { style.border_1().border_color(c(settings::DRAG)) } else { style }
                },
            )
            .on_drop(cx.listener(move |this, drag: &DriveDrag, window, cx| {
                if drag.project == project {
                    this.drop_into(drag.path.clone(), &folder, window, cx);
                }
            }))
    }

    /// Moves `path` into `folder` and offers to put it back.
    pub(super) fn drop_into(&mut self, path: String, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(to)) = (self.project.clone(), landing(&path, folder)) else { return };
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        let place = if folder.is_empty() { "the top of the project".to_owned() } else { folder.to_owned() };
        let asked = project.clone();
        self.write(project, Write::Move { path, to, rename: false }, window, cx, move |this, result, _, cx| match result {
            Ok(Wrote::Moved(moved)) if moved.moved => {
                let undo = json!({ "project": asked, "path": moved.to, "to": moved.from });
                let actions = json!([{ "label": "Undo", "name": "drive.move", "args": undo }]);
                cx.emit(DriveEvent::Toast(json!({ "title": format!("Moved {name} to {place}"), "level": "info", "actions": actions })));
            }
            Ok(_) => {}
            Err(e) => this.notice(&format!("Couldn't move {name}"), &e.message, true, cx),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::landing;

    #[test]
    fn a_drop_lands_in_the_folder_unless_it_is_there_already_or_inside_itself() {
        assert_eq!(landing("plans/a.md", "notes").as_deref(), Some("notes/a.md"));
        assert_eq!(landing("plans/a.md", "").as_deref(), Some("a.md"), "the Files heading is the project's top");
        assert_eq!(landing("a.md", "plans").as_deref(), Some("plans/a.md"));
        assert_eq!(landing("plans", "notes/old").as_deref(), Some("notes/old/plans"), "a folder moves with its name");
        assert_eq!(landing("plans/a.md", "plans"), None, "already in that folder");
        assert_eq!(landing("a.md", ""), None, "already at the top");
        assert_eq!(landing("plans", "plans"), None, "not onto itself");
        assert_eq!(landing("plans", "plans/old"), None, "not into a folder inside itself");
        assert_eq!(landing("plans", "plans-old").as_deref(), Some("plans-old/plans"), "a name that only starts the same is another folder");
    }
}

#[cfg(test)]
mod outside_tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use gpui::ExternalDragPayload;

    use super::{Backend, DriveDrag, Entry, Fetch, FileError, Outside};
    use crate::drive_view::data::{Document, FileBytes, Moved, NoDaemon, Projects, ReadError, WriteError};

    /// Answers one document's bytes, after the test lets it.
    struct Slow(Mutex<std::sync::mpsc::Receiver<()>>);

    impl Backend for Slow {
        fn projects(&self) -> Result<Projects, String> {
            NoDaemon.projects()
        }
        fn list(&self, project: &str) -> Result<Vec<Entry>, String> {
            NoDaemon.list(project)
        }
        fn read(&self, project: &str, path: &str) -> Result<Document, ReadError> {
            NoDaemon.read(project, path)
        }
        fn file(&self, _: &str, path: &str) -> Result<FileBytes, FileError> {
            let _ = self.0.lock().unwrap().recv();
            if path.ends_with("gone.md") {
                return Err(FileError::NotFound("gone".into()));
            }
            Ok(FileBytes { bytes: b"# plan".to_vec(), mime: "text/markdown".into(), modified: String::new() })
        }
        fn mkdir(&self, project: &str, path: &str) -> Result<Vec<String>, WriteError> {
            NoDaemon.mkdir(project, path)
        }
        fn move_to(&self, project: &str, path: &str, to: &str, rename: bool) -> Result<Moved, WriteError> {
            NoDaemon.move_to(project, path, to, rename)
        }
        fn delete(&self, project: &str, path: &str) -> Result<(), WriteError> {
            NoDaemon.delete(project, path)
        }
    }

    fn fetch(path: &str) -> (Arc<Fetch>, std::sync::mpsc::Sender<()>) {
        let (go, wait) = std::sync::mpsc::channel();
        (Fetch::new(Arc::new(Slow(Mutex::new(wait))), "box/drive/shared".into(), path.into()), go)
    }

    #[test]
    fn another_machines_file_is_offered_once_its_copy_is_here() {
        let (plan, go) = fetch("plans/a.md");
        plan.start();
        plan.start();
        assert_eq!(plan.wait(Duration::from_millis(10)), None, "not here yet: the drag offers nothing so far");
        go.send(()).unwrap();
        let copy = plan.wait(Duration::from_secs(30)).expect("the copy arrives");
        assert_eq!((copy.file_name().and_then(|n| n.to_str()), std::fs::read(&copy).unwrap()), (Some("a.md"), b"# plan".to_vec()));
        assert!(copy.starts_with(crate::mods::app_dir().join("drag-out")), "{}", copy.display());
        let _ = std::fs::remove_dir_all(copy.parent().unwrap());
    }

    #[test]
    fn a_file_that_fails_to_arrive_offers_nothing() {
        let (gone, go) = fetch("plans/gone.md");
        gone.start();
        go.send(()).unwrap();
        assert_eq!(gone.wait(Duration::from_secs(30)), None);
    }

    #[test]
    fn a_file_here_is_offered_as_it_is() {
        let drag = DriveDrag { project: "local/drive/x".into(), path: "a.md".into(), dir: false, label: "a".into(), width: None, outside: Outside::Here(PathBuf::from("/d/a.md"), false) };
        let Some(ExternalDragPayload::Files(files)) = drag.external() else { panic!("a file here is offered") };
        assert_eq!(files.entries(), [(PathBuf::from("/d/a.md"), false)]);
        let nothing = DriveDrag { outside: Outside::Nothing, ..drag };
        assert!(nothing.external().is_none());
    }
}
