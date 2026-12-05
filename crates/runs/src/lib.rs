//! Runs: one record for a piece of background work the daemon does. A run has
//! steps, and each log line belongs to a step. This crate keeps the records
//! and their log in SQLite and applies retention. It starts no processes: the
//! daemon runs the work and writes what happens here.

mod model;
mod store;

pub use model::{Links, LogLine, Run, RunDetail, RunError, Status, Step, StepStatus, Stream, Timestamp};
pub use store::{LOG_CAP_BYTES, LogPage, NewLine, RunFilter, RunStore, RETAINED_RUNS, new_id};
