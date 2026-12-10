use std::collections::BTreeMap;

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use ktrlr_tasks::{Comment, GroupValue, Item, ItemType, Status};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::core::machines::MachineStatus;
use crate::{Effect, Layer, Op, Spec, Validate};

pub(crate) const TOOLSET: &str = "tasks";

fn invalid(message: &str) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

pub(crate) fn parse_props(text: &str) -> Result<Map<String, Value>, String> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err("props must be a JSON object, for example '{\"acme.priority\": 2}'".to_string()),
        Err(e) => Err(format!("props is not valid JSON: {e}")),
    }
}

pub(crate) fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskCreateIn {
    /// The task's title.
    #[arg(index = 1)]
    pub title: String,
    /// epic for a root item, or task (default).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    #[arg(long = "type", value_enum)]
    pub kind: Option<ItemType>,
    /// The task's description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub desc: Option<String>,
    /// The parent item's id. A task needs one; an epic has none. The id of an item on another machine starts with its name (`box/t-1a2b`) and puts the task on that machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub parent_id: Option<String>,
    /// The machine to create it on. Default: the parent's machine, else local, the daemon's own machine. A parent on another machine must be that machine's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// The repository the task belongs to, as owner/repo. Default: the calling session's repo. An empty value means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub repo: Option<String>,
    /// A tag for the task. Repeat for more. Tags compare case-insensitively, keep the first spelling, are at most 40 characters and cannot contain commas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "tag")]
    pub tags: Vec<String>,
    /// Assign the task to the caller.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub assign: bool,
    /// Client-defined data, stored and returned as-is. Namespace your keys, for example acme.priority. On update, keys merge and a null value removes a key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_name = "JSON", value_parser = parse_props)]
    pub props: Option<Map<String, Value>>,
    /// Tasks to create under this item in the same call, each with its own children. `ktrl task create --input` reads them as JSON.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(skip)]
    pub children: Vec<TaskChildIn>,
}

/// A task created under its parent in a `task.create` tree.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskChildIn {
    /// A label for the task, unique in the call, that other tasks of the call name in blockers. The answer's refs maps it to the task's id.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    /// owner/repo. Default: the repo of the call's top item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// The refs of tasks in the same call that must finish before this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blockers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub props: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<TaskChildIn>,
}

/// Checks a tree before any daemon is asked: titles, unique refs, and blockers that name a ref of the tree.
fn validate_children(children: &[TaskChildIn]) -> Result<(), RpcError> {
    fn walk<'a>(children: &'a [TaskChildIn], refs: &mut Vec<&'a str>, blockers: &mut Vec<&'a str>) -> Result<(), RpcError> {
        for child in children {
            if child.title.trim().is_empty() {
                return Err(invalid("a child's title is empty"));
            }
            if let Some(reference) = child.reference.as_deref().filter(|r| !r.is_empty()) {
                if refs.contains(&reference) {
                    return Err(invalid(&format!("ref {reference:?} names more than one task")));
                }
                refs.push(reference);
            }
            blockers.extend(child.blockers.iter().map(String::as_str));
            walk(&child.children, refs, blockers)?;
        }
        Ok(())
    }
    let (mut refs, mut blockers) = (Vec::new(), Vec::new());
    walk(children, &mut refs, &mut blockers)?;
    match blockers.into_iter().find(|blocker| !refs.contains(blocker)) {
        Some(unknown) => Err(invalid(&format!("blocker {unknown:?} names no ref in the call"))),
        None => Ok(()),
    }
}

impl Validate for TaskCreateIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.title.trim().is_empty() {
            return Err(invalid("title is empty"));
        }
        if self.kind != Some(ItemType::Epic) && self.parent_id.is_none() {
            return Err(invalid("a task needs a parent_id; use type epic for a root item"));
        }
        validate_children(&self.children)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskCreateOut {
    /// The item the call created at the top.
    #[serde(flatten)]
    pub task: Item,
    /// Each child's ref with the id it got. Absent when no child has a ref.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub refs: BTreeMap<String, String>,
}

pub struct TaskCreate;

impl Op for TaskCreate {
    const SPEC: Spec = Spec {
        name: "task.create",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Create a task or an epic",
        guidance: "Create one item and answer with it. An epic is a root item. \
                   Every other task needs a parent_id, the id of an epic or of another task. \
                   `task next` walks the tree and hands out only leaf tasks, \
                   and a parent task resolves when its children are done. \
                   Set assign to take the task yourself. \
                   repo (owner/repo) defaults to the repo of the calling session (KTRLR_SESSION), never to the working directory; give repo to choose another, or an empty repo for none. \
                   An item lives on one machine. machine, or the machine part of parent_id, picks it; the id of an item on another machine starts with its name (box/t-1a2b). \
                   The parent and the new item share a machine, and assign is for the local machine only. \
                   children creates a whole tree in one call, all of it or none: each child is a task under its node, takes the top item's repo unless it names one, \
                   and may carry a ref that other children name in blockers. The answer is the top item with refs, each ref with its task's id.",
    };
    type In = TaskCreateIn;
    type Out = TaskCreateOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskShowIn {
    /// The item's id. An item of another machine has its machine's name first (`box/t-1a2b`).
    #[arg(index = 1)]
    pub id: String,
}

impl Validate for TaskShowIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskShowOut {
    pub task: Item,
    /// Oldest first.
    pub comments: Vec<Comment>,
}

pub struct TaskShow;

impl Op for TaskShow {
    const SPEC: Spec = Spec {
        name: "task.show",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Read a task or an epic with its comments",
        guidance: "Answer with the item and its comments, oldest first. \
                   The id of an item on another machine starts with its name (box/t-1a2b); the hub reads it there.",
    };
    type In = TaskShowIn;
    type Out = TaskShowOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskUpdateIn {
    /// The item's id. An item of another machine has its machine's name first (`box/t-1a2b`).
    #[arg(index = 1)]
    pub id: String,
    /// The new status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub status: Option<Status>,
    /// The new title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub title: Option<String>,
    /// The new description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub desc: Option<String>,
    /// Assign the item to the caller.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub assign: bool,
    /// Assign the item to this session id, for a caller that hands out work. On an item of another machine the session must be that machine's (`box/s-1a2b`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub assign_session: Option<String>,
    /// Remove the item's assignment.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub unassign: bool,
    /// The id of an item that must finish before this one. Links stay on one machine: for an item of another machine the blocker must be that machine's (`box/t-1a2b`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub add_blocker: Option<String>,
    /// The id of a blocker to remove.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub remove_blocker: Option<String>,
    /// Move the task and everything under it under this parent, an epic or another task of the same machine. Ids and comments stay; depth and epic_id follow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub parent_id: Option<String>,
    /// Remove every tag, before add_tag and remove_tag apply.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub clear_tags: bool,
    /// A tag to add. Repeat for more. A tag the item already carries is kept as it is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "add-tag")]
    pub add_tag: Vec<String>,
    /// A tag to remove, after the adds. Repeat for more. A tag the item does not carry is ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "remove-tag")]
    pub remove_tag: Vec<String>,
    /// Client-defined data, stored and returned as-is. Namespace your keys, for example acme.priority. On update, keys merge and a null value removes a key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_name = "JSON", value_parser = parse_props)]
    pub props: Option<Map<String, Value>>,
}

impl Validate for TaskUpdateIn {
    fn validate(&self) -> Result<(), RpcError> {
        let no_change = self.status.is_none()
            && self.title.is_none()
            && self.desc.is_none()
            && !self.assign
            && self.assign_session.is_none()
            && !self.unassign
            && self.add_blocker.is_none()
            && self.remove_blocker.is_none()
            && self.parent_id.is_none()
            && !self.clear_tags
            && self.add_tag.is_empty()
            && self.remove_tag.is_empty()
            && self.props.is_none();
        let assignments = [self.assign, self.assign_session.is_some(), self.unassign];
        if no_change {
            Err(invalid("give at least one of status, title, desc, assign, assign_session, unassign, add_blocker, remove_blocker, parent_id, clear_tags, add_tag, remove_tag or props"))
        } else if assignments.into_iter().filter(|set| *set).count() > 1 {
            Err(invalid("assign, assign_session and unassign cannot be combined"))
        } else if self.add_blocker.is_some() && self.remove_blocker.is_some() {
            Err(invalid("add_blocker and remove_blocker cannot be combined"))
        } else if self.title.as_deref() == Some("") {
            Err(invalid("title cannot be empty"))
        } else if self.parent_id.as_deref() == Some("") {
            Err(invalid("parent_id cannot be empty: a task needs a parent"))
        } else {
            Ok(())
        }
    }
}

pub struct TaskUpdate;

impl Op for TaskUpdate {
    const SPEC: Spec = Spec {
        name: "task.update",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Change a task's status, text, assignment, tags, blockers or parent",
        guidance: "Apply the changes given and answer with the item as it is now. \
                   Setting an epic to done or cancelled sets every unfinished item under it the same way. \
                   Tag changes apply in order: clear_tags, then add_tag, then remove_tag. \
                   A blocker that would make a cycle is a conflict, and then none of the call's changes apply. \
                   parent_id moves a task and everything under it under another epic or task, keeping its id and comments; depth and epic_id follow. \
                   An epic stays a root and cannot move, and moving a task under itself or a task under it is a conflict. \
                   The caller is the KTRLR_SESSION of the process that runs ktrl. \
                   The id of an item on another machine starts with its name (box/t-1a2b), and the hub changes it there. \
                   Links stay on one machine: a blocker, an assigned session or a parent of another machine is invalid, and assign is for items of the local machine only.",
    };
    type In = TaskUpdateIn;
    type Out = Item;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskDeleteIn {
    /// The item's id. An item of another machine has its machine's name first (`box/t-1a2b`).
    #[arg(index = 1)]
    pub id: String,
}

impl Validate for TaskDeleteIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskDeleteOut {
    /// The id of the removed item.
    pub id: String,
}

pub struct TaskDelete;

impl Op for TaskDelete {
    const SPEC: Spec = Spec {
        name: "task.delete",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Delete a task, its comments and its blocker links. An epic or parent with tasks under it is refused.",
        guidance: "Delete the item and answer with its id. \
                   An item that has tasks under it is invalid: delete or move those tasks first. \
                   Items it blocked, or that blocked it, lose the link and may stop being blocked. \
                   The id of an item on another machine starts with its name (box/t-1a2b), and the hub deletes it there.",
    };
    type In = TaskDeleteIn;
    type Out = TaskDeleteOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskArchiveIn {
    /// The item's id. An item of another machine has its machine's name first (`box/t-1a2b`).
    #[arg(index = 1)]
    pub id: String,
}

impl Validate for TaskArchiveIn {}

pub struct TaskArchive;

impl Op for TaskArchive {
    const SPEC: Spec = Spec {
        name: "task.archive",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Archive a finished task or epic with everything under it",
        guidance: "Set archived_at on the item and on every item under it, and answer with the item. \
                   Every one of them must be done or cancelled; otherwise the call is invalid and nothing changes. \
                   Archived items stay in the store with their comments: task list leaves them out unless archived is true, and task.restore brings them back. \
                   Reopening an archived item, or creating a task under it, restores it. \
                   The daemon also archives finished trees by itself after tasks.archive_after in daemon.json. \
                   The id of an item on another machine starts with its name (box/t-1a2b), and the hub archives it there.",
    };
    type In = TaskArchiveIn;
    type Out = Item;
}

pub struct TaskRestore;

impl Op for TaskRestore {
    const SPEC: Spec = Spec {
        name: "task.restore",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Bring an archived task back into the lists",
        guidance: "Clear archived_at on the item, on every item under it and on every item above it, so it shows in its place, and answer with the item. \
                   Its status stays as it is. \
                   The id of an item on another machine starts with its name (box/t-1a2b), and the hub restores it there.",
    };
    type In = TaskArchiveIn;
    type Out = Item;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskCommentIn {
    /// The item's id. An item of another machine has its machine's name first (`box/t-1a2b`).
    #[arg(index = 1)]
    pub id: String,
    /// The comment, as one argument: quote it.
    #[arg(index = 2)]
    pub message: String,
    /// Client-defined data, stored and returned as-is. Namespace your keys, for example acme.priority. On update, keys merge and a null value removes a key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_name = "JSON", value_parser = parse_props)]
    pub props: Option<Map<String, Value>>,
}

impl Validate for TaskCommentIn {}

pub struct TaskComment;

impl Op for TaskComment {
    const SPEC: Spec = Spec {
        name: "task.comment",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Comment on a task",
        guidance: "Attach a progress note, a decision or a handoff to an item, and answer with the comment. \
                   The id of an item on another machine starts with its name (box/t-1a2b), and the comment lands there.",
    };
    type In = TaskCommentIn;
    type Out = Comment;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskNextIn {
    /// The machine to take work from. Default: the epic's machine, else local, the daemon's own machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// The epic to take work from. An epic of another machine has its machine's name first (`box/t-1a2b`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 1)]
    pub epic_id: Option<String>,
    /// Only tasks of this repository, as owner/repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub repo: Option<String>,
    /// Claim the task: resume one already in progress for the caller, else assign the next open one to the caller and set it in progress.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub assign: bool,
}

impl Validate for TaskNextIn {}

pub struct TaskNext;

impl Op for TaskNext {
    const SPEC: Spec = Spec {
        name: "task.next",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Get the next actionable task of an epic",
        guidance: "Answer with the next leaf task that is open or in progress and has no unfinished children or blockers. \
                   Without assign it changes nothing. \
                   With assign it claims the task for the caller, and the caller is the KTRLR_SESSION of the process that runs ktrl. \
                   No actionable task is not_found. \
                   An epic_id already scopes the read, so only an explicit repo narrows it. \
                   It answers from one machine: machine, or the machine part of epic_id, picks it, and local is the default. \
                   An item of another machine has its id qualified (box/t-1a2b), and assign is for the local machine only.",
    };
    type In = TaskNextIn;
    type Out = Item;
}

/// The default age `task.prune` and `session.prune` keep: a week.
pub const DEFAULT_PRUNE_AGE: &str = "7d";

/// `30m`, `12h`, `7d` or `90s` as seconds.
pub fn parse_age(text: &str) -> Result<u64, RpcError> {
    let text = text.trim();
    let bad = || RpcError::new(ErrorKind::Invalid, format!("older_than {text:?} is a number and a unit: 90s, 30m, 12h or 7d"));
    let unit = text.chars().last().ok_or_else(bad)?;
    let scale = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86_400,
        _ => return Err(bad()),
    };
    let number: u64 = text[..text.len() - 1].parse().map_err(|_| bad())?;
    number.checked_mul(scale).ok_or_else(bad)
}

/// The finished statuses `task.prune` takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum PruneStatus {
    Done,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskPruneIn {
    /// The statuses to remove: done, cancelled. Repeat for both. Default: both.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "status", value_enum)]
    pub status: Vec<PruneStatus>,
    /// Only items not updated for this long: 90s, 30m, 12h or 7d. Default: 7d.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub older_than: Option<String>,
    /// Answer what would go, and remove nothing.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub dry_run: bool,
    /// The machine whose items to prune. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = super::machines::LOCAL)]
    pub machine: String,
}

impl Validate for TaskPruneIn {
    fn validate(&self) -> Result<(), RpcError> {
        parse_age(self.older_than.as_deref().unwrap_or(DEFAULT_PRUNE_AGE)).map(drop)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskPruneOut {
    /// The removed items, children before the epic or parent they were under. With dry_run, the ones that would go.
    pub deleted: Vec<String>,
    pub dry_run: bool,
}

pub struct TaskPrune;

impl Op for TaskPrune {
    const SPEC: Spec = Spec {
        name: "task.prune",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Delete finished tasks not updated for a while, whole epics included",
        guidance: "Delete every item whose status is one of status (done and cancelled by default) and that was not updated for older_than (default 7d), with its comments. \
                   An epic or parent goes only when every item under it goes too, and then they go together; one with a task still open or recent stays, and so do the items under it that qualify. \
                   dry_run answers the list and deletes nothing.",
    };
    type In = TaskPruneIn;
    type Out = TaskPruneOut;
}

fn parse_group_value(text: &str) -> Result<GroupValue, String> {
    let (value, label) = match text.split_once(':') {
        Some((value, label)) => (value, Some(label.to_owned())),
        None => (text, None),
    };
    Ok(GroupValue { value: value.to_owned(), label })
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskGroupSetIn {
    /// The namespace: the part of a tag before its first slash, so `stage` for `stage/doing`. Compared without case; no slash or comma.
    #[arg(index = 1)]
    pub namespace: String,
    /// The values in the order to show them. On the command line `value` or `value:Label`, so `todo:"To do"`.
    /// A value is the part of a tag after the slash (no slash or comma) and compares without case; `namespace/value` is at most 40 characters.
    #[arg(index = 2, required = true, num_args = 1.., value_name = "VALUE[:LABEL]", value_parser = parse_group_value)]
    pub values: Vec<GroupValue>,
    /// The machine whose record to set. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = super::machines::LOCAL)]
    pub machine: String,
}

impl Validate for TaskGroupSetIn {
    fn validate(&self) -> Result<(), RpcError> {
        ktrlr_tasks::check_group(&self.namespace, &self.values).map(drop).map_err(|e| invalid(&e.to_string()))
    }
}

/// A namespace record as one machine keeps it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskGroupOut {
    /// The machine that holds the record: `local` for the daemon's own.
    pub machine: String,
    pub namespace: String,
    pub values: Vec<GroupValue>,
}

pub struct TaskGroupSet;

impl Op for TaskGroupSet {
    const SPEC: Spec = Spec {
        name: "task_group.set",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Declare the values of a tag namespace, in order",
        guidance: "Replace the whole record of a namespace on one machine: the values to show, in order, each with an optional label. \
                   The Tasks list grouped by tag:<namespace> and the board show its sections in that order, with the label, and keep an empty value as a faded section. \
                   Values a task carries but the record leaves out come after the declared ones, by name. \
                   Values and the namespace are stored in lowercase; a value spelled with capitals and given without a label keeps its spelling as the label. \
                   machine picks the machine whose record to set (default local); the hub forwards the call there.",
    };
    type In = TaskGroupSetIn;
    type Out = TaskGroupOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskGroupDeleteIn {
    /// The namespace to stop declaring.
    #[arg(index = 1)]
    pub namespace: String,
    /// The machine whose record to delete. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = super::machines::LOCAL)]
    pub machine: String,
}

impl Validate for TaskGroupDeleteIn {
    fn validate(&self) -> Result<(), RpcError> {
        ktrlr_tasks::clean_namespace(&self.namespace).map(drop).map_err(|e| invalid(&e.to_string()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskGroupDeleteOut {
    pub machine: String,
    /// The namespace as the store keys it, in lowercase.
    pub namespace: String,
}

pub struct TaskGroupDelete;

impl Op for TaskGroupDelete {
    const SPEC: Spec = Spec {
        name: "task_group.delete",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Stop declaring a tag namespace",
        guidance: "Delete the record of a namespace on one machine. Tasks keep their tags; a list grouped by that namespace goes back to name order. \
                   A namespace nobody declared on that machine is not_found. machine picks the machine (default local).",
    };
    type In = TaskGroupDeleteIn;
    type Out = TaskGroupDeleteOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskGroupListIn {
    /// Only this machine's records: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for TaskGroupListIn {}

/// One namespace with the order a view shows, merged over the machines that declare it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskGroupEntry {
    pub namespace: String,
    /// The values in the order to show them.
    pub values: Vec<GroupValue>,
    /// The machines that declare the namespace: local first, then the others by name.
    pub machines: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskGroupListOut {
    /// One entry for each namespace, by name.
    pub groups: Vec<TaskGroupEntry>,
    /// Every machine the list asked, so a machine that is missing never looks like no records.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct TaskGroupList;

impl Op for TaskGroupList {
    const SPEC: Spec = Spec {
        name: "task_group.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the declared tag namespaces with their value order",
        guidance: "One entry for each namespace that any machine declares, with the values in the order a list shows them and the machines that declare it. \
                   When one machine declares a namespace, its order is the order. When several do, the local machine's order wins and the values only the others declare follow, machine by machine in name order. \
                   machines says how each machine answered; a machine that is offline or cannot answer adds no records and shows its error. machine narrows the list to one machine.",
    };
    type In = TaskGroupListIn;
    type Out = TaskGroupListOut;
}

/// The order a view shows for a namespace that several machines declare. `declared` holds each machine's record, local first.
/// The first machine's order stands; a value only a later machine has follows, in that machine's order, with the label it gave.
pub fn merge_declared(declared: &[(String, Vec<GroupValue>)]) -> (Vec<GroupValue>, Vec<String>) {
    let mut values: Vec<GroupValue> = Vec::new();
    for (_, record) in declared {
        for entry in record {
            match values.iter_mut().find(|seen| seen.value == entry.value) {
                Some(seen) if seen.label.is_none() => seen.label.clone_from(&entry.label),
                Some(_) => {}
                None => values.push(entry.clone()),
            }
        }
    }
    (values, declared.iter().map(|(machine, _)| machine.clone()).collect())
}

#[cfg(test)]
mod group_tests {
    use super::*;
    use crate::core::machines::LOCAL;

    fn record(machine: &str, values: &[(&str, Option<&str>)]) -> (String, Vec<GroupValue>) {
        (machine.to_owned(), values.iter().map(|(value, label)| GroupValue { value: (*value).to_owned(), label: label.map(str::to_owned) }).collect())
    }

    fn names(values: &[GroupValue]) -> Vec<&str> {
        values.iter().map(|v| v.value.as_str()).collect()
    }

    #[test]
    fn one_machines_order_stands_as_it_is() {
        let (values, machines) = merge_declared(&[record("box", &[("b", None), ("a", None)])]);
        assert_eq!((names(&values), machines), (vec!["b", "a"], vec!["box".to_owned()]));
    }

    #[test]
    fn the_first_machines_order_wins_and_the_extras_of_the_others_follow_in_their_order() {
        let (values, machines) = merge_declared(&[record("local", &[("todo", None), ("done", None)]), record("box", &[("done", None), ("review", None), ("todo", None), ("blocked", None)])]);
        assert_eq!(names(&values), ["todo", "done", "review", "blocked"]);
        assert_eq!(machines, ["local", "box"]);
    }

    #[test]
    fn a_label_comes_from_the_first_machine_that_gives_one() {
        let (values, _) = merge_declared(&[record("local", &[("todo", None), ("done", Some("Done here"))]), record("box", &[("todo", Some("To do")), ("done", Some("Done there"))])]);
        assert_eq!(values.iter().map(|v| v.label.as_deref()).collect::<Vec<_>>(), [Some("To do"), Some("Done here")]);
    }

    #[test]
    fn a_set_checks_its_namespace_and_values_before_any_machine_is_asked() {
        let input =
            |namespace: &str, values: &[&str]| TaskGroupSetIn { namespace: namespace.to_owned(), values: values.iter().map(|v| parse_group_value(v).unwrap()).collect(), machine: LOCAL.to_owned() };
        assert!(input("stage", &["todo:To do", "doing"]).validate().is_ok());
        for bad in [input("", &["a"]), input("a/b", &["a"]), input("a,b", &["a"]), input("stage", &["a/b"]), input("stage", &["a,b"]), input("stage", &["a", "A"]), input("stage", &[])] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        assert_eq!(parse_group_value("todo:To do: now").unwrap(), GroupValue { value: "todo".into(), label: Some("To do: now".into()) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn create(children: Value) -> Result<(), RpcError> {
        serde_json::from_value::<TaskCreateIn>(json!({"title": "plan", "type": "epic", "children": children})).unwrap().validate()
    }

    #[test]
    fn a_task_tree_checks_titles_refs_and_blockers() {
        assert!(create(json!([])).is_ok());
        assert!(create(json!([{"ref": "a", "title": "A"}, {"title": "B", "blockers": ["a"], "children": [{"ref": "c", "title": "C"}]}])).is_ok());
        assert!(create(json!([{"title": "A", "blockers": ["c"], "children": [{"ref": "c", "title": "C"}]}])).is_ok(), "a blocker may name a ref anywhere in the tree");
        assert!(create(json!([{"ref": "", "title": "A"}, {"ref": "", "title": "B"}])).is_ok(), "an empty ref names nothing");
        assert!(create(json!([{"title": " "}])).is_err());
        assert!(create(json!([{"title": "A", "children": [{"title": " "}]}])).is_err());
        assert!(create(json!([{"ref": "a", "title": "A"}, {"ref": "a", "title": "B"}])).is_err());
        assert!(create(json!([{"title": "A", "blockers": ["nope"]}])).is_err());
    }

    #[test]
    fn a_task_needs_a_title_and_a_parent_unless_it_is_an_epic() {
        let task = |v: Value| serde_json::from_value::<TaskCreateIn>(v).unwrap().validate();
        assert!(task(json!({"title": "x", "parent_id": "t-1"})).is_ok());
        assert!(task(json!({"title": "x"})).is_err());
        assert!(task(json!({"title": " ", "type": "epic"})).is_err());
    }

    #[test]
    fn an_update_takes_one_assignment() {
        let update = |v: Value| serde_json::from_value::<TaskUpdateIn>(v).unwrap().validate();
        assert!(update(json!({"id": "t-1", "assign": true})).is_ok());
        assert!(update(json!({"id": "t-1", "assign_session": "s-1"})).is_ok());
        assert!(update(json!({"id": "t-1", "unassign": true})).is_ok());
        assert!(update(json!({"id": "t-1", "assign": true, "unassign": true})).is_err());
        assert!(update(json!({"id": "t-1"})).is_err());
    }

    #[test]
    fn ages_take_seconds_minutes_hours_and_days() {
        assert_eq!(parse_age("90s").unwrap(), 90);
        assert_eq!(parse_age("30m").unwrap(), 1800);
        assert_eq!(parse_age("12h").unwrap(), 43_200);
        assert_eq!(parse_age(" 7d ").unwrap(), 604_800);
        for bad in ["", "7", "7w", "d", "-1d", &format!("{}d", u64::MAX)] {
            assert!(parse_age(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn prune_checks_its_age() {
        let prune = |v: Value| serde_json::from_value::<TaskPruneIn>(v).unwrap().validate();
        assert!(prune(json!({})).is_ok());
        assert!(prune(json!({"older_than": "30m"})).is_ok());
        assert!(prune(json!({"older_than": "soon"})).is_err());
    }
}
