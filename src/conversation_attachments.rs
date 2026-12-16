//! Files attached to a message of the conversation view: the chips in the composer and the way they reach the agent.
//! The app reads the files the person picked, dropped or pasted on this computer and sends each through
//! `conversation.attach`, which writes it on the session's machine and answers the path there. `conversation.send`
//! then names those paths, and the daemon gives them to the agent's CLI in the form it takes. The app never opens the
//! session's disk, so a session on another machine gets its files the same way as a local one.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde_json::{Value, json};

/// `conversation.attach`'s limit for one file it puts together from parts (the daemon's `MAX_TOTAL_BYTES`), checked
/// here so a big file is refused before it is read and sent.
pub const MAX_FILE: u64 = 1024 * 1024 * 1024;

/// The bytes of one `conversation.attach` call: under the daemon's 8 MiB a call, and small enough that each call over
/// a slow link to another machine stays short.
const PART: usize = 4 * 1024 * 1024;

/// What the composer's chips hold for one file. Its bytes stay on this computer until the message is sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub path: PathBuf,
    pub name: String,
    pub image: bool,
}

impl Chip {
    fn of(path: PathBuf) -> Chip {
        let name = path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
        Chip { image: is_image(&path), path, name }
    }
}

/// The files of the message being written, in the order they were added.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chips(Vec<Chip>);

impl Chips {
    /// Adds each file not yet held. Answers how many were new.
    pub fn add(&mut self, paths: impl IntoIterator<Item = PathBuf>) -> usize {
        let before = self.0.len();
        for path in paths {
            if !self.0.iter().any(|chip| chip.path == path) {
                self.0.push(Chip::of(path));
            }
        }
        self.0.len() - before
    }

    pub fn remove(&mut self, at: usize) -> Option<Chip> {
        (at < self.0.len()).then(|| self.0.remove(at))
    }

    /// Takes the last chip, as Backspace does in an empty composer.
    pub fn pop(&mut self) -> Option<Chip> {
        self.0.pop()
    }

    pub fn take(&mut self) -> Vec<Chip> {
        std::mem::take(&mut self.0)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Chip> {
        self.0.iter()
    }

    pub fn holds(&self, path: &Path) -> bool {
        self.0.iter().any(|chip| chip.path == path)
    }
}

/// `name` cut to at most `max` characters for a badge, with an ellipsis in the middle, so the end that tells files apart
/// (a screenshot's time, the extension) stays. A name that fits comes back as it is.
pub fn short_name(name: &str, max: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= max || max < 3 {
        return name.to_owned();
    }
    let tail = (max - 1) / 2;
    let head = max - 1 - tail;
    format!("{}…{}", chars[..head].iter().collect::<String>(), chars[chars.len() - tail..].iter().collect::<String>())
}

/// Whether the file draws as a thumbnail: the formats the daemon hands the CLIs as images, which the app can decode.
/// An SVG is a text file to them.
pub fn is_image(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"))
}

/// Why `path` cannot be attached, or nothing: a folder, or a file up to `MAX_FILE`.
pub fn check(path: &Path) -> Result<(), String> {
    let name = path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
    let meta = std::fs::metadata(path).map_err(|e| format!("{name}: {e}"))?;
    if meta.is_file() && meta.len() > MAX_FILE {
        return Err(format!("{name} is {} MB; attachments take files up to {} MB", meta.len().div_ceil(1024 * 1024), MAX_FILE / 1024 / 1024));
    }
    Ok(())
}

/// The params of `conversation.send` for a message and the paths its files have on the session's machine.
/// The composer's `conversation.send`: `start` because Send is how a person starts a stopped chat they opened
/// read-only (Hayden, #286).
pub fn send_params(text: &str, uploaded: &[String]) -> Value {
    let mut params = json!({ "text": text, "start": true });
    if !uploaded.is_empty() {
        params["attachments"] = json!(uploaded);
    }
    params
}

/// Where a pasted image goes: with the app's own files, so it is a file like any other pick. The folder is the
/// app's, not the system's temp folder, which another user's process could read.
pub fn pasted_image_path(image: &gpui::Image) -> PathBuf {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    crate::mods::app_dir().join("attachments").join(format!("pasted-{stamp}.{}", crate::terminal::pasted_extension(image.format)))
}

/// Writes a pasted image to its `pasted_image_path`. Runs off the main thread: a large one takes long to turn into a PNG.
pub fn stash_pasted_image(image: &gpui::Image, path: &Path) -> Result<(), String> {
    let bytes = crate::terminal::pasted_bytes(image).ok_or("the image could not be read")?;
    path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(path, bytes)).map_err(|e| e.to_string())
}

/// Sends the file or folder at `path` to the session's machine and answers its path there. A folder goes as a tar that
/// the machine unpacks. Runs off the main thread.
pub fn upload(session: &str, path: &Path) -> Result<String, String> {
    check(path)?;
    let name = path.file_name().map_or_else(|| "file".to_owned(), |n| n.to_string_lossy().into_owned());
    if !path.is_dir() {
        return send_parts(session, &name, path, false);
    }
    let pack = crate::terminal::drag_paths::pack_folder(path).map_err(|e| format!("{name}: {e}"))?;
    let sent = send_parts(session, &name, &pack, true);
    crate::terminal::drag_paths::discard_pack(&pack);
    sent
}

/// Sends a file in `PART`-sized calls, each after the first added to the file the first made.
fn send_parts(session: &str, name: &str, path: &Path, unpack: bool) -> Result<String, String> {
    let failed = |e: std::io::Error| format!("{name}: {e}");
    let mut file = std::fs::File::open(path).map_err(failed)?;
    let mut buffer = vec![0u8; PART];
    let mut first: Option<String> = None;
    loop {
        let read = fill(&mut file, &mut buffer).map_err(failed)?;
        let last = read < PART;
        let params = part_params(session, name, &buffer[..read], first.as_deref(), last && unpack);
        let stored = crate::daemon::call("conversation.attach", params).map_err(|e| format!("{name}: {}", e.message))?;
        let there = stored["path"].as_str().map(str::to_owned).ok_or_else(|| format!("{name}: the daemon gave no path"))?;
        if first.as_ref().is_some_and(|first| *first != there) {
            return Err(format!("{name}: the session's machine runs a ktrl too old to take a file in parts; update it"));
        }
        if last {
            return Ok(there);
        }
        first = Some(there);
    }
}

/// The params of one `conversation.attach` part: `append` for each after the first, `unpack` on a folder's last.
fn part_params(session: &str, name: &str, bytes: &[u8], append: Option<&str>, unpack: bool) -> Value {
    let mut params = json!({ "session": session, "name": name, "data": base64::engine::general_purpose::STANDARD.encode(bytes) });
    if let Some(path) = append {
        params["append"] = json!(path);
    }
    if unpack {
        params["unpack"] = json!(true);
    }
    params
}

/// Reads until `buffer` is full or the file ends, and answers how much it read.
fn fill(file: &mut impl std::io::Read, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut read = 0;
    while read < buffer.len() {
        match file.read(&mut buffer[read..])? {
            0 => break,
            n => read += n,
        }
    }
    Ok(read)
}

/// An image file's pixels for a chip's thumbnail. Runs off the main thread.
pub fn thumbnail(path: &Path) -> Result<std::sync::Arc<gpui::RenderImage>, String> {
    check(path)?;
    crate::conversation_image::decode_bytes(&std::fs::read(path).map_err(|e| e.to_string())?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn a_file_is_added_once_and_images_are_told_from_other_files() {
        let mut chips = Chips::default();
        assert_eq!(chips.add(paths(&["/a/shot.PNG", "/a/notes.md", "/a/shot.PNG"])), 2, "the repeat is not a new chip");
        assert_eq!(chips.add(paths(&["/a/notes.md", "/a/logo.svg"])), 1);
        let held: Vec<(&str, bool)> = chips.iter().map(|c| (c.name.as_str(), c.image)).collect();
        assert_eq!(held, [("shot.PNG", true), ("notes.md", false), ("logo.svg", false)]);
        assert!(chips.holds(Path::new("/a/notes.md")));
    }

    #[test]
    fn a_long_name_is_cut_in_the_middle_and_keeps_its_end() {
        assert_eq!(short_name("notes.md", 22), "notes.md");
        let cut = short_name("CleanShot 2026-12-08 at 19.01.23@2x.png", 22);
        assert_eq!(cut, "CleanShot 2….23@2x.png");
        assert_eq!(cut.chars().count(), 22);
        assert_eq!(short_name("été-très-long-nom.jpeg", 9), "été-…jpeg", "it counts characters, not bytes");
    }

    #[test]
    fn a_chip_goes_by_its_place_and_backspace_takes_the_last() {
        let mut chips = Chips::default();
        chips.add(paths(&["/a/1.png", "/a/2.png", "/a/3.png"]));
        assert_eq!(chips.remove(1).map(|c| c.name), Some("2.png".to_owned()));
        assert_eq!(chips.remove(9), None);
        assert_eq!(chips.pop().map(|c| c.name), Some("3.png".to_owned()));
        assert_eq!(chips.take().len(), 1);
        assert!(chips.is_empty() && chips.pop().is_none());
    }

    #[test]
    fn only_a_file_within_the_limit_can_be_attached() {
        let dir = crate::test_tmp().join(format!("ktrlr-attach-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(check(&file), Ok(()));
        assert_eq!(check(&dir), Ok(()), "a folder goes as a tar");
        assert!(check(&dir.join("gone.txt")).is_err());
        std::fs::File::create(dir.join("big.bin")).unwrap().set_len(MAX_FILE + 1).unwrap();
        assert!(check(&dir.join("big.bin")).unwrap_err().contains("up to 1024 MB"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_part_after_the_first_appends_and_only_a_folders_last_unpacks() {
        assert_eq!(part_params("box/s-1", "a", b"x", None, false), json!({ "session": "box/s-1", "name": "a", "data": "eA==" }));
        assert_eq!(part_params("box/s-1", "proj", b"", Some("/d/000/proj"), true), json!({ "session": "box/s-1", "name": "proj", "data": "", "append": "/d/000/proj", "unpack": true }));
    }

    #[test]
    fn fill_reads_a_whole_part_from_a_reader_that_gives_little_at_a_time() {
        struct Trickle(Vec<u8>);
        impl std::io::Read for Trickle {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.len().min(buf.len()).min(3);
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0.drain(..n);
                Ok(n)
            }
        }
        let mut source = Trickle(b"abcdefghij".to_vec());
        let mut buffer = [0u8; 8];
        assert_eq!(fill(&mut source, &mut buffer).unwrap(), 8);
        assert_eq!(fill(&mut source, &mut buffer).unwrap(), 2);
        assert_eq!(fill(&mut source, &mut buffer).unwrap(), 0);
    }

    #[test]
    fn the_send_params_carry_the_machines_paths_only_when_there_are_files() {
        assert_eq!(send_params("hi", &[]), json!({ "text": "hi", "start": true }));
        assert_eq!(send_params("", &["/d/a.png".to_owned()]), json!({ "text": "", "start": true, "attachments": ["/d/a.png"] }));
    }

    #[test]
    fn a_pasted_image_becomes_a_file_in_the_apps_own_folder() {
        let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, b"png".to_vec());
        let path = pasted_image_path(&image);
        stash_pasted_image(&image, &path).unwrap();
        assert!(path.starts_with(crate::mods::app_dir().join("attachments")), "{}", path.display());
        assert_eq!(std::fs::read(&path).unwrap(), b"png");
        assert!(is_image(&path));
        let _ = std::fs::remove_file(path);
    }
}
