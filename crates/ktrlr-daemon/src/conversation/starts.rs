//! One start at a time per agent. `ensure_process` finds no process, launches one off the lock and then puts it in the slot.
//! Two callers that both found none (the view's load and the first send, t-ru9k9zgn) would each start one, and the second
//! to finish would replace the first in the slot: a message already written to the first went to a process nothing reads.

use std::collections::BTreeSet;
use std::sync::{Condvar, Mutex};

use super::ConvKey;

/// The agents one caller is starting now.
#[derive(Default)]
pub(crate) struct Starts {
    keys: Mutex<BTreeSet<ConvKey>>,
    done: Condvar,
}

impl Starts {
    /// Waits while another caller starts `key`'s agent, then marks this caller as the one that starts it, until the guard drops.
    pub(super) fn begin(&self, key: &ConvKey) -> Starting<'_> {
        let mut keys = crate::lock(&self.keys);
        while keys.contains(key) {
            keys = self.done.wait(keys).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        keys.insert(key.clone());
        Starting { starts: self, key: key.clone() }
    }
}

pub(super) struct Starting<'a> {
    starts: &'a Starts,
    key: ConvKey,
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        crate::lock(&self.starts.keys).remove(&self.key);
        self.starts.done.notify_all();
    }
}
