//! `app.log` in the data home: the app's log as a file, so an app started from the Dock or a desktop menu, whose
//! stderr goes nowhere, still leaves one. It sits beside `daemon.log`, is private like it, and starts over at an app
//! start once it passed `LIMIT`, as `daemon.log` does at a daemon start. While the app runs, `log::Limited` cuts it to its newest lines.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use ktrlr_proto::log::LIMIT;

pub fn path(data_home: &Path) -> PathBuf {
    data_home.join("app.log")
}

/// Opens `app.log` for appending, made 0600 in a data home made 0700 when it did not exist. A file over `LIMIT` is
/// emptied first.
pub fn open(data_home: &Path) -> io::Result<File> {
    create_private_dir(data_home)?;
    // Truncated through its own handle: on Windows an append-only handle may not set the length (access denied).
    if fs::metadata(path(data_home)).is_ok_and(|m| m.len() > LIMIT) {
        OpenOptions::new().write(true).open(path(data_home))?.set_len(0)?;
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path(data_home))?;
    // `mode` applies only when the file is created: one the person or an older build made keeps its mode otherwise.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(file)
}

pub(crate) fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// What the log writer puts down for the events `log` sends, at debug.
#[cfg(test)]
pub(crate) fn logged(log: impl FnOnce()) -> String {
    #[derive(Clone, Default)]
    struct Buffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buffer = Buffer::default();
    let out = buffer.clone();
    let subscriber = tracing_subscriber::fmt().with_max_level(tracing::Level::DEBUG).with_ansi(false).with_writer(move || ktrlr_proto::log::OneLine(out.clone())).finish();
    tracing::subscriber::with_default(subscriber, log);
    String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn scratch(name: &str) -> crate::TestScratch {
        crate::test_scratch(&format!("app-log-{name}"))
    }

    #[test]
    fn the_log_and_a_missing_data_home_are_created() {
        let root = scratch("create");
        let data = root.join("data");
        let mut file = open(&data).unwrap();
        writeln!(file, "first").unwrap();
        assert_eq!(fs::read_to_string(path(&data)).unwrap(), "first\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(path(&data)).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::metadata(&data).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_log_others_could_read_becomes_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch("mode");
        fs::write(path(&root), "old\n").unwrap();
        fs::set_permissions(path(&root), fs::Permissions::from_mode(0o644)).unwrap();
        open(&root).unwrap();
        assert_eq!(fs::metadata(path(&root)).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_log_under_the_limit_is_appended_to_and_one_over_it_starts_over() {
        let root = scratch("size");
        fs::write(path(&root), "kept\n").unwrap();
        writeln!(open(&root).unwrap(), "next").unwrap();
        assert_eq!(fs::read_to_string(path(&root)).unwrap(), "kept\nnext\n");

        File::options().write(true).open(path(&root)).unwrap().set_len(LIMIT + 1).unwrap();
        writeln!(open(&root).unwrap(), "fresh").unwrap();
        assert_eq!(fs::read_to_string(path(&root)).unwrap(), "fresh\n");

        File::options().write(true).open(path(&root)).unwrap().set_len(LIMIT).unwrap();
        open(&root).unwrap();
        assert_eq!(fs::metadata(path(&root)).unwrap().len(), LIMIT, "a log at the limit is kept, as daemon.log is");
    }
}
