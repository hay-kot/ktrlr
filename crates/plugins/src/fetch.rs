//! Installs one plugin out of a collection that lives in a git repo or a local folder.
//!
//! A repo holds many plugins, each with its own release tags (`<plugin>-v<semver>`), so every read here names the plugin it is
//! after. Git work happens in a throwaway repo under `scratch`: a shallow, blob-less fetch of one ref, then a sparse checkout of the
//! one plugin folder. Nothing here clones a whole collection.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gitdiff::{Git, GitError};

use sha2::{Digest, Sha256};

use crate::index::{self, Entry, Parsed};
use crate::{INDEX_FILE, Index};

/// How long one git call may run. A source that is slow or does not answer fails with git's purpose named, instead of holding the
/// daemon's call open.
pub const GIT_LIMIT: Duration = Duration::from_secs(60);

/// How long a fetching op (install, update, trust, catalog, versions) may take on its machine: at most four network calls (the tag
/// list, a blob-less fetch, the plain fetch it falls back to, and the blobs a sparse checkout reads), plus the local work. The hub
/// waits this much more for the machine's answer.
pub const OP_LIMIT: Duration = Duration::from_secs(GIT_LIMIT.as_secs() * 4 + 30);

/// What the spec asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    Default,
    Version(String),
    Ref(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub plugin: String,
    pub source: String,
    pub want: Want,
}

/// Reads `plugin@source`, `plugin@source:<semver>` or `plugin@source#<ref>`. The source is not resolved here.
pub fn parse_spec(text: &str) -> Result<Spec, String> {
    let (plugin, rest) = text.split_once('@').ok_or_else(|| format!("{text:?} is not plugin@source: write for example graveyard@hay-kot"))?;
    if plugin.is_empty() {
        return Err(format!("{text:?} has no plugin name before the '@'"));
    }
    if !index::valid_name(plugin) {
        return Err(format!("{plugin:?} is not a plugin name: use lowercase letters, digits and single '-'"));
    }
    if rest.is_empty() {
        return Err(format!("{text:?} has no source after the '@'"));
    }
    let (source, git_ref) = match rest.rfind('#') {
        Some(at) => (&rest[..at], Some(&rest[at + 1..])),
        None => (rest, None),
    };
    let version = source.rfind(':').filter(|&at| index::valid_version(&source[at + 1..]));
    if let Some(git_ref) = git_ref {
        if git_ref.is_empty() {
            return Err(format!("{text:?} has an empty ref after the '#'"));
        }
        // git reads an argument that starts with '-' as an option (`--upload-pack=...` runs a program).
        if git_ref.starts_with('-') {
            return Err(format!("{text:?} has a ref that starts with '-'"));
        }
        if version.is_some() {
            return Err(format!("{text:?} asks for both a version and a ref: use one of :<version> or #<ref>"));
        }
    }
    let (source, want) = match (version, git_ref) {
        (_, Some(git_ref)) => (source, Want::Ref(git_ref.to_owned())),
        (Some(at), None) => (&source[..at], Want::Version(source[at + 1..].to_owned())),
        (None, None) => (source, Want::Default),
    };
    if source.is_empty() {
        return Err(format!("{text:?} has no source after the '@'"));
    }
    if source.starts_with('-') {
        return Err(format!("{text:?} has a source that starts with '-'"));
    }
    Ok(Spec { plugin: plugin.to_owned(), source: source.to_owned(), want })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    Git(String),
    Folder(PathBuf),
}

impl Location {
    /// The source as a person reads it: the URL, or the folder.
    pub fn describe(&self) -> String {
        match self {
            Location::Git(url) => url.clone(),
            Location::Folder(dir) => dir.display().to_string(),
        }
    }
}

/// Where a source is. The caller resolves bare names (`hay-kot`) first; one here is an error.
pub fn locate(source: &str, home: &Path) -> Result<Location, String> {
    const SCHEMES: [&str; 5] = ["https://", "http://", "ssh://", "git://", "file://"];
    if SCHEMES.iter().any(|scheme| source.starts_with(scheme)) || is_scp_like(source) {
        return Ok(Location::Git(source.to_owned()));
    }
    // Absolute on this machine (`C:\plugins` on Windows), where the daemon reads the folder.
    if source.starts_with('/') || Path::new(source).is_absolute() || source == "~" || source.starts_with("~/") {
        return Ok(Location::Folder(index::expand_home(source, home)));
    }
    let parts: Vec<&str> = source.split('/').collect();
    if parts.len() >= 3 && parts[0].contains('.') && parts.iter().all(|part| !part.is_empty()) {
        return Ok(Location::Git(format!("https://{source}")));
    }
    Err(format!("{source:?} is not a git URL or an absolute folder: write https://host/owner/repo, host.tld/owner/repo or /path/to/folder"))
}

fn is_scp_like(source: &str) -> bool {
    if source.contains("://") {
        return false;
    }
    match (source.find('@'), source.find(':')) {
        (Some(at), Some(colon)) => at > 0 && at < colon && colon + 1 < source.len() && !source[..colon].contains('/'),
        _ => false,
    }
}

/// The key trust is recorded under, so one repo reached by https, ssh or scp syntax is one source.
pub fn source_key(location: &Location) -> String {
    match location {
        Location::Folder(dir) => canonical(dir).display().to_string(),
        Location::Git(url) => {
            if let Some(path) = url.strip_prefix("file://") {
                return canonical(Path::new(path)).display().to_string();
            }
            let (host, path) = match url.split_once("://") {
                Some((_, rest)) => {
                    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
                    (authority.rsplit_once('@').map_or(authority, |(_, host)| host), path)
                }
                None => {
                    let rest = url.split_once('@').map_or(url.as_str(), |(_, rest)| rest);
                    match rest.split_once(':') {
                        Some((host, path)) => (host, path),
                        None => rest.split_once('/').unwrap_or((rest, "")),
                    }
                }
            };
            let path = path.trim_matches('/');
            let path = path.strip_suffix(".git").unwrap_or(path).trim_matches('/');
            if path.is_empty() { host.to_lowercase() } else { format!("{}/{path}", host.to_lowercase()) }
        }
    }
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn tag_name(plugin: &str, version: &str) -> String {
    format!("{plugin}-v{version}")
}

/// The versions with a `<plugin>-v<semver>` tag, oldest first.
pub fn versions(location: &Location, plugin: &str) -> Result<Vec<String>, String> {
    let lines = match location {
        Location::Git(url) => git(None, &["ls-remote", "--tags", url], &format!("list the tags of {url}"))?,
        Location::Folder(dir) => {
            if !is_work_tree(dir) {
                return Ok(Vec::new());
            }
            git(Some(dir), &["tag", "--list"], &format!("list the tags of {}", dir.display()))?
        }
    };
    let prefix = tag_name(plugin, "");
    let mut found: Vec<String> = lines
        .lines()
        .filter_map(|line| {
            let name = line.rsplit_once('\t').map_or(line, |(_, name)| name);
            if name.ends_with("^{}") {
                return None;
            }
            let tag = name.strip_prefix("refs/tags/").unwrap_or(name);
            tag.strip_prefix(&prefix).filter(|rest| index::valid_version(rest)).map(str::to_owned)
        })
        .collect();
    found.sort_by(|a, b| compare_versions(a, b));
    found.dedup();
    Ok(found)
}

/// The commit the source's default branch is at now, without fetching it: None for a folder, which is read as it is.
pub fn head_commit(location: &Location) -> Result<Option<String>, String> {
    let Location::Git(url) = location else { return Ok(None) };
    let out = git(None, &["ls-remote", url, "HEAD"], &format!("read the default branch of {url}"))?;
    Ok(out.split_whitespace().next().map(str::to_owned))
}

/// Whether version `a` comes after `b`, by semver precedence.
pub fn is_newer(a: &str, b: &str) -> bool {
    compare_versions(a, b) == std::cmp::Ordering::Greater
}

fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let split = |v: &str| -> ([u64; 3], Option<String>) {
        let v = v.split('+').next().unwrap_or(v);
        let (core, pre) = match v.split_once('-') {
            Some((core, pre)) => (core, Some(pre.to_owned())),
            None => (v, None),
        };
        let mut numbers = [0u64; 3];
        for (slot, part) in numbers.iter_mut().zip(core.split('.')) {
            *slot = part.parse().unwrap_or(0);
        }
        (numbers, pre)
    };
    let ((core_a, pre_a), (core_b, pre_b)) = (split(a), split(b));
    core_a
        .cmp(&core_b)
        .then_with(|| match (pre_a, pre_b) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(pre_a), Some(pre_b)) => {
                let (ids_a, ids_b): (Vec<&str>, Vec<&str>) = (pre_a.split('.').collect(), pre_b.split('.').collect());
                for (x, y) in ids_a.iter().zip(&ids_b) {
                    let order = match (x.parse::<u64>(), y.parse::<u64>()) {
                        (Ok(x), Ok(y)) => x.cmp(&y),
                        (Ok(_), Err(_)) => Ordering::Less,
                        (Err(_), Ok(_)) => Ordering::Greater,
                        (Err(_), Err(_)) => x.cmp(y),
                    };
                    if order != Ordering::Equal {
                        return order;
                    }
                }
                ids_a.len().cmp(&ids_b.len())
            }
        })
        .then_with(|| a.cmp(b))
}

/// A source's index as of a `Want`, with the commit it came from.
#[derive(Debug)]
pub struct IndexAt {
    pub index: Index,
    pub text: String,
    pub commit: Option<String>,
}

pub fn read_index(location: &Location, plugin: &str, want: &Want, scratch: &Path, home: &Path) -> Result<IndexAt, String> {
    match remote_url(location, want)? {
        Some(url) => with_checkout(&url, plugin, want, scratch, |tmp, commit| {
            let text = show_index(tmp, &url)?;
            let index = parse_index(&text, &url, home)?;
            Ok(IndexAt { index, text, commit: Some(commit.to_owned()) })
        }),
        None => {
            let Location::Folder(dir) = location else { unreachable!("a git location always has a url") };
            let (index, text) = read_folder_index(dir, home)?;
            Ok(IndexAt { index, text, commit: folder_commit(dir) })
        }
    }
}

/// One plugin's folder, fetched into `dest`.
#[derive(Debug)]
pub struct Fetched {
    pub commit: Option<String>,
    pub version: Option<String>,
    pub git_ref: Option<String>,
    /// The plugin's folder in the collection, with '/' separators.
    pub folder: String,
    pub digest: String,
    /// The source's collection name and the plugin's description, as the fetched index has them.
    pub collection: String,
    pub description: String,
    /// The entry's `title`, as the fetched index has it.
    pub title: Option<String>,
}

/// Fetches `spec_plugin` into `dest`, which must not exist. A failure leaves nothing at `dest`.
pub fn fetch(location: &Location, spec_plugin: &str, want: &Want, dest: &Path, scratch: &Path, home: &Path) -> Result<Fetched, String> {
    if dest.exists() {
        return Err(format!("{} already exists", dest.display()));
    }
    fs::create_dir_all(dest).map_err(|e| format!("cannot create {}: {e}", dest.display()))?;
    let result = fetch_into(location, spec_plugin, want, dest, scratch, home);
    if result.is_err() {
        let _ = fs::remove_dir_all(dest);
    }
    result
}

fn fetch_into(location: &Location, plugin: &str, want: &Want, dest: &Path, scratch: &Path, home: &Path) -> Result<Fetched, String> {
    let source = location.describe();
    let git_ref = match want {
        Want::Default => None,
        Want::Version(version) => Some(tag_name(plugin, version)),
        Want::Ref(r) => Some(r.clone()),
    };
    let (commit, (entry_folder, entry_version, description, title), collection) = match remote_url(location, want)? {
        Some(url) => with_checkout(&url, plugin, want, scratch, |tmp, commit| {
            let text = show_index(tmp, &url)?;
            let index = parse_index(&text, &url, home)?;
            let picked = pick(&index, plugin, &url, want, git_ref.as_deref())?;
            let folder = picked.0.clone();
            let spec = format!("/{}/", folder_text(&folder));
            git(Some(tmp), &["sparse-checkout", "set", "--no-cone", &spec], "limit the checkout to the plugin folder")?;
            git(Some(tmp), &["-c", "advice.detachedHead=false", "-c", "core.autocrlf=false", "checkout", "-q", "FETCH_HEAD"], "check out the plugin folder")?;
            let from = tmp.join(&folder);
            if !from.is_dir() {
                return Err(format!("{url} has no folder {} for {plugin} at {}", folder_text(&folder), short(commit)));
            }
            copy_tree(&from, dest).map_err(|e| format!("cannot copy {plugin} from {url}: {e}"))?;
            Ok((Some(commit.to_owned()), picked, index.name.clone()))
        })?,
        None => {
            let Location::Folder(dir) = location else { unreachable!("a git location always has a url") };
            let (index, _) = read_folder_index(dir, home)?;
            let picked = pick(&index, plugin, &source, want, None)?;
            let from = dir.join(&picked.0);
            if !from.is_dir() {
                return Err(format!("{source} has no folder {} for {plugin}", folder_text(&picked.0)));
            }
            copy_tree(&from, dest).map_err(|e| format!("cannot copy {plugin} from {source}: {e}"))?;
            (folder_commit(dir), picked, index.name.clone())
        }
    };
    let digest = tree_digest(dest).map_err(|e| format!("cannot read {} back: {e}", dest.display()))?;
    Ok(Fetched { commit, version: entry_version, git_ref, folder: folder_text(&entry_folder), digest, collection, description, title })
}

fn short(commit: &str) -> &str {
    &commit[..commit.len().min(10)]
}

fn folder_text(folder: &Path) -> String {
    folder.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

/// The entry's folder, version, description and title. An installed plugin must live inside its collection, so an outside `path:` is
/// refused.
fn pick(index: &Index, plugin: &str, source: &str, want: &Want, tag: Option<&str>) -> Result<(PathBuf, Option<String>, String, Option<String>), String> {
    let found = index.entries.iter().find_map(|parsed| match parsed {
        Parsed::Good(entry) if entry.name == plugin => Some(Ok(entry)),
        Parsed::Bad(bad) if bad.label == plugin => Some(Err(bad)),
        _ => None,
    });
    let entry: &Entry = match found {
        Some(Ok(entry)) => entry,
        Some(Err(bad)) => return Err(format!("{plugin} in {source} is broken: {}", bad.problem.message)),
        None => {
            let names: Vec<&str> = index
                .entries
                .iter()
                .map(|parsed| match parsed {
                    Parsed::Good(entry) => entry.name.as_str(),
                    Parsed::Bad(bad) => bad.label.as_str(),
                })
                .collect();
            return Err(format!("{source} has no plugin {plugin}; it lists: {}", if names.is_empty() { "nothing".to_owned() } else { names.join(", ") }));
        }
    };
    let folder = match &entry.location {
        index::Location::Folder(folder) => folder.clone(),
        index::Location::Path(_) => return Err(format!("an installed plugin must be a folder of its collection; {plugin} is an outside path")),
    };
    if let Want::Version(asked) = want
        && entry.version.as_deref() != Some(asked.as_str())
    {
        return Err(format!("tag {} has {plugin} at version {} in its index", tag.unwrap_or_default(), entry.version.as_deref().unwrap_or("(none)")));
    }
    Ok((folder, entry.version.clone(), entry.description.clone(), entry.title.clone()))
}

fn parse_index(text: &str, source: &str, home: &Path) -> Result<Index, String> {
    index::parse(text, home).map_err(|reason| format!("{INDEX_FILE} in {source}: {reason}"))
}

fn read_folder_index(dir: &Path, home: &Path) -> Result<(Index, String), String> {
    let file = dir.join(INDEX_FILE);
    let text = fs::read_to_string(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let index = parse_index(&text, &dir.display().to_string(), home)?;
    Ok((index, text))
}

fn folder_commit(dir: &Path) -> Option<String> {
    if !is_work_tree(dir) {
        return None;
    }
    git(Some(dir), &["rev-parse", "HEAD"], "read the commit").ok().map(|out| out.trim().to_owned()).filter(|c| !c.is_empty())
}

/// True only when `dir` is the top of a work tree: a plain folder inside some other repo is not a collection repo.
fn is_work_tree(dir: &Path) -> bool {
    git(Some(dir), &["rev-parse", "--show-toplevel"], "find the work tree").is_ok_and(|top| canonical(Path::new(top.trim())) == canonical(dir))
}

/// The url to fetch from, or `None` when the folder is read as it is.
fn remote_url(location: &Location, want: &Want) -> Result<Option<String>, String> {
    match (location, want) {
        (Location::Git(url), _) => Ok(Some(url.clone())),
        (Location::Folder(_), Want::Default) => Ok(None),
        (Location::Folder(dir), _) if is_work_tree(dir) => Ok(Some(dir.display().to_string())),
        (Location::Folder(dir), _) => Err(format!("{} is not a git repository, so it has no versions: install it without a version", dir.display())),
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Fetches the wanted ref into a fresh repo under `scratch` and hands `f` its path and the commit.
fn with_checkout<T>(url: &str, plugin: &str, want: &Want, scratch: &Path, f: impl FnOnce(&Path, &str) -> Result<T, String>) -> Result<T, String> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let tmp = scratch.join(format!("fetch-{}-{nanos}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&tmp).map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
    let guard = Scratch(tmp);
    let tmp = guard.0.as_path();
    git(Some(tmp), &["init", "-q"], "start a scratch repository")?;
    git(Some(tmp), &["remote", "add", "origin", url], "add the remote")?;
    let refspec = match want {
        Want::Default => "HEAD".to_owned(),
        Want::Version(version) => format!("refs/tags/{}", tag_name(plugin, version)),
        Want::Ref(r) => r.clone(),
    };
    let purpose = format!("fetch {refspec} from {url}");
    let filtered = ["fetch", "-q", "--depth", "1", "--filter=blob:none", "origin", &refspec];
    let plain = ["fetch", "-q", "--depth", "1", "origin", &refspec];
    if git(Some(tmp), &filtered, &purpose).is_err()
        && let Err(second) = git(Some(tmp), &plain, &purpose)
    {
        return Err(match want {
            Want::Version(version) if second.contains("couldn't find remote ref") => format!("no tag {} in {url}: ktrl plugin versions lists them", tag_name(plugin, version)),
            _ => second,
        });
    }
    let commit = git(Some(tmp), &["rev-parse", "FETCH_HEAD^{commit}"], "read the fetched commit")?.trim().to_owned();
    f(tmp, &commit)
}

fn show_index(tmp: &Path, source: &str) -> Result<String, String> {
    git(Some(tmp), &["show", &format!("FETCH_HEAD:{INDEX_FILE}")], &format!("read {INDEX_FILE} in {source}"))
        .map_err(|e| format!("{source} has no {INDEX_FILE}, so it is not a plugin collection ({e})"))
}

/// Runs git within `GIT_LIMIT` and returns stdout.
fn git(dir: Option<&Path>, args: &[&str], purpose: &str) -> Result<String, String> {
    git_within(dir, args, purpose, GIT_LIMIT)
}

fn git_within(dir: Option<&Path>, args: &[&str], purpose: &str, limit: Duration) -> Result<String, String> {
    let mut command = Git::new().env("GIT_ASKPASS", "").timeout(limit);
    if let Some(dir) = dir {
        command = command.dir(dir);
    }
    let output = command.run(args).map_err(|e| match e {
        GitError::Timeout => format!("git took more than {} s to {purpose}; the source is slow or does not answer", limit.as_secs_f32()),
        e => format!("cannot run git to {purpose}: {e}"),
    })?;
    if output.success {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<&str> = stderr.trim().lines().take(5).collect();
    Err(format!("git could not {purpose}: {}", lines.join("\n")))
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let target = to.join(&name);
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            copy_symlink(&entry.path(), &target)?;
        } else if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn copy_symlink(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(from)?, to)
}

#[cfg(not(unix))]
fn copy_symlink(from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, format!("{} is a symlink, which this platform cannot install", from.display())))
}

/// Relative path -> (type marker, bytes). A symlink holds its target text.
fn snapshot(dir: &Path) -> io::Result<BTreeMap<String, (u8, Vec<u8>)>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, (u8, Vec<u8>)>) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_name() == ".git" {
                continue;
            }
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(root, &path, out)?;
                continue;
            }
            let rel = path.strip_prefix(root).unwrap_or(&path).components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
            if kind.is_symlink() {
                out.insert(rel, (b'l', fs::read_link(&path)?.to_string_lossy().into_owned().into_bytes()));
            } else {
                out.insert(rel, (b'f', fs::read(&path)?));
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out)?;
    Ok(out)
}

/// A digest of every file under `dir`, as lowercase hex sha256, so a later run can tell a hand edit from an untouched install.
pub fn tree_digest(dir: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();
    for (path, (marker, content)) in snapshot(dir)? {
        hasher.update(path.as_bytes());
        hasher.update([0, marker]);
        hasher.update((content.len() as u64).to_le_bytes());
        hasher.update(&content);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// The relative paths whose content differs between two trees, sorted.
pub fn changed_files(a: &Path, b: &Path) -> io::Result<Vec<String>> {
    let (left, right) = (snapshot(a)?, snapshot(b)?);
    let mut changed: Vec<String> = left.iter().filter(|(path, value)| right.get(*path) != Some(value)).map(|(path, _)| path.clone()).collect();
    changed.extend(right.keys().filter(|path| !left.contains_key(*path)).cloned());
    changed.sort();
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as Std;

    fn home() -> PathBuf {
        PathBuf::from("/home/me")
    }

    #[cfg(unix)]
    #[test]
    fn a_source_that_does_not_answer_fails_at_the_limit_and_says_why() {
        let started = std::time::Instant::now();
        let silent = ["-c", "protocol.ext.allow=always", "ls-remote", "ext::sh -c sleep% 30"];
        let error = git_within(None, &silent, "list the tags of x", Duration::from_millis(300)).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
        assert_eq!(error, "git took more than 0.3 s to list the tags of x; the source is slow or does not answer");
        assert!(OP_LIMIT >= GIT_LIMIT * 4, "a fetching op runs up to four network calls");
    }

    #[test]
    fn parse_spec_forms() {
        let spec = |text: &str| parse_spec(text).unwrap();
        assert_eq!(spec("graveyard@hay-kot"), Spec { plugin: "graveyard".into(), source: "hay-kot".into(), want: Want::Default });
        assert_eq!(
            spec("graveyard@github.com/hay-kot/ktrlr-plugins:0.2.0"),
            Spec { plugin: "graveyard".into(), source: "github.com/hay-kot/ktrlr-plugins".into(), want: Want::Version("0.2.0".into()) }
        );
        assert_eq!(spec("graveyard@https://host/x.git#main"), Spec { plugin: "graveyard".into(), source: "https://host/x.git".into(), want: Want::Ref("main".into()) });
        assert_eq!(spec("graveyard@~/code/plugins").source, "~/code/plugins");
        let scp = spec("graveyard@git@github.com:o/r.git:1.0.0");
        assert_eq!((scp.source.as_str(), scp.want), ("git@github.com:o/r.git", Want::Version("1.0.0".into())));
        assert_eq!(spec("graveyard@https://host:8080/x").want, Want::Default);
        for bad in
            ["graveyard", "Bad_Name@x", "@x", "graveyard@", "graveyard@x#", "graveyard@x:1.0.0#main", "graveyard@#main", "graveyard@x#--upload-pack=touch /tmp/pwned", "graveyard@-oProxyCommand=x@h:p"]
        {
            assert!(parse_spec(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn locate_and_source_key() {
        let key = |source: &str| source_key(&locate(source, &home()).unwrap());
        for form in ["git@github.com:o/r.git", "https://github.com/o/r", "ssh://git@github.com/o/r.git", "github.com/o/r", "https://GitHub.com/o/r/", "https://user@github.com/o/r.git"] {
            assert_eq!(key(form), "github.com/o/r", "{form}");
        }
        assert_eq!(locate("github.com/o/r", &home()).unwrap(), Location::Git("https://github.com/o/r".into()));
        assert_eq!(locate("git@github.com:o/r.git", &home()).unwrap(), Location::Git("git@github.com:o/r.git".into()));
        assert_eq!(locate("~/code/plugins", &home()).unwrap(), Location::Folder("/home/me/code/plugins".into()));
        assert_eq!(locate("~", &home()).unwrap(), Location::Folder("/home/me".into()));
        assert_eq!(locate("/abs/dir", &home()).unwrap(), Location::Folder("/abs/dir".into()));
        assert_eq!(key("file:///no/such/repo"), "/no/such/repo");
        assert!(locate("hay-kot", &home()).is_err());
        assert!(locate("relative/dir", &home()).is_err());
    }

    /// t-lj6my60b: a Windows user could not give `C:\plugins` as a source. It is a folder only on Windows; elsewhere
    /// it stays an error, as any relative name is.
    #[test]
    fn a_windows_folder_source_is_a_folder_on_windows() {
        for source in [r"C:\plugins", "C:/plugins", r"\\server\share\plugins"] {
            let found = locate(source, &home());
            if cfg!(windows) {
                assert_eq!(found, Ok(Location::Folder(source.into())), "{source}");
            } else {
                assert!(found.is_err(), "{source}: {found:?}");
            }
        }
    }

    fn sh(dir: &Path, home: &Path, args: &[&str]) {
        let out = Std::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", home)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn index_text(version: &str, extra: &str) -> String {
        format!(
            "schema: 1\nname: fixture\nplugins:\n  - name: graveyard\n    folder: graveyard\n    description: Buries things\n    version: \"{version}\"\n  - name: other\n    folder: other\n    description: Another\n{extra}"
        )
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        repo: PathBuf,
        scratch: PathBuf,
        dest: PathBuf,
        home: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let (repo, scratch, home) = (dir.path().join("repo"), dir.path().join("scratch"), dir.path().join("home"));
        for d in [&repo, &scratch, &home, &repo.join("graveyard"), &repo.join("other")] {
            fs::create_dir_all(d).unwrap();
        }
        sh(&repo, &home, &["init", "-q", "-b", "main"]);
        fs::write(repo.join(INDEX_FILE), index_text("0.1.0", "")).unwrap();
        fs::write(repo.join("graveyard/plugin.yaml"), "old\n").unwrap();
        fs::write(repo.join("other/plugin.yaml"), "other\n").unwrap();
        sh(&repo, &home, &["add", "."]);
        sh(&repo, &home, &["commit", "-q", "-m", "one"]);
        sh(&repo, &home, &["tag", "graveyard-v0.1.0"]);
        fs::write(repo.join("graveyard/plugin.yaml"), "new\n").unwrap();
        fs::write(repo.join(INDEX_FILE), index_text("0.2.0", "")).unwrap();
        sh(&repo, &home, &["commit", "-q", "-am", "two"]);
        sh(&repo, &home, &["tag", "-a", "-m", "annotated", "graveyard-v0.2.0"]);
        sh(&repo, &home, &["tag", "other-v9.0.0"]);
        sh(&repo, &home, &["tag", "graveyard-vbad"]);
        let dest = dir.path().join("out").join("graveyard");
        Fixture { _dir: dir, repo, scratch, dest, home }
    }

    fn leftovers(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn git_source_fetches_one_plugin_at_a_tag() {
        let f = fixture();
        let loc = Location::Git(format!("file://{}", f.repo.display()));
        assert_eq!(versions(&loc, "graveyard").unwrap(), ["0.1.0", "0.2.0"]);
        assert_eq!(versions(&loc, "other").unwrap(), ["9.0.0"]);

        let old = fetch(&loc, "graveyard", &Want::Version("0.1.0".into()), &f.dest, &f.scratch, &f.home).unwrap();
        assert_eq!(fs::read_to_string(f.dest.join("plugin.yaml")).unwrap(), "old\n");
        assert_eq!((old.version.as_deref(), old.git_ref.as_deref(), old.folder.as_str()), (Some("0.1.0"), Some("graveyard-v0.1.0"), "graveyard"));
        assert!(old.commit.is_some());
        assert!(!f.dest.join("other").exists() && !f.dest.join(".git").exists());
        assert_eq!(old.digest, tree_digest(&f.dest).unwrap());
        assert_eq!(leftovers(&f.scratch), 0);

        let current = f.dest.with_file_name("current");
        let new = fetch(&loc, "graveyard", &Want::Default, &current, &f.scratch, &f.home).unwrap();
        assert_eq!((new.version.as_deref(), new.git_ref), (Some("0.2.0"), None));
        assert_eq!(fs::read_to_string(current.join("plugin.yaml")).unwrap(), "new\n");
        assert_ne!(old.digest, new.digest);

        let by_ref = f.dest.with_file_name("by-ref");
        let r = fetch(&loc, "graveyard", &Want::Ref("graveyard-v0.1.0".into()), &by_ref, &f.scratch, &f.home).unwrap();
        assert_eq!(r.version.as_deref(), Some("0.1.0"));

        let at = read_index(&loc, "graveyard", &Want::Version("0.1.0".into()), &f.scratch, &f.home).unwrap();
        assert!(at.text.contains("0.1.0") && at.commit.is_some() && at.index.name == "fixture");
        assert_eq!(leftovers(&f.scratch), 0);
    }

    #[test]
    fn git_source_failures_leave_nothing() {
        let f = fixture();
        let loc = Location::Git(format!("file://{}", f.repo.display()));

        let e = fetch(&loc, "graveyard", &Want::Version("0.3.0".into()), &f.dest, &f.scratch, &f.home).unwrap_err();
        assert!(e.contains("graveyard-v0.3.0"), "{e}");
        let e = fetch(&loc, "missing", &Want::Default, &f.dest, &f.scratch, &f.home).unwrap_err();
        assert!(e.contains("graveyard") && e.contains("other"), "{e}");
        assert!(!f.dest.exists());
        assert_eq!(leftovers(&f.scratch), 0);

        sh(&f.repo, &f.home, &["checkout", "-q", "-b", "outside"]);
        fs::write(f.repo.join(INDEX_FILE), index_text("0.2.0", &format!("  - name: away\n    path: '{}'\n    description: Away\n", f.home.display()))).unwrap();
        sh(&f.repo, &f.home, &["commit", "-q", "-am", "path"]);
        let e = fetch(&loc, "away", &Want::Ref("outside".into()), &f.dest, &f.scratch, &f.home).unwrap_err();
        assert!(e.contains("outside path"), "{e}");
        assert!(!f.dest.exists());
        assert_eq!(leftovers(&f.scratch), 0);
    }

    #[test]
    fn version_must_match_the_tags_index() {
        let f = fixture();
        sh(&f.repo, &f.home, &["tag", "graveyard-v0.5.0", "main~1"]);
        let loc = Location::Git(format!("file://{}", f.repo.display()));
        let e = fetch(&loc, "graveyard", &Want::Version("0.5.0".into()), &f.dest, &f.scratch, &f.home).unwrap_err();
        assert!(e.contains("tag graveyard-v0.5.0 has graveyard at version 0.1.0"), "{e}");
        assert!(!f.dest.exists());
    }

    #[test]
    fn folder_source() {
        let f = fixture();
        let loc = Location::Folder(f.repo.clone());
        fs::write(f.repo.join("graveyard/plugin.yaml"), "dirty\n").unwrap();
        let got = fetch(&loc, "graveyard", &Want::Default, &f.dest, &f.scratch, &f.home).unwrap();
        assert_eq!(fs::read_to_string(f.dest.join("plugin.yaml")).unwrap(), "dirty\n");
        assert!(got.commit.is_some() && got.git_ref.is_none());
        assert_eq!(versions(&loc, "graveyard").unwrap(), ["0.1.0", "0.2.0"]);
        let old = fetch(&loc, "graveyard", &Want::Version("0.1.0".into()), &f.dest.with_file_name("v"), &f.scratch, &f.home).unwrap();
        assert_eq!(old.version.as_deref(), Some("0.1.0"));

        let plain = f.dest.with_file_name("plain");
        fs::create_dir_all(plain.join("graveyard")).unwrap();
        fs::write(plain.join(INDEX_FILE), index_text("0.1.0", "")).unwrap();
        let loc = Location::Folder(plain);
        let got = fetch(&loc, "graveyard", &Want::Default, &f.dest.with_file_name("p"), &f.scratch, &f.home);
        assert_eq!(got.unwrap().commit, None);
        assert!(versions(&loc, "graveyard").unwrap().is_empty());
        let e = fetch(&loc, "graveyard", &Want::Version("0.1.0".into()), &f.dest.with_file_name("q"), &f.scratch, &f.home).unwrap_err();
        assert!(e.contains("not a git repository"), "{e}");
        assert!(!f.dest.with_file_name("q").exists());
    }

    #[test]
    fn digest_and_changed_files() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        for root in [&a, &b] {
            fs::create_dir_all(root.join("sub")).unwrap();
            fs::write(root.join("keep"), "k").unwrap();
            fs::write(root.join("edit"), "1").unwrap();
            fs::write(root.join("sub/gone"), "g").unwrap();
        }
        assert_eq!(tree_digest(&a).unwrap(), tree_digest(&b).unwrap());
        assert!(changed_files(&a, &b).unwrap().is_empty());
        let before = tree_digest(&a).unwrap();
        fs::write(a.join("edit"), "2").unwrap();
        fs::write(a.join("added"), "x").unwrap();
        fs::remove_file(a.join("sub/gone")).unwrap();
        fs::create_dir_all(a.join(".git")).unwrap();
        fs::write(a.join(".git/ignored"), "x").unwrap();
        assert_ne!(before, tree_digest(&a).unwrap());
        assert_eq!(changed_files(&a, &b).unwrap(), ["added", "edit", "sub/gone"]);
    }

    #[test]
    fn versions_sort_by_precedence() {
        let mut list = vec!["1.0.0", "1.0.0-rc.1", "0.10.0", "0.9.0", "1.0.0-alpha"];
        list.sort_by(|a, b| compare_versions(a, b));
        assert_eq!(list, ["0.9.0", "0.10.0", "1.0.0-alpha", "1.0.0-rc.1", "1.0.0"]);
    }
}
