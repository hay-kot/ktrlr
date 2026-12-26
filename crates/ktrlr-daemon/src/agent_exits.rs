//! Agents that end inside a terminal that lives on. A code session's launch line runs `exec "$0" -li` after its agent, and core
//! starts a login shell in place of a kept program that died by a signal, so the terminal stays live with a shell at its prompt
//! and core reports no end. Its agent's row would say Running over that shell. This turns a code session's terminal into a plain
//! shell terminal and ends a chat's, which has no use for a shell; the watcher then sees the agent terminal go and closes the row
//! (`agent_rows::exited`), so `session.open` brings the agent back on its conversation.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::SystemTime;

use core_client::types::{Labels, Terminal};
use sessions::Kind;
use sessions::view::{AGENT_ADAPTER_LABEL, AGENT_COMMAND_LABEL, AGENT_DRIVER_LABEL, AGENT_SESSION_LABEL, AGENT_VARIANT_LABEL, AGENT_WRAPPER_LABEL, ROLE_LABEL, Role, SESSION_LABEL, TERMINAL_LABEL};

use crate::Inner;
use crate::terminals::{is_shell, own_shell_in_front};

/// The labels that make a terminal an agent's. A plain terminal keeps the session's and the tab's.
const AGENT_LABELS: &[&str] = &[AGENT_SESSION_LABEL, AGENT_COMMAND_LABEL, AGENT_DRIVER_LABEL, AGENT_ADAPTER_LABEL, AGENT_VARIANT_LABEL, AGENT_WRAPPER_LABEL];

/// What the watcher knows of each agent terminal's foreground between batches.
#[derive(Default)]
pub(crate) struct AgentsInFront {
    /// The last program other than a shell in front of each agent terminal (the agent, or a child it runs), with its start: a pid
    /// that a new process took since is not the agent's.
    programs: BTreeMap<String, (u32, Option<SystemTime>)>,
    /// Terminals handed over already, until core's news of it arrives.
    handed: BTreeSet<String>,
    /// Terminals whose hand-over core refused. Each batch tries again; only the first refusal is a warning.
    refused: BTreeSet<String>,
}

impl AgentsInFront {
    /// Hands over every agent terminal whose agent ended inside it. Reads and writes core, so call it outside the state lock.
    pub(crate) fn follow<'a>(&mut self, inner: &Arc<Inner>, terminals: impl Iterator<Item = &'a Terminal>) {
        let agents: Vec<&Terminal> = terminals.filter(|t| t.is_live() && t.labels.get(ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str())).collect();
        self.programs.retain(|address, _| agents.iter().any(|t| &t.address == address));
        self.handed.retain(|address| agents.iter().any(|t| &t.address == address));
        self.refused.retain(|address| agents.iter().any(|t| &t.address == address));
        let mut ended = Vec::new();
        for t in agents {
            let Some((name, pid)) = foreground(t) else { continue };
            if !is_shell(&name) {
                if self.programs.get(&t.address).is_none_or(|(known, _)| *known != pid) {
                    self.programs.insert(t.address.clone(), (pid, crate::platform::started_at(pid)));
                }
            } else if own_shell_in_front(t).is_some() && !self.handed.contains(&t.address) && !self.suspended(&t.address) {
                ended.push(t.clone());
            }
        }
        for t in ended {
            let first = !self.refused.contains(&t.address);
            match hand_over(inner, &t, first) {
                HandOver::Done => {
                    self.handed.insert(t.address.clone());
                }
                HandOver::Refused => {
                    self.refused.insert(t.address.clone());
                }
                HandOver::AgentRuns => {}
            }
        }
    }

    /// A program stopped by ctrl+z lives on behind the shell, so the agent did not end. A program that ended is gone. With none known (the
    /// daemon started after the agent was in front last) the agent counts as ended, as the shell in front is the terminal's own: in a code
    /// session a suspend only makes its terminal a plain one, and a chat's agent is its terminal's own process, which a suspend leaves in front.
    fn suspended(&self, address: &str) -> bool {
        self.programs.get(address).is_some_and(|(pid, started)| crate::platform::alive(*pid) && (started.is_none() || crate::platform::started_at(*pid) == *started))
    }
}

fn foreground(t: &Terminal) -> Option<(String, u32)> {
    let foreground = t.extra.get("foreground")?;
    let name = foreground.get("name")?.as_str()?.to_owned();
    let pid = foreground.get("pid")?.as_u64().and_then(|pid| u32::try_from(pid).ok())?;
    Some((name, pid))
}

enum HandOver {
    Done,
    Refused,
    /// Core's record of now shows the agent's terminal as it was before its agent ended, or core gave no record.
    AgentRuns,
}

/// Makes agent terminal `t` a plain terminal of its code session, or ends it in a chat; `warn` says a refusal.
fn hand_over(inner: &Arc<Inner>, t: &Terminal, warn: bool) -> HandOver {
    let (Some(session), Some(agent)) = (t.labels.get(SESSION_LABEL), t.labels.get(TERMINAL_LABEL)) else { return HandOver::AgentRuns };
    let (kind, rows, live) = {
        let state = inner.state();
        let Ok(record) = state.sessions.get(session) else { return HandOver::AgentRuns };
        let live = state.live.terminals.get(&record.id).cloned().unwrap_or_default();
        (record.kind, crate::agent_rows::rows(&state, &record.id), live)
    };
    // The watcher's record can be older than core's: an agent that came back in front since must not lose its terminal.
    if !still_ended(inner, t) {
        return HandOver::AgentRuns;
    }
    let done = match kind {
        Kind::Code => {
            let name = crate::agent_rows::free_name(&rows, &live, crate::agent_sessions::DEFAULT_SHELL);
            let mut labels: Labels = AGENT_LABELS.iter().map(|key| ((*key).to_owned(), String::new())).collect();
            labels.insert(ROLE_LABEL.to_owned(), Role::Shell.as_str().to_owned());
            labels.insert(TERMINAL_LABEL.to_owned(), name);
            inner.terminals.label(&t.address, &labels)
        }
        Kind::Chat => inner.terminals.kill(&t.address),
    };
    match done {
        Ok(()) => {
            tracing::info!(session, agent, terminal = %t.address, "an agent ended inside its terminal, which shows a shell prompt now: its agent closes");
            HandOver::Done
        }
        Err(e) if warn => {
            tracing::warn!(session, agent, terminal = %t.address, "cannot hand over the terminal of an agent that ended inside it: {}", e.message);
            HandOver::Refused
        }
        Err(e) => {
            tracing::debug!(session, agent, terminal = %t.address, "still cannot hand over the terminal of an agent that ended inside it: {}", e.message);
            HandOver::Refused
        }
    }
}

/// Whether core's record of now still shows `seen` as the same agent's terminal with its own shell in front.
fn still_ended(inner: &Inner, seen: &Terminal) -> bool {
    let now = match inner.terminals.get(&seen.address) {
        Ok(now) => now,
        Err(e) => {
            tracing::debug!(terminal = %seen.address, "cannot read the terminal again before its agent closes: {}", e.message);
            return false;
        }
    };
    let same = |key: &str| now.labels.get(key).is_some_and(|value| Some(value) == seen.labels.get(key));
    now.is_live() && same(SESSION_LABEL) && same(TERMINAL_LABEL) && same(ROLE_LABEL) && own_shell_in_front(&now).is_some()
}
