use ktrlr_proto::{ErrorKind, Paths, RpcError};

#[cfg(unix)]
pub fn relay(paths: &Paths) -> Result<(), RpcError> {
    use std::io;
    use std::net::Shutdown;

    let socket = ktrlr_client::connect_raw(paths, &crate::launcher()?)?;
    let mut to_daemon = socket.try_clone().map_err(io_error)?;
    let mut from_daemon = socket.try_clone().map_err(io_error)?;

    // At stdin EOF only the write half closes: the daemon may still owe replies,
    // and it ends the stream itself once it has read EOF.
    let upstream = std::thread::spawn(move || {
        let _ = pump(io::stdin().lock(), &mut to_daemon);
        let _ = to_daemon.shutdown(Shutdown::Write);
    });
    let copied = pump(&mut from_daemon, io::stdout().lock());
    let _ = socket.shutdown(Shutdown::Both);
    // The upstream thread may sit in a stdin read that never returns; process
    // exit ends it, so it is not joined once the daemon side is done.
    drop(upstream);
    copied.map_err(io_error)
}

/// Forwards each chunk as it arrives. Not `io::copy`: on Linux it takes a kernel-copy path between
/// these descriptors, and over ssh a hub's `hello` got no reply until the hub closed stdin (crates/ktrl/tests/box_ssh.rs).
#[cfg(unix)]
fn pump(mut from: impl std::io::Read, mut to: impl std::io::Write) -> std::io::Result<()> {
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        to.write_all(&buf[..n])?;
        to.flush()?;
    }
}

#[cfg(unix)]
fn io_error(e: std::io::Error) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, format!("relay failed: {e}"))
}

#[cfg(not(unix))]
pub fn relay(_paths: &Paths) -> Result<(), RpcError> {
    Err(RpcError::new(
        ErrorKind::Unavailable,
        "the ktrl daemon does not run on Windows yet",
    ))
}
