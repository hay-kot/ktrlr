use ktrlr_proto::{ErrorKind, Paths, RpcError};

pub fn run(_paths: Paths) -> anyhow::Result<()> {
    Err(RpcError::new(ErrorKind::Unavailable, "the ktrl daemon does not run on Windows yet").into())
}
