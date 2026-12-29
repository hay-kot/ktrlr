//! The shared Rust core of the ktrlr iOS app: a client of the ktrl daemon's JSON-RPC protocol, exposed to Swift through UniFFI.

pub mod asks;
pub mod chart;
pub mod chat;
pub mod commands;
pub mod conversation;
pub mod demo;
pub mod feeds;
pub mod hub;
pub mod lifecycle;
pub mod markdown;
pub mod model;
pub mod needs_you;
pub mod new_session;
pub mod new_terminal;
pub mod pairing;
pub mod parts;
pub mod past_conversations;
pub mod poke;
pub mod push;
pub mod route;
pub mod rpc;
pub mod senders;
pub mod signer;
pub mod ssh;
pub mod terminal;
pub mod terminal_question;
pub mod transcript;
pub mod transport;
pub mod tree;

uniffi::setup_scaffolding!();

/// The core's crate version and the protocol generation it speaks, for the Settings screen.
#[uniffi::export]
pub fn version() -> String {
    format!("{} (proto {})", env!("CARGO_PKG_VERSION"), ktrlr_proto::GENERATION)
}
