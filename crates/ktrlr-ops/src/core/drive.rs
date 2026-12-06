use clap::{Args, ValueEnum};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::machines::MachineStatus;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "drive";

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveProjectsIn {
    /// Only this machine's projects: local, or a machine's name from machine.list. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for DriveProjectsIn {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    /// An `<owner>/<repo>` folder.
    Repo,
    /// The `shared` folder.
    Shared,
    /// A `workspaces/<name>` folder.
    Workspace,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriveProject {
    /// `<machine>/drive/<project>`, for example `local/drive/hay-kot/ktrlr`. Pass it as `project` to drive.list and drive.read.
    pub id: String,
    pub machine: String,
    pub kind: ProjectKind,
    /// `owner/repo` for a repo, the folder name for a workspace, `shared` for shared.
    pub name: String,
    /// Markdown and HTML files in the project, at any depth.
    pub documents: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveProjectsOut {
    /// This daemon's own projects first, then each linked machine's. Within a machine: repos by name, then shared, then workspaces.
    pub projects: Vec<DriveProject>,
    /// Every machine the list asked, so a machine that is missing never looks like no rows.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
}

pub struct DriveProjects;

impl Op for DriveProjects {
    const SPEC: Spec = Spec {
        name: "drive.projects",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the projects in Drive",
        guidance: "Answer with the project folders under each machine's Drive root (drive.root in daemon.json): shared, workspaces/<name> and <owner>/<repo>. \
                   Folders that start with a dot and node_modules are not listed. \
                   Every project names its machine, and its id (<machine>/drive/<project>) is what drive.list and drive.read take. \
                   documents counts the Markdown and HTML files in it. \
                   machines says which machines answered.",
    };
    type In = DriveProjectsIn;
    type Out = DriveProjectsOut;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Dir,
    Markdown,
    Html,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveListIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`. A bare project name is invalid.
    #[arg(index = 1)]
    pub project: String,
}

impl Validate for DriveListIn {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriveEntry {
    /// Relative to the project, with `/` separators.
    pub path: String,
    pub kind: EntryKind,
    /// The front matter title, else the first `# ` heading, else the file name without its extension. Markdown and HTML only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// RFC 3339, UTC.
    pub modified: String,
    /// Bytes; 0 for a folder.
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveListOut {
    pub project: String,
    /// Every folder and file of the project, at any depth: folders first, then by path.
    pub entries: Vec<DriveEntry>,
}

pub struct DriveList;

impl Op for DriveList {
    const SPEC: Spec = Spec {
        name: "drive.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the folders and documents of a Drive project",
        guidance: "Answer with every folder and file under the project, at any depth, with paths relative to the project. \
                   Folders that start with a dot, node_modules and symlinks are left out. \
                   kind is dir, markdown, html or other; title is set for Markdown and HTML. \
                   project is the id drive.projects gave, which names the machine; the call runs on that machine.",
    };
    type In = DriveListIn;
    type Out = DriveListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveReadIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The document's path relative to the project, from drive.list. No `..`, no leading `/`, no symlinks.
    #[arg(index = 2)]
    pub path: String,
}

impl Validate for DriveReadIn {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriveReadOut {
    pub project: String,
    pub path: String,
    pub kind: EntryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The YAML block between a leading `---` line and the next `---` line, as JSON. None when the file has no valid block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front_matter: Option<serde_json::Value>,
    /// The text after the front matter, or the whole text when there is none.
    pub body: String,
    /// RFC 3339, UTC.
    pub modified: String,
}

pub struct DriveRead;

impl Op for DriveRead {
    const SPEC: Spec = Spec {
        name: "drive.read",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Read one document of a Drive project",
        guidance: "Answer with the document's text. A Markdown file's front matter comes apart from its body; a block that does not parse stays in the body and front_matter is absent. \
                   A file over 2 MiB is too large, and a file that is not UTF-8 text is invalid. \
                   The path is relative to the project, and a path that leaves it or goes through a symlink is invalid. \
                   project is the id drive.projects gave, which names the machine; the call runs on that machine.",
    };
    type In = DriveReadIn;
    type Out = DriveReadOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveFileIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The file's path relative to the project. No `..`, no leading `/`, no symlinks, no hidden folder or file (a dot name, node_modules).
    #[arg(index = 2)]
    pub path: String,
}

impl Validate for DriveFileIn {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriveFileOut {
    pub project: String,
    pub path: String,
    /// From the file extension, for example `text/html; charset=utf-8` or `image/png`; `application/octet-stream` when unknown.
    pub mime: String,
    /// Bytes.
    pub size: u64,
    /// RFC 3339, UTC.
    pub modified: String,
    /// The file's bytes, base64 (standard alphabet, padded).
    pub data: String,
}

pub struct DriveFile;

impl Op for DriveFile {
    const SPEC: Spec = Spec {
        name: "drive.file",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Read one file of a Drive project as bytes",
        guidance: "Answer with the file's bytes as base64 and a MIME type from its extension. \
                   A file over 8 MiB is too large. The path is relative to the project; a path that leaves it, goes through a symlink or names a hidden folder or file is invalid. \
                   drive.read is the call for a document's text; this one is for images, styles and other files a document uses. \
                   project is the id drive.projects gave, which names the machine; the call runs on that machine.",
    };
    type In = DriveFileIn;
    type Out = DriveFileOut;
}
