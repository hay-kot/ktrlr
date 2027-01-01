//! Asynchronous text files for mods. Writes reject a stale editor snapshot.
use ktrlr_shell::{HostError, HostValue};
use std::collections::{HashMap, hash_map::Entry};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{LazyLock, Mutex};

pub const LIMIT: u64 = 1024 * 1024;
static WRITES: Mutex<()> = Mutex::new(());
type ReadResult = Result<Option<String>, String>;
type PendingReads = HashMap<(Option<String>, String), Vec<async_channel::Sender<ReadResult>>>;
static READS: LazyLock<Mutex<PendingReads>> = LazyLock::new(Mutex::default);

pub fn read(path: &Path) -> ReadResult {
    let open = || {
        if !std::fs::metadata(path)?.is_file() {
            return Err(std::io::Error::other("Not a regular file"));
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // The path can be replaced with a pipe between metadata and open.
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::other("Not a regular file"));
        }
        Ok(file)
    };
    let file = match open() {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text).map_err(|e| e.to_string())?;
    if text.len() as u64 > LIMIT {
        return Err("Text file exceeds 1 MiB".into());
    }
    Ok(Some(text))
}

pub(crate) fn write(path: &Path, text: &str, expected: Option<&str>) -> Result<(), String> {
    let _guard = WRITES.lock().map_err(|e| e.to_string())?;
    if text.len() as u64 > LIMIT {
        return Err("Text file exceeds 1 MiB".into());
    }
    if read(path)?.as_deref() != expected {
        return Err("The file changed outside Ktrlr. Reload before saving; your draft is still here.".into());
    }
    let parent = path.parent().ok_or("File needs a parent directory")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    // Resolve symlinks so replacing the file does not replace the link itself.
    let target = if expected.is_some() { crate::persist::resolve_target(path).map_err(|e| e.to_string())? } else { path.to_owned() };
    let temp = target.with_file_name(format!(".ktrlr-write-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp).map_err(|e| e.to_string())?;
        if expected.is_some() {
            f.set_permissions(std::fs::metadata(&target).map_err(|e| e.to_string())?.permissions()).map_err(|e| e.to_string())?;
        }
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        // A link to a missing file reads as no file, and the rename would replace it.
        if read(&target)?.as_deref() != expected || (expected.is_none() && std::fs::symlink_metadata(&target).is_ok()) {
            return Err("The file changed while saving. Reload before saving.".into());
        }
        std::fs::rename(&temp, &target).map_err(|e| e.to_string())
    })();
    let _ = std::fs::remove_file(temp);
    result
}

/// Reads off the UI thread: the text, or null when absent.
pub fn read_with(on: Option<String>, path: String, read: impl FnOnce(Option<&str>, &str) -> ReadResult + Send + 'static) -> async_channel::Receiver<ReadResult> {
    let (rx, work) = join_read(on, path, read);
    if let Some(work) = work {
        crate::mods::off_window_thread(work);
    }
    rx
}

/// Waits for the read of this file that is already under way, or returns the work that does it.
fn join_read(on: Option<String>, path: String, read: impl FnOnce(Option<&str>, &str) -> ReadResult + Send + 'static) -> (async_channel::Receiver<ReadResult>, Option<impl FnOnce() + Send + 'static>) {
    let (tx, rx) = async_channel::bounded(1);
    let key = (on, path);
    match READS.lock().unwrap().entry(key.clone()) {
        Entry::Occupied(mut entry) => {
            entry.get_mut().push(tx);
            return (rx, None);
        }
        Entry::Vacant(entry) => entry.insert(vec![tx]),
    };
    let work = move || {
        let result = read(key.0.as_deref(), &key.1);
        let waiting = READS.lock().unwrap().remove(&key).unwrap_or_default();
        for tx in waiting {
            let _ = tx.try_send(result.clone());
        }
    };
    (rx, Some(work))
}

fn write_in_namespace(path: &Path, text: &str, expected: Option<&str>, distro: Option<&str>) -> Result<(), String> {
    if let Some(guest) = distro.and_then(|d| crate::wsl::guest_path(path, d)) {
        let _guard = WRITES.lock().map_err(|e| e.to_string())?;
        if text.len() as u64 > LIMIT || expected.is_some_and(|s| s.len() as u64 > LIMIT) {
            return Err("Text file exceeds 1 MiB".into());
        }
        crate::wsl::write_text(&guest, text, expected)
    } else {
        write(path, text, expected)
    }
}

pub fn write_text(path: String, text: String, expected: Option<String>) -> impl std::future::Future<Output = Result<HostValue, HostError>> + Send {
    let (tx, rx) = async_channel::bounded(1);
    crate::mods::off_window_thread(move || {
        // Guest writes must retain POSIX permissions; do not save through UNC.
        let _ = tx.send_blocking(write_in_namespace(Path::new(&path), &text, expected.as_deref(), crate::wsl::active()));
    });
    async move {
        rx.recv().await.map_err(|e| HostError::new(e.to_string()))?.map_err(HostError::new)?;
        Ok(HostValue::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guest_write_paths_preserve_linux_names_and_leave_host_files_native() {
        let host = Path::new(r"C:\Ktrlr\settings.json");
        let literal = Path::new(r"/home/alice/back\slash.txt");
        assert_eq!(crate::wsl::guest_path(host, "Ubuntu"), None);
        assert_eq!(crate::wsl::guest_path(literal, "Ubuntu").as_deref(), literal.to_str());
    }

    #[test]
    fn creates_updates_and_rejects_stale_text() {
        let root = crate::test_scratch("files");
        let path = root.join(".brain/todo.md");
        assert_eq!(read(&path).unwrap(), None);
        write(&path, "- [ ] Task\n", None).unwrap();
        assert!(write(&path, "overwrite", None).is_err());
        write(&path, "- [x] Task\n", Some("- [ ] Task\n")).unwrap();
        assert!(write(&path, "stale", Some("- [ ] Task\n")).is_err());
        assert_eq!(read(&path).unwrap().unwrap(), "- [x] Task\n");
    }

    #[cfg(unix)]
    #[test]
    fn creating_a_file_leaves_a_link_to_a_missing_file_alone() {
        let root = crate::test_scratch("files-link");
        let link = root.join("settings.json");
        std::os::unix::fs::symlink(root.join("gone.json"), &link).unwrap();
        assert!(write(&link, "{}", None).is_err());
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        write(&root.join("new.json"), "{}", None).unwrap();
        let names: std::collections::BTreeSet<_> = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(names, ["new.json", "settings.json"].map(str::to_owned).into(), "no temporary file stays");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_a_fifo_is_rejected_without_waiting_for_a_writer() {
        use std::{
            ffi::CString,
            os::unix::{ffi::OsStrExt, fs::symlink},
            time::Duration,
        };
        let root = crate::test_scratch("preview-fifo");
        let fifo = root.join("pipe");
        let path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        let link = root.join("preview");
        symlink(fifo, &link).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(read(&link));
        });
        let result = rx.recv_timeout(Duration::from_secs(2));
        assert_eq!(result.unwrap().unwrap_err(), "Not a regular file");
    }

    #[test]
    fn a_failed_read_answers_everyone_who_waited_and_the_next_read_starts_again() {
        let path = "failed-preview-test".to_string();
        let (first, work) = join_read(None, path.clone(), |_, _| Err("no access".into()));
        let (second, duplicate) = join_read(None, path.clone(), |_, _| Ok(None));
        assert!(duplicate.is_none(), "the second read waits for the first");
        work.expect("the first read does the work")();
        assert_eq!(first.try_recv().unwrap(), Err("no access".into()));
        assert_eq!(second.try_recv().unwrap(), Err("no access".into()));
        let again = read_with(None, path, |_, _| Ok(Some("back".into())));
        assert_eq!(again.try_recv().unwrap().unwrap().as_deref(), Some("back"));
    }

    #[test]
    fn same_file_reads_share_outstanding_work_only_on_the_same_machine() {
        let path = "duplicate-preview-test".to_string();
        let (first, work) = join_read(None, path.clone(), |_, _| Ok(Some("first".into())));
        let (second, duplicate) = join_read(None, path.clone(), |_, _| Ok(Some("duplicate".into())));
        assert!(duplicate.is_none(), "the second read waits for the first");
        let remote = read_with(Some("remote".into()), path.clone(), |_, _| Ok(Some("remote".into())));
        work.expect("the first read does the work")();
        assert_eq!(first.recv_blocking().unwrap().unwrap().as_deref(), Some("first"));
        assert_eq!(second.recv_blocking().unwrap().unwrap().as_deref(), Some("first"));
        assert_eq!(remote.recv_blocking().unwrap().unwrap().as_deref(), Some("remote"));
        let again = read_with(None, path, |_, _| Ok(Some("new".into())));
        assert_eq!(again.recv_blocking().unwrap().unwrap().as_deref(), Some("new"));
    }
}
