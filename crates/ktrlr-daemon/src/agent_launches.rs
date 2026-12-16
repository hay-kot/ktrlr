//! What daemon.log says about agent starts: one line per launch, and a warning when an agent ends right after it
//! resumed or a chat's main agent ends while other agents run beside it. The multi-agent chat failures of t-tzowuj8q
//! left no trace here; herdr-core's finished terminals were the only record.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use core_client::types::RunSpec;
use ktrlr_proto::RpcError;
use sessions::Identity;
use sessions::view::{AGENT_ADAPTER_LABEL, AGENT_DRIVER_LABEL, AGENT_SESSION_LABEL, AGENT_SLOT_LABEL, ROLE_LABEL, Role, SESSION_LABEL, TERMINAL_LABEL};

use crate::Inner;

/// An agent that ends this soon after a resume most likely could not open the conversation.
const QUICK_EXIT: Duration = Duration::from_secs(10);

/// When each agent terminal started and whether it resumed, by core address. Entries leave when the terminal ends.
static LAUNCHES: Mutex<Option<HashMap<String, (Instant, bool)>>> = Mutex::new(None);

/// How a launch picks its conversation, read off the argv against the driver's own arguments. Read before core starts
/// the terminal: a driver that starts and reopens with the same words (pi) reopens only a conversation it wrote already,
/// and once it runs it may write one.
fn how(inner: &Inner, spec: &RunSpec) -> &'static str {
    let (Some(driver_name), Some(id)) = (spec.labels.get(AGENT_DRIVER_LABEL), spec.labels.get(AGENT_SESSION_LABEL)) else { return "new" };
    let registry = inner.agent_drivers.registry();
    let Some(driver) = registry.get(driver_name) else { return "unknown" };
    if driver.reopens_by_id() {
        let identity = Identity { driver: driver_name.clone(), adapter: spec.labels.get(AGENT_ADAPTER_LABEL).cloned(), variant: None, wrapper: None };
        let written = crate::conversation::conversation_written(inner, &identity, spec.cwd.as_deref(), id);
        return if written == Some(false) { "new" } else { "reopen" };
    }
    let resume: Vec<String> = driver.session.resume.iter().map(|word| word.replace("{session_id}", id)).collect();
    if resume.is_empty() {
        return "new";
    }
    let joined = resume.join(" ");
    if spec.argv.iter().any(|arg| arg.contains(&joined)) { "resume" } else { "new" }
}

/// Has core start the terminal `spec` describes and answers its address. An agent terminal gets its `agent launched`
/// line and a place in the launch table.
pub(crate) fn run(inner: &Inner, spec: &RunSpec) -> Result<String, RpcError> {
    if spec.labels.get(ROLE_LABEL).is_none_or(|role| role != Role::Agent.as_str()) {
        return inner.terminals.run(spec);
    }
    let how = how(inner, spec);
    let address = inner.terminals.run(spec)?;
    launched(spec, &address, how);
    Ok(address)
}

/// ktrlr ends the agent terminal at `address` itself (a switch to the conversation view): its quick end is no failed
/// resume.
pub(crate) fn ending(address: &str) {
    if let Ok(mut launches) = LAUNCHES.lock()
        && let Some(launches) = launches.as_mut()
    {
        launches.remove(address);
    }
}

fn launched(spec: &RunSpec, address: &str, how: &'static str) {
    let label = |key: &str| spec.labels.get(key).map(String::as_str).unwrap_or("-");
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
    use crate::conversation::store::TranscriptStore;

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
        assert_eq!(how(inner, &spec("cursor", None, "agent")), "new");

        let address = "local/t-launch-test";
        launched(&spec("claude", Some("c-1"), "claude --resume c-1"), address, "resume");
        ended(inner, vec![Ended { session: "s".into(), address: address.into(), name: "claude".into(), main_of_chat: true, others_live: 1, promote: None }]);
        assert!(!in_table(address), "an ended terminal leaves the launch table");
        daemon.stop();
    }

    fn in_table(address: &str) -> bool {
        LAUNCHES.lock().unwrap().as_ref().is_some_and(|launches| launches.contains_key(address))
    }

    /// #17: pi starts a new conversation and reopens one with the same `--session-id`, so only a conversation pi wrote
    /// already is a reopen. A new one that ends early is no failed resume.
    #[test]
    fn a_pi_launch_reopens_only_a_conversation_pi_wrote() {
        let scratch = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(scratch.path());
        let inner = &daemon.inner;
        let folder = scratch.path().join("chat");
        std::fs::create_dir_all(&folder).unwrap();
        let mut pi = spec("pi", Some("p-1"), "pi --session-id p-1");
        pi.cwd = Some(folder.to_string_lossy().into_owned());
        assert_eq!(how(inner, &pi), "new", "pi has no file for p-1 yet");

        let sessions = inner.options.pi_sessions_dir.clone().unwrap();
        let written = crate::conversation::pi::Store(sessions).folder(&folder).unwrap();
        std::fs::create_dir_all(&written).unwrap();
        std::fs::write(written.join("2026-12-16T00-23-25_p-1.jsonl"), "{}\n").unwrap();
        assert_eq!(how(inner, &pi), "reopen");
        daemon.stop();
    }

    /// #17: a switch to the conversation view ends the agent terminal on purpose, right after it started.
    #[test]
    fn a_terminal_ktrlr_ends_itself_leaves_the_launch_table() {
        let address = "local/t-switched";
        launched(&spec("pi", Some("p-1"), "pi --session-id p-1"), address, "reopen");
        assert!(in_table(address));
        ending(address);
        assert!(!in_table(address), "its end logs no failed resume");
    }
}
