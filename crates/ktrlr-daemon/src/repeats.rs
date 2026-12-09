//! Log levels for work that can fail on every try (a poll, a reconnect): the first failure and the recovery are news and log
//! above debug, and each repeat logs at debug, so a source that stays down does not fill the log.

use std::collections::HashSet;

/// One thing that fails or succeeds on each try.
#[derive(Default)]
pub(crate) struct Repeats {
    failing: bool,
}

impl Repeats {
    /// Records a failure. True when it is the first since the last success: the one to log above debug.
    pub(crate) fn failed(&mut self) -> bool {
        !std::mem::replace(&mut self.failing, true)
    }

    /// Records a success. True when it ends a run of failures: the recovery to log.
    pub(crate) fn succeeded(&mut self) -> bool {
        std::mem::replace(&mut self.failing, false)
    }
}

/// `Repeats` for many things at once, by key (a plugin, a workflow node).
#[derive(Default)]
pub(crate) struct KeyedRepeats {
    failing: HashSet<String>,
}

impl KeyedRepeats {
    pub(crate) fn failed(&mut self, key: &str) -> bool {
        self.failing.insert(key.to_owned())
    }

    pub(crate) fn succeeded(&mut self, key: &str) -> bool {
        self.failing.remove(key)
    }

    /// The keys failing now, for a caller that learns only of the failures in a pass.
    pub(crate) fn failing(&self) -> impl Iterator<Item = &String> {
        self.failing.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_failure_and_the_recovery_are_news() {
        let mut poll = Repeats::default();
        assert!(!poll.succeeded(), "a success with no failure before");
        assert!(poll.failed(), "the first failure");
        assert!(!poll.failed(), "a repeat");
        assert!(poll.succeeded(), "the recovery");
        assert!(poll.failed(), "a new run of failures");

        let mut nodes = KeyedRepeats::default();
        assert!(nodes.failed("a"));
        assert!(nodes.failed("b"), "each key has its own run");
        assert!(!nodes.failed("a"));
        assert!(nodes.succeeded("a"));
        assert!(!nodes.succeeded("a"));
    }
}
