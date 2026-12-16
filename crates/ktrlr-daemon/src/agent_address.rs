//! Which agent of a session a call means: one rule for every op that acts on an agent
//! (`.hive/design-docs/2026-12-16-no-main-agent.md`, "Addressing an agent: the default rule").
//!
//! 1. A given name must be an agent of the session that is not closed. Anything else is invalid and lists the names.
//! 2. No name, and the caller is an agent of that same session: the caller itself.
//! 3. No name, and the session has one agent that is not closed: that one.
//! 4. No name and several agents: today's default, the main agent (see `ambiguous`).
//!
//! The ops still run on the legacy conversation keys (main agent, or an extra by terminal name), so the answer carries
//! the name in the two forms those paths take.

use std::sync::Arc;

use ktrlr_ops::agent::conversation::{NamesAgent, named_agent};
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::AgentState;
use sessions::view::SessionAgent;

use crate::{Caller, Inner};

/// The word the ops accepted for the session's main agent before agents had names.
const MAIN_ALIAS: &str = "agent";

/// The agent a call means.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Addressed {
    /// The agent's name as the terminal ops take it. None keeps what they do without a name (the first agent terminal).
    pub name: Option<String>,
    /// The agent as the conversation ops take it. None is the session's main agent.
    pub conversation: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    /// The call or the calling agent named it.
    Named,
    /// It is the only agent of the session.
    Only,
}

impl Addressed {
    fn of(name: &str, main: Option<&str>, found: Found) -> Addressed {
        let is_main = main == Some(name);
        Addressed { name: (!(is_main && found == Found::Only)).then(|| name.to_owned()), conversation: (!is_main).then(|| name.to_owned()) }
    }

    /// What the ops did before agents had names: a name goes through as given, and `agent` means the main agent.
    fn legacy(given: Option<&str>) -> Addressed {
        let name = given.filter(|name| *name != MAIN_ALIAS).map(str::to_owned);
        Addressed { conversation: name.clone(), name }
    }
}

/// The agent the call means, as the module's rule says. `main` is the name of the session's main agent, when it has one.
/// A session with no agent that is not closed keeps what its ops did before: a given name goes to them as it is.
pub(crate) fn pick(session: &str, agents: &[SessionAgent], main: Option<&str>, given: Option<&str>, caller_agent: Option<&str>) -> Result<Addressed, RpcError> {
    let open: Vec<&str> = agents.iter().filter(|a| a.state != AgentState::Closed).map(|a| a.name.as_str()).collect();
    if open.is_empty() {
        return Ok(Addressed::legacy(given));
    }
    if let Some(given) = given {
        if open.contains(&given) {
            return Ok(Addressed::of(given, main, Found::Named));
        }
        return match main.filter(|_| given == MAIN_ALIAS) {
            Some(main) => Ok(Addressed::of(main, Some(main), Found::Named)),
            None if given == MAIN_ALIAS => Ok(Addressed::default()),
            None => Err(unknown(session, given, &open)),
        };
    }
    if let Some(own) = caller_agent.filter(|own| open.contains(own)) {
        return Ok(Addressed::of(own, main, Found::Named));
    }
    match open.as_slice() {
        [only] => Ok(Addressed::of(only, main, Found::Only)),
        // slice 5 (t-4f09dcii): replace this fallback with the "pass --agent" error once every client names its agent
        _ => Ok(Addressed::default()),
    }
}

fn unknown(session: &str, given: &str, open: &[&str]) -> RpcError {
    RpcError::new(ErrorKind::Invalid, format!("session {session} has no agent {given:?} that is not closed")).hint(format!("its agents are {}: pass --agent <name>", open.join(", ")))
}

/// The error for a call that names no agent in a session with several, for the day every client names its agent.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn ambiguous(session: &str, open: &[&str]) -> RpcError {
    RpcError::new(ErrorKind::Invalid, format!("session {session} has more than one agent")).hint(format!("session {session} has agents {}: pass --agent <name>", open.join(", ")))
}

/// The agent of session `reference` that a call to an op means: `given` is the name the call carries, and the caller's
/// own agent counts when the caller runs in that session.
pub(crate) fn resolve(inner: &Arc<Inner>, caller: Option<&Caller>, reference: &str, given: Option<&str>) -> Result<Addressed, RpcError> {
    let session = crate::agent_sessions::resolve(&inner.state(), reference)?;
    let main = sessions::agents::main_agent_name(&session);
    let own = caller.filter(|c| c.foreign_machine.is_none() && c.id == session.id).and_then(|c| c.agent.as_deref());
    let rows = crate::agent_sessions::session_agent_rows(inner, &session);
    let is_open = |name: &str| rows.iter().any(|a| a.name == name && a.state != AgentState::Closed);
    if given.is_some_and(is_open) {
        return pick(&session.id, &rows, main.as_deref(), given, own);
    }
    let live = crate::agent_sessions::live_terminals(inner, &session);
    let agents = crate::agent_sessions::agents_with_live(&inner.state(), &session, &live);
    pick(&session.id, &agents, main.as_deref(), given, own)
}

/// The agent an op's input means, as the conversation ops take it in `terminal`: None is the session's main agent.
pub(crate) fn conversation_terminal<I: NamesAgent>(inner: &Arc<Inner>, caller: Option<&Caller>, session: &str, input: &I) -> Result<Option<String>, RpcError> {
    Ok(resolve(inner, caller, session, input.agent_name()?)?.conversation)
}

/// `conversation_terminal` for an input that carries only `agent`.
pub(crate) fn conversation_terminal_of(inner: &Arc<Inner>, caller: Option<&Caller>, session: &str, agent: Option<&str>) -> Result<Option<String>, RpcError> {
    Ok(resolve(inner, caller, session, named_agent(agent, None)?)?.conversation)
}

/// The agent a terminal op means, from its `agent` and `terminal` fields. A `terminal` with no `agent` is a terminal's name or
/// address, as the op always took it, and goes through as it is: the second answer is what to pass for the conversation, the first
/// what to pass for the terminal.
pub(crate) fn terminal_target(inner: &Arc<Inner>, caller: Option<&Caller>, session: &str, agent: Option<&str>, terminal: Option<&str>) -> Result<(Option<String>, Option<String>), RpcError> {
    named_agent(agent, terminal)?;
    if agent.is_none() && terminal.is_some() {
        let terminal = terminal.map(str::to_owned);
        return Ok((terminal.clone(), terminal));
    }
    let picked = resolve(inner, caller, session, agent)?;
    Ok((picked.name, picked.conversation))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, state: AgentState) -> SessionAgent {
        SessionAgent { name: name.to_owned(), driver: None, view: "terminal".to_owned(), state, conversation: None, terminal: None }
    }

    fn running(names: &[&str]) -> Vec<SessionAgent> {
        names.iter().map(|name| agent(name, AgentState::Running)).collect()
    }

    fn picked(agents: &[SessionAgent], main: Option<&str>, given: Option<&str>, caller: Option<&str>) -> Result<(Option<String>, Option<String>), RpcError> {
        pick("s-1a2b", agents, main, given, caller).map(|a| (a.name, a.conversation))
    }

    fn some(name: &str) -> Option<String> {
        Some(name.to_owned())
    }

    #[test]
    fn a_session_with_one_agent_needs_no_name_and_the_main_agent_is_left_to_the_ops_default() {
        assert_eq!(picked(&running(&["claude"]), Some("claude"), None, None).unwrap(), (None, None));
        assert_eq!(picked(&running(&["pi"]), None, None, None).unwrap(), (some("pi"), some("pi")), "an agent that is no main agent is named");
    }

    #[test]
    fn several_agents_without_a_name_keep_the_main_agent_for_now_and_the_error_for_that_day_lists_them() {
        let agents = running(&["claude", "pi"]);
        assert_eq!(picked(&agents, Some("claude"), None, None).unwrap(), (None, None));
        let error = ambiguous("s-1a2b", &["claude", "pi"]);
        assert_eq!(error.kind(), ErrorKind::Invalid);
        assert_eq!(Some(error.data.hint.as_str()), Some("session s-1a2b has agents claude, pi: pass --agent <name>"));
    }

    #[test]
    fn a_given_name_picks_its_agent_and_the_old_words_for_the_main_agent_still_work() {
        let agents = running(&["claude", "pi"]);
        assert_eq!(picked(&agents, Some("claude"), Some("pi"), None).unwrap(), (some("pi"), some("pi")));
        assert_eq!(picked(&agents, Some("claude"), Some("claude"), None).unwrap(), (some("claude"), None), "the main agent is no extra");
        assert_eq!(picked(&agents, Some("claude"), Some("agent"), None).unwrap(), (some("claude"), None));
        assert_eq!(picked(&running(&["pi"]), None, Some("agent"), None).unwrap(), (None, None), "no main agent: the ops default");
    }

    #[test]
    fn an_unknown_or_closed_name_is_invalid_and_lists_the_agents_that_are_not_closed() {
        let mut agents = running(&["claude", "pi"]);
        agents.push(agent("codex", AgentState::Closed));
        for given in ["nope", "codex"] {
            let error = picked(&agents, Some("claude"), Some(given), None).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Invalid, "{given}");
            assert_eq!(Some(error.data.hint.as_str()), Some("its agents are claude, pi: pass --agent <name>"));
        }
    }

    #[test]
    fn a_calling_agent_means_itself_when_it_names_none_and_a_stopped_agent_counts() {
        let agents = running(&["claude", "pi"]);
        assert_eq!(picked(&agents, Some("claude"), None, Some("pi")).unwrap(), (some("pi"), some("pi")));
        assert_eq!(picked(&agents, Some("claude"), None, Some("claude")).unwrap(), (some("claude"), None));
        assert_eq!(picked(&agents, Some("claude"), None, Some("gone")).unwrap(), (None, None), "a caller that is no agent of the session counts for nothing");
        assert_eq!(picked(&agents, Some("claude"), Some("claude"), Some("pi")).unwrap(), (some("claude"), None), "a given name wins");
        let stopped = vec![agent("claude", AgentState::Stopped)];
        assert_eq!(picked(&stopped, Some("claude"), Some("claude"), None).unwrap(), (some("claude"), None));
    }

    #[test]
    fn a_session_with_no_agent_passes_a_name_to_the_ops_as_it_was() {
        assert_eq!(picked(&[], None, None, None).unwrap(), (None, None));
        assert_eq!(picked(&[], None, Some("shell"), None).unwrap(), (some("shell"), some("shell")));
        assert_eq!(picked(&[], None, Some("agent"), None).unwrap(), (None, None));
        let closed = vec![agent("pi", AgentState::Closed)];
        assert_eq!(picked(&closed, None, Some("pi"), None).unwrap(), (some("pi"), some("pi")));
    }
}
