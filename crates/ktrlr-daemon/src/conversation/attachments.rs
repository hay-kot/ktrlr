//! Files that go with a message. The app uploads a file with `conversation.attach`, which writes it on the session's
//! machine, and `conversation.send` names it by path. Each agent's own CLI takes the files its own way, built here
//! and in the adapters: the daemon, not the app, knows the CLI shapes.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use ktrlr_ops::agent::conversation::ConversationAttached;
use ktrlr_proto::{ErrorKind, RpcError};

use super::images::media_type_of;

/// The largest file `conversation.attach` takes (8 MiB, Hayden on t-hc0fz5hb; change it here). Its
/// base64 and the reply envelope stay under `ktrlr_proto::MAX_LINE`.
pub(crate) const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;

/// The largest file `conversation.attach` puts together from parts (`append`), a folder's tar included: 1 GiB, so a
/// dropped folder of a project fits while a stray disk image does not fill the machine.
pub(crate) const MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;

static STORED: AtomicU64 = AtomicU64::new(0);

/// The files of one message, as absolute paths on this machine: images apart from the rest, because codex and pi
/// take an image as an input of its own.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Attachments {
    pub(crate) images: Vec<String>,
    pub(crate) files: Vec<String>,
    /// The base64 bytes of `images`, by path, for an agent that takes them. One that is too large or cannot be read is left out.
    pub(crate) image_bytes: BTreeMap<String, String>,
    /// The text is only a message: an agent that would turn words in it into a skill call must not. A message a guest proposed and
    /// the host approved is sent so (`send_approved`).
    pub(crate) verbatim: bool,
}

/// The largest image file sent as bytes; a larger one goes as a path in the text.
const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(10);

impl Attachments {
    /// Sorts `paths` and reads the images' bytes when `image_bytes` asks for them. A message is sent under the daemon's
    /// lock, where nothing may wait on a disk, so everything the send needs of the files is read here.
    pub(crate) fn read(paths: &[String], image_bytes: bool) -> Result<Self, RpcError> {
        if paths.is_empty() {
            return Ok(Attachments::default());
        }
        let (named, reads) = (paths.to_vec(), paths.join("\n"));
        let mut attachments = crate::bounded::run("the check of the attachments", &reads, LIMIT, move || Self::of(&named))??;
        if image_bytes && !attachments.images.is_empty() {
            let images = attachments.images.clone();
            let read = move || images.into_iter().filter_map(|path| bytes_of(&path).map(|bytes| (path, bytes))).collect();
            // An image that takes too long goes as a path in the text, as one that cannot be read does.
            attachments.image_bytes = crate::bounded::run("the read of the attached images", &reads, LIMIT, read).unwrap_or_default();
        }
        Ok(attachments)
    }

    /// Sorts `paths`, refusing one that is not a file on this machine.
    pub(crate) fn of(paths: &[String]) -> Result<Self, RpcError> {
        let mut attachments = Attachments::default();
        for path in paths {
            if !Path::new(path).is_absolute() || !std::fs::metadata(path).is_ok_and(|m| m.is_file() || m.is_dir()) {
                return Err(RpcError::new(ErrorKind::Invalid, format!("attachment {path} is not a file or folder on the session's machine")).hint("put it there first with conversation.attach"));
            }
            let list = if media_type_of(Path::new(path)).is_some_and(|t| t != "image/svg+xml") { &mut attachments.images } else { &mut attachments.files };
            if !list.contains(path) {
                list.push(path.clone());
            }
        }
        Ok(attachments)
    }

    /// `text` with every path on a line of its own after it, the form claude's own paste and drop give its prompt: a
    /// terminal escapes a space with a backslash, and claude reads an image from such a path.
    pub(crate) fn in_text(&self, text: &str) -> String {
        words_with(text, self.images.iter().chain(&self.files))
    }

    /// `text` with only the non-image files after it, for a CLI that takes images as inputs of their own.
    pub(crate) fn files_in_text(&self, text: &str) -> String {
        words_with(text, self.files.iter())
    }
}

fn bytes_of(path: &str) -> Option<String> {
    let small = std::fs::metadata(path).is_ok_and(|m| m.len() <= MAX_IMAGE_BYTES);
    small.then(|| std::fs::read(path).ok()).flatten().map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn words_with<'a>(text: &str, paths: impl Iterator<Item = &'a String>) -> String {
    let lines: Vec<String> = paths.map(|p| p.replace(' ', "\\ ")).collect();
    match (text.trim().is_empty(), lines.is_empty()) {
        (_, true) => text.to_owned(),
        (true, false) => lines.join("\n"),
        (false, false) => format!("{}\n\n{}", text.trim_end(), lines.join("\n")),
    }
}

/// The name a stored file keeps: its last segment, with anything outside letters, digits and `._-` as `_`. A name
/// with no space needs no escape in a prompt, and none reaches outside the folder.
pub(crate) fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = last.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
    let cleaned = cleaned.trim_start_matches('.');
    if cleaned.is_empty() { "file".to_owned() } else { cleaned.chars().take(120).collect() }
}

/// One `conversation.attach` call: a whole file, or a part of one.
pub(crate) struct Part<'a> {
    pub(crate) name: &'a str,
    /// The bytes, base64.
    pub(crate) data: &'a str,
    /// The path an earlier part answered, to add `data` to.
    pub(crate) append: Option<&'a str>,
    /// The file is a tar to unpack into a folder of its name.
    pub(crate) unpack: bool,
}

/// Writes a part of `session`'s file under `folder`: a new file (an earlier one is never replaced), or the end of the
/// file an earlier part made. A failed part removes the whole file, so nothing half-sent stays.
pub(crate) fn store(folder: &Path, session: &str, machine: &str, part: Part<'_>) -> Result<ConversationAttached, RpcError> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(part.data.trim()).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("data is not base64: {e}")))?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(RpcError::new(ErrorKind::Invalid, format!("the part is {} MB; one call takes up to {} MB", bytes.len().div_ceil(1024 * 1024), MAX_FILE_BYTES / 1024 / 1024))
            .hint("send a larger file in parts with append"));
    }
    let dir = session_dir(folder, session);
    let (path, size) = match part.append {
        None => {
            std::fs::create_dir_all(&dir).map_err(|e| RpcError::new(ErrorKind::Internal, format!("{}: {e}", dir.display())))?;
            (write_new(&dir, &safe_name(part.name), &bytes)?, bytes.len() as u64)
        }
        Some(earlier) => append_to(&dir, earlier, &bytes)?,
    };
    let path = if part.unpack { unpack(&dir, &path)? } else { path };
    let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    Ok(ConversationAttached { session: session.to_owned(), machine: machine.to_owned(), path: path.to_string_lossy().into_owned(), name, size })
}

/// Adds `bytes` to the end of `earlier`, which must be a file this session's earlier part made.
fn append_to(dir: &Path, earlier: &str, bytes: &[u8]) -> Result<(PathBuf, u64), RpcError> {
    let path = Path::new(earlier);
    let ours = dir.canonicalize().ok().zip(path.canonicalize().ok()).is_some_and(|(dir, path)| path.starts_with(&dir) && path != dir);
    let Some(len) = std::fs::metadata(path).ok().filter(|m| ours && m.is_file()).map(|m| m.len()) else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("append: {earlier} is no file this session attached")).hint("give the path the first part answered"));
    };
    let size = len + bytes.len() as u64;
    if size > MAX_TOTAL_BYTES {
        discard(dir, path);
        return Err(RpcError::new(
            ErrorKind::Invalid,
            format!("the file is over {} MB; attachments take up to {} MB, so nothing was kept", MAX_TOTAL_BYTES / 1024 / 1024, MAX_TOTAL_BYTES / 1024 / 1024),
        ));
    }
    let written = std::fs::OpenOptions::new().append(true).open(path).and_then(|mut file| file.write_all(bytes));
    if let Err(e) = written {
        discard(dir, path);
        return Err(RpcError::new(ErrorKind::Internal, format!("{}: {e}", path.display())));
    }
    Ok((path.to_owned(), size))
}

/// Makes the tar at `path` a folder of the same name. A tar that does not unpack leaves nothing behind.
fn unpack(dir: &Path, path: &Path) -> Result<PathBuf, RpcError> {
    let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let packed = path.with_file_name(format!("{name}.tar"));
    let unpacked = std::fs::rename(path, &packed).and_then(|()| std::fs::create_dir(path)).and_then(|()| tar::Archive::new(std::fs::File::open(&packed)?).unpack(path));
    let _ = std::fs::remove_file(&packed);
    if let Err(e) = unpacked {
        discard(dir, path);
        return Err(RpcError::new(ErrorKind::Invalid, format!("cannot unpack {name}: {e}")));
    }
    Ok(path.to_owned())
}

/// Removes a file's own folder (each stored file has one), never the session's.
fn discard(dir: &Path, path: &Path) {
    if let Some(own) = path.parent().filter(|own| own.starts_with(dir) && *own != dir) {
        let _ = std::fs::remove_dir_all(own);
    }
}

/// Deletes every file stored for `session`. A missing folder is fine: the session never attached anything.
pub(crate) fn remove(folder: &Path, session: &str) {
    let dir = session_dir(folder, session);
    if let Err(e) = std::fs::remove_dir_all(&dir)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("cannot remove attachments {}: {e}", dir.display());
    }
}

fn session_dir(folder: &Path, session: &str) -> PathBuf {
    folder.join(session.replace('/', "_"))
}

/// Each file gets a folder of its own, so a later file with the same name never replaces it and the file keeps its
/// name, which the transcript shows.
fn write_new(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, RpcError> {
    let failed = |path: &Path, e: std::io::Error| RpcError::new(ErrorKind::Internal, format!("{}: {e}", path.display()));
    loop {
        let folder = dir.join(format!("{:03}", STORED.fetch_add(1, Ordering::Relaxed)));
        match std::fs::create_dir(&folder) {
            Ok(()) => {
                let path = folder.join(name);
                std::fs::write(&path, bytes).map_err(|e| failed(&path, e))?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(failed(&folder, e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole<'a>(name: &'a str, data: &'a str) -> Part<'a> {
        Part { name, data, append: None, unpack: false }
    }

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn paths(names: &[&Path]) -> Vec<String> {
        names.iter().map(|p| p.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn images_and_other_files_are_sorted_and_a_missing_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (shot, notes, vector) = (dir.path().join("a b.PNG"), dir.path().join("notes.md"), dir.path().join("logo.svg"));
        for file in [&shot, &notes, &vector] {
            std::fs::write(file, b"x").unwrap();
        }
        let sorted = Attachments::of(&paths(&[&shot, &notes, &vector, &shot])).unwrap();
        assert_eq!((sorted.images, sorted.files), (paths(&[&shot]), paths(&[&notes, &vector])), "an svg is a text file to the CLIs, and a repeat counts once");
        assert!(Attachments::of(&["/nowhere/a.png".to_owned()]).is_err());
        assert!(Attachments::of(&["relative.png".to_owned()]).is_err());
    }

    #[test]
    fn claude_gets_the_paths_after_the_text_with_spaces_escaped() {
        let both = Attachments { images: vec!["/a/my shot.png".into()], files: vec!["/a/n.md".into()], ..Attachments::default() };
        assert_eq!(both.in_text("look"), "look\n\n/a/my\\ shot.png\n/a/n.md");
        assert_eq!(both.in_text(""), "/a/my\\ shot.png\n/a/n.md");
        assert_eq!(both.files_in_text("look"), "look\n\n/a/n.md");
        assert_eq!(Attachments::default().in_text("hi"), "hi");
        let alone = Attachments { images: vec!["/a/my shot.png".into()], files: Vec::new(), ..Attachments::default() };
        assert_eq!(alone.in_text(""), "/a/my\\ shot.png", "an image alone is a message of its path, which the transcript shows as a thumbnail");
    }

    #[test]
    fn a_stored_file_keeps_a_safe_name_and_never_replaces_another() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\x\\my shot (1).png"), "my_shot__1_.png");
        assert_eq!(safe_name(".."), "file");
        let dir = tempfile::tempdir().unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(b"one");
        let first = store(dir.path(), "box/s-1", "box", whole("a b.png", &data)).unwrap();
        let second = store(dir.path(), "box/s-1", "box", whole("a b.png", &data)).unwrap();
        assert_ne!(first.path, second.path);
        assert!(first.path.starts_with(&*dir.path().join("box_s-1").to_string_lossy()), "{}", first.path);
        assert_eq!(std::fs::read(&first.path).unwrap(), b"one");
        assert!(store(dir.path(), "s", "local", whole("a", "not base64!")).is_err());
        let big = base64::engine::general_purpose::STANDARD.encode(vec![0u8; MAX_FILE_BYTES + 1]);
        assert!(store(dir.path(), "s", "local", whole("a", &big)).is_err());
    }

    #[test]
    fn parts_add_up_to_one_file_and_a_folder_unpacks() {
        let dir = tempfile::tempdir().unwrap();
        let first = store(dir.path(), "box/s-1", "box", whole("big.bin", &b64(b"one "))).unwrap();
        let more = Part { name: "big.bin", data: &b64(b"two"), append: Some(&first.path), unpack: false };
        let second = store(dir.path(), "box/s-1", "box", more).unwrap();
        assert_eq!((second.path.as_str(), second.size), (first.path.as_str(), 7));
        assert_eq!(std::fs::read(&first.path).unwrap(), b"one two");

        let source = dir.path().join("src");
        std::fs::create_dir_all(source.join("sub")).unwrap();
        std::fs::write(source.join("sub/a.txt"), b"a").unwrap();
        let mut packed = tar::Builder::new(Vec::new());
        packed.append_dir_all(".", &source).unwrap();
        let packed = packed.into_inner().unwrap();
        let (head, tail) = packed.split_at(packed.len() / 2);
        let started = store(dir.path(), "box/s-1", "box", whole("proj", &b64(head))).unwrap();
        let last = Part { name: "proj", data: &b64(tail), append: Some(&started.path), unpack: true };
        let folder = store(dir.path(), "box/s-1", "box", last).unwrap();
        assert_eq!((folder.path.as_str(), folder.name.as_str()), (started.path.as_str(), "proj"));
        assert_eq!(std::fs::read(Path::new(&folder.path).join("sub/a.txt")).unwrap(), b"a");
        assert!(!Path::new(&format!("{}.tar", folder.path)).exists(), "the tar is gone");
        assert!(Attachments::of(&[folder.path.clone()]).is_ok(), "conversation.send takes the folder");
    }

    #[test]
    fn a_part_cannot_reach_outside_the_session_and_a_failed_one_keeps_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let other = store(dir.path(), "box/s-2", "box", whole("a", &b64(b"x"))).unwrap();
        let outside = dir.path().join("loose");
        std::fs::write(&outside, b"x").unwrap();
        for earlier in [other.path.as_str(), outside.to_str().unwrap(), "/etc/hosts"] {
            let part = Part { name: "a", data: &b64(b"y"), append: Some(earlier), unpack: false };
            assert!(store(dir.path(), "box/s-1", "box", part).is_err(), "{earlier}");
        }
        assert_eq!(std::fs::read(&other.path).unwrap(), b"x", "another session's file is untouched");

        let full = store(dir.path(), "box/s-1", "box", whole("full", &b64(b"x"))).unwrap();
        std::fs::OpenOptions::new().write(true).open(&full.path).unwrap().set_len(MAX_TOTAL_BYTES).unwrap();
        let over = Part { name: "full", data: &b64(b"y"), append: Some(&full.path), unpack: false };
        assert!(store(dir.path(), "box/s-1", "box", over).unwrap_err().message.contains("nothing was kept"));
        assert!(!Path::new(&full.path).exists(), "the file over the limit is gone");

        let junk = Part { name: "proj", data: &b64(&[b'x'; 1024]), append: None, unpack: true };
        assert!(store(dir.path(), "box/s-1", "box", junk).is_err());
        let left: Vec<_> = std::fs::read_dir(dir.path().join("box_s-1")).unwrap().flatten().collect();
        assert!(left.is_empty(), "a tar that does not unpack leaves nothing: {left:?}");
    }

    #[test]
    fn removing_a_sessions_files_leaves_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(b"x");
        let gone = store(dir.path(), "box/s-1", "box", whole("a.png", &data)).unwrap();
        let kept = store(dir.path(), "box/s-2", "box", whole("a.png", &data)).unwrap();
        remove(dir.path(), "box/s-1");
        remove(dir.path(), "box/s-9");
        assert!(!Path::new(&gone.path).exists() && Path::new(&kept.path).exists());
    }
}
