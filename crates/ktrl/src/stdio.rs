use ktrlr_proto::{ErrorKind, Paths, RpcError};

#[cfg(unix)]
pub fn relay(paths: &Paths) -> Result<(), RpcError> {
    use std::io::{self, Write};
    use std::net::Shutdown;

    let socket = ktrlr_client::connect_raw(paths, &crate::launcher()?)?;
    let mut to_daemon = socket.try_clone().map_err(io_error)?;
    let mut from_daemon = socket.try_clone().map_err(io_error)?;

    // At stdin EOF only the write half closes: the daemon may still owe replies,
    // and it ends the stream itself once it has read EOF.
    let upstream = std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut to_daemon);
        let _ = to_daemon.shutdown(Shutdown::Write);
    });
    let mut stdout = io::stdout().lock();
    let copied = io::copy(&mut from_daemon, &mut stdout).and_then(|_| stdout.flush());
    let _ = socket.shutdown(Shutdown::Both);
    // The upstream thread may sit in a stdin read that never returns; process
    // exit ends it, so it is not joined once the daemon side is done.
    drop(upstream);
    copied.map_err(io_error)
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
