//! What every domain store and the core ops share: timestamps, cron expressions, tag rules, random ids, machine names, the pin and
//! notification records, and how a store opens its SQLite database.

pub mod cron;
pub mod db;
mod ids;
pub mod migration_ledger;
pub mod notifications;
pub mod pins;
pub mod tags;
mod timestamp;

pub use ids::{random_chars, random_id};
pub use timestamp::Timestamp;

/// The machine name a daemon gives its own records. Another machine's records
/// carry that machine's name once the local daemon reaches remote daemons.
pub const LOCAL_MACHINE: &str = "local";
