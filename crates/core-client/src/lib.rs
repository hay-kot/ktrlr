//! A client for herdr-core's framed `hc connect` protocol. It has no UI types,
//! so a headless process can link it.

pub mod compat;
mod core;
mod frame;
pub mod labels;
pub mod lines;
pub mod pin;
pub mod startup;
pub mod types;
pub mod watch;

pub use core::{Attached, ConnectError, ConnectOptions, Core, HelloTimeout, NoReply, Paint, PaintEnd, RpcError, Stream, error_kind};
pub use frame::{AUTOMATIC_INPUT, CLOSE, CREDIT, DATA, FACTS, FOCUS, RESIZE};
