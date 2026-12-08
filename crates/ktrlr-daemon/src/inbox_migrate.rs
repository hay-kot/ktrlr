//! The move from the old `inbox/<sheet>.yaml` files to workflows and inboxes with generated ids.
//!
//! It runs once, at daemon start, when `inbox/*.yaml` exists and `workflows/` does not (`workflow.migrate` runs it by hand, and with
//! `dry_run` only prints the plan). The ids are chosen first and saved in `inbox/.migration.json`, so a run that stops half way, after
//! one store committed, is finished by the next one with the same ids instead of making new ones. Each store changes in one
//! transaction, the new files go in place by renaming one finished folder, and the old files are renamed to `.yaml.migrated` last.
//! Nothing is deleted.

use std::path::PathBuf;
use std::sync::Arc;

use ::inbox::workflow;
use ::inbox::{FolderRecord, InboxMove, Migration, SheetMove, graph};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::workflow::{
    MigratedInbox, MigratedSheet, WorkflowMigrateIn, WorkflowMigrateOut,
};
use ktrlr_proto::{ErrorKind, RpcError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sessions::{ItemKind, LOCAL_MACHINE};

use crate::plugins::Piece;
use crate::Inner;
use crate::errors::session_error;
use crate::inbox::{DIR, now_ms};

const OLD_DIR: &str = "inbox";
const PLAN_FILE: &str = ".migration.json";
const STAGING_DIR: &str = ".workflows.migrating";
const OLD_EXTENSION: &str = "yaml";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Plan {
    sheets: Vec<SheetPlan>,
    folders: Vec<FolderPlan>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SheetPlan {
    sheet: String,
    /// A sheet that cannot be translated keeps its file name as its id, and its rows keep their ids.
    workflow: String,
    title: String,
    old_text: String,
    new_text: Option<String>,
    error: Option<String>,
    inboxes: Vec<InboxPlan>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InboxPlan {
    from: String,
    id: String,
    title: String,
    folder: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FolderPlan {
    id: String,
    name: String,
}

fn old_dir(inner: &Inner) -> PathBuf {
    inner.options.paths.config_home.join(OLD_DIR)
}

fn new_dir(inner: &Inner) -> PathBuf {
    inner.options.paths.config_home.join(DIR)
}

fn plan_file(inner: &Inner) -> PathBuf {
    old_dir(inner).join(PLAN_FILE)
}

/// The old sheet files, by stem.
fn old_sheets(inner: &Inner) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = std::fs::read_dir(old_dir(inner))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            !entry.file_name().to_string_lossy().starts_with('.')
                && entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == OLD_EXTENSION)
                && entry.path().is_file()
        })
        .filter_map(|entry| {
            Some((
                entry.path().file_stem()?.to_string_lossy().into_owned(),
                entry.path(),
            ))
        })
        .collect();
    found.sort();
    found
}

fn pending(inner: &Inner) -> bool {
    (!old_sheets(inner).is_empty() && !new_dir(inner).exists()) || plan_file(inner).exists()
}

/// Reads a sheet in the old shape and writes it in the new one: every `inbox` node becomes a `deliver` node with the same id and
/// position that names a new inbox, whose id `next_inbox_id` makes. The layout is the editor's, so comments are not kept
/// (the `.yaml.migrated` file has them).
fn translate(
    stem: &str,
    text: &str,
    mut next_inbox_id: impl FnMut() -> String,
) -> Result<(String, String, Vec<InboxPlan>), String> {
    let raw: serde_yaml::Value = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
    let title = raw
        .get("name")
        .and_then(serde_yaml::Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(stem)
        .to_owned();
    let mut nodes = Vec::new();
    let mut inboxes = Vec::new();
    for node in raw
        .get("nodes")
        .and_then(serde_yaml::Value::as_sequence)
        .ok_or("nodes is a list")?
    {
        let Value::Object(mut fields) = serde_json::to_value(node).map_err(|e| e.to_string())?
        else {
            return Err("a node is a mapping".into());
        };
        let id = fields.remove("id").unwrap_or(Value::Null);
        let kind = fields.remove("type").unwrap_or(Value::Null);
        let pos = fields.remove("pos").unwrap_or(Value::Null);
        if kind == "inbox" {
            let node_id = id.as_str().ok_or("a node needs an id")?;
            let title = fields
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .ok_or_else(|| format!("inbox node {node_id:?} needs a title"))?
                .to_owned();
            let folder = fields
                .get("folder")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|folder| !folder.is_empty())
                .map(str::to_owned);
            let inbox = next_inbox_id();
            inboxes.push(InboxPlan {
                from: format!("{stem}/{node_id}"),
                id: inbox.clone(),
                title,
                folder,
            });
            nodes.push(
                json!({ "id": id, "type": "deliver", "pos": pos, "fields": { "inbox": inbox } }),
            );
        } else {
            nodes.push(json!({ "id": id, "type": kind, "pos": pos, "fields": fields }));
        }
    }
    let wires: Vec<Value> = raw
        .get("wires")
        .and_then(serde_yaml::Value::as_sequence)
        .into_iter()
        .flatten()
        .map(|wire| json!({ "from": wire.get("from"), "out": wire.get("out").and_then(serde_yaml::Value::as_u64).unwrap_or(0), "to": wire.get("to") }))
        .collect();
    let new_text = graph::to_text(&json!({ "name": title, "nodes": nodes, "wires": wires }))?;
    Ok((title, new_text, inboxes))
}

fn build_plan(inner: &Inner) -> Plan {
    let mut sheets = Vec::new();
    let mut folders: Vec<FolderPlan> = Vec::new();
    for (stem, path) in old_sheets(inner) {
        let old_text = std::fs::read_to_string(&path).unwrap_or_default();
        let workflow = ::inbox::new_workflow_id();
        let translated = translate(&stem, &old_text, ::inbox::new_inbox_id).and_then(
            |(title, new_text, inboxes)| {
                workflow::parse(&workflow, &new_text)?;
                Ok((title, new_text, inboxes))
            },
        );
        match translated {
            Ok((title, new_text, inboxes)) => {
                for name in inboxes.iter().filter_map(|inbox| inbox.folder.as_ref()) {
                    if !folders.iter().any(|folder| folder.name == *name) {
                        folders.push(FolderPlan {
                            id: ::inbox::new_folder_id(),
                            name: name.clone(),
                        });
                    }
                }
                sheets.push(SheetPlan {
                    sheet: stem,
                    workflow,
                    title,
                    old_text,
                    new_text: Some(new_text),
                    error: None,
                    inboxes,
                });
            }
            Err(error) => sheets.push(SheetPlan {
                workflow: stem.clone(),
                title: stem.clone(),
                sheet: stem,
                old_text,
                new_text: None,
                error: Some(error),
                inboxes: Vec::new(),
            }),
        }
    }
    Plan { sheets, folders }
}

fn load_or_build(inner: &Inner) -> Plan {
    std::fs::read_to_string(plan_file(inner))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| build_plan(inner))
}

fn folder_id<'a>(plan: &'a Plan, name: &str) -> Option<&'a str> {
    plan.folders
        .iter()
        .find(|folder| folder.name == name)
        .map(|folder| folder.id.as_str())
}

fn to_migration(plan: &Plan) -> Migration {
    Migration {
        sheets: plan
            .sheets
            .iter()
            .filter(|sheet| sheet.error.is_none())
            .map(|sheet| SheetMove {
                sheet: sheet.sheet.clone(),
                workflow: sheet.workflow.clone(),
            })
            .collect(),
        folders: plan
            .folders
            .iter()
            .enumerate()
            .map(|(position, folder)| FolderRecord {
                id: folder.id.clone(),
                name: folder.name.clone(),
                parent: None,
                position: position as i64,
                collapsed: false,
            })
            .collect(),
        inboxes: plan
            .sheets
            .iter()
            .flat_map(|sheet| sheet.inboxes.iter())
            .map(|inbox| InboxMove {
                from: inbox.from.clone(),
                id: inbox.id.clone(),
                title: inbox.title.clone(),
                folder: inbox
                    .folder
                    .as_deref()
                    .and_then(|name| folder_id(plan, name))
                    .map(str::to_owned),
            })
            .collect(),
    }
}

/// `(old target, new id)` for the tags of inboxes and of folders. An old folder target is `<sheet>/<folder name>`.
fn tag_moves(plan: &Plan) -> (Vec<(String, String)>, Vec<(String, String)>) {
    let inboxes = plan
        .sheets
        .iter()
        .flat_map(|sheet| sheet.inboxes.iter())
        .map(|inbox| (inbox.from.clone(), inbox.id.clone()))
        .collect();
    let mut folders = Vec::new();
    for sheet in &plan.sheets {
        for name in sheet
            .inboxes
            .iter()
            .filter_map(|inbox| inbox.folder.as_ref())
        {
            let old = format!("{}/{name}", sheet.sheet);
            if let Some(id) = folder_id(plan, name)
                && !folders.iter().any(|(known, _)| *known == old)
            {
                folders.push((old, id.to_owned()));
            }
        }
    }
    (inboxes, folders)
}

pub(crate) fn migrate(
    inner: &Arc<Inner>,
    input: &WorkflowMigrateIn,
) -> Result<WorkflowMigrateOut, RpcError> {
    run(inner, input.dry_run)
}

/// What the daemon does at start. A failure leaves the old files where they are and says why.
pub(crate) fn run_at_start(inner: &Arc<Inner>) {
    match run(inner, false) {
        Ok(done) if done.pending => tracing::info!(
            sheets = done.sheets.len(),
            "migrated the inbox sheets to workflows"
        ),
        Ok(_) => {}
        Err(error) => {
            tracing::error!(error = %error.message, "cannot migrate the inbox sheets to workflows; the old files are untouched")
        }
    }
}

fn run(inner: &Arc<Inner>, dry_run: bool) -> Result<WorkflowMigrateOut, RpcError> {
    let nothing = |pending| WorkflowMigrateOut {
        machine: LOCAL.to_owned(),
        dry_run,
        pending,
        sheets: Vec::new(),
        folders: Vec::new(),
        memberships: 0,
        marks: 0,
        exec_items: 0,
        kv_rows: 0,
        tagged: 0,
    };
    if !pending(inner) {
        return Ok(nothing(false));
    }
    let plan = load_or_build(inner);
    let migration = to_migration(&plan);
    let (inbox_tags, folder_tags) = tag_moves(&plan);
    if dry_run {
        let state = inner.state();
        let counts = state
            .inbox
            .store
            .count_migration(&migration)
            .map_err(unavailable)?;
        let tagged = |kind: ItemKind, moves: &[(String, String)]| {
            moves
                .iter()
                .filter(|(old, _)| {
                    state
                        .sessions
                        .item_tags((LOCAL_MACHINE, kind, old))
                        .is_ok_and(|tags| !tags.is_empty())
                })
                .count() as u64
        };
        let tagged = tagged(ItemKind::Inbox, &inbox_tags) + tagged(ItemKind::Folder, &folder_tags);
        let sheets = plan
            .sheets
            .iter()
            .map(|sheet| MigratedSheet {
                sheet: sheet.sheet.clone(),
                workflow: if sheet.error.is_some() {
                    sheet.workflow.clone()
                } else {
                    "wf-<new>".to_owned()
                },
                title: sheet.title.clone(),
                inboxes: sheet
                    .inboxes
                    .iter()
                    .map(|inbox| MigratedInbox {
                        from: inbox.from.clone(),
                        id: "in-<new>".to_owned(),
                        title: inbox.title.clone(),
                        folder: inbox.folder.clone(),
                    })
                    .collect(),
                error: sheet.error.clone(),
            })
            .collect();
        return Ok(WorkflowMigrateOut {
            sheets,
            folders: plan
                .folders
                .iter()
                .map(|folder| folder.name.clone())
                .collect(),
            memberships: counts.memberships as u64,
            marks: counts.marks as u64,
            exec_items: counts.exec_items as u64,
            kv_rows: counts.kv_rows as u64,
            tagged,
            ..nothing(true)
        });
    }

    save_plan(inner, &plan)?;
    {
        let mut state = inner.state();
        state
            .inbox
            .store
            .apply_migration(&migration, now_ms())
            .map_err(unavailable)?;
        state
            .sessions
            .move_item_tags(LOCAL_MACHINE, ItemKind::Inbox, &inbox_tags)
            .map_err(session_error)?;
        state
            .sessions
            .move_item_tags(LOCAL_MACHINE, ItemKind::Folder, &folder_tags)
            .map_err(session_error)?;
    }
    put_files_in_place(inner, &plan)?;
    let made: Vec<Piece> = plan.sheets.iter().map(|sheet| Piece::Workflow(&sheet.workflow)).collect();
    crate::plugins::made_here(inner, &made);
    for sheet in &plan.sheets {
        let old = old_dir(inner).join(format!("{}.{OLD_EXTENSION}", sheet.sheet));
        if old.exists() {
            std::fs::rename(&old, old.with_extension("yaml.migrated"))
                .map_err(|e| unavailable_text(format!("cannot rename {}: {e}", old.display())))?;
        }
    }
    let _ = std::fs::remove_file(plan_file(inner));
    crate::inbox::wake(inner);
    let sheets = plan
        .sheets
        .iter()
        .map(|sheet| MigratedSheet {
            sheet: sheet.sheet.clone(),
            workflow: sheet.workflow.clone(),
            title: sheet.title.clone(),
            inboxes: sheet
                .inboxes
                .iter()
                .map(|inbox| MigratedInbox {
                    from: inbox.from.clone(),
                    id: inbox.id.clone(),
                    title: inbox.title.clone(),
                    folder: inbox.folder.clone(),
                })
                .collect(),
            error: sheet.error.clone(),
        })
        .collect();
    Ok(WorkflowMigrateOut {
        sheets,
        folders: plan
            .folders
            .iter()
            .map(|folder| folder.name.clone())
            .collect(),
        ..nothing(true)
    })
}

fn save_plan(inner: &Inner, plan: &Plan) -> Result<(), RpcError> {
    let path = plan_file(inner);
    if path.exists() {
        return Ok(());
    }
    let text = serde_json::to_string_pretty(plan).map_err(|e| unavailable_text(e.to_string()))?;
    std::fs::write(&path, text)
        .map_err(|e| unavailable_text(format!("cannot write {}: {e}", path.display())))
}

/// Writes every new file into a staging folder and renames the folder to `workflows/`, so `workflows/` appears whole or not at all.
/// When it exists already, an earlier run got this far.
fn put_files_in_place(inner: &Inner, plan: &Plan) -> Result<(), RpcError> {
    let target = new_dir(inner);
    if target.exists() {
        return Ok(());
    }
    let staging = target.with_file_name(STAGING_DIR);
    let _ = std::fs::remove_dir_all(&staging);
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(&staging)?;
        for sheet in &plan.sheets {
            let text = sheet.new_text.as_deref().unwrap_or(&sheet.old_text);
            std::fs::write(
                staging.join(format!("{}.{OLD_EXTENSION}", sheet.workflow)),
                text,
            )?;
        }
        std::fs::rename(&staging, &target)
    };
    write().map_err(|e| unavailable_text(format!("cannot write {}: {e}", target.display())))
}

fn unavailable(error: ::inbox::InboxError) -> RpcError {
    unavailable_text(error.to_string())
}

fn unavailable_text(message: String) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, message)
}
