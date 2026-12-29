//! Reads for a reader that is not the owner of this machine: a guest of a share. The path is checked before the open and again after it,
//! against the open file, so what is read is a file of the project also when the folder changes meanwhile.

use std::fs::{File, Metadata, OpenOptions};
use std::io::Read;
use std::path::Path;

use super::{DriveError, Entry, EntryKind, Root, TITLE_PEEK_BYTES, io_error, title_in, walk};

const OPEN_TRIES: usize = 4;

#[derive(Clone, Copy, PartialEq)]
enum Moment {
    Checked,
    Opened,
}

impl Root {
    /// The bytes of the regular file at `project/path`, at most `limit`. The path rules are those of `read`, and they hold for the file
    /// the bytes came from, whatever happens to the folder meanwhile. A pipe or a device is refused, and never waited on.
    pub fn read_inside(&self, project: &str, path: &str, limit: u64) -> Result<Vec<u8>, DriveError> {
        let (file, meta) = self.open_settled(project, path, |_| {})?;
        let too_large = |size| DriveError::TooLarge { path: path.into(), size, limit };
        if meta.len() > limit {
            return Err(too_large(meta.len()));
        }
        let mut bytes = Vec::new();
        file.take(limit.saturating_add(1)).read_to_end(&mut bytes).map_err(|source| DriveError::Io { path: path.into(), source })?;
        // The file can grow while it is read.
        if bytes.len() as u64 > limit {
            return Err(too_large(bytes.len() as u64));
        }
        Ok(bytes)
    }

    /// The Markdown and HTML files of a project by path, with the titles `list` gives them, each read as `read_inside` reads.
    pub fn documents_inside(&self, project: &str) -> Result<Vec<Entry>, DriveError> {
        let dir = self.resolve(project, "")?;
        let mut found = Vec::new();
        walk(&dir, "", &mut |walked| {
            if matches!(walked.kind, EntryKind::Markdown | EntryKind::Html) {
                found.push(Entry { path: walked.rel.clone(), kind: walked.kind, title: None, modified: walked.modified.clone(), size: walked.size });
            }
        })?;
        found.retain_mut(|entry| {
            let file = match self.open_settled(project, &entry.path, |_| {}) {
                Ok((file, _)) => file,
                // Still a file of the project, only never the same one for long enough.
                Err(DriveError::Conflict(_)) => {
                    entry.title = title_in("", entry.kind, Path::new(&entry.path));
                    return true;
                }
                Err(_) => return false,
            };
            let mut head = Vec::new();
            if file.take(TITLE_PEEK_BYTES).read_to_end(&mut head).is_err() {
                return false;
            }
            entry.title = title_in(&String::from_utf8_lossy(&head), entry.kind, Path::new(&entry.path));
            true
        });
        found.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(found)
    }

    /// `open_inside`, again when the file was replaced meanwhile: a program that saves by a rename does that on every write.
    fn open_settled(&self, project: &str, path: &str, at: impl Fn(Moment)) -> Result<(File, Metadata), DriveError> {
        for _ in 1..OPEN_TRIES {
            match self.open_inside(project, path, &at) {
                Err(DriveError::Conflict(_)) => {}
                settled => return settled,
            }
        }
        self.open_inside(project, path, &at)
    }

    /// `at` runs after the first check and again after the open: a test changes the folder there.
    fn open_inside(&self, project: &str, path: &str, at: impl Fn(Moment)) -> Result<(File, Metadata), DriveError> {
        if path.is_empty() {
            return Err(DriveError::Invalid("path is empty".into()));
        }
        let not_a_file = || DriveError::Invalid(format!("{path} is not a regular file"));
        let full = self.resolve(project, path)?;
        if !self.checked_metadata(&full)?.is_file() {
            return Err(not_a_file());
        }
        at(Moment::Checked);
        let file = open_without_following(&full).map_err(|e| io_error(&full, e))?;
        let meta = file.metadata().map_err(|e| io_error(&full, e))?;
        if !meta.is_file() {
            return Err(not_a_file());
        }
        at(Moment::Opened);
        let now = self.checked_metadata(&self.resolve(project, path)?)?;
        if !is_same_file(&meta, &now) {
            return Err(DriveError::Conflict(format!("{path} changed while it was opened")));
        }
        Ok((file, meta))
    }
}

/// The bytes of the regular file at `folder/path`, at most `limit`, for a reader that is not the owner of this machine. `path` is relative, of
/// plain segments; dot names are allowed, since a checkout has them. No segment may be a link: each is checked before the open, the file is
/// opened without following one, and the walk is checked again against the open file. A pipe or a device is refused, and never waited on.
pub fn read_in_folder(folder: &Path, path: &str, limit: u64) -> Result<Vec<u8>, DriveError> {
    read_in_folder_at(folder, path, limit, true, |_| {})
}

/// The first `limit` bytes of the regular file at `folder/path`, by the same rules as `read_in_folder`. A larger file is no error.
pub fn read_head_in_folder(folder: &Path, path: &str, limit: u64) -> Result<Vec<u8>, DriveError> {
    read_in_folder_at(folder, path, limit, false, |_| {})
}

/// With `whole`, a file over `limit` is refused; without it, only its first `limit` bytes are read.
fn read_in_folder_at(folder: &Path, path: &str, limit: u64, whole: bool, at: impl Fn(Moment)) -> Result<Vec<u8>, DriveError> {
    let plain = !path.is_empty() && !path.starts_with('/') && !path.contains(['\\', '\0']) && path.split('/').all(|segment| !matches!(segment, "" | "." | ".."));
    if !plain {
        return Err(DriveError::Invalid(format!("{path:?} must be a plain relative path")));
    }
    let walk = || -> Result<Metadata, DriveError> {
        let mut full = folder.to_path_buf();
        let mut meta = None;
        for segment in path.split('/') {
            full.push(segment);
            let found = std::fs::symlink_metadata(&full).map_err(|e| io_error(&full, e))?;
            if found.file_type().is_symlink() {
                return Err(DriveError::Invalid(format!("{path} passes a link")));
            }
            meta = Some(found);
        }
        meta.ok_or_else(|| DriveError::Invalid("path is empty".into()))
    };
    let not_a_file = || DriveError::Invalid(format!("{path} is not a regular file"));
    if !walk()?.is_file() {
        return Err(not_a_file());
    }
    at(Moment::Checked);
    let full = folder.join(path);
    let file = open_without_following(&full).map_err(|e| io_error(&full, e))?;
    let meta = file.metadata().map_err(|e| io_error(&full, e))?;
    if !meta.is_file() {
        return Err(not_a_file());
    }
    at(Moment::Opened);
    if !is_same_file(&meta, &walk()?) {
        return Err(DriveError::Conflict(format!("{path} changed while it was opened")));
    }
    let too_large = |size| DriveError::TooLarge { path: path.into(), size, limit };
    if whole && meta.len() > limit {
        return Err(too_large(meta.len()));
    }
    let mut bytes = Vec::new();
    let take = if whole { limit.saturating_add(1) } else { limit };
    file.take(take).read_to_end(&mut bytes).map_err(|source| DriveError::Io { path: path.into(), source })?;
    if bytes.len() as u64 > limit {
        return Err(too_large(bytes.len() as u64));
    }
    Ok(bytes)
}

#[cfg(unix)]
fn open_without_following(full: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    // Without O_NONBLOCK the open of a pipe waits for a writer that may never come.
    OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(full)
}

#[cfg(windows)]
fn open_without_following(full: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(full)
}

#[cfg(unix)]
fn is_same_file(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// std has no stable file id on Windows, so this compares what a file outside would have to share by chance.
#[cfg(windows)]
fn is_same_file(a: &Metadata, b: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    a.creation_time() == b.creation_time() && a.last_write_time() == b.last_write_time() && a.file_size() == b.file_size()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    const PROJECT: &str = "hay-kot/ktrlr";

    fn vault() -> (tempfile::TempDir, Root) {
        let dir = tempfile::tempdir().unwrap();
        let plans = dir.path().join(PROJECT).join("plans");
        fs::create_dir_all(&plans).unwrap();
        fs::write(plans.join("a.md"), "# Plan A\nbody\n").unwrap();
        fs::write(plans.join("page.html"), "<title>A page</title>").unwrap();
        fs::write(plans.join("notes.txt"), "text").unwrap();
        let root = Root::new(dir.path());
        (dir, root)
    }

    #[test]
    fn a_file_in_the_project_reads_whole_up_to_the_limit() {
        let (_dir, root) = vault();
        assert_eq!(root.read_inside(PROJECT, "plans/a.md", 14).unwrap(), b"# Plan A\nbody\n");
        assert!(matches!(root.read_inside(PROJECT, "plans/a.md", 13), Err(DriveError::TooLarge { size: 14, limit: 13, .. })));
        assert!(matches!(root.read_inside(PROJECT, "plans", 100), Err(DriveError::Invalid(_))));
        assert!(matches!(root.read_inside(PROJECT, "", 100), Err(DriveError::Invalid(_))));
        assert!(matches!(root.read_inside(PROJECT, "../ktrlr/plans/a.md", 100), Err(DriveError::Invalid(_))));
        assert!(matches!(root.read_inside(PROJECT, "plans/gone.md", 100), Err(DriveError::NotFound(_))));
    }

    #[test]
    fn the_documents_are_the_markdown_and_html_files_with_their_titles() {
        let (_dir, root) = vault();
        let found: Vec<_> = root.documents_inside(PROJECT).unwrap().into_iter().map(|e| (e.path, e.title.unwrap())).collect();
        assert_eq!(found, [("plans/a.md".to_owned(), "Plan A".to_owned()), ("plans/page.html".to_owned(), "A page".to_owned())]);
    }

    #[test]
    fn a_file_replaced_by_a_rename_while_it_is_opened_is_read_as_the_new_one() {
        let (dir, root) = vault();
        let (file, new) = (dir.path().join(PROJECT).join("plans/a.md"), dir.path().join("new"));
        let replaced = std::cell::Cell::new(false);
        let (mut opened, _) = root
            .open_settled(PROJECT, "plans/a.md", |at| {
                if at == Moment::Opened && !replaced.replace(true) {
                    fs::write(&new, "# Plan B, and longer\n").unwrap();
                    fs::rename(&new, &file).unwrap();
                }
            })
            .unwrap();
        let mut text = String::new();
        opened.read_to_string(&mut text).unwrap();
        assert_eq!(text, "# Plan B, and longer\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_in_a_folder_reads_only_when_no_segment_is_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, outside) = (dir.path().join("checkout"), dir.path().join("outside"));
        fs::create_dir_all(folder.join("src")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(folder.join(".env"), "A=1\n").unwrap();
        fs::write(folder.join("src/a.rs"), "fn a() {}\n").unwrap();
        fs::write(outside.join("secret"), "key").unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("linked")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), folder.join("leaf")).unwrap();
        assert_eq!(read_in_folder(&folder, ".env", 100).unwrap(), b"A=1\n", "a dot name in a checkout is a file like any");
        assert_eq!(read_in_folder(&folder, "src/a.rs", 100).unwrap(), b"fn a() {}\n");
        assert!(matches!(read_in_folder(&folder, "src/a.rs", 3), Err(DriveError::TooLarge { .. })));
        for refused in ["linked/secret", "leaf", "../outside/secret", "/etc/hosts", "src//a.rs", "./src/a.rs", "src", ""] {
            assert!(read_in_folder(&folder, refused, 100).is_err(), "{refused:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_swapped_for_a_link_while_the_file_is_opened_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, outside) = (dir.path().join("checkout"), dir.path().join("outside"));
        fs::create_dir_all(folder.join("src")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(folder.join("src/a.rs"), "inside").unwrap();
        fs::write(outside.join("a.rs"), "outside").unwrap();
        let swapped = std::cell::Cell::new(false);
        let read = read_in_folder_at(&folder, "src/a.rs", 100, true, |at| {
            if at == Moment::Checked && !swapped.replace(true) {
                fs::rename(folder.join("src"), dir.path().join("moved")).unwrap();
                std::os::unix::fs::symlink(&outside, folder.join("src")).unwrap();
            }
        });
        assert!(read.is_err(), "{read:?}");
    }

    #[test]
    fn a_folder_that_goes_during_the_walk_leaves_the_rest_listed() {
        let (dir, _root) = vault();
        let project = dir.path().join(PROJECT);
        fs::create_dir(project.join("gone")).unwrap();
        let mut seen = Vec::new();
        walk(&project, "", &mut |walked| {
            if walked.rel == "gone" {
                fs::remove_dir(&walked.full).unwrap();
            }
            seen.push(walked.rel.clone());
        })
        .unwrap();
        assert!(seen.contains(&"plans/a.md".to_owned()), "{seen:?}");
        assert!(matches!(walk(&project.join("none"), "", &mut |_| {}), Err(DriveError::NotFound(_))));
    }

    #[cfg(unix)]
    mod links {
        use std::os::unix::fs::symlink;

        use super::*;

        fn outside() -> tempfile::TempDir {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("a.md"), "# Secret\n").unwrap();
            dir
        }

        #[test]
        fn a_link_out_of_the_project_is_neither_listed_nor_read() {
            let (dir, root) = vault();
            let outside = outside();
            let project = dir.path().join(PROJECT);
            symlink(outside.path(), project.join("folder")).unwrap();
            symlink(outside.path().join("a.md"), project.join("link.md")).unwrap();
            assert!(matches!(root.read_inside(PROJECT, "folder/a.md", 100), Err(DriveError::Invalid(_))));
            assert!(matches!(root.read_inside(PROJECT, "link.md", 100), Err(DriveError::Invalid(_))));
            assert_eq!(root.documents_inside(PROJECT).unwrap().len(), 2);
        }

        #[test]
        fn a_file_swapped_for_a_link_after_the_check_is_not_read() {
            let (dir, root) = vault();
            let outside = outside();
            let file = dir.path().join(PROJECT).join("plans/a.md");
            let opened = root.open_inside(PROJECT, "plans/a.md", |at| {
                if at == Moment::Checked {
                    fs::remove_file(&file).unwrap();
                    symlink(outside.path().join("a.md"), &file).unwrap();
                }
            });
            assert!(opened.is_err());
        }

        #[test]
        fn a_folder_swapped_for_a_link_after_the_check_is_not_read() {
            let (dir, root) = vault();
            let outside = outside();
            let plans = dir.path().join(PROJECT).join("plans");
            let opened = root.open_inside(PROJECT, "plans/a.md", |at| {
                if at == Moment::Checked {
                    fs::rename(&plans, dir.path().join("away")).unwrap();
                    symlink(outside.path(), &plans).unwrap();
                }
            });
            assert!(matches!(opened, Err(DriveError::Invalid(_))), "the path passes a link now");
        }

        #[test]
        fn a_folder_that_was_a_link_only_while_the_file_was_opened_is_not_read() {
            let (dir, root) = vault();
            let outside = outside();
            let (plans, away) = (dir.path().join(PROJECT).join("plans"), dir.path().join("away"));
            let opened = root.open_inside(PROJECT, "plans/a.md", |at| match at {
                Moment::Checked => {
                    fs::rename(&plans, &away).unwrap();
                    symlink(outside.path(), &plans).unwrap();
                }
                Moment::Opened => {
                    fs::remove_file(&plans).unwrap();
                    fs::rename(&away, &plans).unwrap();
                }
            });
            assert!(matches!(opened, Err(DriveError::Conflict(_))), "the path is right again, the open file is not");
        }

        #[test]
        fn a_pipe_named_like_a_document_is_refused_and_not_waited_on() {
            let (dir, root) = vault();
            let pipe = dir.path().join(PROJECT).join("pipe.md");
            assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
            assert!(matches!(root.read_inside(PROJECT, "pipe.md", 100), Err(DriveError::Invalid(_))));
            assert_eq!(root.documents_inside(PROJECT).unwrap().len(), 2);
            let file = dir.path().join(PROJECT).join("plans/a.md");
            let swapped = root.open_inside(PROJECT, "plans/a.md", |at| {
                if at == Moment::Checked {
                    fs::remove_file(&file).unwrap();
                    fs::rename(&pipe, &file).unwrap();
                }
            });
            assert!(matches!(swapped, Err(DriveError::Invalid(_))));
        }
    }
}
