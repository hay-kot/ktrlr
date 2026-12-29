//! Session sharing in the app: the shares the daemons host (`state`), the Share dialog (`dialog`) and the join-request toast
//! (`request`). The app holds no sharing logic of its own: it lists shares through `share.list` and `share.changed`, and every
//! change goes through the `share.*` ops of the machine that hosts the conversation.

pub mod chat;
pub mod chat_view;
pub mod dialog;
pub mod guest_view;
pub mod join;
pub mod joined;
pub mod layouts;
pub mod owners;
pub mod people;
pub mod proposals;
pub mod propose;
pub mod request;
pub mod state;
pub mod tree;
pub mod typing;

pub use joined::{Joined, JoinedView};
pub use state::{Departure, Guest, JoinRequest, Share, Shares};
