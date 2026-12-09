//! `piece.rename`: changes the id of a workflow or an agent workspace of this machine and moves every row its id keys. The hub has
//! already sent a call for another machine there, so `machine` is `local` here.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::inbox::workflow;
use ktrlr_ops::agent::pieces::{PieceKind, PieceRename, PieceRenameIn, PieceRenameOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::plugins::Piece;
use crate::workflow_starts::NODE_PROP;
use crate::{Inner, Router};

/// The databases a rename writes, copied before it starts.
const BACKED_UP: [&str; 3] = ["inbox.db", "sessions.db", "memories.db"];

pub fn piece_handlers(router: &mut Router) {
    router.bind_free::<PieceRename>(|inner, _, input| rename(inner, &input));
}

fn rename(inner: &Arc<Inner>, input: &PieceRenameIn) -> Result<PieceRenameOut, RpcError> {
    if input.machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon renames its own pieces, not {:?}'s", input.machine)).hint("the hub sends a call for another machine there"));
    }
    let (from, to) = (input.from.trim(), input.to.trim());
    if from == to {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{from:?} is already the {}'s id", input.kind.as_str())));
    }
    if input.kind == PieceKind::Workflow {
        let plugin = |id: &str| id.split_once(':').map(|(plugin, _)| plugin.to_owned());
        if plugin(from).is_none() || plugin(from) != plugin(to) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{from:?} to {to:?}: a rename keeps the workflow in its plugin, so both ids are <plugin>:<name> of one plugin"))
                .hint("ktrl workflow to-plugin moves a workflow to another plugin"));
        }
        if !workflow::valid_id(to) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{to:?} is not a workflow id: use letters, digits, '-', '_' and '.' after the plugin")));
        }
        refuse_live_sessions(inner, from)?;
    }
    let backup = back_up(inner, input.kind, from)?;
    match input.kind {
        PieceKind::Workflow => crate::inbox::rename_workflow_id(inner, from, to, None)?,
        PieceKind::Workspace => crate::agent_workspaces::rename_key(inner, from, to)?,
    }
    move_job_switches(inner, input.kind, from, to)?;
    Ok(PieceRenameOut { machine: LOCAL.to_owned(), kind: input.kind, from: from.to_owned(), to: to.to_owned(), backup: backup.to_string_lossy().into_owned() })
}

/// A job's switch is keyed by its piece's id, so it moves with the rename: the job keeps running where it ran.
pub(crate) fn move_job_switches(inner: &Arc<Inner>, kind: PieceKind, from: &str, to: &str) -> Result<(), RpcError> {
    let moved = crate::plugins::rename_jobs(inner, |job| match kind {
        PieceKind::Workflow => (job == Piece::Workflow(from).job()).then(|| Piece::Workflow(to).job()),
        PieceKind::Workspace => job.strip_prefix(&format!("schedule:{from}#")).map(|schedule| Piece::Schedule { workspace: to, id: schedule }.job()),
    });
    moved.map_err(|e| {
        RpcError::new(ErrorKind::Unavailable, format!("the {} is renamed, but its job switches did not move: {}", kind.as_str(), e.message))
            .hint("its jobs show as new: switch them on again with ktrl plugin job set")
    })
}

/// The live count of a start node reads its sessions' node prop, and a machine keeps that prop in its own store, which a rename here
/// cannot reach. So a workflow with a session active or being made on any machine its start nodes use is not renamed.
pub(crate) fn refuse_live_sessions(inner: &Arc<Inner>, workflow: &str) -> Result<(), RpcError> {
    let prefix = format!("{workflow}/");
    let mut live = Vec::new();
    for machine in crate::inbox::start_machines(inner, workflow) {
        let listed = crate::call(inner, None, "session.list", json!({ "machine": machine }))
            .map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot check workflow {workflow:?}'s sessions on {machine}: {}", e.message)).hint("nothing changed"))?;
        let sessions = listed["sessions"].as_array().map_or(&[][..], Vec::as_slice);
        live.extend(
            sessions
                .iter()
                .filter(|session| matches!(session["state"].as_str(), Some("active" | "creating")))
                .filter(|session| session["props"][NODE_PROP].as_str().is_some_and(|node| node.starts_with(&prefix)))
                .map(|session| describe(&machine, session)),
        );
    }
    if live.is_empty() {
        return Ok(());
    }
    Err(RpcError::new(ErrorKind::Invalid, format!("workflow {workflow:?} has live sessions: {}", live.join(", "))).hint("stop them first with ktrl session stop <id>"))
}

/// A session as the error shows it, its id naming its machine: this machine's list answers bare ids, a linked machine's qualified ones.
fn describe(machine: &str, session: &Value) -> String {
    let (name, id) = (session["name"].as_str().unwrap_or_default(), session["id"].as_str().unwrap_or_default());
    if id.contains('/') { format!("{name} ({id})") } else { format!("{name} ({machine}/{id})") }
}

/// Copies each database the rename writes to a new folder under `backups` in the data home, and answers the folder.
pub(crate) fn back_up(inner: &Inner, kind: PieceKind, from: &str) -> Result<PathBuf, RpcError> {
    let data_home = &inner.options.paths.data_home;
    let stamp = jiff::Timestamp::now().strftime("%Y%m%dT%H%M%S%.3fZ");
    let folder = data_home.join("backups").join(format!("{stamp}-rename-{}-{}", kind.as_str(), sanitize(from)));
    let failed = |e: &dyn std::fmt::Display| RpcError::new(ErrorKind::Unavailable, format!("cannot back up before the rename: {e}")).hint("nothing changed");
    std::fs::create_dir_all(&folder).map_err(|e| failed(&e))?;
    for name in BACKED_UP {
        let source = data_home.join(name);
        if source.is_file() {
            vacuum_into(&source, &folder.join(name)).map_err(|e| failed(&e))?;
        }
    }
    Ok(folder)
}

/// A consistent copy, through a connection of its own: SQLite reads one snapshot of a WAL database while the store keeps writing.
pub(crate) fn vacuum_into(source: &Path, target: &Path) -> rusqlite::Result<()> {
    let conn = rusqlite::Connection::open_with_flags(source, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.execute("VACUUM INTO ?1", [target.to_string_lossy()])?;
    Ok(())
}

fn sanitize(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect()
}
