use std::io;
use std::path::Path;

pub use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};

/// The longest socket path `sun_path` holds, without the terminating NUL.
pub(super) const SOCKET_PATH_MAX: usize = if cfg!(target_os = "macos") { 103 } else { 107 };

/// A shutdown from `stop` wakes a read blocked on any handle of the socket, so connection reads block.
pub(crate) const READ_POLL: Option<std::time::Duration> = None;

pub(super) fn socket_path_len(socket: &Path) -> usize {
    use std::os::unix::ffi::OsStrExt;
    socket.as_os_str().as_bytes().len()
}

pub(super) fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// The process at the other end of a connection, for `debug.stats` to find the apps.
#[cfg(target_os = "macos")]
pub(crate) fn peer_pid(stream: &Stream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: LOCAL_PEERPID writes one pid_t into a buffer of `len` bytes.
    let ok = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_LOCAL, libc::LOCAL_PEERPID, std::ptr::addr_of_mut!(pid).cast(), &mut len) } == 0;
    ok.then(|| u32::try_from(pid).ok()).flatten().filter(|pid| *pid > 0)
}

/// The process at the other end of a connection, for `debug.stats` to find the apps.
#[cfg(not(target_os = "macos"))]
pub(crate) fn peer_pid(stream: &Stream) -> Option<u32> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: ucred is plain data.
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: SO_PEERCRED writes one ucred into a buffer of `len` bytes.
        let ok = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, std::ptr::addr_of_mut!(cred).cast(), &mut len) } == 0;
        return ok.then(|| u32::try_from(cred.pid).ok()).flatten().filter(|pid| *pid > 0);
    }
    #[allow(unreachable_code)]
    {
        let _ = stream;
        None
    }
}

/// A process that exited and is not yet reaped by its parent still answers signal 0, so it counts as gone.
pub(super) fn alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    // SAFETY: signal 0 only checks that the process exists.
    let exists = unsafe { libc::kill(pid, 0) } == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    exists && !is_zombie(pid)
}

#[cfg(target_os = "linux")]
fn is_zombie(pid: libc::pid_t) -> bool {
    // The state is the first field after the command name, which is in parentheses and may hold anything.
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')))
}

#[cfg(target_os = "macos")]
fn is_zombie(pid: libc::pid_t) -> bool {
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: proc_bsdinfo is plain data, and proc_pidinfo writes at most `size` bytes into it.
    let (read, error, status) = unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let read = libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, std::ptr::addr_of_mut!(info).cast(), size);
        (read, io::Error::last_os_error().raw_os_error(), info.pbi_status)
    };
    // Signal 0 still reaches a zombie, but its info is gone: the call fails with ESRCH.
    if read == size { status == libc::SZOMB } else { error == Some(libc::ESRCH) }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn is_zombie(_pid: libc::pid_t) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_that_exited_but_is_not_reaped_is_not_alive() {
        let _turn = super::super::tests::FORKS.lock().unwrap_or_else(|e| e.into_inner());
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while alive(pid) {
            assert!(std::time::Instant::now() < until, "a zombie still counts as alive");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Not reaped yet: signal 0 still succeeds, the zombie check is what said it is gone.
        assert!(unsafe { libc::kill(pid as libc::pid_t, 0) } == 0);
        child.wait().unwrap();
        assert!(!alive(pid));
    }
}
