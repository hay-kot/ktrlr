//! Session sharing in the app: the shares the daemons host (`state`), the Share dialog (`dialog`) and the join-request toast
//! (`request`). The app holds no sharing logic of its own: it lists shares through `share.list` and `share.changed`, and every
//! change goes through the `share.*` ops of the machine that hosts the conversation.

pub mod chat;
pub mod chat_view;
pub mod commands;
pub mod dialog;
pub mod diff;
pub mod documents;
pub mod guest_view;
pub mod join;
pub mod joined;
pub mod layouts;
pub mod owners;
pub mod people;
pub mod pictures;
pub mod proposals;
pub mod propose;
pub mod request;
pub mod state;
pub mod tasks;
pub mod threads;
pub mod tree;
pub mod typing;

pub use joined::{Joined, JoinedView};
pub use state::{Departure, Guest, JoinRequest, Share, Shares};

/// Whether the daemons say this share is over or never was. False while one that could know it has not answered.
pub fn is_gone(shares: &Shares, joined: &Joined, share: &str) -> bool {
    let machine = share.split_once('/').map_or(crate::daemon::LOCAL_MACHINE, |(machine, _)| machine);
    match shares.get(share) {
        Some(hosted) => hosted.is_over(),
        None => !joined.knows(share) && shares.loaded && joined.listed && !shares.unreachable().iter().any(|u| u.machine == machine),
    }
}
