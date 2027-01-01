use std::io;
use std::path::Path;
use std::process::Command;

pub use uds_windows::{UnixListener as Listener, UnixStream as Stream};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

/// Windows' `sun_path` is 108 bytes, as on Linux, without the terminating NUL.
pub(super) const SOCKET_PATH_MAX: usize = 107;

/// A shutdown from `stop` does not wake a recv blocked on another handle of the socket (`try_clone` is
/// WSADuplicateSocket), and `serve` waits for every connection thread, so connection reads wake this often
/// to look at the stop flag. The sockets are overlapped, so SO_RCVTIMEO takes effect.
pub(crate) const READ_POLL: Option<std::time::Duration> = Some(std::time::Duration::from_millis(200));

/// A parent here hands down only the handles it marks inheritable, and `ktrlr-client` unmarks its own.
pub(super) fn close_inherited_files() {}

/// The socket's path goes to the system as UTF-8.
pub(super) fn socket_path_len(socket: &Path) -> usize {
    socket.to_string_lossy().len()
}

/// Windows has no `sh`; `cmd /C` is its shell for one command line.
pub(crate) fn shell_command(line: &str) -> Command {
    let mut command = Command::new("cmd");
    command.arg("/C").arg(line);
    command
}

/// Windows has no modes; the run folder sits in the user's own profile.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

/// Windows has no modes; the socket inherits the profile folder's ACL.
pub(super) fn make_socket_private(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Windows has no such number.
pub(crate) fn user_id() -> Option<u32> {
    None
}

/// Windows keeps a user's temp folder in their own profile, whose ACL keeps others out.
pub(crate) fn is_own(_meta: &std::fs::Metadata) -> bool {
    true
}

/// Whether `pid` still runs. A process that has exited signals its handle, so
/// one that is gone but still held open by someone counts as gone.
pub(crate) fn alive(pid: u32) -> bool {
    // SAFETY: OpenProcess returns a handle or null; the handle is closed below.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        // A process of another user exists but may not be opened.
        return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
    }
    // SAFETY: `handle` is a valid process handle until CloseHandle.
    let running = unsafe { WaitForSingleObject(handle, 0) } == WAIT_TIMEOUT;
    unsafe { CloseHandle(handle) };
    running
}

/// Not asked for here, so a process id counts as the process that a program saved it for.
pub(crate) fn started_at(_pid: u32) -> Option<std::time::SystemTime> {
    None
}

/// Windows has no name for one start of the machine.
pub(crate) fn boot_id() -> Option<String> {
    None
}

/// Windows has one set of process ids.
pub(crate) fn pid_namespace() -> Option<String> {
    None
}

/// The process at the other end of a connection. `uds_windows` gives no peer credentials, so `debug.stats` lists no app on Windows.
pub(crate) fn peer_pid(_stream: &Stream) -> Option<u32> {
    None
}
