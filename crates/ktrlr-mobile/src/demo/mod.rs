//! The demo: a ktrl daemon that lives in memory, so the app runs with no computer. It speaks the protocol over in-memory
//! pipes, and the hub above it cannot tell the difference. Everything it shows is made up, and it reaches no file, no network
//! and no process.

mod conversation;
mod link;
mod ops;
mod script;
mod seed;
mod sessions;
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
        let options = HubOptions { kex: "demo".into(), ..HubOptions::default() };
        // The demo has no core channel yet, so its terminals answer `unsupported`; a scripted `CoreStreams` goes here.
        Hub::new_with(Arc::new(link::DemoLinks::new()), None, listener, None, options)
    }
}
