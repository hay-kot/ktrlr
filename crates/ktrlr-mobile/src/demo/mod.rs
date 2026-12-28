//! The demo: a ktrl daemon and a herdr-core that live in memory, so the app runs with no computer. They speak their
//! protocols over in-memory pipes, and the hub above them cannot tell the difference. Everything they show is made up, and
//! they reach no file, no network and no process.

mod commands;
mod conversation;
mod core;
mod document;
mod feeds;
mod files;
mod git;
mod keys;
mod link;
mod ops;
mod script;
mod seed;
mod sessions;
mod shell;
mod style;
mod terminals;
#[cfg(test)]
mod tests;
mod world;

use crate::hub::{Hub, HubListener, HubOptions};
use std::sync::Arc;

pub use ops::op_names;

#[uniffi::export]
impl Hub {
    /// A hub over the demo daemon. It keeps no snapshot cache and no key, and what the person changes lasts as long as the
    /// hub and whatever was opened from it.
    #[uniffi::constructor]
    pub fn demo(listener: Arc<dyn HubListener>) -> Arc<Hub> {
        let options = HubOptions { kex: "demo".into(), read_names: true, ..HubOptions::default() };
        let links = link::DemoLinks::new();
        let cores = links.cores();
        Hub::new_with(Arc::new(links), Some(Arc::new(cores)), listener, None, options)
    }
}
