//! Ktrlr Cloud's server (`ktrlr-cloud`): a web app on top of ktrlr that shares Drive documents.
//! `.hive/design-docs/2026-12-07-ktrlr-cloud.md` has the plan. It links no daemon crate: the ktrl daemon is a
//! client of this server's HTTP API, never the other way round.

pub mod anchor;
pub mod auth;
pub mod codes;
pub mod config;
#[cfg(debug_assertions)]
mod dev_web;
pub mod documents;
pub mod guard;
pub mod health;
pub mod http;
pub mod live;
pub mod mailer;
pub mod push;
pub mod search;
pub mod server;
pub mod shares;
pub mod store;
pub mod threads;
pub mod usercontent;

pub use server::Server;
