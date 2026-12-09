//! What starting and reaching the daemon needs from the OS. Windows 10 1803+
//! has AF_UNIX sockets, so both sides speak the same socket protocol.

use std::io;
use std::path::Path;
use std::process::Command;

/// The daemon connection.
#[cfg(unix)]
pub use std::os::unix::net::UnixStream as Stream;
/// The daemon connection.
#[cfg(windows)]
pub use uds_windows::UnixStream as Stream;

/// Whether a failed connect means no daemon listens on the socket path, so a
/// client may start one. Windows' AF_UNIX answers a path with no socket file
/// with WSAENETDOWN (10050), not ENOENT.
pub(crate) fn no_daemon_at(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) || (cfg!(windows) && e.kind() == io::ErrorKind::NetworkDown)
}

/// Whether a daemon holds `daemon.lock` at `path`, starting, serving or stopping. The probe takes the lock for an instant when it is
/// free, so a daemon started by hand outside `start.lock` at that instant could lose it.
pub(crate) fn lock_held(path: &Path) -> bool {
    std::fs::OpenOptions::new().write(true).open(path).is_ok_and(|file| matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

/// Creates `path` and its parents; on Unix only the user may enter the last one.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Lets the daemon outlive the client that starts it and the terminal it runs in.
#[cfg(unix)]
pub(crate) fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe and the closure does nothing else.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
}

/// Lets the daemon outlive the client that starts it and the console it runs in.
/// CREATE_NO_WINDOW, not DETACHED_PROCESS: the daemon gets a console nobody
/// sees, and the git, hc and ssh it starts share it instead of each opening a
/// window of its own.
#[cfg(windows)]
pub(crate) fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    keep_std_handles_from_children();
    command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
}

/// Rust starts every child with handle inheritance on, so the daemon would get this client's stdout and stderr,
/// inheritable as its parent passed them, and hold them open for its whole life: whoever reads this client's output
/// to its end (a shell's `$(ktrl ...)`, a test's `output()`) would wait for the daemon to exit. A child that is
/// meant to share them still gets them: std duplicates an inheritable copy for `Stdio::inherit`.
#[cfg(windows)]
fn keep_std_handles_from_children() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle has no preconditions; SetHandleInformation gets only a handle it answered, and a
        // failure leaves the flag as it was.
        unsafe {
            let handle = GetStdHandle(which);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_socket_path_with_no_file_means_no_daemon() {
        let missing = std::env::temp_dir().join(format!("ktrlr-client-{}-absent.sock", std::process::id()));
        let error = Stream::connect(missing).err().expect("nothing listens there");
        assert!(no_daemon_at(&error), "{error:?} ({:?})", error.raw_os_error());
    }
}
