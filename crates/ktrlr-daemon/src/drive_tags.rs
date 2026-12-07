//! Tags on this machine's Drive documents and folders. A Drive item's id is its project id with its path,
//! `local/drive/<project>/<path>`, and the project id alone is the project folder. The tag table keys it by
//! `<project>/<path>`.
//!
//! Tags follow `drive.move` and go when the item goes, through the same `drive.changed` stream the watcher feeds, so a
//! delete by an op and one by a shell are handled alike. A shell `mv` looks like a delete and a create, so it drops them.

use std::collections::HashMap;

use ktrlr_drive::{DriveError, Root};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::{Value, json};
use sessions::{ItemKind, LOCAL_MACHINE};

use crate::{Inner, State};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Item {
    pub project: String,
    /// Empty for the project folder.
    pub path: String,
}

impl Item {
    fn from_target(target: &str) -> Option<Item> {
        let (project, path) = ktrlr_drive::split_project(target)?;
        Some(Item { project: project.to_owned(), path: path.to_owned() })
    }

    pub(crate) fn target(&self) -> String {
        join(&self.project, &self.path)
    }

    pub(crate) fn id(&self) -> String {
        format!("{LOCAL_MACHINE}/drive/{}", self.target())
    }
}

fn join(project: &str, path: &str) -> String {
    if path.is_empty() { project.to_owned() } else { format!("{project}/{path}") }
}

/// Whether `target` is `prefix` or lies under it.
fn under(target: &str, prefix: &str) -> bool {
    target.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// A tag op's id: the hub hands this machine's items over as `drive/<project>/<path>`, and a caller may still say `local/`.
pub(crate) fn parse(id: &str) -> Result<Item, RpcError> {
    let invalid = || RpcError::new(ErrorKind::Invalid, format!("{id:?} is not a Drive item")).hint("a Drive item is its project id with its path: <machine>/drive/<project>/<path>, for example local/drive/hay-kot/ktrlr/plans/a.md");
    let rest = id.strip_prefix(&format!("{LOCAL_MACHINE}/")).unwrap_or(id);
    let Some(full) = rest.strip_prefix("drive/") else {
        if let Some((machine, _)) = rest.split_once("/drive/") {
            return Err(RpcError::new(ErrorKind::NotFound, format!("no linked machine {machine:?}")).hint("ktrl machine list shows the machines"));
        }
        return Err(invalid());
    };
    Item::from_target(full).ok_or_else(invalid)
}

/// A `tag.changed` row, with the project id and path so a client can open it.
pub(crate) fn row(item: &Item, tags: &[String]) -> Value {
    json!({ "kind": "drive", "id": item.id(), "project": format!("{LOCAL_MACHINE}/drive/{}", item.project), "path": item.path, "tags": tags })
}

fn publish(state: &mut State, item: &Item, tags: &[String]) {
    state.hub.publish(Topic::Tags, "tag.changed", row(item, tags));
}

/// This machine's tagged Drive targets with their tags.
fn tagged(state: &State) -> HashMap<String, Vec<String>> {
    match state.sessions.tagged(ItemKind::Drive) {
        Ok(rows) => rows.into_iter().filter(|(machine, _, _)| machine == LOCAL_MACHINE).map(|(_, target, tags)| (target, tags)).collect(),
        Err(e) => {
            tracing::error!(error = %e, "cannot read the tagged Drive items");
            HashMap::new()
        }
    }
}

/// The tags of `project`'s folder and of each path in it, for `drive.projects` and `drive.list`.
pub(crate) fn of_project(state: &State, project: &str) -> (Vec<String>, HashMap<String, Vec<String>>) {
    let mut own = Vec::new();
    let mut paths = HashMap::new();
    for (target, tags) in tagged(state) {
        if target == project {
            own = tags;
        } else if let Some(path) = target.strip_prefix(project).and_then(|rest| rest.strip_prefix('/')) {
            paths.insert(path.to_owned(), tags);
        }
    }
    (own, paths)
}

/// The tagged Drive items, for the `tags` topic's snapshot.
pub(crate) fn snapshot(state: &State) -> Vec<Value> {
    let mut rows: Vec<(String, Vec<String>)> = tagged(state).into_iter().collect();
    rows.sort();
    rows.into_iter().filter_map(|(target, tags)| Some(row(&Item::from_target(&target)?, &tags))).collect()
}

/// Whether the item is gone for good. A project folder that is not there (a `drive.root` typo, a volume not mounted) says nothing about
/// what was in it, so its items keep their tags.
fn is_gone(root: &Root, item: &Item) -> bool {
    let gone = |e: &DriveError| matches!(e, DriveError::NotFound(_) | DriveError::Invalid(_));
    match root.stat(&item.project, "") {
        Ok(_) if item.path.is_empty() => false,
        Ok(_) => root.stat(&item.project, &item.path).is_err_and(|e| gone(&e)),
        Err(_) => false,
    }
}

/// Carries tags along `moves` and drops the tags of items that changed and are gone, telling subscribers. `project` is the project id a
/// `drive.changed` names; None checks every tagged item, as after a root change.
pub(crate) fn follow_changes(inner: &Inner, project: Option<&str>, paths: &[String], moves: &[(String, String)]) {
    let tagged = tagged(&inner.state());
    if tagged.is_empty() {
        return;
    }
    let project = match project.map(crate::drive::local_project) {
        None => None,
        Some(Ok(project)) => Some(project),
        Some(Err(_)) => return,
    };
    let mut moved: Vec<(String, String)> = Vec::new();
    if let Some(project) = project {
        for (from, to) in moves {
            let (from, to) = (join(project, from), join(project, to));
            moved.extend(tagged.keys().filter(|t| under(t, &from)).map(|t| (t.clone(), format!("{to}{}", &t[from.len()..]))));
        }
    }
    let changed = |target: &str| match project {
        None => true,
        Some(project) => paths.iter().any(|path| path == "*" || under(target, &join(project, path))),
    };
    let root = crate::drive::root(inner);
    let gone: Vec<Item> = tagged
        .keys()
        .filter(|t| !moved.iter().any(|(old, _)| old == *t) && changed(t))
        .filter_map(|t| Item::from_target(t))
        .filter(|item| is_gone(&root, item))
        .collect();
    if moved.is_empty() && gone.is_empty() {
        return;
    }
    let mut state = inner.state();
    if let Err(e) = state.sessions.move_item_tags(LOCAL_MACHINE, ItemKind::Drive, &moved) {
        tracing::warn!(error = %e, "the tags of a moved Drive item did not move with it");
        return;
    }
    for (old, new) in &moved {
        let (Some(old), Some(new)) = (Item::from_target(old), Item::from_target(new)) else { continue };
        publish(&mut state, &old, &[]);
        match state.sessions.item_tags((LOCAL_MACHINE, ItemKind::Drive, &new.target())) {
            Ok(tags) => publish(&mut state, &new, &tags),
            Err(e) => tracing::warn!(error = %e, "cannot read a moved Drive item's tags"),
        }
    }
    for item in gone {
        match state.sessions.set_item_tags((LOCAL_MACHINE, ItemKind::Drive, &item.target()), &[]) {
            Ok(_) => publish(&mut state, &item, &[]),
            Err(e) => tracing::warn!(error = %e, "cannot drop the tags of a Drive item that is gone"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Item, parse, under};

    #[test]
    fn an_id_names_the_project_and_the_path_under_it() {
        let item = |project: &str, path: &str| Item { project: project.into(), path: path.into() };
        assert_eq!(parse("drive/hay-kot/ktrlr/plans/a.md").unwrap(), item("hay-kot/ktrlr", "plans/a.md"));
        assert_eq!(parse("local/drive/shared/notes.md").unwrap(), item("shared", "notes.md"));
        assert_eq!(parse("local/drive/workspaces/home").unwrap(), item("workspaces/home", ""));
        assert_eq!(parse("local/drive/workspaces/home").unwrap().id(), "local/drive/workspaces/home");
        assert_eq!(item("hay-kot/ktrlr", "plans").target(), "hay-kot/ktrlr/plans");
        assert_eq!(parse("box/drive/shared/x.md").unwrap_err().kind(), ktrlr_proto::ErrorKind::NotFound, "a machine that is not linked");
        assert_eq!(parse("local/drive/hay-kot").unwrap_err().kind(), ktrlr_proto::ErrorKind::Invalid);
        assert_eq!(parse("plans/a.md").unwrap_err().kind(), ktrlr_proto::ErrorKind::Invalid);
        assert!(under("p/q/plans/a.md", "p/q/plans") && under("p/q/plans", "p/q/plans") && !under("p/q/plans2", "p/q/plans"));
    }
}
