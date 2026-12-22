//! The images of a conversation: the ones the person attached and the ones tools answered. Items carry only an
//! `ImageRef`; `conversation.image` answers the bytes, read here on the session's machine, so a client never needs
//! the agent's disk.

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use ktrlr_ops::agent::conversation::{ImageRef, Item};
use serde_json::Value;

/// How much inline image data one conversation keeps. A long chat full of screenshots holds hundreds of megabytes in
/// its transcript; past this the oldest go, and their rows say the image is not available.
const MAX_INLINE: usize = 128 * 1024 * 1024;
/// The largest image file `conversation.image` answers.
const MAX_FILE: u64 = 32 * 1024 * 1024;

#[derive(Clone)]
pub(crate) enum Source {
    /// Base64 data the agent's record holds.
    Inline {
        media_type: String,
        data: Arc<str>,
    },
    File(PathBuf),
}

#[derive(Default, Clone)]
pub(crate) struct Images {
    by_id: HashMap<String, Source>,
    inline_order: VecDeque<(String, usize)>,
    inline_bytes: usize,
}

impl Images {
    /// Keeps base64 `data` and answers its ref. The same image sent twice is one entry.
    pub(crate) fn inline(&mut self, media_type: &str, data: &str, name: String) -> ImageRef {
        let id = format!("img-{:016x}", hash(data));
        if !self.by_id.contains_key(&id) {
            self.by_id.insert(id.clone(), Source::Inline { media_type: media_type.to_owned(), data: Arc::from(data) });
            self.inline_order.push_back((id.clone(), data.len()));
            self.inline_bytes += data.len();
            while self.inline_bytes > MAX_INLINE && self.inline_order.len() > 1 {
                let Some((old, size)) = self.inline_order.pop_front() else { break };
                self.by_id.remove(&old);
                self.inline_bytes -= size;
            }
        }
        ImageRef { id, name, media_type: media_type.to_owned(), path: None, available: true, note: None }
    }

    /// An image file the agent named, read when asked for. Never looks at the file: records are applied under the
    /// daemon's lock, and a path that does not answer would stop every op. [`check_files`] and a failed read say it is gone.
    pub(crate) fn file(&mut self, path: &str) -> ImageRef {
        let id = format!("file-{:016x}", hash(path));
        let file = PathBuf::from(path);
        self.by_id.insert(id.clone(), Source::File(file.clone()));
        ImageRef { id, name: file_name(path), media_type: media_type_of(&file).unwrap_or_default().to_owned(), path: Some(path.to_owned()), available: true, note: None }
    }

    /// Keeps image file `path` under the id an item already names: a reattached daemon restores the person's messages
    /// from the host's notes, and their images must read as they did, whatever id this build would hash.
    pub(crate) fn keep_file(&mut self, id: &str, path: &str) {
        self.by_id.insert(id.to_owned(), Source::File(PathBuf::from(path)));
    }

    /// An image block of a message or tool result: claude's `{type: image, source: {type: base64, media_type, data}}`
    /// or pi's `{type: image, data, mimeType}`. None for any other block, or an image given by URL.
    pub(crate) fn block(&mut self, block: &Value, name: String) -> Option<ImageRef> {
        if block["type"] != "image" {
            return None;
        }
        let (media_type, data) = match &block["source"] {
            Value::Object(source) if source.get("type").and_then(Value::as_str) == Some("base64") => (source.get("media_type").and_then(Value::as_str), source.get("data").and_then(Value::as_str)),
            Value::Null => (block["mimeType"].as_str(), block["data"].as_str()),
            _ => (None, None),
        };
        Some(self.inline(media_type.unwrap_or_default(), data.filter(|d| !d.is_empty())?, name))
    }

    /// Image `id`, to read outside the daemon's lock.
    pub(crate) fn source(&self, id: &str) -> Option<Source> {
        self.by_id.get(id).cloned()
    }

    #[cfg(test)]
    fn read(&self, id: &str) -> Result<(String, String), String> {
        self.source(id).ok_or_else(|| format!("no image {id}"))?.read()
    }
}

/// How long a read history's image files may take to check, all together. One not checked in time stays available, and
/// reading it says the rest.
const CHECK: std::time::Duration = std::time::Duration::from_secs(2);

/// Marks the image files of `items` that are gone. It looks at the disk, so never call it under the daemon's lock.
pub(crate) fn check_files(items: &mut [Item]) {
    let paths: std::collections::BTreeSet<String> = items.iter().flat_map(|i| &i.images).filter(|i| i.id.starts_with("file-")).filter_map(|i| i.path.clone()).collect();
    if paths.is_empty() {
        return;
    }
    let reads = paths.iter().map(String::as_str).collect::<Vec<_>>().join("\n");
    let look = move || paths.into_iter().filter(|path| !std::fs::metadata(path).is_ok_and(|m| m.is_file())).collect::<std::collections::HashSet<_>>();
    let Ok(gone) = crate::bounded::run("the check of a conversation's images", &reads, CHECK, look) else { return };
    for image in items.iter_mut().flat_map(|i| &mut i.images).filter(|i| i.id.starts_with("file-")) {
        image.available = image.path.as_ref().is_none_or(|path| !gone.contains(path));
    }
}

impl Source {
    /// The image's media type and base64 bytes.
    pub(crate) fn read(&self) -> Result<(String, String), String> {
        match self {
            Source::Inline { media_type, data } => Ok((media_type.clone(), data.to_string())),
            Source::File(path) => {
                let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
                // Opening a FIFO or a device would wait for a writer that may never come.
                if !meta.is_file() {
                    return Err(format!("{} is not a regular file", path.display()));
                }
                let size = meta.len();
                if size > MAX_FILE {
                    return Err(format!("{} is larger than {} MiB", path.display(), MAX_FILE / 1024 / 1024));
                }
                let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
                Ok((media_type_of(path).unwrap_or_default().to_owned(), base64::engine::general_purpose::STANDARD.encode(bytes)))
            }
        }
    }
}

fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned())
}

pub(crate) fn media_type_of(path: &Path) -> Option<&'static str> {
    Some(match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

/// The image file a message is made of alone: a pasted path, quoted or with escaped spaces as a terminal drop writes
/// it. `home` expands a leading `~/`. The path is absolute on this machine (`C:\shots\a.png` on Windows), where the
/// daemon opens it, or starts with `/`.
pub(crate) fn image_path(text: &str, home: Option<&Path>) -> Option<String> {
    let text = text.trim();
    if text.contains('\n') {
        return None;
    }
    let unquoted = ['\'', '"'].iter().find_map(|q| text.strip_prefix(*q).and_then(|t| t.strip_suffix(*q))).map_or_else(|| text.replace("\\ ", " "), str::to_owned);
    let path = match unquoted.strip_prefix("~/") {
        Some(rest) => home?.join(rest).to_string_lossy().into_owned(),
        None => unquoted,
    };
    ((path.starts_with('/') || Path::new(&path).is_absolute()) && media_type_of(Path::new(&path)).is_some()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_same_inline_image_is_kept_once_and_read_back() {
        let mut images = Images::default();
        let a = images.inline("image/png", "AAAA", "Image #1".into());
        let b = images.block(&json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}), "Image #2".into()).unwrap();
        assert_eq!((a.id == b.id, b.name.as_str(), b.available), (true, "Image #2", true));
        assert_eq!(images.read(&a.id), Ok(("image/png".into(), "AAAA".into())));
        let pi = images.block(&json!({"type": "image", "data": "BBBB", "mimeType": "image/jpeg"}), "Image".into()).unwrap();
        assert_eq!(images.read(&pi.id), Ok(("image/jpeg".into(), "BBBB".into())));
        assert!(images.block(&json!({"type": "text", "text": "x"}), String::new()).is_none());
        assert!(images.block(&json!({"type": "image", "source": {"type": "url", "url": "https://x/a.png"}}), String::new()).is_none());
    }

    #[test]
    fn a_file_image_reads_from_disk_and_a_missing_one_is_not_available() {
        let dir = tempfile::tempdir().unwrap();
        let shot = dir.path().join("shot one.png");
        std::fs::write(&shot, [1u8, 2, 3]).unwrap();
        let mut images = Images::default();
        let found = images.file(&shot.to_string_lossy());
        assert_eq!((found.name.as_str(), found.media_type.as_str(), found.available), ("shot one.png", "image/png", true));
        assert_eq!(images.read(&found.id), Ok(("image/png".into(), "AQID".into())));
        let gone = images.file("/nowhere/gone.png");
        assert!(gone.available, "naming a file never looks at the disk");
        assert!(images.read(&gone.id).is_err());
        let mut items = vec![Item { images: vec![found, gone], ..crate::conversation::adapter::item("m", ktrlr_ops::agent::conversation::ItemKind::User) }];
        check_files(&mut items);
        assert_eq!(items[0].images.iter().map(|i| i.available).collect::<Vec<_>>(), [true, false]);
        assert!(images.read("img-unknown").is_err());
    }

    #[test]
    fn a_kept_file_reads_under_the_id_it_was_given() {
        let dir = tempfile::tempdir().unwrap();
        let shot = dir.path().join("shot.png");
        std::fs::write(&shot, [1u8, 2, 3]).unwrap();
        let mut images = Images::default();
        images.keep_file("file-from-an-older-daemon", &shot.to_string_lossy());
        assert_eq!(images.read("file-from-an-older-daemon"), Ok(("image/png".into(), "AQID".into())));
    }

    #[test]
    fn the_oldest_inline_images_go_past_the_cap() {
        let mut images = Images::default();
        let big = "A".repeat(MAX_INLINE / 2 + 1);
        let first = images.inline("image/png", &big, String::new());
        let second = images.inline("image/png", &format!("{big}B"), String::new());
        assert!(images.read(&first.id).is_err());
        assert!(images.read(&second.id).is_ok());
    }

    #[test]
    fn a_message_that_is_only_an_image_path_names_the_file() {
        let home = Path::new("/home/me");
        assert_eq!(image_path("/tmp/a.png", None).as_deref(), Some("/tmp/a.png"));
        assert_eq!(image_path("  '/tmp/my shot.PNG' ", None).as_deref(), Some("/tmp/my shot.PNG"));
        assert_eq!(image_path("/tmp/my\\ shot.jpg", None).as_deref(), Some("/tmp/my shot.jpg"));
        // Compared as paths: on Windows the home joins with a backslash, and both spellings open the same file.
        assert_eq!(image_path("~/Desktop/a.webp", Some(home)).map(PathBuf::from), Some(PathBuf::from("/home/me/Desktop/a.webp")));
        for text in ["look at /tmp/a.png", "/tmp/a.txt", "relative/a.png", "/tmp/a.png\n/tmp/b.png"] {
            assert_eq!(image_path(text, Some(home)), None, "{text}");
        }
    }

    /// t-lj6my60b: a dropped `C:\...` image was never recognised on Windows. A Windows path is a file only on Windows,
    /// where the daemon that reads it runs.
    #[test]
    fn a_windows_image_path_counts_only_on_windows() {
        let found = image_path(r"C:\Users\me\Pictures\shot.png", None);
        let quoted = image_path(r#""C:\Users\me\My Shots\a.jpg""#, None);
        let home = image_path("~/Desktop/a.png", Some(Path::new(r"C:\Users\me")));
        if cfg!(windows) {
            assert_eq!(found.as_deref(), Some(r"C:\Users\me\Pictures\shot.png"));
            assert_eq!(quoted.as_deref(), Some(r"C:\Users\me\My Shots\a.jpg"));
            assert_eq!(home.map(PathBuf::from), Some(PathBuf::from(r"C:\Users\me\Desktop\a.png")));
        } else {
            assert_eq!((found, quoted, home), (None, None, None));
        }
    }
}
