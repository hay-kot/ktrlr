//! Core ops: the domain-agnostic layer any client of the daemon can use.
//!
//! The rule: a core op's types come only from core crates (`ktrlr-proto`, `ktrlr-tasks`).
//! Core code never depends on the agent layer. A client that has nothing to do with coding agents
//! must be able to use every core op, so core help text says "caller session", not "agent".

pub mod actions;
pub mod drive;
pub mod inbox;
pub mod kv;
pub mod machines;
pub mod memory;
pub mod user;
pub mod ports;
pub mod runs;
pub mod tasks;
pub mod terminals;
pub mod workflow;
