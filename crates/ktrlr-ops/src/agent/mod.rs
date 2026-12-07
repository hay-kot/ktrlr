//! Agent ops: the layer for coding agents, built on core. Sessions are repo
//! checkouts with their agent and shell terminals. Agent code may use core;
//! core never uses agent code.

pub mod agents;
pub mod conversation;
pub mod diff;
pub mod drive;
pub mod notifications;
pub mod pins;
pub mod repos;
pub mod reviews;
pub mod rules;
pub mod schedules;
pub mod sessions;
pub mod hive;
pub mod setup;
pub mod tags;
pub mod workspaces;
