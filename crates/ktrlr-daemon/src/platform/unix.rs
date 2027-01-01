use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

pub use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};

/// The longest socket path `sun_path` holds, without the terminating NUL.
pub(super) const SOCKET_PATH_MAX: usize = if cfg!(target_os = "macos") { 103 } else { 107 };

/// A shutdown from `stop` wakes a read blocked on any handle of the socket, so connection reads block.
pub(crate) const READ_POLL: Option<std::time::Duration> = None;

/// Closes every file but the standard streams. The daemon lives longer than whoever started it, and macOS can hand a new process a
/// pipe that another thread of its parent was just making: held here, that pipe never ends for its reader (t-tg1bjckz).
/// Only for the start of the process, before it opens a file or starts a thread.
pub(super) fn close_inherited_files() {
    let Ok(open) = std::fs::read_dir("/dev/fd") else { return };
    let inherited: Vec<libc::c_int> = open.flatten().filter_map(|entry| entry.file_name().to_str()?.parse().ok()).filter(|fd| *fd > libc::STDERR_FILENO).collect();
    for fd in inherited {
        // SAFETY: nothing in this process owns a file yet. The listing's own descriptor is closed already, which only fails here.
        unsafe { libc::close(fd) };
    }
}

pub(super) fn socket_path_len(socket: &Path) -> usize {
    use std::os::unix::ffi::OsStrExt;
    socket.as_os_str().as_bytes().len()
}

/// One command line, for the system's shell to run.
pub(crate) fn shell_command(line: &str) -> Command {
    let mut command = Command::new("sh");
    command.arg("-c").arg(line);
    command
}

/// Makes the folder, or narrows one that exists, to 0700. A folder another user owns (`KTRLR_SOCKET` in a shared place) keeps
/// its mode: changing it is not ours to do, and the socket's own mode still protects the socket.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    let meta = std::fs::metadata(path)?;
    // SAFETY: geteuid has no failure mode.
    if meta.uid() == unsafe { libc::geteuid() } && meta.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Connecting to a socket needs write permission on it, so 0600 keeps other users out whatever the umask was at bind.
pub(super) fn make_socket_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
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

/// The user the daemon runs as, by the number programs put in the names of their temp folders.
pub(crate) fn user_id() -> Option<u32> {
    // SAFETY: geteuid has no failure mode.
    Some(unsafe { libc::geteuid() })
}

/// Whether the file or folder of `meta` belongs to the user the daemon runs as.
pub(crate) fn is_own(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    Some(meta.uid()) == user_id()
}

/// A process that exited and is not yet reaped by its parent still answers signal 0, so it counts as gone.
pub(crate) fn alive(pid: u32) -> bool {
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
    match bsd_info(pid) {
        Ok(info) => info.pbi_status == libc::SZOMB,
        // Signal 0 still reaches a zombie, but its info is gone: the call fails with ESRCH.
        Err(error) => error == Some(libc::ESRCH),
    }
}

#[cfg(target_os = "macos")]
fn bsd_info(pid: libc::pid_t) -> Result<libc::proc_bsdinfo, Option<i32>> {
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: proc_bsdinfo is plain data, and proc_pidinfo writes at most `size` bytes into it.
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let read = libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, std::ptr::addr_of_mut!(info).cast(), size);
        if read == size { Ok(info) } else { Err(io::Error::last_os_error().raw_os_error()) }
    }
}

/// When the process that has `pid` now started. None when the system does not tell.
#[cfg(target_os = "macos")]
pub(crate) fn started_at(pid: u32) -> Option<SystemTime> {
    let info = bsd_info(libc::pid_t::try_from(pid).ok()?).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(info.pbi_start_tvsec))
}

/// When the process that has `pid` now started. None when the system does not tell.
#[cfg(target_os = "linux")]
pub(crate) fn started_at(pid: u32) -> Option<SystemTime> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field 22, counted from the state, which is field 3.
    let ticks: u64 = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()?;
    // SAFETY: sysconf only reads a setting.
    let per_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok().filter(|n| *n > 0)?;
    let boot: u64 = std::fs::read_to_string("/proc/stat").ok()?.lines().find_map(|line| line.strip_prefix("btime "))?.trim().parse().ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(boot + ticks / per_second))
}

/// Names this start of the machine: a process id that a program saved under another one means nothing now.
#[cfg(target_os = "macos")]
pub(crate) fn boot_id() -> Option<String> {
    let mut id = [0u8; 64];
    let mut len = id.len();
    // SAFETY: sysctlbyname writes at most `len` bytes into `id` and sets `len` to what it wrote.
    let ok = unsafe { libc::sysctlbyname(c"kern.bootsessionuuid".as_ptr(), id.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) } == 0;
    let id = std::ffi::CStr::from_bytes_until_nul(ok.then_some(&id[..])?).ok()?.to_str().ok()?;
    (!id.is_empty()).then(|| id.to_owned())
}

/// Names this start of the machine: a process id that a program saved under another one means nothing now.
#[cfg(target_os = "linux")]
pub(crate) fn boot_id() -> Option<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(id.trim().to_owned()).filter(|id| !id.is_empty())
}

/// Names the processes that the daemon's process ids are about: a container on the same machine has its own. None where there is one set.
pub(crate) fn pid_namespace() -> Option<String> {
    if cfg!(target_os = "linux") { std::fs::read_link("/proc/self/ns/pid").ok()?.into_os_string().into_string().ok() } else { None }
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
        let _turn = crate::lock(&super::super::tests::FORKS);
        let mut child = spawn::spawn(&mut std::process::Command::new("true")).unwrap();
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

    #[test]
    fn the_run_folder_and_socket_are_private_whatever_the_umask_left() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("run");
        std::fs::create_dir(&run).unwrap();
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
        create_private_dir(&run).unwrap();
        assert_eq!(mode(&run), 0o700, "an existing folder is narrowed too");
        let socket = run.join("s.sock");
        let _listener = Listener::bind(&socket).unwrap();
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o777)).unwrap();
        make_socket_private(&socket).unwrap();
        assert_eq!(mode(&socket), 0o600);
    }
}
