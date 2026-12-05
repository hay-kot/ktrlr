use ktrlr_proto::{ErrorKind, Paths, RpcError};
use serde_json::Value;

fn unsupported() -> RpcError {
    RpcError::new(
        ErrorKind::Unavailable,
        "the ktrl daemon does not run on Windows yet",
    )
}

pub struct Client;

impl Client {
    pub fn call(&mut self, _method: &str, _params: Value) -> Result<Value, RpcError> {
        Err(unsupported())
    }
}

pub fn connect(_paths: &Paths, _caller: Option<String>) -> Result<Client, RpcError> {
    Err(unsupported())
}

pub fn connect_existing(_paths: &Paths) -> Result<Client, RpcError> {
    Err(unsupported())
}

pub fn stop(_paths: &Paths) -> Result<bool, RpcError> {
    Err(unsupported())
}
