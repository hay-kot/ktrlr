//! Files that go with a message. The app uploads a file with `conversation.attach`, which writes it on the session's
//! machine, and `conversation.send` names it by path. Each agent's own CLI takes the files its own way, built here
//! and in the adapters: the daemon, not the app, knows the CLI shapes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use ktrlr_ops::agent::conversation::ConversationAttached;
use ktrlr_proto::{ErrorKind, RpcError};

use super::images::media_type_of;

/// The largest file `conversation.attach` takes (8 MiB, Hayden on t-hc0fz5hb; change it here). Its
/// base64 and the reply envelope stay under `ktrlr_proto::MAX_LINE`.
pub(crate) const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;

static STORED: AtomicU64 = AtomicU64::new(0);

/// The files of one message, as absolute paths on this machine: images apart from the rest, because codex and pi
/// take an image as an input of its own.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Attachments {
    pub(crate) images: Vec<String>,
    pub(crate) files: Vec<String>,
}

impl Attachments {
    /// Sorts `paths`, refusing one that is not a file on this machine.
    pub(crate) fn of(paths: &[String]) -> Result<Self, RpcError> {
        let mut attachments = Attachments::default();
        for path in paths {
            if !Path::new(path).is_absolute() || !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
                return Err(RpcError::new(ErrorKind::Invalid, format!("attachment {path} is not a file on the session's machine")).hint("put it there first with conversation.attach"));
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

/// Writes `data` (base64) as a new file of `session` under `folder`. An earlier file is never replaced.
pub(crate) fn store(folder: &Path, session: &str, machine: &str, name: &str, data: &str) -> Result<ConversationAttached, RpcError> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("data is not base64: {e}")))?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(RpcError::new(ErrorKind::Invalid, format!("the file is {} MB; attachments take files up to {} MB", bytes.len().div_ceil(1024 * 1024), MAX_FILE_BYTES / 1024 / 1024)));
    }
    let name = safe_name(name);
    let dir = session_dir(folder, session);
    std::fs::create_dir_all(&dir).map_err(|e| RpcError::new(ErrorKind::Internal, format!("{}: {e}", dir.display())))?;
    let path = write_new(&dir, &name, &bytes)?;
    Ok(ConversationAttached { session: session.to_owned(), machine: machine.to_owned(), path: path.to_string_lossy().into_owned(), name, size: bytes.len() as u64 })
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
        let both = Attachments { images: vec!["/a/my shot.png".into()], files: vec!["/a/n.md".into()] };
        assert_eq!(both.in_text("look"), "look\n\n/a/my\\ shot.png\n/a/n.md");
        assert_eq!(both.in_text(""), "/a/my\\ shot.png\n/a/n.md");
        assert_eq!(both.files_in_text("look"), "look\n\n/a/n.md");
        assert_eq!(Attachments::default().in_text("hi"), "hi");
        let alone = Attachments { images: vec!["/a/my shot.png".into()], files: Vec::new() };
        assert_eq!(alone.in_text(""), "/a/my\\ shot.png", "an image alone is a message of its path, which the transcript shows as a thumbnail");
    }

    #[test]
    fn a_stored_file_keeps_a_safe_name_and_never_replaces_another() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\x\\my shot (1).png"), "my_shot__1_.png");
        assert_eq!(safe_name(".."), "file");
        let dir = tempfile::tempdir().unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(b"one");
        let first = store(dir.path(), "box/s-1", "box", "a b.png", &data).unwrap();
        let second = store(dir.path(), "box/s-1", "box", "a b.png", &data).unwrap();
        assert_ne!(first.path, second.path);
        assert!(first.path.starts_with(&*dir.path().join("box_s-1").to_string_lossy()), "{}", first.path);
        assert_eq!(std::fs::read(&first.path).unwrap(), b"one");
        assert!(store(dir.path(), "s", "local", "a", "not base64!").is_err());
        let big = base64::engine::general_purpose::STANDARD.encode(vec![0u8; MAX_FILE_BYTES + 1]);
        assert!(store(dir.path(), "s", "local", "a", &big).is_err());
    }

    #[test]
    fn removing_a_sessions_files_leaves_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(b"x");
        let gone = store(dir.path(), "box/s-1", "box", "a.png", &data).unwrap();
        let kept = store(dir.path(), "box/s-2", "box", "a.png", &data).unwrap();
        remove(dir.path(), "box/s-1");
        remove(dir.path(), "box/s-9");
        assert!(!Path::new(&gone.path).exists() && Path::new(&kept.path).exists());
    }
}
