use ktrlr_proto::{ErrorKind, RpcError};

/// `ktrl core stdio`: the framed protocol of the hub's pinned herdr-core on stdin and stdout, for a client that reaches
/// the hub over ssh (the phone). It adds no protocol: the bytes are `hc connect`'s own.
pub fn relay() -> Result<(), RpcError> {
    let mut command = ktrlr_daemon::terminals::core_connect_command();
    let program = command.get_program().to_owned();
    let unavailable = move |e: std::io::Error| {
        RpcError::new(ErrorKind::Unavailable, format!("cannot run {}: {e}", program.to_string_lossy())).hint("start the ktrlr app once to install herdr-core, or set KTRLR_HC to an hc binary")
    };
    // On unix hc replaces this process, so nothing copies bytes and hc's exit ends the channel. Windows has no exec: hc
    // inherits the standard streams and this process waits for it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(unavailable(command.exec()))
    }
    #[cfg(not(unix))]
    {
        let status = command.status().map_err(unavailable)?;
        if status.success() { Ok(()) } else { Err(RpcError::new(ErrorKind::Unavailable, format!("hc connect ended with {status}"))) }
    }
}
