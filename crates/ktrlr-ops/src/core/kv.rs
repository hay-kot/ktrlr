//! Small JSON records under a namespace and a key, kept by a machine's daemon,
//! with compare-and-set. Any client can use them: a script, an orchestrator,
//! a mod that wants data to outlive the app or to share it with other clients.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "kv";

/// The largest value, as JSON text.
pub const MAX_VALUE_BYTES: usize = 1 << 20;
pub const MAX_KEY_LEN: usize = 256;
pub const DEFAULT_LIST_LIMIT: usize = 500;
pub const MAX_LIST_LIMIT: usize = 5000;

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

fn local_name() -> String {
    LOCAL.to_owned()
}

/// Lowercase letters, digits, `.`, `_` and `-`, starting with a letter or digit, up to 64 characters.
pub fn valid_namespace(ns: &str) -> bool {
    let mut chars = ns.chars();
    ns.len() <= 64 && chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

fn check_place(ns: &str, key: Option<&str>, machine: &str) -> Result<(), RpcError> {
    if !valid_namespace(ns) {
        return Err(invalid(format!("namespace {ns:?} must be lowercase letters, digits, '.', '_' or '-', up to 64 characters")));
    }
    if key.is_some_and(|k| k.is_empty() || k.len() > MAX_KEY_LEN) {
        return Err(invalid(format!("a key is 1 to {MAX_KEY_LEN} bytes")));
    }
    if machine.trim().is_empty() {
        return Err(invalid("machine is empty"));
    }
    Ok(())
}

/// One record. A key never written has version 0 and a null value. Deleting keeps the version, so a compare-and-set never mistakes a new record for an old one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct KvEntry {
    /// The machine whose daemon keeps it.
    pub machine: String,
    pub ns: String,
    pub key: String,
    /// Any JSON; null when the key was never written or was deleted.
    pub value: Value,
    /// Rises by one with each set or delete; 0 for a key never written.
    pub version: u64,
    /// When it last changed, in ms since the epoch; null for a key never written.
    pub updated_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct KvKeyIn {
    /// The namespace: lowercase letters, digits, '.', '_' or '-', up to 64 characters.
    #[arg(index = 1)]
    pub ns: String,
    #[arg(index = 2)]
    pub key: String,
    /// The machine whose daemon keeps it. Default: local, the daemon's own machine.
    #[serde(default = "local_name")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for KvKeyIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_place(&self.ns, Some(&self.key), &self.machine)
    }
}

pub struct KvGet;

impl Op for KvGet {
    const SPEC: Spec = Spec {
        name: "kv.get",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Read a key/value record and its version",
        guidance: "Answer with the record under ns and key on the machine. A key never written has version 0 and a null value; a deleted one keeps its version. \
                   Give the version to kv.set or kv.delete to change it only if nobody changed it since.",
    };
    type In = KvKeyIn;
    type Out = KvEntry;
}

fn parse_json(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|e| format!("not JSON: {e} (quote a string: '\"text\"')"))
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct KvSetIn {
    #[arg(index = 1)]
    pub ns: String,
    #[arg(index = 2)]
    pub key: String,
    /// The value, any JSON other than null (kv.delete removes). On the command line, JSON text: quote a string as '"text"'.
    #[arg(index = 3, value_parser = parse_json)]
    pub value: Value,
    /// Write only if the record is at this version now: 0 for a key never written. Without it, the write always applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub version: Option<u64>,
    /// The machine whose daemon keeps it. Default: local.
    #[serde(default = "local_name")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for KvSetIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_place(&self.ns, Some(&self.key), &self.machine)?;
        if self.value.is_null() {
            return Err(invalid("value is null: use kv.delete to remove a record"));
        }
        if serde_json::to_string(&self.value).map_or(true, |text| text.len() > MAX_VALUE_BYTES) {
            return Err(invalid(format!("a value is at most {MAX_VALUE_BYTES} bytes of JSON")));
        }
        Ok(())
    }
}

pub struct KvSet;

impl Op for KvSet {
    const SPEC: Spec = Spec {
        name: "kv.set",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Write a key/value record, optionally only at a known version",
        guidance: "Store value under ns and key on the machine and answer the record with its new version. \
                   With version, the write applies only when the record is at that version now (0: never written), else it is a conflict and nothing changes: \
                   read with kv.get, merge, and try again. That makes claims and leases safe between clients.",
    };
    type In = KvSetIn;
    type Out = KvEntry;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct KvDeleteIn {
    #[arg(index = 1)]
    pub ns: String,
    #[arg(index = 2)]
    pub key: String,
    /// Delete only if the record is at this version now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub version: Option<u64>,
    /// The machine whose daemon keeps it. Default: local.
    #[serde(default = "local_name")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for KvDeleteIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_place(&self.ns, Some(&self.key), &self.machine)
    }
}

pub struct KvDelete;

impl Op for KvDelete {
    const SPEC: Spec = Spec {
        name: "kv.delete",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Delete a key/value record, optionally only at a known version",
        guidance: "Remove the value under ns and key and answer the record, now null, with its new version. \
                   With version, it applies only when the record is at that version now, else it is a conflict. Deleting a key with no value changes nothing.",
    };
    type In = KvDeleteIn;
    type Out = KvEntry;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct KvListIn {
    /// The namespace.
    #[arg(index = 1)]
    pub ns: String,
    /// Only keys that start with this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub prefix: Option<String>,
    /// The most records to answer, by key. Default: 500, at most 5000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub limit: Option<usize>,
    /// The machine whose daemon keeps them. Default: local.
    #[serde(default = "local_name")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
}

impl Validate for KvListIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_place(&self.ns, None, &self.machine)?;
        if self.limit.is_some_and(|l| l == 0 || l > MAX_LIST_LIMIT) {
            return Err(invalid(format!("limit is 1 to {MAX_LIST_LIMIT}")));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct KvListOut {
    /// The records that hold a value, by key.
    pub entries: Vec<KvEntry>,
    /// True when more records match than limit.
    pub more: bool,
}

pub struct KvList;

impl Op for KvList {
    const SPEC: Spec = Spec {
        name: "kv.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the key/value records of a namespace",
        guidance: "Answer the records of ns on the machine that hold a value, by key, with their values and versions. prefix narrows the keys.",
    };
    type In = KvListIn;
    type Out = KvListOut;
}
