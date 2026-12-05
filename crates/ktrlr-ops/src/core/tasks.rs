use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use ktrlr_tasks::{Comment, Item, ItemType, Status, StatusFilter};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "tasks";

fn invalid(message: &str) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

pub(crate) fn parse_props(text: &str) -> Result<Map<String, Value>, String> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => {
            Err("props must be a JSON object, for example '{\"acme.priority\": 2}'".to_string())
        }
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
    /// The parent item's id. A task needs one; an epic has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub parent_id: Option<String>,
    /// The repository the task belongs to, as owner/repo, if it belongs to one.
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
}

impl Validate for TaskCreateIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.title.trim().is_empty() {
            return Err(invalid("title is empty"));
        }
        if self.kind != Some(ItemType::Epic) && self.parent_id.is_none() {
            return Err(invalid(
                "a task needs a parent_id; use type epic for a root item",
            ));
        }
        Ok(())
    }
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
                   repo is optional: set it when the task belongs to a repository (owner/repo).",
    };
    type In = TaskCreateIn;
    type Out = Item;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskListIn {
    /// Only the items of this epic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 1)]
    pub epic_id: Option<String>,
    /// Only items in this status, or all. Default: open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub status: Option<StatusFilter>,
    /// Only items assigned to this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session_id: Option<String>,
    /// Only items of this repository, as owner/repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub repo: Option<String>,
    /// Only items carrying every given tag. Repeat for more. Tags compare case-insensitively.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "tag")]
    pub tags: Vec<String>,
}

impl Validate for TaskListIn {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskListOut {
    pub tasks: Vec<Item>,
}

pub struct TaskList;

impl Op for TaskList {
    const SPEC: Spec = Spec {
        name: "task.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List tasks and epics",
        guidance: "List items, open ones by default. \
                   repo, session_id, epic_id, status and tag narrow the list together. \
                   An empty list means nothing matched.",
    };
    type In = TaskListIn;
    type Out = TaskListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskShowIn {
    /// The item's id.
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
        guidance: "Answer with the item and its comments, oldest first.",
    };
    type In = TaskShowIn;
    type Out = TaskShowOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskUpdateIn {
    /// The item's id.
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
    /// Assign the item to this session id, for a caller that hands out work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub assign_session: Option<String>,
    /// Remove the item's assignment.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub unassign: bool,
    /// The id of an item that must finish before this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub add_blocker: Option<String>,
    /// The id of a blocker to remove.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub remove_blocker: Option<String>,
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
            && !self.clear_tags
            && self.add_tag.is_empty()
            && self.remove_tag.is_empty()
            && self.props.is_none();
        let assignments = [self.assign, self.assign_session.is_some(), self.unassign];
        if no_change {
            Err(invalid(
                "give at least one of status, title, desc, assign, assign_session, unassign, add_blocker, remove_blocker, clear_tags, add_tag, remove_tag or props",
            ))
        } else if assignments.into_iter().filter(|set| *set).count() > 1 {
            Err(invalid(
                "assign, assign_session and unassign cannot be combined",
            ))
        } else if self.add_blocker.is_some() && self.remove_blocker.is_some() {
            Err(invalid("add_blocker and remove_blocker cannot be combined"))
        } else if self.title.as_deref() == Some("") {
            Err(invalid("title cannot be empty"))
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
        summary: "Change a task's status, text, assignment, tags or blockers",
        guidance: "Apply the changes given and answer with the item as it is now. \
                   Setting an epic to done or cancelled sets every unfinished item under it the same way. \
                   Tag changes apply in order: clear_tags, then add_tag, then remove_tag. \
                   A blocker that would make a cycle is a conflict, and then none of the call's changes apply. \
                   The caller is the KTRLR_SESSION of the process that runs ktrl.",
    };
    type In = TaskUpdateIn;
    type Out = Item;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskDeleteIn {
    /// The item's id.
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
                   Items it blocked, or that blocked it, lose the link and may stop being blocked.",
    };
    type In = TaskDeleteIn;
    type Out = TaskDeleteOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskCommentIn {
    /// The item's id.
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
        guidance: "Attach a progress note, a decision or a handoff to an item, and answer with the comment.",
    };
    type In = TaskCommentIn;
    type Out = Comment;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TaskNextIn {
    /// The epic to take work from.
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
                   An epic_id already scopes the read, so only an explicit repo narrows it.",
    };
    type In = TaskNextIn;
    type Out = Item;
}
