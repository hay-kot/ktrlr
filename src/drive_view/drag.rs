//! Moving documents and folders in the Drive tree by dragging a row onto a folder, or onto the Files heading for the
//! project's top. It takes Move to's rules: the same project, and never a folder into itself. The daemon checks the
//! rest (nothing is overwritten) and its refusal shows as a toast.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::json;

use super::data::{Entry, Kind};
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
        let drag = DriveDrag { project: project.clone(), path: entry.path.clone(), dir: entry.kind == Kind::Dir, label: entry.label().to_owned().into(), width: None };
        let anchors = self.anchors.clone();
        let tracked = anchor.clone();
        let row = row.child(self.anchors.track(anchor)).on_drag(drag, move |drag, _, _, cx| {
            let width = anchors.bounds(&tracked).map(|b| b.size.width);
            cx.new(|_| DriveDrag { width, ..drag.clone() })
        });
        if entry.kind != Kind::Dir {
            return row;
        }
        let row = self.file_drop_target(row, entry.path.clone(), cx);
        self.drop_target(row, project, entry.path.clone(), cx)
    }

    /// A folder (empty: the project's top) that takes a dragged row: a `drag` border while one it can take is over it.
    pub(super) fn drop_target(&self, target: Stateful<Div>, project: String, folder: String, cx: &mut Context<Self>) -> Stateful<Div> {
        let (over_project, over_folder) = (project.clone(), folder.clone());
        target
            .drag_over::<DriveDrag>(move |style, drag, _, _| {
                if drag.project == over_project && landing(&drag.path, &over_folder).is_some() {
                    style.border_1().border_color(c(settings::DRAG))
                } else {
                    style
                }
            })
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
