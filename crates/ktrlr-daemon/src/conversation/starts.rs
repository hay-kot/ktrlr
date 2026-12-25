//! One start at a time per agent. `ensure_process` finds no process, launches one off the lock and then puts it in the slot.
//! Two callers that both found none (the view's load and the first send, t-ru9k9zgn) would each start one, and the second
//! to finish would replace the first in the slot: a message already written to the first went to a process nothing reads.
//!
//! What ends an agent or moves it to its terminal goes by the same guard, or a start under way puts a process in a slot nobody shows. It
//! either writes the agent's or the session's new state first and then waits for the start, since a later start reads that state under
//! the guard and refuses, or keeps the guard until the new state is written. A move to the terminal keeps it until the terminal is there.
//! What ends terminals waits first and ends them then, and looks once more after the new state is written: a move can start in between.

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

    /// Waits until no agent of `session` starts or changes. A caller that holds one of them would wait for itself.
    pub(super) fn settle(&self, session: &str) {
        let mut keys = crate::lock(&self.keys);
        while keys.iter().any(|key| key.session == session) {
            keys = self.done.wait(keys).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    pub(super) fn held(&self, key: &ConvKey) -> bool {
        crate::lock(&self.keys).contains(key)
    }

    /// Whether an agent of `session` starts or changes now. It does not wait, so a caller may hold the state lock.
    pub(crate) fn any_held(&self, session: &str) -> bool {
        crate::lock(&self.keys).iter().any(|key| key.session == session)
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
