//! What every domain store and the core ops share: timestamps, cron expressions, tag rules, random ids, machine names, and the pin and
//! notification records.

pub mod cron;
mod ids;
pub mod notifications;
pub mod pins;
pub mod tags;
mod timestamp;

pub use ids::{random_chars, random_id};
pub use timestamp::Timestamp;

/// The machine name a daemon gives its own records. Another machine's records
/// carry that machine's name once the local daemon reaches remote daemons.
pub const LOCAL_MACHINE: &str = "local";
