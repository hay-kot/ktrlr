use ktrlr_proto::{ErrorKind, Paths, RpcError, SubscribeResult, Topic};
use serde_json::Value;

use crate::{Connected, Launcher, Notice};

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

    pub fn subscribe(self, _topics: Vec<Topic>) -> Result<(SubscribeResult, Events), RpcError> {
        Err(unsupported())
    }
}

pub struct Events;

impl Events {
    pub fn next(&mut self) -> Result<Notice, RpcError> {
        Err(unsupported())
    }
}

pub fn connect(
    _paths: &Paths,
    _launcher: Option<&Launcher>,
    _client: &str,
    _caller: Option<String>,
    _token: Option<String>,
) -> Result<(Client, Connected), RpcError> {
    Err(unsupported())
}

pub fn connect_existing(_paths: &Paths, _client: &str) -> Result<Client, RpcError> {
    Err(unsupported())
}

pub fn stop(_paths: &Paths, _client: &str) -> Result<bool, RpcError> {
    Err(unsupported())
}
