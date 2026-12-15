//! What daemon.log says about agent starts: one line per launch, and a warning when an agent ends right after it
//! resumed or a chat's main agent ends while other agents run beside it. The multi-agent chat failures of t-tzowuj8q
//! left no trace here; herdr-core's finished terminals were the only record.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use core_client::types::RunSpec;
use sessions::view::{AGENT_DRIVER_LABEL, AGENT_SESSION_LABEL, AGENT_SLOT_LABEL, SESSION_LABEL, TERMINAL_LABEL};

use crate::Inner;

/// An agent that ends this soon after a resume most likely could not open the conversation.
const QUICK_EXIT: Duration = Duration::from_secs(10);

/// When each agent terminal started and whether it resumed, by core address. Entries leave when the terminal ends.
static LAUNCHES: Mutex<Option<HashMap<String, (Instant, bool)>>> = Mutex::new(None);

/// How a launch picks its conversation, read off the argv against the driver's own arguments.
fn how(inner: &Inner, spec: &RunSpec) -> &'static str {
    let (Some(driver), Some(id)) = (spec.labels.get(AGENT_DRIVER_LABEL), spec.labels.get(AGENT_SESSION_LABEL)) else { return "new" };
    let registry = inner.agent_drivers.registry();
    let Some(driver) = registry.get(driver) else { return "unknown" };
    if driver.reopens_by_id() {
        return "reopen";
    }
    let resume: Vec<String> = driver.session.resume.iter().map(|word| word.replace("{session_id}", id)).collect();
    if resume.is_empty() {
        return "new";
    }
    let joined = resume.join(" ");
    if spec.argv.iter().any(|arg| arg.contains(&joined)) { "resume" } else { "new" }
}

/// Logs an agent terminal that core started at `address`.
pub(crate) fn launched(inner: &Inner, spec: &RunSpec, address: &str) {
    let label = |key: &str| spec.labels.get(key).map(String::as_str).unwrap_or("-");
    let how = how(inner, spec);
    tracing::info!(
        session = label(SESSION_LABEL),
        terminal = label(TERMINAL_LABEL),
        slot = label(AGENT_SLOT_LABEL),
        program = label(AGENT_DRIVER_LABEL),
        conversation = label(AGENT_SESSION_LABEL),
        how,
        address,
        "agent launched"
    );
    if let Ok(mut launches) = LAUNCHES.lock() {
        launches.get_or_insert_with(HashMap::new).insert(address.to_owned(), (Instant::now(), how == "resume" || how == "reopen"));
    }
}

/// An agent terminal that was live and is not any more.
pub(crate) struct Ended {
    pub session: String,
    pub address: String,
    pub name: String,
    pub main_of_chat: bool,
    pub others_live: usize,
    /// The extra agent that takes a chat's main slot: set when the main agent left the live terminals (it exited or was
    /// killed) while extras run. A terminal that herdr-core lost stays on the board (`EventKind::Lost`) until
    /// `session.revive` brings its agent back in place, so it promotes nothing.
    pub promote: Option<core_client::types::Terminal>,
}

/// Warns about the agents that ended badly. Reads core, so call it outside the state lock.
pub(crate) fn ended(inner: &std::sync::Arc<Inner>, ended: Vec<Ended>) {
    for agent in ended {
        let launch = LAUNCHES.lock().ok().and_then(|mut launches| launches.as_mut()?.remove(&agent.address));
        if let Some((at, true)) = launch
            && at.elapsed() < QUICK_EXIT
        {
            let first = inner.terminals.read(&agent.address, 40).ok().and_then(|read| read.text.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned)).unwrap_or_default();
            tracing::warn!(session = %agent.session, terminal = %agent.name, secs = at.elapsed().as_secs_f64(), output = %first, "agent exited right after it resumed a conversation");
        }
        if agent.main_of_chat && agent.others_live > 0 {
            tracing::warn!(session = %agent.session, terminal = %agent.name, others = agent.others_live, "a chat's main agent ended while other agent terminals still run");
        }
        if let Some(next) = &agent.promote
            && let Err(e) = crate::conversation::promote_extra(inner, &agent.session, next)
        {
            tracing::warn!(session = %agent.session, "cannot make the next agent the chat's main agent: {}", e.message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(driver: &str, id: Option<&str>, line: &str) -> RunSpec {
        let mut spec = RunSpec::new(vec!["/bin/sh".into(), "-c".into(), line.into()]);
        spec.labels.insert(AGENT_DRIVER_LABEL.into(), driver.into());
        if let Some(id) = id {
            spec.labels.insert(AGENT_SESSION_LABEL.into(), id.into());
        }
        spec
    }

    #[test]
    fn a_launch_says_whether_it_resumed_by_the_drivers_own_words() {
        let scratch = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(scratch.path());
        let inner = &daemon.inner;
        assert_eq!(how(inner, &spec("claude", Some("c-1"), "claude --resume c-1")), "resume");
        assert_eq!(how(inner, &spec("claude", Some("c-1"), "claude --session-id c-1")), "new");
        assert_eq!(how(inner, &spec("codex", Some("t-1"), "codex --no-daemon resume t-1")), "resume");
        assert_eq!(how(inner, &spec("pi", Some("p-1"), "pi --session-id p-1")), "reopen");
        assert_eq!(how(inner, &spec("cursor", None, "agent")), "new");

        let address = "local/t-launch-test";
        launched(inner, &spec("claude", Some("c-1"), "claude --resume c-1"), address);
        ended(inner, vec![Ended { session: "s".into(), address: address.into(), name: "claude".into(), main_of_chat: true, others_live: 1, promote: None }]);
        assert!(LAUNCHES.lock().unwrap().as_ref().is_some_and(|launches| !launches.contains_key(address)), "an ended terminal leaves the launch table");
        daemon.stop();
    }
}
