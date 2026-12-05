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
    stop_when_gone(&daemon);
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

/// `KTRLR_DAEMON_EXIT_WITH=<pid>`: stop once that process is gone. Dev builds
/// of the app, `scripts/capture` and tests set it, because the daemon runs in
/// its own session and would otherwise outlive a killed app or test run.
fn stop_when_gone(daemon: &Daemon) {
    let Some(pid) = std::env::var("KTRLR_DAEMON_EXIT_WITH").ok().and_then(|v| v.parse::<libc::pid_t>().ok()).filter(|pid| *pid > 0) else {
        return;
    };
    let daemon = daemon.clone();
    std::thread::spawn(move || {
        while alive(pid) {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        tracing::info!(pid, "the process this daemon exits with is gone; stopping");
        daemon.stop();
    });
}

fn alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    let exists = unsafe { libc::kill(pid, 0) } == 0;
    exists || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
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

    #[test]
    fn a_socket_path_over_the_limit_is_refused_with_its_length() {
        let long = Path::new("/tmp").join("x".repeat(SUN_PATH_MAX));
        let error = check_socket_path(&long).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Invalid);
        assert!(error.message.contains(&SUN_PATH_MAX.to_string()));
        assert!(check_socket_path(Path::new("/tmp/d.sock")).is_ok());
    }

    #[test]
    fn a_second_lock_on_the_same_file_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.lock");
        let first = take_lock(&path).unwrap();
        assert_eq!(take_lock(&path).unwrap_err().kind(), ErrorKind::Unavailable);
        drop(first);
        assert!(take_lock(&path).is_ok());
    }
}
