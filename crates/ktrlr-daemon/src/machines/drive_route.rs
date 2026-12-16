//! Drive ops through the hub. Each machine has its own Drive root, and a
//! project id names its machine (`box/drive/hay-kot/ktrlr`); the project list
//! merges every machine. A bare id is invalid: a missing machine never means
//! "here". The hub rewrites the id to `local/drive/<project>` before it
//! forwards, so the remote reads its own root.

use std::sync::Arc;
use std::time::Duration;

use ktrlr_ops::agent::drive::{DriveCommentsOut, DriveSendCommentsIn, DriveSendCommentsOut};
use ktrlr_ops::core::drive::{DriveProjectsIn, DriveSearchIn};
use ktrlr_ops::core::glossary::GlossaryListIn;
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use reviews::{CommentStatus, FeedbackComment, doc_feedback};
use serde_json::{Value, json};

use super::qualify;
use super::route::{Merge, Routed, forward, linked, merged, not_linked};
use crate::{Caller, Inner};

pub(super) fn route(inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, params: Value) -> Routed {
    match method {
        "drive.projects" => projects(inner, caller, params),
        "drive.search" => search(inner, caller, params),
        "glossary.list" => glossary_list(inner, caller, params),
        "glossary.define" | "glossary.match" if params.get("project").is_some_and(|p| !p.is_null()) => by_project(inner, method, params),
        "glossary.define" | "glossary.match" => super::route::by_machine(inner, method, params),
        "drive.list"
        | "drive.read"
        | "drive.file"
        | "drive.table"
        | "drive.upload"
        | "drive.mkdir"
        | "drive.move"
        | "drive.delete"
        | "drive.comments"
        | "drive.comment"
        | "drive.uncomment"
        | "drive.comments_sent"
        | "drive.discard_comments"
        | "drive.cloud_threads"
        | "drive.resolve" => by_project(inner, method, params),
        _ => Routed::Here(params),
    }
}

/// Projects are not cached: a machine that does not answer has none, and `machines` says so.
fn projects(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<DriveProjectsIn>(params.clone()) else { return Routed::Here(params) };
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |_: &Value| true;
    let how = Merge { method: "drive.projects", key: "projects", qualify_row: qualify::drive_project, cached: |_, _| None, keep: &keep };
    Routed::Done(merged(inner, caller, input.machine.as_deref(), &local_params, &local_params, &how).map(|(projects, machines)| json!({ "projects": projects, "machines": machines })))
}

/// A search with a project runs on that project's machine. Without one it asks every machine and joins the hits; `machine` narrows it.
fn search(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<DriveSearchIn>(params.clone()) else { return Routed::Here(params) };
    if input.project.is_some() {
        return by_project(inner, "drive.search", params);
    }
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |_: &Value| true;
    let how = Merge { method: "drive.search", key: "hits", qualify_row: qualify::drive_hit, cached: |_, _| None, keep: &keep };
    let wanted = input.machine.as_deref();
    let result = merged(inner, caller, wanted, &local_params, &local_params, &how).map(|(hits, machines)| {
        let indexing = wanted.is_none_or(|machine| machine == LOCAL) && inner.drive_index.indexing();
        json!({ "query": input.query, "hits": hits, "machines": machines, "indexing": indexing })
    });
    Routed::Done(result)
}

/// A list with a project runs on that project's machine. Without one it asks every machine for its projects' terms, and once more for
/// their errors: a merge joins one list per call.
fn glossary_list(inner: &Arc<Inner>, caller: Option<&Caller>, params: Value) -> Routed {
    let Ok(input) = serde_json::from_value::<GlossaryListIn>(params.clone()) else { return Routed::Here(params) };
    if input.project.is_some() {
        return by_project(inner, "glossary.list", params);
    }
    let mut local_params = params;
    local_params["machine"] = json!(LOCAL);
    let keep = |_: &Value| true;
    let wanted = input.machine.as_deref();
    let terms = Merge { method: "glossary.list", key: "terms", qualify_row: qualify::glossary_row, cached: |_, _| None, keep: &keep };
    let errors = Merge { method: "glossary.list", key: "errors", qualify_row: qualify::glossary_row, cached: |_, _| None, keep: &keep };
    let result = merged(inner, caller, wanted, &local_params, &local_params, &terms).and_then(|(terms, machines)| {
        let (errors, _) = merged(inner, caller, wanted, &local_params, &local_params, &errors)?;
        Ok(json!({ "terms": terms, "errors": errors, "machines": machines }))
    });
    Routed::Done(result)
}

/// `box/drive/<project>` to `box` and `<project>`. Anything else is left to the
/// handler here, which refuses it with the reason.
pub(crate) fn split(id: &str) -> Option<(&str, &str)> {
    let (machine, rest) = id.split_once('/')?;
    let project = rest.strip_prefix("drive/").filter(|p| !p.is_empty())?;
    Some((machine, project))
}

pub(super) fn by_project(inner: &Arc<Inner>, method: &str, mut params: Value) -> Routed {
    let Some(id) = params.get("project").and_then(Value::as_str).map(str::to_owned) else { return Routed::Here(params) };
    let Some((machine, project)) = split(&id) else { return Routed::Here(params) };
    if machine == LOCAL {
        return Routed::Here(params);
    }
    if !linked(inner, machine) {
        return Routed::Done(Err(not_linked(machine)));
    }
    params["project"] = json!(format!("{LOCAL}/drive/{project}"));
    // A comment or review id from a reply names the machine (`box/rc-1`); the machine knows it bare.
    for key in ["id", "comment", "review"] {
        if let Some(bare) = params.get(key).and_then(Value::as_str).and_then(|id| id.strip_prefix(&format!("{machine}/"))).map(str::to_owned) {
            params[key] = json!(bare);
        }
    }
    // The remote names its projects as its own `local`; the caller knows them by the machine's name.
    let prefix = format!("{LOCAL}/drive/");
    Routed::Done(forward(inner, machine, method, params, Duration::ZERO).map_err(|mut e| {
        e.message = e.message.replace(&prefix, &format!("{machine}/drive/"));
        e
    }))
}

/// `drive.send_comments`, run by whichever daemon was asked: it reads the draft on the document's machine, types the text into
/// the session's agent on the session's machine, then marks the draft sent on the document's machine. Each step is an ordinary
/// call, so either machine may be this one or a linked one, and no lock is held across a forward.
pub(crate) fn send_comments(inner: &Arc<Inner>, caller: Option<&Caller>, input: &DriveSendCommentsIn) -> Result<DriveSendCommentsOut, RpcError> {
    let read = crate::call(inner, caller, "drive.comments", json!({ "project": input.project, "path": input.path }))?;
    let read: DriveCommentsOut = serde_json::from_value(read).map_err(|e| RpcError::new(ErrorKind::Internal, format!("drive.comments answered an unexpected shape: {e}")))?;
    let path = read.path.unwrap_or_else(|| input.path.clone());
    let draft = read.draft.filter(|d| d.comments.iter().any(|c| c.status == CommentStatus::Open));
    let note = input.note.as_deref().unwrap_or("").trim();
    if draft.is_none() && note.is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("there is nothing to send: {path} has no draft comments")));
    }
    let mut comments: Vec<FeedbackComment> = draft
        .iter()
        .flat_map(|d| &d.comments)
        .filter(|c| c.status == CommentStatus::Open)
        .map(|c| FeedbackComment {
            kind: c.kind,
            path: path.clone(),
            start_line: c.start_line,
            end_line: c.end_line,
            quote: c.quote.clone(),
            text: c.text.trim().to_owned(),
            region: c.region,
            crop: c.crop.clone(),
            anchor: c.anchor.clone(),
            ..FeedbackComment::default()
        })
        .collect();
    let session = crate::call(inner, caller, "session.show", json!({ "session": input.session }))?;
    let session_id = session["id"].as_str().unwrap_or(&input.session).to_owned();
    let session_machine = session["machine"].as_str().unwrap_or(LOCAL).to_owned();
    // Crops and the marked image are files of the document's machine: an agent elsewhere gets the regions alone.
    let same_machine = split(&input.project).is_some_and(|(machine, _)| machine == session_machine);
    if !same_machine {
        comments.iter_mut().for_each(|c| c.crop = None);
    }
    let marked = draft.as_ref().and_then(|d| d.marked.as_deref()).filter(|_| same_machine);
    let document = document_name(inner, caller, &input.project, &path, &session_machine);
    let text = doc_feedback(&document, marked, note, &comments);
    let undelivered = |e: RpcError| e.detail(json!({ "text": text }));
    let mut send = json!({ "session": session_id, "text": text });
    if let Some(agent) = &input.agent {
        send["agent"] = json!(agent);
    }
    crate::call(inner, caller, "session.send", send).map_err(undelivered)?;
    if let Some(draft) = &draft {
        // The draft's id names its machine (`box/rv-1`); the document's machine knows it bare.
        let review = draft.id.rsplit('/').next().unwrap_or(&draft.id);
        if let Err(e) = crate::call(inner, caller, "drive.comments_sent", json!({ "project": input.project, "path": path, "review": review })) {
            tracing::error!(error = %e.message, "sent document comments were not marked sent");
            return Err(RpcError::new(
                ErrorKind::Internal,
                format!("the comments were typed into the session, but marking them sent failed ({}); the draft is kept, so a second send repeats it", e.message),
            ));
        }
    }
    Ok(DriveSendCommentsOut { project: input.project.clone(), path, session: session_id, sent: comments.len() as u32, text })
}

/// How the sent text names the document: its project id and path, and its absolute path too when the session runs on the
/// document's machine and can open it.
fn document_name(inner: &Arc<Inner>, caller: Option<&Caller>, project: &str, path: &str, session_machine: &str) -> String {
    let named = format!("{path} in Drive project {project}");
    let Some((machine, folder)) = split(project) else { return named };
    if machine != session_machine {
        return named;
    }
    let root = if machine == LOCAL {
        Some(crate::drive::root_path(inner).join(folder).to_string_lossy().into_owned())
    } else {
        crate::call(inner, caller, "drive.projects", json!({ "machine": machine }))
            .ok()
            .and_then(|out| out["projects"].as_array()?.iter().find(|p| p["id"].as_str() == Some(project))?["root"].as_str().map(str::to_owned))
    };
    match root {
        Some(root) => {
            let separator = if root.contains('\\') && !root.contains('/') { '\\' } else { '/' };
            format!("{}{separator}{} ({named})", root.trim_end_matches(['/', '\\']), path.replace('/', &separator.to_string()))
        }
        None => named,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_project_id_splits_into_its_machine_and_project() {
        assert_eq!(super::split("box/drive/hay-kot/ktrlr"), Some(("box", "hay-kot/ktrlr")));
        assert_eq!(super::split("local/drive/workspaces/home"), Some(("local", "workspaces/home")));
        for bare in ["hay-kot/ktrlr", "shared", "box/drive/", "box/drive", "box/hay-kot/ktrlr", ""] {
            assert_eq!(super::split(bare), None, "{bare}");
        }
    }
}
