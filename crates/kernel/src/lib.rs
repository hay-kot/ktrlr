//! The helpers every domain store shares: timestamps, tag rules and random ids.

mod ids;
pub mod tags;
mod timestamp;

pub use ids::{random_chars, random_id};
pub use timestamp::Timestamp;
