//! One machine's Drive root: a folder laid out as Hive's vault.
//!
//! The root holds `shared`, `workspaces/<name>` and `<owner>/<repo>` folders. Everything here is
//! plain filesystem work with no index, so a document an agent just wrote is visible at once.
//! A path from a caller can never leave the root: it is relative, has no `..`, and no folder or
//! file on the way is a symlink.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// Largest document `read` returns, in bytes.
pub const MAX_READ_BYTES: u64 = 2 * 1024 * 1024;

/// Largest file `file` returns. Base64 of it plus the reply envelope stays under `ktrlr_proto::MAX_LINE`.
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// The extensions of `EntryKind::Image`, lowercase: the formats the reader decodes.
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];

/// How much of a file a listing reads to find its title.
const TITLE_PEEK_BYTES: u64 = 64 * 1024;

pub const SHARED: &str = "shared";
pub const PERSONAL: &str = "personal";
const WORKSPACES: &str = "workspaces";

/// A project that is one folder at the root (`shared`, `personal`), not `<owner>/<repo>` or `workspaces/<name>`.
fn single(segment: &str) -> bool {
    segment == SHARED || segment == PERSONAL
}

#[derive(Debug, thiserror::Error)]
pub enum DriveError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    /// Something already in the way that the call will not replace.
    #[error("{0}")]
    Conflict(String),
    #[error("{path} is {size} bytes; the limit is {limit}")]
    TooLarge { path: String, size: u64, limit: u64 },
    #[error("{path}: {source}")]
    Io { path: String, source: std::io::Error },
    #[error("drive index: {0}")]
    Index(#[from] rusqlite::Error),
}

fn io_error(path: &Path, source: std::io::Error) -> DriveError {
    if source.kind() == std::io::ErrorKind::NotFound {
        return DriveError::NotFound(format!("{} does not exist", path.display()));
    }
    DriveError::Io { path: path.display().to_string(), source }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    Repo,
    Shared,
    Workspace,
    Personal,
}

impl ProjectKind {
    /// The kind of the project at `project` under a Drive root, by the same folder rules [`Root::projects`] uses, so
    /// a caller that only has a project's id knows its kind without reading the machine that holds it.
    pub fn of(project: &str) -> ProjectKind {
        match project.split('/').next() {
            Some(SHARED) => ProjectKind::Shared,
            Some(PERSONAL) => ProjectKind::Personal,
            Some(WORKSPACES) => ProjectKind::Workspace,
            _ => ProjectKind::Repo,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Dir,
    Markdown,
    Html,
    /// A picture the reader shows and takes region comments on: `IMAGE_EXTENSIONS`.
    Image,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// The folder relative to the root: `shared`, `workspaces/<name>` or `<owner>/<repo>`.
    pub path: String,
    pub kind: ProjectKind,
    /// `owner/repo` for a repo, the folder name for a workspace.
    pub name: String,
    /// Markdown and HTML files, at any depth.
    pub documents: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Relative to the project, with `/` separators.
    pub path: String,
    pub kind: EntryKind,
    pub title: Option<String>,
    /// RFC 3339, UTC.
    pub modified: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub kind: EntryKind,
    pub title: Option<String>,
    /// The front matter of a Markdown file, when it has a valid one.
    pub front_matter: Option<serde_json::Value>,
    /// The text after the front matter, or all of it when there is none.
    pub body: String,
    /// How many lines of the file come before `body`: the front matter's. A line of the body is this many more in the file.
    pub body_offset: u32,
    pub modified: String,
    /// An image's width and height in its own pixels; None for any other kind, or an image whose header does not read.
    pub pixels: Option<(u32, u32)>,
}

/// One file as bytes, for a web view's images, styles and scripts.
#[derive(Debug, Clone, PartialEq)]
pub struct File {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub modified: String,
}

pub struct Root {
    path: PathBuf,
}

impl Root {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Root { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Every project folder. A root that does not exist yet has none.
    pub fn projects(&self) -> Result<Vec<Project>, DriveError> {
        self.projects_counted(|_| None)
    }

    /// `projects`, taking a project's document count from `count` when it knows it. A project that `count` answers None for is
    /// walked, so a caller with a scan that does not hold every folder still gets the same answer.
    pub fn projects_counted(&self, count: impl Fn(&str) -> Option<u32>) -> Result<Vec<Project>, DriveError> {
        self.project_folders()?
            .into_iter()
            .map(|(path, kind, name)| match count(&path) {
                Some(documents) => Ok(Project { path, kind, name, documents }),
                None => self.project(path, kind, name),
            })
            .collect()
    }

    /// Every project folder as (path, kind, name), in `projects` order, without counting their documents: the count walks
    /// every folder of the project, which a caller that needs only the paths does not pay for.
    fn project_folders(&self) -> Result<Vec<(String, ProjectKind, String)>, DriveError> {
        let mut folders = Vec::new();
        for owner in visible_dirs(&self.path)? {
            match owner.as_str() {
                SHARED => folders.push((SHARED.into(), ProjectKind::Shared, SHARED.into())),
                PERSONAL => folders.push((PERSONAL.into(), ProjectKind::Personal, PERSONAL.into())),
                WORKSPACES => {
                    for name in visible_dirs(&self.path.join(WORKSPACES))? {
                        folders.push((format!("{WORKSPACES}/{name}"), ProjectKind::Workspace, name));
                    }
                }
                _ => {
                    for repo in visible_dirs(&self.path.join(&owner))? {
                        let path = format!("{owner}/{repo}");
                        folders.push((path.clone(), ProjectKind::Repo, path));
                    }
                }
            }
        }
        folders.sort_by(|a, b| (a.1 as u8, &a.0).cmp(&(b.1 as u8, &b.0)));
        Ok(folders)
    }

    pub(crate) fn project_paths(&self) -> Result<Vec<String>, DriveError> {
        Ok(self.project_folders()?.into_iter().map(|(path, _, _)| path).collect())
    }

    /// Makes each project folder that is missing and returns the ids it made. `shared` and
    /// `workspaces/<name>` are the projects that belong to a machine rather than to a repo, so
    /// they must exist before anyone writes to them. Every id is checked before any folder is
    /// made, and nothing is ever removed or changed.
    pub fn ensure_projects(&self, projects: &[String]) -> Result<Vec<String>, DriveError> {
        for project in projects {
            project_segments(project)?;
        }
        let mut created = Vec::new();
        for project in projects {
            let full = self.path.join(project);
            match fs::symlink_metadata(&full) {
                Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => continue,
                Ok(_) => return Err(DriveError::Invalid(format!("{project} exists and is not a folder"))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(io_error(&full, e)),
            }
            fs::create_dir_all(&full).map_err(|e| io_error(&full, e))?;
            created.push(project.clone());
        }
        Ok(created)
    }

    /// Renames the project folder `from` to `to`, with everything in it, for a workspace whose key changed. Returns false when `from`
    /// has no folder: nothing to move. An empty folder at `to` is replaced, because `ensure_projects` may have made it for the new key
    /// first; any other `to` is refused, so two projects' documents never merge.
    pub fn rename_project(&self, from: &str, to: &str) -> Result<bool, DriveError> {
        project_segments(from)?;
        project_segments(to)?;
        if from == to {
            return Ok(false);
        }
        let (from_full, to_full) = (self.path.join(from), self.path.join(to));
        match fs::symlink_metadata(&from_full) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            Ok(_) => return Err(DriveError::Invalid(format!("{from} is not a folder"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match file_in_the_way(&from_full) {
                Some(file) => return Err(io_error(&file, std::io::Error::from(std::io::ErrorKind::NotADirectory))),
                None => return Ok(false),
            },
            Err(e) => return Err(io_error(&from_full, e)),
        }
        match fs::symlink_metadata(&to_full) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
                // remove_dir fails on a folder with anything in it, hidden files included, so only an empty one goes.
                fs::remove_dir(&to_full).map_err(|_| DriveError::Invalid(format!("{to} already has documents; pick another name")))?;
            }
            Ok(_) => return Err(DriveError::Invalid(format!("{to} exists and is not a folder"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(&to_full, e)),
        }
        if let Some(parent) = to_full.parent() {
            fs::create_dir_all(parent).map_err(|e| io_error(parent, e))?;
        }
        fs::rename(&from_full, &to_full).map_err(|e| io_error(&from_full, e))?;
        Ok(true)
    }

    fn project(&self, path: String, kind: ProjectKind, name: String) -> Result<Project, DriveError> {
        let mut documents = 0u32;
        walk(&self.path.join(&path), "", &mut |entry| {
            if matches!(entry.kind, EntryKind::Markdown | EntryKind::Html) {
                documents = documents.saturating_add(1);
            }
        })?;
        Ok(Project { path, kind, name, documents })
    }

    /// Every folder and file of a project, folders first, then by path.
    pub fn list(&self, project: &str) -> Result<Vec<Entry>, DriveError> {
        let dir = self.resolve(project, "")?;
        let mut entries = Vec::new();
        walk(&dir, "", &mut |walked| {
            let title = match walked.kind {
                EntryKind::Markdown | EntryKind::Html => peek_title(&walked.full, walked.kind),
                _ => None,
            };
            entries.push(Entry { path: walked.rel.clone(), kind: walked.kind, title, modified: walked.modified.clone(), size: walked.size });
        })?;
        entries.sort_by(|a, b| ((a.kind != EntryKind::Dir), &a.path).cmp(&((b.kind != EntryKind::Dir), &b.path)));
        Ok(entries)
    }

    pub fn read(&self, project: &str, path: &str) -> Result<Document, DriveError> {
        if path.is_empty() {
            return Err(DriveError::Invalid("path is empty".into()));
        }
        let full = self.resolve(project, path)?;
        let meta = fs::symlink_metadata(&full).map_err(|e| io_error(&full, e))?;
        if meta.is_dir() {
            return Err(DriveError::Invalid(format!("{path} is a folder")));
        }
        document(&full, path, &meta)
    }

    /// Up to `length` bytes of the text at `project/path` from byte `offset`, under the same path rules as `read`, for a file of
    /// any size. The page is raw text: a Markdown file's front matter is not split off.
    pub fn read_range(&self, project: &str, path: &str, offset: u64, length: u64) -> Result<Page, DriveError> {
        if path.is_empty() {
            return Err(DriveError::Invalid("path is empty".into()));
        }
        let full = self.resolve(project, path)?;
        let meta = fs::symlink_metadata(&full).map_err(|e| io_error(&full, e))?;
        if meta.is_dir() {
            return Err(DriveError::Invalid(format!("{path} is a folder")));
        }
        page(&full, path, &meta, offset, length)
    }

    /// The bytes of the file at `project/path`, under the same path rules as `read`.
    pub fn file(&self, project: &str, path: &str) -> Result<File, DriveError> {
        if path.is_empty() {
            return Err(DriveError::Invalid("path is empty".into()));
        }
        let full = self.resolve(project, path)?;
        let meta = fs::symlink_metadata(&full).map_err(|e| io_error(&full, e))?;
        if meta.is_dir() {
            return Err(DriveError::Invalid(format!("{path} is a folder")));
        }
        if meta.len() > MAX_FILE_BYTES {
            return Err(DriveError::TooLarge { path: path.into(), size: meta.len(), limit: MAX_FILE_BYTES });
        }
        let bytes = fs::read(&full).map_err(|e| io_error(&full, e))?;
        Ok(File { bytes, mime: mime_of(&full), modified: modified_of(&meta) })
    }

    /// The absolute path of the file at `project/path`, its metadata and its modified time (RFC 3339), under the path
    /// rules of `read`, for a reader that opens the file itself.
    pub fn file_at(&self, project: &str, path: &str) -> Result<(PathBuf, fs::Metadata, String), DriveError> {
        if path.is_empty() {
            return Err(DriveError::Invalid("path is empty".into()));
        }
        let full = self.resolve(project, path)?;
        let meta = self.checked_metadata(&full)?;
        if meta.is_dir() {
            return Err(DriveError::Invalid(format!("{path} is a folder")));
        }
        let modified = modified_of(&meta);
        Ok((full, meta, modified))
    }

    /// What is at `project/path`, the project folder when `path` is empty, under the path rules of `read`.
    pub fn stat(&self, project: &str, path: &str) -> Result<EntryKind, DriveError> {
        let full = self.resolve(project, path)?;
        Ok(if self.checked_metadata(&full)?.is_dir() { EntryKind::Dir } else { kind_of(&full) })
    }

    /// The folder or file at `project/path` under the root, once every segment is checked.
    fn resolve(&self, project: &str, path: &str) -> Result<PathBuf, DriveError> {
        let (existing, missing) = self.resolve_parent(project, path)?;
        match missing.first() {
            Some(segment) => Err(DriveError::NotFound(format!("{} does not exist", existing.join(segment).display()))),
            None => Ok(existing),
        }
    }

    /// Walks `project/path` as far as it exists and returns that part with the segments after it.
    /// The project folder must exist. A missing segment, or a file where a folder should be, ends
    /// the walk instead of failing, so a write can tell what it still has to make. The text and
    /// symlink checks are those of `resolve`, so a path never leaves the root or passes a link.
    fn resolve_parent<'a>(&self, project: &str, path: &'a str) -> Result<(PathBuf, Vec<&'a str>), DriveError> {
        let project_segments = project_segments(project)?;
        let rest = if path.is_empty() { Vec::new() } else { segments(path)? };
        let mut full = self.path.clone();
        let mut is_dir = true;
        for segment in project_segments {
            full.push(segment);
            is_dir = self.checked_metadata(&full)?.is_dir();
        }
        for (index, segment) in rest.iter().enumerate() {
            if !is_dir {
                return Ok((full, rest[index..].to_vec()));
            }
            full.push(segment);
            match self.checked_metadata(&full) {
                Ok(meta) => is_dir = meta.is_dir(),
                Err(DriveError::NotFound(_)) => {
                    full.pop();
                    return Ok((full, rest[index..].to_vec()));
                }
                Err(e) => return Err(e),
            }
        }
        Ok((full, Vec::new()))
    }

    fn checked_metadata(&self, full: &Path) -> Result<fs::Metadata, DriveError> {
        let meta = fs::symlink_metadata(full).map_err(|e| io_error(full, e))?;
        if meta.file_type().is_symlink() {
            return Err(DriveError::Invalid(format!("{} is a symlink", full.strip_prefix(&self.path).unwrap_or(full).display())));
        }
        Ok(meta)
    }
}

/// The file at `full`, an absolute path on this machine outside Drive, read as `Root::read` reads a document.
/// Symlinks are followed: the path is the caller's own, not one under the Drive root.
pub fn read_file(full: &Path) -> Result<Document, DriveError> {
    if !full.is_absolute() {
        return Err(DriveError::Invalid(format!("{} is not an absolute path", full.display())));
    }
    let meta = fs::metadata(full).map_err(|e| io_error(full, e))?;
    if meta.is_dir() {
        return Err(DriveError::Invalid(format!("{} is a folder", full.display())));
    }
    document(full, &full.display().to_string(), &meta)
}

/// The bytes of the file at `full`, an absolute path on this machine outside Drive, under the limit of `Root::file`.
/// Symlinks are followed, as in `read_file`.
pub fn file_bytes(full: &Path) -> Result<File, DriveError> {
    if !full.is_absolute() {
        return Err(DriveError::Invalid(format!("{} is not an absolute path", full.display())));
    }
    let meta = fs::metadata(full).map_err(|e| io_error(full, e))?;
    if meta.is_dir() {
        return Err(DriveError::Invalid(format!("{} is a folder", full.display())));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(DriveError::TooLarge { path: full.display().to_string(), size: meta.len(), limit: MAX_FILE_BYTES });
    }
    let bytes = fs::read(full).map_err(|e| io_error(full, e))?;
    Ok(File { bytes, mime: mime_of(full), modified: modified_of(&meta) })
}

/// One stretch of a text file, from `Root::read_range`.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub kind: EntryKind,
    pub text: String,
    /// The byte the text starts at: the asked offset, moved forward to the next character when it fell inside one, and no
    /// further than the end of the file.
    pub offset: u64,
    /// Where the next page starts; None when this page reaches the end of the file.
    pub next_offset: Option<u64>,
    /// The whole file's size in bytes.
    pub size: u64,
    pub modified: String,
}

/// The longest UTF-8 character, in bytes. A page reads twice this past its window: a start inside a character skips up to three
/// bytes of it, and what is left must still hold the whole character the window ends in.
const MAX_CHAR_BYTES: u64 = 4;

/// A page ends after the last newline in its window, so the next one starts on a line, unless the window holds none. Then it
/// ends on a character boundary, and always moves forward by at least one character.
fn page(full: &Path, shown: &str, meta: &fs::Metadata, offset: u64, length: u64) -> Result<Page, DriveError> {
    use std::io::{Seek, SeekFrom};
    if length == 0 {
        return Err(DriveError::Invalid("length is 0; give at least 1 byte".into()));
    }
    let length = length.min(MAX_READ_BYTES);
    let size = meta.len();
    let kind = kind_of(full);
    if kind == EntryKind::Image {
        return Err(DriveError::Invalid(format!("{shown} is an image, which has no text to page through; drive.file gives its bytes")));
    }
    let modified = modified_of(meta);
    let mut file = fs::File::open(full).map_err(|e| io_error(full, e))?;
    // A start inside a character moves forward to the next one.
    let lead = offset.min(size);
    file.seek(SeekFrom::Start(lead)).map_err(|e| io_error(full, e))?;
    let mut bytes = Vec::new();
    file.take(length + 2 * MAX_CHAR_BYTES).read_to_end(&mut bytes).map_err(|e| io_error(full, e))?;
    let skip = bytes.iter().take(MAX_CHAR_BYTES as usize).take_while(|b| is_continuation(**b)).count();
    let start = lead + skip as u64;
    let window = &bytes[skip..];
    let at_end = start + window.len() as u64 >= size && window.len() as u64 <= length;
    let cut = if at_end {
        window.len()
    } else {
        let wanted = (length as usize).min(window.len());
        match window[..wanted].iter().rposition(|b| *b == b'\n') {
            Some(newline) => newline + 1,
            None => char_end(window, wanted),
        }
    };
    let text = String::from_utf8(window[..cut].to_vec()).map_err(|_| DriveError::Invalid(format!("{shown} is not UTF-8 text")))?;
    let end = start + cut as u64;
    Ok(Page { kind, text, offset: start, next_offset: (end < size).then_some(end), size, modified })
}

fn is_continuation(byte: u8) -> bool {
    byte & 0b1100_0000 == 0b1000_0000
}

/// The end of the character that the byte at `wanted - 1` belongs to: back to a boundary at or before `wanted`, or forward past
/// one whole character when that would leave nothing.
fn char_end(window: &[u8], wanted: usize) -> usize {
    let mut end = wanted;
    while end > 0 && end < window.len() && is_continuation(window[end]) {
        end -= 1;
    }
    if end > 0 {
        return end;
    }
    let mut end = 1.min(window.len());
    while end < window.len() && is_continuation(window[end]) {
        end += 1;
    }
    end
}

/// `shown` names the file in errors: the path as the caller gave it.
fn document(full: &Path, shown: &str, meta: &fs::Metadata) -> Result<Document, DriveError> {
    let kind = kind_of(full);
    // An image has no text: its reader asks for the bytes (`file`), which have a larger limit.
    if kind == EntryKind::Image {
        let pixels = picture::size(full).ok();
        return Ok(Document { kind, title: None, front_matter: None, body: String::new(), body_offset: 0, modified: modified_of(meta), pixels });
    }
    if meta.len() > MAX_READ_BYTES {
        return Err(DriveError::TooLarge { path: shown.into(), size: meta.len(), limit: MAX_READ_BYTES });
    }
    let bytes = fs::read(full).map_err(|e| io_error(full, e))?;
    let text = String::from_utf8(bytes).map_err(|_| DriveError::Invalid(format!("{shown} is not UTF-8 text")))?;
    let (front_matter, body) = if kind == EntryKind::Markdown { split_front_matter(&text) } else { (None, text.as_str()) };
    let title = match kind {
        EntryKind::Markdown => title_of(front_matter.as_ref(), body, full),
        EntryKind::Html => Some(html_title(&text).unwrap_or_else(|| file_stem(full))),
        _ => None,
    };
    let body_offset = text[..text.len() - body.len()].matches('\n').count() as u32;
    Ok(Document { kind, title, front_matter, body: body.to_owned(), body_offset, modified: modified_of(meta), pixels: None })
}

/// Where a changed path, relative to the root, belongs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Located {
    /// Inside a project folder: the project and the path in it, None for the project folder itself.
    Project { project: String, path: Option<String> },
    /// The root, an owner folder or `workspaces`: the project list can change.
    Projects,
    /// Under a hidden or skipped folder, which Drive never shows.
    Ignored,
}

/// Places a path relative to the root as `projects`, `list` and `read` lay the root out.
pub fn locate(relative: &Path) -> Located {
    let mut parts = Vec::new();
    for part in relative.components() {
        match part {
            std::path::Component::Normal(name) => match name.to_str() {
                Some(name) if !is_skipped(name) => parts.push(name),
                _ => return Located::Ignored,
            },
            std::path::Component::CurDir => {}
            _ => return Located::Ignored,
        }
    }
    let depth = if parts.first().is_some_and(|first| single(first)) { 1 } else { 2 };
    if parts.len() < depth {
        return Located::Projects;
    }
    let (project, rest) = parts.split_at(depth);
    Located::Project { project: project.join("/"), path: (!rest.is_empty()).then(|| rest.join("/")) }
}

/// The MIME type a browser needs for a file, from its extension. Text types name UTF-8 so a page
/// without a charset still decodes the way its author wrote it.
pub fn mime_of(path: &Path) -> &'static str {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "txt" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// `<project>/<path>` (`hay-kot/ktrlr/plans/a.md`, `shared/notes.md`) as its project and the path under it. The path is empty
/// for the project folder itself. None when it does not start with a project: `shared`, `personal`, `workspaces/<name>` or `<owner>/<repo>`.
pub fn split_project(full: &str) -> Option<(&str, &str)> {
    let full = full.trim_end_matches('/');
    let take = if single(full.split('/').next().unwrap_or_default()) { 1 } else { 2 };
    let end = full.match_indices('/').nth(take - 1).map_or(full.len(), |(at, _)| at);
    let (project, rest) = full.split_at(end);
    is_project(&project.split('/').collect::<Vec<_>>()).then(|| (project, rest.trim_start_matches('/')))
}

fn project_segments(project: &str) -> Result<Vec<&str>, DriveError> {
    let parts = segments(project)?;
    if !is_project(&parts) {
        return Err(DriveError::Invalid(format!("{project:?} is not a project: use shared, personal, workspaces/<name> or <owner>/<repo>")));
    }
    Ok(parts)
}

fn is_project(segments: &[&str]) -> bool {
    match segments {
        [one] => single(one),
        [WORKSPACES, _] => true,
        [owner, _] => !single(owner) && *owner != WORKSPACES,
        _ => false,
    }
}

/// Splits a caller's relative path into segments. The checks run on the text, before any
/// filesystem call, so `..` never reaches the disk.
fn segments(path: &str) -> Result<Vec<&str>, DriveError> {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') || path.contains('\0') {
        return Err(DriveError::Invalid(format!("{path:?} must be a relative path")));
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.iter().any(|p| p.is_empty() || *p == "." || *p == ".." || is_skipped(p)) {
        return Err(DriveError::Invalid(format!("{path:?} has an empty, dot or hidden segment")));
    }
    Ok(parts)
}

/// A folder or file name Drive skips: dot names and `node_modules`. The vault holds virtual environments and dependency folders that
/// can be gigabytes.
pub fn is_skipped(name: &str) -> bool {
    name.starts_with('.') || name == "node_modules"
}

fn visible_dirs(dir: &Path) -> Result<Vec<String>, DriveError> {
    let read = match fs::read_dir(dir) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_error(dir, e)),
    };
    let mut names = Vec::new();
    for entry in read {
        let entry = entry.map_err(|e| io_error(dir, e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        if is_dir && !is_skipped(&name) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

struct Walked {
    full: PathBuf,
    rel: String,
    kind: EntryKind,
    modified: String,
    size: u64,
}

/// Visits every folder and file under `dir`. Symlinks are skipped, so a link can neither
/// escape the root nor loop.
fn walk(dir: &Path, rel: &str, visit: &mut impl FnMut(&Walked)) -> Result<(), DriveError> {
    let mut children: Vec<_> = fs::read_dir(dir).map_err(|e| io_error(dir, e))?.collect::<Result<_, _>>().map_err(|e| io_error(dir, e))?;
    children.sort_by_key(|c| c.file_name());
    for child in children {
        let name = child.file_name().to_string_lossy().into_owned();
        if is_skipped(&name) {
            continue;
        }
        let Ok(meta) = child.metadata() else { continue };
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            continue;
        }
        let full = child.path();
        let child_rel = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        let kind = if file_type.is_dir() { EntryKind::Dir } else { kind_of(&full) };
        visit(&Walked { full: full.clone(), rel: child_rel.clone(), kind, modified: modified_of(&meta), size: if file_type.is_dir() { 0 } else { meta.len() } });
        if file_type.is_dir() {
            match walk(&full, &child_rel, visit) {
                // It went since its parent was read. Not found is for a project with no folder.
                Err(DriveError::NotFound(_)) => {}
                walked => walked?,
            }
        }
    }
    Ok(())
}

/// What a file is, by its extension.
pub fn kind_of(path: &Path) -> EntryKind {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("md") => EntryKind::Markdown,
        Some("html") => EntryKind::Html,
        Some(e) if IMAGE_EXTENSIONS.contains(&e) => EntryKind::Image,
        _ => EntryKind::Other,
    }
}

fn modified_of(meta: &fs::Metadata) -> String {
    let time = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    OffsetDateTime::from(time).format(&Rfc3339).unwrap_or_default()
}

fn file_stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn peek_title(path: &Path, kind: EntryKind) -> Option<String> {
    let mut head = Vec::new();
    fs::File::open(path).ok()?.take(TITLE_PEEK_BYTES).read_to_end(&mut head).ok()?;
    title_in(&String::from_utf8_lossy(&head), kind, path)
}

fn title_in(text: &str, kind: EntryKind, path: &Path) -> Option<String> {
    match kind {
        EntryKind::Markdown => {
            let (front_matter, body) = split_front_matter(text);
            title_of(front_matter.as_ref(), body, path)
        }
        _ => Some(html_title(text).unwrap_or_else(|| file_stem(path))),
    }
}

fn title_of(front_matter: Option<&serde_json::Value>, body: &str, path: &Path) -> Option<String> {
    let from_front_matter = front_matter.and_then(|v| v.get("title")).and_then(|t| t.as_str()).map(str::trim).filter(|t| !t.is_empty());
    let title = from_front_matter.map(str::to_owned).or_else(|| first_heading(body)).unwrap_or_else(|| file_stem(path));
    Some(title)
}

/// The first `# ` heading outside a fenced code block.
fn first_heading(body: &str) -> Option<String> {
    let mut fenced = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
        } else if !fenced && let Some(heading) = line.strip_prefix("# ") {
            let heading = heading.trim();
            if !heading.is_empty() {
                return Some(heading.to_owned());
            }
        }
    }
    None
}

fn html_title(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let open = lower.find("<title")?;
    let start = open + lower[open..].find('>')? + 1;
    let end = start + lower[start..].find("</title>")?;
    let title = text[start..end].trim();
    (!title.is_empty()).then(|| title.to_owned())
}

/// The YAML block between a leading `---` line and the next `---` line, and the text after it.
/// A block that is not a YAML mapping, or never closes, is not front matter: the body is the whole text.
pub fn split_front_matter(text: &str) -> (Option<serde_json::Value>, &str) {
    let Some((yaml, body)) = front_matter_block(text) else { return (None, text) };
    if ktrlr_proto::yaml::check_size(yaml).is_err() {
        return (None, text);
    }
    match serde_yaml::from_str::<serde_json::Value>(yaml) {
        Ok(value @ serde_json::Value::Object(_)) => (Some(value), body),
        Ok(serde_json::Value::Null) => (Some(serde_json::Value::Object(Default::default())), body),
        _ => (None, text),
    }
}

/// The text between a leading `---` line and the next one, not parsed, and what follows it.
fn front_matter_block(text: &str) -> Option<(&str, &str)> {
    let start = text.find('\n')? + 1;
    if text[..start].trim_end() != "---" {
        return None;
    }
    let mut offset = start;
    for line in text[start..].split_inclusive('\n') {
        if line.trim_end() == "---" {
            return Some((&text[start..offset], &text[offset + line.len()..]));
        }
        offset += line.len();
    }
    None
}

/// The nearest existing ancestor of `path`, when that is a file. Unix reports a file in the middle of a path as an error
/// of its own, but Windows calls it not found, which would read as a project with nothing to move.
fn file_in_the_way(path: &Path) -> Option<PathBuf> {
    path.ancestors().skip(1).find(|a| fs::metadata(a).is_ok()).filter(|a| !a.is_dir()).map(Path::to_path_buf)
}

pub mod glossary;
mod index;
mod inside;
pub use inside::{read_head_in_folder, read_in_folder};
mod link;
pub mod picture;
mod resolve;
mod write;
pub use index::{Hit, Index, Synced};
pub use link::{LinkState, link_folder};
pub use resolve::{Found, ProjectFiles, Resolved, resolve_name, resolve_path};
pub use write::{Deleted, Moved};

#[cfg(test)]
mod index_tests;

#[cfg(test)]
mod tests;
