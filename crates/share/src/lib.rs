//! Session sharing: a one-time code that pairs two daemons through a code server (the mailbox) with SPAKE2, an iroh
//! QUIC link between them that only the paired endpoint can open, and the share wire protocol for one conversation.
//!
//! The guest's side of a link speaks only `wire`: it never reaches a daemon socket, the op catalog or a core.

mod code;
mod diff_wire;
mod endpoint;
mod invite;
mod link;
pub mod mailbox;
mod mailbox_ws;
mod pair;
mod pake;
mod runtime;
pub mod wire;
mod words;

#[cfg(test)]
mod tests;

pub use code::{Code, CodeError, LINK_PREFIX};
pub use endpoint::{ALPN, EndpointConfig, PeerAddr, ShareEndpoint};
pub use invite::{Invite, InviteError, Ticket, TicketError};
pub use iroh::{EndpointId, RelayUrl};
pub use link::{Link, LinkError, LinkHandle, LinkReader, LinkWriter, MAX_FRAME, PathInfo};
pub use mailbox::{KnockError, Listener, Mailbox, MailboxChannel, MailboxError, MemoryMailbox, Nameplate, RefuseWhy, RoomGuest, RoomHost};
pub use mailbox_ws::{WsChannel, WsListener, WsMailbox};
pub use pair::{PairError, Paired};
pub use pake::Password;
pub use runtime::{ShareRuntime, Task};

/// A relay on this machine with a self-signed certificate, for the tests of other crates; pair it with
/// `EndpointConfig::insecure_relay_tls`. It runs on the tokio runtime that awaits this call and stops when the second value drops.
#[cfg(feature = "test-utils")]
pub async fn run_test_relay() -> (RelayUrl, Box<dyn std::any::Any>) {
    let (_map, url, server) = iroh::test_utils::run_relay_server().await.expect("a local relay starts");
    (url, Box::new(server))
}

/// Pairing: `pair::host` on the allocating side, `pair::guest` on the joining side.
pub mod pairing {
    pub use crate::pair::{guest, guest_of_invite, host};
}
