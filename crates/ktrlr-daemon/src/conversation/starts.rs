//! One start at a time per agent. `ensure_process` finds no process, launches one off the lock and then puts it in the slot.
//! Two callers that both found none (the view's load and the first send, t-ru9k9zgn) would each start one, and the second
//! to finish would replace the first in the slot: a message already written to the first went to a process nothing reads.
//!
//! What ends an agent goes by the same guard, or a start under way puts a process in a slot nobody shows, or a terminal in core that
//! nobody asked for. There are two kinds of hold:
//!
//! - A hold of `begin` is short work on this machine. What ends an agent waits for it. It either writes the agent's or the session's new
//!   state first and then waits, since a later start reads that state under the guard and refuses, or keeps the guard until the new state
//!   is written.
//! - A hold of `begin_launch` can last as long as core takes to answer. What ends an agent does not wait for it: it counts the end
//!   (`end_session`, `end_agent`) and goes on. The launch compares that count with the one it began with (`Since`) when core answers, and
//!   ends the terminal it started (`Starting::finish`), by its address, so it never ends one of a later start.
//!
//! The count also tells a call that was ended from a later one. The session or the agent can run again before the first call comes back, so
//! how they are now says nothing about whose they are, and a call that was ended takes nothing back.

use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex};

use super::ConvKey;

/// The agents one caller is starting now.
#[derive(Default)]
pub(crate) struct Starts {
    held: Mutex<Holds>,
    done: Condvar,
}

#[derive(Default)]
struct Holds {
    keys: BTreeMap<ConvKey, Held>,
    /// The agents that a call starts after another one (`plan`), and by how many calls.
    planned: BTreeMap<ConvKey, usize>,
    ended_sessions: BTreeMap<String, u64>,
    ended_agents: BTreeMap<ConvKey, u64>,
}

impl Holds {
    fn any_of(&self, session: &str) -> bool {
        self.keys.keys().chain(self.planned.keys()).any(|key| key.session == session)
    }

    fn since(&self, key: &ConvKey) -> Since {
        Since(self.ended_sessions.get(&key.session).copied().unwrap_or_default() + self.ended_agents.get(key).copied().unwrap_or_default())
    }
}

/// How often an agent, or its session, had been ended when a call began. The counts only grow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Since(u64);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    Short,
    Launch(Since),
}

impl Starts {
    /// Waits while another caller starts `key`'s agent, then marks this caller as the one that starts it, until the guard drops.
    pub(super) fn begin(&self, key: &ConvKey) -> Starting<'_> {
        self.hold(key, Held::Short)
    }

    /// As `begin`, for a caller that asks core for a terminal and began at `since`. The agent may have ended during the wait
    /// (`Starting::ended`).
    pub(super) fn begin_launch(&self, key: &ConvKey, since: Since) -> Starting<'_> {
        self.hold(key, Held::Launch(since))
    }

    fn hold(&self, key: &ConvKey, held: Held) -> Starting<'_> {
        let mut holds = crate::lock(&self.held);
        while holds.keys.contains_key(key) {
            holds = self.done.wait(holds).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        holds.keys.insert(key.clone(), held);
        Starting { starts: self, key: key.clone(), held: true }
    }

    /// Says that the caller starts `agents` in a moment, one after the other, until the guard drops. Their rows say that they run before
    /// core has a terminal of theirs, and without this they look like agents that exited. Take it before the rows are saved.
    pub(super) fn plan(&self, agents: Vec<ConvKey>) -> Planned<'_> {
        let mut holds = crate::lock(&self.held);
        for key in &agents {
            *holds.planned.entry(key.clone()).or_default() += 1;
        }
        Planned { starts: self, agents }
    }

    /// As `begin`, but answers none at once while a launch has the start, or is to have it (`plan`).
    pub(super) fn begin_unless_launch(&self, key: &ConvKey) -> Option<Starting<'_>> {
        let mut holds = crate::lock(&self.held);
        loop {
            match holds.keys.get(key) {
                _ if holds.planned.contains_key(key) => return None,
                None => break,
                Some(Held::Launch(_)) => return None,
                Some(Held::Short) => holds = self.done.wait(holds).unwrap_or_else(std::sync::PoisonError::into_inner),
            }
        }
        holds.keys.insert(key.clone(), Held::Short);
        Some(Starting { starts: self, key: key.clone(), held: true })
    }

    /// Where a call that starts `key`'s agent begins. Take it after the agent and its session are saved as running: an end before that
    /// is not one of this start.
    pub(super) fn since(&self, key: &ConvKey) -> Since {
        crate::lock(&self.held).since(key)
    }

    /// Whether something ended `key`'s agent or its session after `since`.
    pub(super) fn ended(&self, key: &ConvKey, since: Since) -> bool {
        self.since(key) != since
    }

    /// Tells every start of `session` that it was ended. It does not wait, so a caller may hold the state lock.
    pub(super) fn end_session(&self, session: &str) {
        *crate::lock(&self.held).ended_sessions.entry(session.to_owned()).or_default() += 1;
    }

    /// As `end_session`, for the starts of one agent.
    pub(super) fn end_agent(&self, key: &ConvKey) {
        *crate::lock(&self.held).ended_agents.entry(key.clone()).or_default() += 1;
    }

    /// As `end_agent`, for an agent that nothing ended but that seems not to run. Not while a launch has it: that one moves the agent between
    /// its process and its terminal, where it has neither for a while.
    pub(super) fn end_agent_unless_launch(&self, key: &ConvKey) {
        let mut holds = crate::lock(&self.held);
        if !matches!(holds.keys.get(key), Some(Held::Launch(_))) {
            *holds.ended_agents.entry(key.clone()).or_default() += 1;
        }
    }

    /// Ends `key`'s agent for a caller that knows it from `since`, unless something ended it after that. Of two such callers one gets true.
    pub(super) fn end_agent_of(&self, key: &ConvKey, since: Since) -> bool {
        let mut holds = crate::lock(&self.held);
        if holds.since(key) != since {
            return false;
        }
        *holds.ended_agents.entry(key.clone()).or_default() += 1;
        true
    }

    /// Waits until no agent of `session` starts or changes. A caller that holds one of them would wait for itself.
    pub(super) fn settle(&self, session: &str) {
        self.wait_while(|holds| holds.any_of(session));
    }

    /// As `settle`, but not for launches.
    pub(super) fn settle_short(&self, session: &str) {
        self.wait_while(|holds| holds.keys.iter().any(|(key, held)| key.session == session && *held == Held::Short));
    }

    fn wait_while(&self, busy: impl Fn(&Holds) -> bool) {
        let mut holds = crate::lock(&self.held);
        while busy(&holds) {
            holds = self.done.wait(holds).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    pub(super) fn held(&self, key: &ConvKey) -> bool {
        crate::lock(&self.held).keys.contains_key(key)
    }

    /// Whether a launch has `key`'s agent, or is to have it (`plan`). It does not wait, so a caller may hold the state lock.
    pub(super) fn launches(&self, key: &ConvKey) -> bool {
        let holds = crate::lock(&self.held);
        holds.planned.contains_key(key) || matches!(holds.keys.get(key), Some(Held::Launch(_)))
    }

    /// Whether an agent of `session` starts or changes now. It does not wait, so a caller may hold the state lock.
    pub(crate) fn any_held(&self, session: &str) -> bool {
        crate::lock(&self.held).any_of(session)
    }
}

pub(crate) struct Planned<'a> {
    starts: &'a Starts,
    agents: Vec<ConvKey>,
}

impl Drop for Planned<'_> {
    fn drop(&mut self) {
        let mut holds = crate::lock(&self.starts.held);
        for key in &self.agents {
            if let Some(calls) = holds.planned.get_mut(key) {
                *calls -= 1;
                if *calls == 0 {
                    holds.planned.remove(key);
                }
            }
        }
        drop(holds);
        self.starts.done.notify_all();
    }
}

pub(crate) struct Starting<'a> {
    starts: &'a Starts,
    key: ConvKey,
    held: bool,
}

impl Starting<'_> {
    /// Whether something ended the agent of this launch.
    pub(crate) fn ended(&self) -> bool {
        self.ended_in(&crate::lock(&self.starts.held))
    }

    fn ended_in(&self, holds: &Holds) -> bool {
        matches!(holds.keys.get(&self.key), Some(Held::Launch(since)) if holds.since(&self.key) != *since)
    }

    /// Lets go of the start when nothing ended the agent. Otherwise answers it back: what the launch started is still to be ended. No end
    /// comes between the look and the letting go, so a later one finds the terminal in core.
    pub(crate) fn finish(mut self) -> Result<(), Self> {
        let mut holds = crate::lock(&self.starts.held);
        if self.ended_in(&holds) {
            drop(holds);
            return Err(self);
        }
        holds.keys.remove(&self.key);
        drop(holds);
        self.starts.done.notify_all();
        self.held = false;
        Ok(())
    }
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        if self.held {
            crate::lock(&self.starts.held).keys.remove(&self.key);
            self.starts.done.notify_all();
        }
    }
}
