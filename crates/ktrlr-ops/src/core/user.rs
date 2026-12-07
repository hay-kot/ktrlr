//! The person a daemon works for: `user` in its daemon.json, the OS login name when unset. Writes record it as their
//! author's user, and private memories show only in that user's lists. A name to tell people apart, not an account:
//! two people may share a login name, so it stays editable, and nothing checks it.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "machines";
pub const MAX_USER_LEN: usize = 64;

fn local_name() -> String {
    LOCAL.to_owned()
}

/// Why `name` cannot be a user name, or Ok.
pub fn check_user(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("a user name cannot be empty".into());
    }
    if name.chars().count() > MAX_USER_LEN {
        return Err(format!("a user name has at most {MAX_USER_LEN} characters"));
    }
    if name.chars().any(|c| c.is_control() || c == '/') {
        return Err("a user name has no slash or control characters".into());
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct UserShowIn {
    /// The machine whose daemon to ask. Default: local, the daemon's own machine.
    #[serde(default = "local_name")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for UserShowIn {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UserOut {
    pub machine: String,
    /// The user the daemon works for now.
    pub user: String,
    /// Whether daemon.json sets it. False means it is the OS login name.
    pub configured: bool,
    /// The OS login name of the daemon, the user when daemon.json sets none.
    pub login: String,
}

pub struct UserShow;

impl Op for UserShow {
    const SPEC: Spec = Spec {
        name: "user.show",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Show the user a machine's daemon works for",
        guidance: "Answer the user: daemon.json's user, else the daemon's OS login name (configured false). \
                   Memories and other writes record it as their author's user, and private memories show only in its lists. \
                   It tells people apart; it is no account and nothing checks it.",
    };
    type In = UserShowIn;
    type Out = UserOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct UserSetIn {
    /// The user name: anything that tells you apart from the people you share machines with.
    #[arg(index = 1)]
    pub user: String,
    /// The machine whose daemon.json to change. Default: local, the daemon's own machine.
    #[serde(default = "local_name")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for UserSetIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_user(&self.user).map_err(|e| RpcError::new(ErrorKind::Invalid, e))
    }
}

pub struct UserSet;

impl Op for UserSet {
    const SPEC: Spec = Spec {
        name: "user.set",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Set the user a machine's daemon works for",
        guidance: "Write user into that machine's daemon.json, keeping the rest of the file, and answer the user. \
                   Set it when two people share a login name, so their private memories stay apart. \
                   Memories written before keep the user they were written with.",
    };
    type In = UserSetIn;
    type Out = UserOut;
}
