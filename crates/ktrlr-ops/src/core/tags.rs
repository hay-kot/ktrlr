//! Tags: one set of ops for every kind of item a person sees in the Code sidebar. Each item's
//! tags live on the daemon of the machine that runs it, so an op on `box/s-1a2b` goes to box.
//! Tags follow one rule set (`ktrlr_kernel::tags`): trimmed, compared case-insensitively, the first
//! spelling kept, at most 40 characters, no commas.

use clap::{Args, ValueEnum};
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::machines::MachineStatus;
use crate::{Effect, Layer, Op, Spec, Validate};

// The sessions toolset, so `ktrl mcp --tools sessions` still selects these ops beside the session ops.
const TOOLSET: &str = "sessions";

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

/// The kind of item a tag sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum TagKind {
    /// A coding session or a chat (a chat is a session), by its id: `s-1a2b`.
    Session,
    /// A plain terminal, by its address: `t7`. Its tags end with it.
    Terminal,
    /// A task or epic, by its id: `t-1a2b`. Its tags stay in the task store, which the Tasks page filters on.
    Task,
    /// An inbox, by its id: `in-3k9x0abq` or `box/in-3k9x0abq`.
    Inbox,
    /// An inbox folder, by its id: `fo-3k9x0abq` or `box/fo-3k9x0abq`.
    Folder,
    /// A workflow, by its id: `wf-3k9x0abq` or `box/wf-3k9x0abq`.
    Workflow,
    /// A repository, as owner/repo: `hay-kot/ktrlr` or `box/hay-kot/ktrlr`. memory.list --tag matches the memories of a tagged repository.
    Repo,
    /// A memory, by its id: `mem-1a2b3c4d` or `box/mem-1a2b3c4d`. Its tags stay with the memory.
    Memory,
    /// A chat workspace, by its id: `local/workspace/homelab` or `box/workspace/homelab`. Its tags reach its chats and schedules on a Code page.
    Workspace,
    /// A workspace's schedule, by its workspace id and its own id: `local/workspace/homelab#daily`.
    Schedule,
    /// A run, by its id: `r-1a2b3c4d` or `box/r-1a2b3c4d`. A run also counts its session's tags on a Code page.
    Run,
    /// A Drive document or folder, by its project id and its path: `local/drive/hay-kot/ktrlr/plans/a.md`. The project id alone
    /// (`local/drive/hay-kot/ktrlr`) is the project folder.
    Drive,
}

// No doc comment: clap would show it as the about text of every tag subcommand.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TagItem {
    /// What kind of item it is.
    #[arg(index = 1, value_enum)]
    pub kind: TagKind,
    /// Its id or address, bare for this machine (`s-1a2b`, `t7`, `t-1a2b`, `work/mine`, `wf-3k9x0abq`) or with its machine (`box/s-1a2b`, `local/t7`, `box/work/mine`, `box/wf-3k9x0abq`). A workspace is `<machine>/workspace/<key>` and a schedule `<machine>/workspace/<key>#<schedule>`. A run is `r-1a2b3c4d` or `box/r-1a2b3c4d`. A Drive document or folder is its project id with its path: `box/drive/hay-kot/ktrlr/plans/a.md`.
    #[arg(index = 2)]
    pub id: String,
}

impl TagItem {
    fn validate(&self) -> Result<(), RpcError> {
        if self.id.trim().is_empty() {
            return Err(invalid("give the item's id or address, such as s-1a2b, t7 or box/t7"));
        }
        Ok(())
    }
}

/// An item's tags after a change.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TagsOut {
    pub kind: TagKind,
    /// The id as the item's machine knows it; replies through the hub name the machine.
    pub id: String,
    /// Its tags, in the order they were added.
    pub tags: Vec<String>,
}

fn check_tags(tags: &[String]) -> Result<(), RpcError> {
    ktrlr_kernel::tags::check(tags).map(drop).map_err(|e| invalid(e.to_string()))
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TagEditIn {
    #[serde(flatten)]
    #[command(flatten)]
    pub item: TagItem,
    /// A tag to add. Repeat for more. A tag the item already carries keeps its spelling.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "add", value_name = "TAG")]
    pub add: Vec<String>,
    /// A tag to remove, after the adds. Repeat for more. A tag the item does not carry is ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[arg(long = "remove", value_name = "TAG")]
    pub remove: Vec<String>,
}

impl Validate for TagEditIn {
    fn validate(&self) -> Result<(), RpcError> {
        self.item.validate()?;
        if self.add.is_empty() && self.remove.is_empty() {
            return Err(invalid("give a tag to add or remove"));
        }
        check_tags(&self.add)
    }
}

pub struct TagEdit;

impl Op for TagEdit {
    const SPEC: Spec = Spec {
        name: "tag.edit",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Add or remove tags on a session, chat, terminal, task, inbox, inbox folder, workflow, workspace, schedule, run or Drive document or folder",
        guidance: "Add the tags in add, then remove the tags in remove: tags compare case-insensitively, a tag already there keeps its spelling, and a tag that is not there is ignored. \
                   Two writers that each add a tag keep both, so agents use this rather than tag.set. Answer with the item's tags after the change. \
                   A terminal must exist on its machine; its tags end when core removes it, because core gives its address to the next terminal. \
                   An inbox or folder must exist on its machine; its tags go when it is deleted. Tagging a folder tags it for every inbox in it. \
                   A workflow must be loaded on its machine; its tags go when workflow.delete removes it, and workflow.rename keeps them. \
                   A workspace or schedule must exist on its machine; a workspace's tags reach its chats and schedules on a Code page, and go with workspace.delete. \
                   A run must be kept on its machine; its tags go when the daemon prunes it (it keeps the newest 200 finished runs), and a run also counts its session's tags on a Code page. \
                   A Drive document or folder (kind drive, <machine>/drive/<project>/<path>) must exist on its machine; its tags follow drive.move and go with drive.delete, and a file that goes another way (a shell mv) loses them when the daemon sees it gone. \
                   A Code page that filters on tag:x shows every item tagged x, from any machine; tag what you create (for example project/hackathon) to put it on that page.",
    };
    type In = TagEditIn;
    type Out = TagsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TagSetIn {
    #[serde(flatten)]
    #[command(flatten)]
    pub item: TagItem,
    /// The item's tags after the change, in order. Repeat for more; none clears them.
    #[serde(default)]
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
}

impl Validate for TagSetIn {
    fn validate(&self) -> Result<(), RpcError> {
        self.item.validate()?;
        check_tags(&self.tags)
    }
}

pub struct TagSet;

impl Op for TagSet {
    const SPEC: Spec = Spec {
        name: "tag.set",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Replace the tags of a session, chat, terminal, task, inbox, inbox folder, workflow, workspace, schedule, run or Drive document or folder",
        guidance: "Replace the item's tags with tags: repeats that differ only in case keep the first. This is for an editor that shows the whole list; \
                   an agent that adds or removes a tag uses tag.edit, so it never drops a tag someone else just added. Answer with the item's tags.",
    };
    type In = TagSetIn;
    type Out = TagsOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct TagListIn {
    /// Only the tags of this machine. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for TagListIn {}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// One tag in use on one machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagRow {
    /// The machine whose items carry it: `local` for this one.
    pub machine: String,
    /// The tag as it was first spelled there.
    pub tag: String,
    /// Sessions and chats that carry it.
    pub sessions: u32,
    /// Plain terminals that carry it.
    pub terminals: u32,
    /// Tasks and epics that carry it.
    pub tasks: u32,
    /// Inboxes that carry it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub inboxes: u32,
    /// Inbox folders that carry it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub folders: u32,
    /// Workflows that carry it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub workflows: u32,
    /// Repositories that carry it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub repos: u32,
    /// Memories that carry it, of every status.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub memories: u32,
    /// Chat workspaces that carry it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub workspaces: u32,
    /// Workspace schedules that carry it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub schedules: u32,
    /// Runs that carry it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub runs: u32,
    /// Drive documents and folders that carry it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub drive: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct TagListOut {
    /// Each tag in use, once per machine, by name.
    pub tags: Vec<TagRow>,
    /// Every machine asked, with its link state; rows of one that did not answer are missing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub machines: Vec<MachineStatus>,
}

pub struct TagList;

impl Op for TagList {
    const SPEC: Spec = Spec {
        name: "tag.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the tags in use, with how many items carry each",
        guidance: "Answer with every tag in use on each machine and how many items of each kind carry it, so a new tag can reuse an existing spelling.",
    };
    type In = TagListIn;
    type Out = TagListOut;
}
