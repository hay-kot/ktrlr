//! Agent ops: the layer for coding agents, built on core. Sessions are repo
//! checkouts with their agent and shell terminals. Agent code may use core;
//! core never uses agent code.

pub mod actions;
pub mod agents;
pub mod conversation;
pub mod cloud;
pub mod diff;
pub mod drive;
pub mod memory;
pub mod pieces;
pub mod plugin_bindings;
pub mod plugin_installs;
pub mod plugin_secrets;
pub mod plugins;
pub mod repos;
pub mod reviews;
pub mod rules;
pub mod schedules;
pub mod sessions;
pub mod setup;
pub mod tasks;
pub mod terminals;
pub mod workspaces;
