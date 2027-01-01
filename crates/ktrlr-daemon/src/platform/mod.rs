//! Running the daemon as a process: its lock, its socket and the exit-with
//! watch. Windows 10 1803+ has AF_UNIX sockets, so both sides serve the same
//! socket protocol; the OS modules hold what differs.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::time::Duration;

use ktrlr_proto::{ErrorKind, Paths, RpcError};

use crate::{Daemon, DaemonOptions};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

/// The daemon's socket and its connections.
pub use os::{Listener, Stream};
pub(crate) use os::{READ_POLL, alive, boot_id, create_private_dir, is_own, peer_pid, pid_namespace, shell_command, started_at, user_id};

/// Runs the daemon until `daemon.stop`: takes `daemon.lock`, refuses when
/// another daemon answers on the socket, replaces a stale socket file, binds
/// and serves.
pub fn run(paths: Paths) -> anyhow::Result<()> {
    os::close_inherited_files();
    check_socket_path(&paths.socket)?;
    os::create_private_dir(&paths.run_dir)?;
    let _lock = take_lock(&paths.run_dir.join("daemon.lock"))?;

    if Stream::connect(&paths.socket).is_ok() {
        return Err(RpcError::new(ErrorKind::Unavailable, format!("a daemon already answers on {}", paths.socket.display())).into());
    }
    // The lock proves no daemon of ours is running, so a file that does not
    // answer is left over from a crash.
    match std::fs::remove_file(&paths.socket) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    // Bound before the daemon opens, which can take seconds on a loaded machine: a client that connects meanwhile waits in the
    // backlog for its hello reply. A socket that is missing while daemon.lock is held made the next starter spawn a daemon that
    // lost the lock and exited.
    let listener = Listener::bind(&paths.socket)?;
    os::make_socket_private(&paths.socket)?;
    let log = crate::init_logging(&crate::Config::default(), paths.log());
    let mut options = DaemonOptions::new(paths.clone());
    options.on_config = Some(std::sync::Arc::new(move |config| log.apply(config)));
    let core = std::sync::Arc::new(crate::CoreLink::pinned());
    options.machines = Some(std::sync::Arc::new(crate::HcMachines::pinned(core.clone())));
    options.core = Some(core);
    let daemon = match Daemon::open(options) {
        Ok(daemon) => daemon,
        Err(e) => {
            let _ = std::fs::remove_file(&paths.socket);
            return Err(e);
        }
    };
    stop_when_gone(&daemon, paths.socket.clone());
    let served = daemon.serve(listener);
    let _ = std::fs::remove_file(&paths.socket);
    served
}

/// How often the exit-with watch looks at its process.
const WATCH_POLL: Duration = Duration::from_secs(1);
/// How long a stop that does not finish gets before the daemon exits anyway.
const STOP_GRACE: Duration = Duration::from_secs(5);

/// `KTRLR_DAEMON_EXIT_WITH=<pid>`: stop once that process is gone. Dev builds
/// of the app, `scripts/capture` and tests set it, because the daemon runs
/// detached and would otherwise outlive a killed app or test run.
fn stop_when_gone(daemon: &Daemon, socket: std::path::PathBuf) {
    let Some(pid) = std::env::var("KTRLR_DAEMON_EXIT_WITH").ok().and_then(|v| v.parse::<u32>().ok()).filter(|pid| *pid > 0) else {
        return;
    };
    let daemon = daemon.clone();
    std::thread::spawn(move || {
        let exiting = daemon.clone();
        let stop = move || daemon.stop();
        let exit = move || {
            exiting.kill_children();
            let _ = std::fs::remove_file(&socket);
            std::process::exit(0);
        };
        exit_when_gone(pid, WATCH_POLL, STOP_GRACE, stop, exit);
    });
}

/// Waits for `pid` to go, runs `stop`, and runs `exit` if the process is still there after `grace`.
/// A graceful stop takes locks and joins threads, so a busy daemon can hang in it; this watch exists
/// to end an orphan, so it does not depend on `stop` finishing.
fn exit_when_gone(pid: u32, poll: Duration, grace: Duration, stop: impl FnOnce() + Send + 'static, exit: impl FnOnce()) {
    while os::alive(pid) {
        std::thread::sleep(poll);
    }
    tracing::info!(pid, "the process this daemon exits with is gone; stopping");
    std::thread::spawn(stop);
    std::thread::sleep(grace);
    tracing::warn!(pid, "the daemon did not stop in time; exiting");
    exit();
}

fn check_socket_path(socket: &Path) -> Result<(), RpcError> {
    let len = os::socket_path_len(socket);
    if len > os::SOCKET_PATH_MAX {
        return Err(
            RpcError::new(ErrorKind::Invalid, format!("socket path {} is {len} bytes; this system allows {}", socket.display(), os::SOCKET_PATH_MAX)).hint("set KTRLR_SOCKET to a shorter path")
        );
    }
    Ok(())
}

/// The lock lives as long as the returned file.
fn take_lock(path: &Path) -> Result<File, RpcError> {
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(path).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot open {}: {e}", path.display())))?;
    if file.try_lock().is_err() {
        // Conflict, so its exit code tells a starter that this daemon lost the race, not that it failed (ktrlr-client start_daemon).
        return Err(RpcError::new(ErrorKind::Conflict, format!("another ktrl daemon holds {}", path.display())));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A child forked while the lock test holds its lock keeps it until it execs, so the tests that start children and that one take turns.
    pub(super) static FORKS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A child that runs until killed, on any OS.
    fn long_child() -> std::process::Child {
        #[cfg(unix)]
        let child = spawn::spawn(std::process::Command::new("sleep").arg("60"));
        #[cfg(windows)]
        let child = spawn::spawn(std::process::Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()));
        child.unwrap()
    }

    #[test]
    fn a_socket_path_over_the_limit_is_refused_with_its_length() {
        let long = std::env::temp_dir().join("x".repeat(os::SOCKET_PATH_MAX));
        let error = check_socket_path(&long).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Invalid);
        assert!(error.message.contains(&os::SOCKET_PATH_MAX.to_string()));
        assert!(check_socket_path(&std::env::temp_dir().join("d.sock")).is_ok());
    }

    #[test]
    fn a_running_process_is_alive_and_a_killed_one_is_not() {
        let _turn = crate::lock(&FORKS);
        assert!(os::alive(std::process::id()));
        let mut child = long_child();
        let pid = child.id();
        assert!(os::alive(pid));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!os::alive(pid));
    }

    #[test]
    fn the_watch_exits_the_process_when_a_busy_stop_never_finishes() {
        let _turn = crate::lock(&FORKS);
        let mut parent = long_child();
        let pid = parent.id();
        let (exited, exit_seen) = std::sync::mpsc::channel();
        let (never, blocked) = std::sync::mpsc::channel::<()>();
        let poll = Duration::from_millis(20);
        std::thread::spawn(move || {
            exit_when_gone(
                pid,
                poll,
                Duration::from_millis(200),
                move || {
                    let _ = blocked.recv();
                },
                move || exited.send(()).unwrap(),
            )
        });

        assert!(exit_seen.recv_timeout(Duration::from_millis(500)).is_err(), "the watch fired while its process lived");
        parent.kill().unwrap();
        parent.wait().unwrap();
        exit_seen.recv_timeout(Duration::from_secs(10)).expect("the watch must exit the process although stop hangs");
        drop(never);
    }

    #[test]
    fn a_second_lock_on_the_same_file_fails() {
        let _turn = crate::lock(&FORKS);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.lock");
        let first = take_lock(&path).unwrap();
        // Conflict: a starter reads the exit code it gives to tell a lost race from a failed start.
        assert_eq!(take_lock(&path).unwrap_err().kind(), ErrorKind::Conflict);
        drop(first);
        // A child that another test module forked can share the descriptor until it execs, outside FORKS:
        // the lock must come free soon, not at once.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while take_lock(&path).is_err() {
            assert!(std::time::Instant::now() < deadline, "the lock stayed held after its file dropped");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
