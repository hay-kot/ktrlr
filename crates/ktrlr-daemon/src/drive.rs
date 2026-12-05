//! The `drive.*` handlers: this machine's Drive root, read from disk on every call.
//!
//! Nothing is cached, so an edit of `drive.root` in daemon.json applies to the next call.

use std::path::PathBuf;

use ktrlr_drive::{DriveError, Root};
use ktrlr_ops::core::drive::{DriveEntry, DriveList, DriveListOut, DriveProject, DriveProjects, DriveProjectsOut, DriveRead, DriveReadOut, EntryKind, ProjectKind};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};

use crate::agent_workspaces::expand_home;
use crate::{Inner, Router, lock};

/// The folder `drive.root` names, or `drive` in the data home.
pub(crate) fn root_path(inner: &Inner) -> PathBuf {
    match &lock(&inner.config).drive.root {
        Some(root) => expand_home(root),
        None => inner.options.paths.data_home.join("drive"),
    }
}

fn root(inner: &Inner) -> Root {
    Root::new(root_path(inner))
}

fn error(error: DriveError) -> RpcError {
    match error {
        DriveError::NotFound(message) => RpcError::new(ErrorKind::NotFound, message).hint("drive.list shows the documents of a project"),
        DriveError::Invalid(message) => RpcError::new(ErrorKind::Invalid, message),
        DriveError::TooLarge { .. } => RpcError::new(ErrorKind::Invalid, error.to_string()),
        DriveError::Io { .. } => {
            tracing::error!(%error, "drive read failed");
            RpcError::new(ErrorKind::Internal, error.to_string())
        }
    }
}

fn only_local(machine: &str) -> Result<(), RpcError> {
    if machine == LOCAL {
        return Ok(());
    }
    Err(RpcError::new(ErrorKind::NotFound, format!("no linked machine {machine:?}")).hint("ktrl machine list shows the machines"))
}

/// `<machine>/drive/<project>` to its project folder. A bare project has no machine and is invalid:
/// a missing machine is never read as local.
fn local_project(id: &str) -> Result<&str, RpcError> {
    let (machine, rest) = id.split_once('/').unwrap_or((id, ""));
    let Some(project) = rest.strip_prefix("drive/").filter(|p| !p.is_empty()) else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{id:?} is not a project id")).hint("use the id drive.projects gives: <machine>/drive/<project>"));
    };
    only_local(machine)?;
    Ok(project)
}

fn project_id(project: &str) -> String {
    format!("{LOCAL}/drive/{project}")
}

fn entry_kind(kind: ktrlr_drive::EntryKind) -> EntryKind {
    match kind {
        ktrlr_drive::EntryKind::Dir => EntryKind::Dir,
        ktrlr_drive::EntryKind::Markdown => EntryKind::Markdown,
        ktrlr_drive::EntryKind::Html => EntryKind::Html,
        ktrlr_drive::EntryKind::Other => EntryKind::Other,
    }
}

fn project_kind(kind: ktrlr_drive::ProjectKind) -> ProjectKind {
    match kind {
        ktrlr_drive::ProjectKind::Repo => ProjectKind::Repo,
        ktrlr_drive::ProjectKind::Shared => ProjectKind::Shared,
        ktrlr_drive::ProjectKind::Workspace => ProjectKind::Workspace,
    }
}

pub fn drive_handlers(router: &mut Router) {
    router.bind_free::<DriveProjects>(|inner, _, input| {
        if let Some(machine) = input.machine.as_deref() {
            only_local(machine)?;
        }
        let projects = root(inner)
            .projects()
            .map_err(error)?
            .into_iter()
            .map(|p| DriveProject { id: project_id(&p.path), machine: LOCAL.to_owned(), kind: project_kind(p.kind), name: p.name, documents: p.documents })
            .collect();
        Ok(DriveProjectsOut { projects, machines: Vec::new() })
    });

    router.bind_free::<DriveList>(|inner, _, input| {
        let entries = root(inner)
            .list(local_project(&input.project)?)
            .map_err(error)?
            .into_iter()
            .map(|e| DriveEntry { path: e.path, kind: entry_kind(e.kind), title: e.title, modified: e.modified, size: e.size })
            .collect();
        Ok(DriveListOut { project: input.project, entries })
    });

    router.bind_free::<DriveRead>(|inner, _, input| {
        let doc = root(inner).read(local_project(&input.project)?, &input.path).map_err(error)?;
        Ok(DriveReadOut { project: input.project, path: input.path, kind: entry_kind(doc.kind), title: doc.title, front_matter: doc.front_matter, body: doc.body, modified: doc.modified })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_ids_need_a_machine() {
        assert_eq!(local_project("local/drive/hay-kot/ktrlr").unwrap(), "hay-kot/ktrlr");
        assert_eq!(local_project("local/drive/shared").unwrap(), "shared");
        for bare in ["hay-kot/ktrlr", "shared", "local/drive/", "local/drive", "local/hay-kot/ktrlr", ""] {
            assert_eq!(local_project(bare).unwrap_err().kind(), ErrorKind::Invalid, "{bare}");
        }
        assert_eq!(local_project("box/drive/shared").unwrap_err().kind(), ErrorKind::NotFound);
    }
}
