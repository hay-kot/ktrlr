//! The script runtime of the inbox workflows. A `script` node holds the body of `function (msg, node, state, kv) { ... }`.
//! This crate compiles those bodies once, calls them one message at a time under a timeout and a memory cap, and turns what
//! they return into messages on output ports. It knows nothing of workflows, GitHub or the daemon: `kv` reaches its storage
//! through the `KvBackend` the caller gives.
//!
//! A runtime is not `Send`: it lives on the thread that made it. Values cross into and out of JavaScript as JSON text,
//! through the engine's own `JSON.parse` and `JSON.stringify`, so a message is a plain object on both sides.

mod routing;
mod runtime;

pub use routing::route;
pub use runtime::{CallOutput, Kv, KvBackend, KvWrite, OverlayKv, ScriptRuntime, ScriptSpec};

use std::time::Duration;

/// The longest key `kv` takes, in bytes.
pub const MAX_KV_KEY_BYTES: usize = 512;
/// The largest value `kv` stores, as JSON text.
pub const MAX_KV_VALUE_BYTES: usize = 4096;
/// The most output ports a script node has.
pub const MAX_OUTPUTS: usize = 16;
/// How much memory one workflow's runtime may use.
pub const MEMORY_LIMIT_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
pub const MIN_TIMEOUT: Duration = Duration::from_millis(100);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(60);
