use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

use ktrlr_proto::{ErrorKind, Paths, RpcError};

use crate::{Daemon, DaemonOptions};

/// The longest socket path `sun_path` holds, without the terminating NUL.
const SUN_PATH_MAX: usize = if cfg!(target_os = "macos") { 103 } else { 107 };

/// Runs the daemon until `daemon.stop`: takes `daemon.lock`, refuses when
/// another daemon answers on the socket, replaces a stale socket file, binds
/// and serves.
pub fn run(paths: Paths) -> anyhow::Result<()> {
    check_socket_path(&paths.socket)?;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&paths.run_dir)?;
    let _lock = take_lock(&paths.run_dir.join("daemon.lock"))?;

    if UnixStream::connect(&paths.socket).is_ok() {
        return Err(RpcError::new(ErrorKind::Unavailable, format!("a daemon already answers on {}", paths.socket.display())).into());
    }
    let log = crate::init_logging(&crate::Config::default());
    let mut options = DaemonOptions::new(paths.clone());
    options.on_config = Some(std::sync::Arc::new(move |config| log.apply(config)));
    options.machines = Some(std::sync::Arc::new(crate::HcMachines::pinned()));
    let daemon = Daemon::open(options)?;
    stop_when_gone(&daemon, paths.socket.clone());
    // The lock proves no daemon of ours is running, so a file that does not
    // answer is left over from a crash.
    match fs::remove_file(&paths.socket) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let listener = UnixListener::bind(&paths.socket)?;
    let served = daemon.serve(listener);
    let _ = fs::remove_file(&paths.socket);
    served
}

/// How often the exit-with watch looks at its process.
const WATCH_POLL: std::time::Duration = std::time::Duration::from_secs(1);
/// How long a stop that does not finish gets before the daemon exits anyway.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// `KTRLR_DAEMON_EXIT_WITH=<pid>`: stop once that process is gone. Dev builds
/// of the app, `scripts/capture` and tests set it, because the daemon runs in
/// its own session and would otherwise outlive a killed app or test run.
fn stop_when_gone(daemon: &Daemon, socket: std::path::PathBuf) {
    let Some(pid) = std::env::var("KTRLR_DAEMON_EXIT_WITH").ok().and_then(|v| v.parse::<libc::pid_t>().ok()).filter(|pid| *pid > 0) else {
        return;
    };
    let daemon = daemon.clone();
    std::thread::spawn(move || {
        let exiting = daemon.clone();
        let stop = move || daemon.stop();
        let exit = move || {
            exiting.kill_forwards();
            let _ = fs::remove_file(&socket);
            std::process::exit(0);
        };
        exit_when_gone(pid, WATCH_POLL, STOP_GRACE, stop, exit);
    });
}

/// Waits for `pid` to go, runs `stop`, and runs `exit` if the process is still there after `grace`.
/// A graceful stop takes locks and joins threads, so a busy daemon can hang in it; this watch exists
/// to end an orphan, so it does not depend on `stop` finishing.
fn exit_when_gone(pid: libc::pid_t, poll: std::time::Duration, grace: std::time::Duration, stop: impl FnOnce() + Send + 'static, exit: impl FnOnce()) {
    while alive(pid) {
        std::thread::sleep(poll);
    }
    tracing::info!(pid, "the process this daemon exits with is gone; stopping");
    std::thread::spawn(stop);
    std::thread::sleep(grace);
    tracing::warn!(pid, "the daemon did not stop in time; exiting");
    exit();
}

/// A process that exited and is not yet reaped by its parent still answers signal 0, so it counts as gone.
fn alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    let exists = unsafe { libc::kill(pid, 0) } == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    exists && !is_zombie(pid)
}

#[cfg(target_os = "linux")]
fn is_zombie(pid: libc::pid_t) -> bool {
    // The state is the first field after the command name, which is in parentheses and may hold anything.
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')))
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

fn check_socket_path(socket: &Path) -> Result<(), RpcError> {
    use std::os::unix::ffi::OsStrExt;
    let len = socket.as_os_str().as_bytes().len();
    if len > SUN_PATH_MAX {
        return Err(RpcError::new(
            ErrorKind::Invalid,
            format!("socket path {} is {len} bytes; this system allows {SUN_PATH_MAX}", socket.display()),
        )
        .hint("set KTRLR_SOCKET to a shorter path"));
    }
    Ok(())
}

/// The lock lives as long as the returned file.
fn take_lock(path: &Path) -> Result<File, RpcError> {
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(path).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot open {}: {e}", path.display())))?;
    // SAFETY: flock takes a descriptor that `file` keeps open for the call.
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    if !locked {
        return Err(RpcError::new(ErrorKind::Unavailable, format!("another ktrl daemon holds {}", path.display())));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A child forked while the lock test holds its flock keeps the lock until it execs, so the tests that start children and that one take turns.
    static FORKS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_socket_path_over_the_limit_is_refused_with_its_length() {
        let long = Path::new("/tmp").join("x".repeat(SUN_PATH_MAX));
        let error = check_socket_path(&long).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Invalid);
        assert!(error.message.contains(&SUN_PATH_MAX.to_string()));
        assert!(check_socket_path(Path::new("/tmp/d.sock")).is_ok());
    }

    #[test]
    fn a_process_that_exited_but_is_not_reaped_is_not_alive() {
        let _turn = FORKS.lock().unwrap_or_else(|e| e.into_inner());
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id() as libc::pid_t;
        assert!(alive(std::process::id() as libc::pid_t));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while alive(pid) {
            assert!(std::time::Instant::now() < until, "a zombie still counts as alive");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Not reaped yet: signal 0 still succeeds, the zombie check is what said it is gone.
        assert!(unsafe { libc::kill(pid, 0) } == 0);
        child.wait().unwrap();
        assert!(!alive(pid));
    }

    #[test]
    fn the_watch_exits_the_process_when_a_busy_stop_never_finishes() {
        let _turn = FORKS.lock().unwrap_or_else(|e| e.into_inner());
        let mut parent = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let pid = parent.id() as libc::pid_t;
        let (exited, exit_seen) = std::sync::mpsc::channel();
        let (never, blocked) = std::sync::mpsc::channel::<()>();
        let poll = std::time::Duration::from_millis(20);
        std::thread::spawn(move || exit_when_gone(pid, poll, std::time::Duration::from_millis(200), move || {
            let _ = blocked.recv();
        }, move || exited.send(()).unwrap()));

        assert!(exit_seen.recv_timeout(std::time::Duration::from_millis(500)).is_err(), "the watch fired while its process lived");
        parent.kill().unwrap();
        parent.wait().unwrap();
        exit_seen.recv_timeout(std::time::Duration::from_secs(10)).expect("the watch must exit the process although stop hangs");
        drop(never);
    }

    #[test]
    fn a_second_lock_on_the_same_file_fails() {
        let _turn = FORKS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.lock");
        let first = take_lock(&path).unwrap();
        assert_eq!(take_lock(&path).unwrap_err().kind(), ErrorKind::Unavailable);
        drop(first);
        // A child that another test module forked can share the descriptor until it execs, outside FORKS:
        // the lock must come free soon, not at once.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while take_lock(&path).is_err() {
            assert!(std::time::Instant::now() < deadline, "the lock stayed held after its file dropped");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
