use clap::{Args, ValueEnum};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::machines::MachineStatus;
use crate::core::tasks::is_false;
use ktrlr_proto::{ErrorKind, RpcError};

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
    /// The `personal` folder: the person's own documents, beside their memories.
    Personal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriveProject {
    /// `<machine>/drive/<project>`, for example `local/drive/hay-kot/ktrlr`. Pass it as `project` to drive.list and drive.read.
    pub id: String,
    pub machine: String,
    pub kind: ProjectKind,
    /// `owner/repo` for a repo, the folder name for a workspace, `shared` for shared, `personal` for personal.
    pub name: String,
    /// Markdown and HTML files in the project, at any depth.
    pub documents: u32,
    /// The project folder's absolute path on its own machine, as that machine's OS writes it. Read it to show a path or to hand it to an agent of that machine; another machine cannot open it. Absent from a daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// The project folder's own tags (tag.edit with kind drive and the project id). Absent when it has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveProjectsOut {
    /// This daemon's own projects first, then each linked machine's. Within a machine: repos by name, then shared, then workspaces, then personal.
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
        guidance: "Answer with the project folders under each machine's Drive root (drive.root in daemon.json): shared, personal, workspaces/<name> and <owner>/<repo>. \
                   Every machine always has shared, personal and one workspaces/<key> project for each of its agent workspaces, with or without documents in them. \
                   Folders that start with a dot and node_modules are not listed. \
                   Every project names its machine, and its id (<machine>/drive/<project>) is what drive.list and drive.read take. \
                   documents counts the Markdown and HTML files in it. \
                   root is the project folder's absolute path on its own machine. \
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
    /// png, jpg, jpeg, gif or webp: drive.read gives no body, drive.file gives the bytes, and drive.comment takes a region.
    Image,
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
    /// Its tags, in order (tag.edit with kind drive). Absent when it has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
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
                   kind is dir, markdown, html or other; title is set for Markdown and HTML; tags are the entry's own. \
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
    /// Also answer with the glossary terms a Markdown document uses, as glossary.match gives them.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub terms: bool,
    /// Read a page of the text from this byte, for a file of any size: the answer's next_offset is the next page's offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub offset: Option<u64>,
    /// The most bytes a page holds, at most 2 MiB (the default). Giving length alone reads a page from byte 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub length: Option<u64>,
}

impl DriveReadIn {
    /// Whether the call asks for a page rather than the whole document.
    pub fn ranged(&self) -> bool {
        self.offset.is_some() || self.length.is_some()
    }
}

impl Validate for DriveReadIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.length == Some(0) {
            return Err(RpcError::new(ErrorKind::Invalid, "length is 0; give at least 1 byte"));
        }
        Ok(())
    }
}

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
    /// The text after the front matter, or the whole text when there is none. Empty for an image.
    pub body: String,
    /// The line of the file `body` starts on, from 1. Absent for an image and with offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_line: Option<u32>,
    /// RFC 3339, UTC.
    pub modified: String,
    /// An image's width in its own pixels: the space drive.comment regions count in. Absent for other kinds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// An image's height in its own pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// With terms: the glossary terms the document uses, in the order it first uses them, each with its short definition. Absent without terms and for a document that is not Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms: Option<Vec<crate::core::glossary::GlossaryTerm>>,
    /// A page: the byte its body starts at. Absent for a whole read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// A page: the offset of the next page. Absent when the page reaches the end of the file, and for a whole read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
    /// A page: the whole file's size in bytes. Absent for a whole read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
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
                   A file over 2 MiB is too large to read whole: give offset (and length, at most 2 MiB) to read it a page at a time. \
                   A page is the raw text from that byte, front matter included, with no title or front_matter; it ends after its last whole line, \
                   and next_offset gives where the next one starts until the page reaches the end (an offset past the end answers an empty body). \
                   A file that is not UTF-8 text is invalid. \
                   An image (png, jpg, jpeg, gif, webp) answers kind image with an empty body and its width and height in pixels, and has no pages; drive.file gives its bytes. \
                   The path is relative to the project, and a path that leaves it or goes through a symlink is invalid. \
                   project is the id drive.projects gave, which names the machine; the call runs on that machine.",
    };
    type In = DriveReadIn;
    type Out = DriveReadOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct FileReadIn {
    /// The file's absolute path on that machine.
    #[arg(index = 1)]
    pub path: String,
    /// The machine that holds the file: local, or a machine's name from machine.list. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = crate::core::machines::LOCAL)]
    pub machine: String,
}

impl Validate for FileReadIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "machine is empty"));
        }
        if self.path.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "path is empty"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FileReadOut {
    /// The machine that holds the file.
    pub machine: String,
    pub path: String,
    /// markdown, html, image or other, from the file's extension.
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

pub struct FileRead;

impl Op for FileRead {
    const SPEC: Spec = Spec {
        name: "file.read",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Read one text file of a machine by its absolute path",
        guidance: "Answer with the file's text, as drive.read answers a document: a Markdown file's front matter comes apart from its body, and an HTML file's title is its <title>. \
                   The path is absolute on the machine that holds the file, and it may lead anywhere the daemon's user can read; symlinks are followed. \
                   A folder, a relative path, a file over 2 MiB and a file that is not UTF-8 text are invalid; a missing file is not_found. \
                   machine picks the machine (default local); the hub reads the file there. \
                   A ktrlr://file/<machine>/<path> link opens the same file in the app.",
    };
    type In = FileReadIn;
    type Out = FileReadOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct FileListIn {
    /// The folder's absolute path on that machine.
    #[arg(index = 1)]
    pub path: String,
    /// The machine that holds the folder: local, or a machine's name from machine.list. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = crate::core::machines::LOCAL)]
    pub machine: String,
}

impl Validate for FileListIn {
    fn validate(&self) -> Result<(), RpcError> {
        FileReadIn { path: self.path.clone(), machine: self.machine.clone() }.validate()
    }
}

/// The most entries file.list answers for one folder.
pub const FILE_LIST_LIMIT: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FileListEntry {
    pub name: String,
    /// True for a folder, or a symlink that points at one.
    pub dir: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FileListOut {
    /// The machine that holds the folder.
    pub machine: String,
    pub path: String,
    /// At most 500 entries, in no set order.
    pub entries: Vec<FileListEntry>,
    /// True when the folder holds more entries than the answer lists.
    pub truncated: bool,
}

pub struct FileList;

impl Op for FileList {
    const SPEC: Spec = Spec {
        name: "file.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the entries of one folder of a machine by its absolute path",
        guidance: "Answer with the folder's entries, each a name and whether it is a folder; a symlink counts as a folder when it points at one, and a dangling symlink is a file. \
                   Dotfiles are listed and the .git entry is left out. The answer holds at most 500 entries in no set order, and truncated says there were more. \
                   The path is absolute on the machine that holds the folder. A relative path or a file is invalid; a missing path is not_found. \
                   machine picks the machine (default local); the hub lists the folder there.",
    };
    type In = FileListIn;
    type Out = FileListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct FileBytesIn {
    /// The file's absolute path on that machine.
    #[arg(index = 1)]
    pub path: String,
    /// The machine that holds the file: local, or a machine's name from machine.list. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = crate::core::machines::LOCAL)]
    pub machine: String,
}

impl Validate for FileBytesIn {
    fn validate(&self) -> Result<(), RpcError> {
        FileReadIn { path: self.path.clone(), machine: self.machine.clone() }.validate()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FileBytesOut {
    /// The machine that holds the file.
    pub machine: String,
    pub path: String,
    /// From the file extension, for example `image/png`; `application/octet-stream` when unknown.
    pub mime: String,
    /// Bytes.
    pub size: u64,
    /// RFC 3339, UTC.
    pub modified: String,
    /// The file's bytes, base64 (standard alphabet, padded).
    pub data: String,
}

pub struct FileBytes;

impl Op for FileBytes {
    const SPEC: Spec = Spec {
        name: "file.bytes",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Read one file of a machine by its absolute path as bytes",
        guidance: "Answer with the file's bytes as base64 and a MIME type from its extension, as drive.file answers. \
                   The path is absolute on the machine that holds the file, and it may lead anywhere the daemon's user can read; symlinks are followed. \
                   A folder, a relative path and a file over 8 MiB are invalid; a missing file is not_found. \
                   file.read is the call for a text file; this one is for images and other files a page beside it uses. \
                   machine picks the machine (default local); the hub reads the file there.",
    };
    type In = FileBytesIn;
    type Out = FileBytesOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct FileWatchIn {
    /// The file's absolute path on that machine.
    #[arg(index = 1)]
    pub path: String,
    /// The machine that holds the file: local, or a machine's name from machine.list. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = crate::core::machines::LOCAL)]
    pub machine: String,
}

impl Validate for FileWatchIn {
    fn validate(&self) -> Result<(), RpcError> {
        FileReadIn { path: self.path.clone(), machine: self.machine.clone() }.validate()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FileWatchOut {
    /// The machine that holds the file.
    pub machine: String,
    pub path: String,
    /// Seconds until the watch ends unless file.watch is called for the file again.
    pub lease_secs: u64,
}

pub struct FileWatch;

impl Op for FileWatch {
    const SPEC: Spec = Spec {
        name: "file.watch",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Watch one file of a machine by its absolute path for changes",
        guidance: "Send file.changed { machine, path } on the drive topic each time the file changes, is replaced or is removed, about 200 ms after the last write of a burst. \
                   The watch is a lease: it ends lease_secs after the last file.watch for the path, so call it again before then to keep it. \
                   The path is absolute on the machine that holds the file; its folder must exist, and the file need not. A folder or a relative path is invalid. \
                   machine picks the machine (default local); the hub watches the file there and forwards its events.",
    };
    type In = FileWatchIn;
    type Out = FileWatchOut;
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

/// The most rows one drive.table call answers.
pub const TABLE_MAX_ROWS: u32 = 1000;
/// The most columns one drive.table call answers.
pub const TABLE_MAX_COLUMNS: u32 = 500;
/// The longest cell a window answers whole, in characters.
pub const TABLE_MAX_CELL: u32 = 1_000_000;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveTableIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The CSV or TSV file's path relative to the project.
    #[arg(index = 2)]
    pub path: String,
    /// The first row of the window, counted from 0 after the header row (in the view's order when sorted or filtered).
    #[serde(default)]
    #[arg(long, default_value_t = 0)]
    pub from: u64,
    /// How many rows the window holds, at most 1000. 0 answers the table's facts alone.
    #[serde(default = "table_count")]
    #[arg(long, default_value_t = 100)]
    pub count: u32,
    /// The first column of the window, from 0.
    #[serde(default)]
    #[arg(long, default_value_t = 0)]
    pub column: u32,
    /// How many columns the window holds, at most 500.
    #[serde(default = "table_columns")]
    #[arg(long, default_value_t = 50)]
    pub columns: u32,
    /// Cut each cell to this many characters, at most 1,000,000; the row's cut lists the cells that were. Default 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub cell_limit: Option<u32>,
    /// Sort the view by this column, from 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub sort: Option<u32>,
    /// With sort: largest first.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub descending: bool,
    /// Show only rows whose text contains this, ignoring ASCII case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub filter: Option<String>,
}

fn table_count() -> u32 {
    100
}

fn table_columns() -> u32 {
    50
}

impl DriveTableIn {
    /// Whether the call asks for a sorted or filtered view.
    pub fn viewed(&self) -> bool {
        self.sort.is_some() || self.filter.as_deref().is_some_and(|f| !f.is_empty())
    }
}

impl Validate for DriveTableIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.count > TABLE_MAX_ROWS {
            return Err(RpcError::new(ErrorKind::Invalid, format!("count is {}; the most is {TABLE_MAX_ROWS}", self.count)));
        }
        if self.columns > TABLE_MAX_COLUMNS {
            return Err(RpcError::new(ErrorKind::Invalid, format!("columns is {}; the most is {TABLE_MAX_COLUMNS}", self.columns)));
        }
        if self.cell_limit == Some(0) {
            return Err(RpcError::new(ErrorKind::Invalid, "cell_limit is 0; give at least 1 character"));
        }
        if let Some(limit) = self.cell_limit.filter(|l| *l > TABLE_MAX_CELL) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("cell_limit is {limit}; the most is {TABLE_MAX_CELL}")));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriveTableRow {
    /// The row's number in the file, from 0 after the header row, also in a sorted or filtered view.
    pub row: u64,
    /// The window's cells. A row with fewer fields has fewer cells.
    pub cells: Vec<String>,
    /// The places in cells of the cells cut at cell_limit. Absent when none was.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cut: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriveTableView {
    /// The view's rows so far: every row that passes the filter, once ready.
    pub rows: u64,
    /// The view is built and the window follows its order. False while it is built: ask again.
    pub ready: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriveTableOut {
    pub project: String,
    pub path: String,
    /// RFC 3339, UTC.
    pub modified: String,
    /// Bytes.
    pub size: u64,
    /// comma, tab, semicolon or pipe.
    pub delimiter: String,
    /// The first row's cells, every column.
    pub header: Vec<String>,
    /// Each column's sampled width in characters, at most 80; as many as the table's columns, which can be more than the header's.
    pub widths: Vec<u16>,
    /// The rows after the header, as far as the index got.
    pub rows: u64,
    /// The whole file is indexed: rows is the table's length. False while the index runs: ask again for the rest.
    pub complete: bool,
    /// Bytes of the file the index has read.
    pub indexed: u64,
    /// With sort or filter: the view's state. Absent without.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<DriveTableView>,
    /// The asked window.
    pub window: Vec<DriveTableRow>,
}

pub struct DriveTable;

impl Op for DriveTable {
    const SPEC: Spec = Spec {
        name: "drive.table",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Read a window of rows and columns from a CSV or TSV file in Drive",
        guidance: "Answer with the table's header, sampled column widths and row count, and the window of count rows from row from and columns from column. Rows count from 0 after the header row. The delimiter is found from the file (comma, tab, semicolon or pipe; a .tsv prefers tab); quoted fields may hold delimiters, quotes and newlines. The text must be UTF-8 (a BOM is fine); UTF-16 and binary files are invalid. Any size works: the machine that holds the file reads only the window. The first call on a file indexes it in the background: complete false means rows is so far, and a later call answers more. sort orders the view by a column (numbers when every cell is one, else text ignoring ASCII case; empty cells last), and filter keeps rows whose text contains it. Such a view is built in the background once the index is complete: view.ready false means ask again; the window then follows the view's order and each row keeps its file number. Cells are cut at cell_limit characters (default 200, at most 1,000,000); ask for one cell with a larger cell_limit to read it whole. A window stops early past 16 MiB of cell text: go on from the row after its last. project is the id drive.projects gave, which names the machine; the call runs on that machine.",
    };
    type In = DriveTableIn;
    type Out = DriveTableOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveUploadIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The new file's path relative to the project, including its name. Its folder must exist.
    #[arg(index = 2)]
    pub path: String,
    /// The file's bytes, base64 (standard alphabet, padded).
    #[arg(long)]
    pub data: String,
}

impl Validate for DriveUploadIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.path.trim().trim_matches('/').is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "path is empty").hint("name the file to write, relative to the project"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveUploadOut {
    /// As given.
    pub project: String,
    pub path: String,
    /// From the file's extension: image for png, jpg, jpeg, gif and webp.
    pub kind: EntryKind,
    /// Bytes written.
    pub size: u64,
}

pub struct DriveUpload;

impl Op for DriveUpload {
    const SPEC: Spec = Spec {
        name: "drive.upload",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Write a new file into a Drive project",
        guidance: "Write the bytes in data (base64) as a new file at path, for a screenshot pasted into Drive or any other file. \
                   The file's folder must exist (not_found otherwise; drive.mkdir makes one). A file or folder already at path is invalid: upload never replaces anything. \
                   A file over 8 MiB is too large, and an empty, absolute, `..`, dot or hidden segment is invalid. \
                   project is the id drive.projects gave, which names the machine; the call runs on that machine. \
                   It sends drive.changed.",
    };
    type In = DriveUploadIn;
    type Out = DriveUploadOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveMkdirIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The folder to make, relative to the project, with `/` between names. `a/b` makes both.
    #[arg(index = 2)]
    pub path: String,
}

impl Validate for DriveMkdirIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.path.trim().trim_matches('/').is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "path is empty").hint("name the folder to make, relative to the project"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveMkdirOut {
    /// As given.
    pub project: String,
    /// The folder asked for.
    pub path: String,
    /// Each folder made, shallowest first.
    pub created: Vec<String>,
}

pub struct DriveMkdir;

impl Op for DriveMkdir {
    const SPEC: Spec = Spec {
        name: "drive.mkdir",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Make a folder in a Drive project",
        guidance: "Make the folder at path, and every missing folder above it. The project folder itself is never made: a project that does not exist is not_found. \
                   A path that already exists, as a file or a folder, is invalid, and so is an empty, absolute, `..`, dot or hidden (node_modules) segment, a `\\` and a segment that is a file. A symlink on the way is invalid. \
                   created lists each folder made. project is the id drive.projects gave, which names the machine; the call runs on that machine. \
                   It sends drive.changed.",
    };
    type In = DriveMkdirIn;
    type Out = DriveMkdirOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveMoveIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The folder or document to move, relative to the project. Not the project folder.
    #[arg(index = 2)]
    pub path: String,
    /// The item's new path in the same project, including its name.
    #[arg(index = 3)]
    pub to: String,
    /// A rename only: `to` must be in the item's own folder, and its last part is one plain name with no slash and no leading dot.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub rename: bool,
}

impl Validate for DriveMoveIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.path.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "the project folder cannot be renamed or moved").hint("name the item to move, relative to the project"));
        }
        if self.to.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "to is empty").hint("give the item's new path, including its name"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveMoveOut {
    /// As given.
    pub project: String,
    pub from: String,
    /// The final path. A document's extension may have been added.
    pub to: String,
    pub kind: EntryKind,
    /// False when `to` is the item's own path: nothing was written and no event was sent.
    pub moved: bool,
}

pub struct DriveMove;

impl Op for DriveMove {
    const SPEC: Spec = Spec {
        name: "drive.move",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Move or rename a folder or document of a Drive project",
        guidance: "Move the item at path to `to`, a path in the same project that includes the item's name. A move keeps the name and changes the folder; a rename gives a new name in the same folder; both at once is allowed. \
                   --rename limits `to` to the item's own folder and one plain name. A move across projects or machines cannot be asked for. \
                   A document keeps its kind: a name without the document's extension gets it added (b to b.md), and a name that ends in the other document extension (.html on a .md) is invalid. A file of another kind cannot be renamed to a .md or .html name. \
                   Invalid: an empty path, a target that already exists, a folder moved into itself, a destination folder that is a file, and any hidden, dot or `..` segment. A missing source is not_found. Missing destination folders are made. \
                   `to` equal to path is a no-op with moved false. project is the id drive.projects gave, which names the machine; the call runs on that machine. \
                   It sends drive.changed with moves.",
    };
    type In = DriveMoveIn;
    type Out = DriveMoveOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveDeleteIn {
    /// The project's id from drive.projects: `<machine>/drive/<project>`.
    #[arg(index = 1)]
    pub project: String,
    /// The folder or document to delete, relative to the project. Not the project folder.
    #[arg(index = 2)]
    pub path: String,
}

impl Validate for DriveDeleteIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.path.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "the project folder cannot be deleted").hint("name the item to delete, relative to the project"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveDeleteOut {
    /// As given.
    pub project: String,
    pub path: String,
    /// What was removed.
    pub kind: EntryKind,
}

pub struct DriveDelete;

impl Op for DriveDelete {
    const SPEC: Spec = Spec {
        name: "drive.delete",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Delete a document or an empty folder of a Drive project",
        guidance: "Destructive: the delete is permanent, with no trash and no undo. \
                   A document is removed. A folder must be empty, and a lone .DS_Store counts as empty; a folder that holds a file, a symlink or another hidden entry is invalid, so move or delete what is in it first. \
                   The project folder cannot be deleted. A missing item is not_found. \
                   project is the id drive.projects gave, which names the machine; the call runs on that machine. \
                   It sends drive.changed.",
    };
    type In = DriveDeleteIn;
    type Out = DriveDeleteOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveSearchIn {
    /// The words to find. Every word must be in the document's title or text, and the last one matches as a prefix.
    #[arg(index = 1)]
    pub query: String,
    /// A project's id from drive.projects: the search runs on its machine and covers that project only. Default: every project of every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub project: Option<String>,
    /// Only this machine's projects: local, or a machine's name from machine.list. Ignored with project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Hits per machine. Default 20, at most 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub limit: Option<u32>,
}

impl Validate for DriveSearchIn {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriveHit {
    /// `<machine>/drive/<project>`, as drive.projects gives it. Pass it with `path` to drive.read.
    pub project: String,
    pub machine: String,
    /// Relative to the project, with `/` separators.
    pub path: String,
    pub kind: EntryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Plain text around the best match, `…` where it was cut.
    pub snippet: String,
    /// Character ranges of `snippet` that matched, `[start, end)`.
    pub ranges: Vec<[u32; 2]>,
    /// RFC 3339, UTC.
    pub modified: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveSearchOut {
    /// As given.
    pub query: String,
    /// Best match first within a machine: this daemon's own hits first, then each linked machine's.
    pub hits: Vec<DriveHit>,
    /// Every machine the search asked, so a machine that is missing never looks like no hits. Empty for a search of one project.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
    /// True while this daemon's first index build after it started has not finished: hits can be missing. Only this daemon's state shows in a search that merges machines.
    #[serde(default, skip_serializing_if = "is_false")]
    pub indexing: bool,
}

pub struct DriveSearch;

impl Op for DriveSearch {
    const SPEC: Spec = Spec {
        name: "drive.search",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Search the documents of Drive by their words",
        guidance: "Answer with the Markdown and HTML documents whose title or text holds every word of the query, best match first; a title match counts most. \
                   The query is plain words: quotes and operators are ordinary text, the last word matches as a prefix, and an empty query has no hits. \
                   Each hit has its project id, path, title, a plain-text snippet around the match and the character ranges of the snippet that matched. \
                   Other file types are not searched. Folders that start with a dot, node_modules and symlinks are left out, and so is a document over 2 MiB. \
                   Each machine keeps its own index and ranks its own hits: without project the search asks every machine and joins the answers, this daemon's hits first. --machine limits that to one machine. \
                   With project the call runs on that project's machine. \
                   limit counts hits per machine. indexing is true while the daemon still builds its first index after a start, and then hits can be missing.",
    };
    type In = DriveSearchIn;
    type Out = DriveSearchOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DriveResolveIn {
    /// The id from drive.projects of the source project. When omitted, use the session's project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub project: Option<String>,
    /// The source session or chat when no project was named. The call runs on its machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// The path of that document inside the project, the base of relative links. Without it they start at the project folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub from: Option<String>,
    /// Wikilink targets as written, for example `ui-audit`, `design-docs/ui-audit` or `x.md`.
    #[serde(default)]
    #[arg(long = "name")]
    pub names: Vec<String>,
    /// Relative link targets as written, for example `../research/x.md` or `b.md#section`.
    #[serde(default)]
    #[arg(long = "path")]
    pub paths: Vec<String>,
}

impl Validate for DriveResolveIn {}

/// Where one link points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DriveTarget {
    /// The link as given.
    pub link: String,
    /// `<machine>/drive/<project>` of the target, null when the link points at nothing.
    pub project: Option<String>,
    /// Relative to that project, with `/` separators. Null when the link points at nothing.
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DriveResolveOut {
    /// One entry per name, in the order given.
    pub names: Vec<DriveTarget>,
    /// One entry per path, in the order given.
    pub paths: Vec<DriveTarget>,
}

pub struct DriveResolve;

impl Op for DriveResolve {
    const SPEC: Spec = Spec {
        name: "drive.resolve",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Find the documents that wikilinks and relative links of a Drive document point at",
        guidance: "Answer, for each link, the project id and path of its target, or null for both when nothing matches. An explicit project wins over the source session, and the call runs on the machine that owns the source project. \
                   A name is a wikilink target: `x` matches a Markdown or HTML document whose file name without its extension is x, `folder/x` one whose path ends in that folder and name, \
                   and `x.md` that file exactly. A #fragment is ignored. Exact case wins over a match that ignores case. The project of the document is searched first, then the other projects of the machine. \
                   In a project the shortest path wins, then the first in alphabetical order. \
                   A path is a relative link as written in the document: it is read from the folder of `from`, and may name any file of the same project. A query and a #fragment are ignored and %20 style escapes are decoded. \
                   A link with a scheme, an absolute path, a bare fragment, or a path that leaves the project has no target. \
                   Folders that start with a dot, node_modules and symlinks are left out.",
    };
    type In = DriveResolveIn;
    type Out = DriveResolveOut;
}
