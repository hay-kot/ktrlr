//! What daemon.log says about agent starts: one line per launch, and a warning when an agent ends right after it
//! resumed. An agent terminal that ends closes its agent's row (`agent_rows::exited`). The multi-agent chat failures of
//! t-tzowuj8q left no trace here; herdr-core's finished terminals were the only record.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use core_client::startup::LOGIN_LABEL;
use core_client::types::{RunSpec, Terminal};
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::view::{AGENT_ADAPTER_LABEL, AGENT_DRIVER_LABEL, AGENT_SESSION_LABEL, ENDING_VIEW_LABEL, LAUNCH_LABEL, REPLACES_LABEL, ROLE_LABEL, Role, SESSION_LABEL, TERMINAL_LABEL};
use sessions::{AgentRecord, AgentState, Identity, SessionError, State as SessionState};
use sha2::{Digest, Sha256};

use crate::conversation::cut_switch::{self, Replaces, Stays};
use crate::conversation::{ConvKey, Starting};
use crate::{Inner, State};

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

/// What this daemon knows of the starts it asked core for. A start's id is `<home>/<daemon>/<start>`: `LAUNCH_LABEL` holds it until the
/// start is over, so a daemon that finds one of an earlier daemon of its home knows that nobody waits for that start any more.
#[derive(Default)]
pub(crate) struct Starts {
    home: String,
    daemon: String,
    /// The session store is one that an earlier daemon wrote, so a session it does not have is gone.
    knows_sessions: bool,
    /// The starts of earlier daemons whose terminal goes on, by `LAUNCH_LABEL`. Core can keep the label, or tell later that it is off.
    kept: BTreeSet<String>,
    /// The starts that failed, by `LAUNCH_LABEL`, and whether their terminal was ended since. Core can still carry out one that it did not
    /// answer in time, and nobody waits for that terminal any more.
    lost: BTreeMap<String, bool>,
    /// The terminals of old agents that a cut-off switch did not get to end, by address: the terminal of the new agent, and whether the old
    /// one was ended since.
    replaced: BTreeMap<String, (String, bool)>,
    /// The new agents of switches that an earlier daemon did not finish (`cut_switch::note_unfinished`).
    pub(crate) unfinished: Vec<ConvKey>,
    settled_switches: bool,
    pub(crate) takeovers: cut_switch::Takeovers,
}

impl Starts {
    /// The path is part of the home's name: a copied home has the machine id of its original, and both can have a daemon on one core.
    pub(crate) fn of_home(machine: &str, data_home: &Path, knows_sessions: bool) -> Self {
        let path = data_home.canonicalize().unwrap_or_else(|_| data_home.to_owned());
        let path: String = Sha256::digest(path.as_os_str().as_encoded_bytes()).iter().take(6).map(|b| format!("{b:02x}")).collect();
        Starts { home: format!("{machine}-{path}"), daemon: sessions::new_uuid(), knows_sessions, ..Starts::default() }
    }

    fn new_id(&self) -> String {
        format!("{}/{}/{}", self.home, self.daemon, sessions::new_uuid())
    }

    /// Whether an earlier daemon asked for `terminal` and was gone before the start was over, and this one did not take it over.
    pub(crate) fn left_behind(&self, terminal: &Terminal) -> bool {
        let Some(id) = terminal.labels.get(LAUNCH_LABEL) else { return false };
        let daemon = id.strip_prefix(&self.home).and_then(|rest| rest.strip_prefix('/')?.split_once('/')).map(|(daemon, _)| daemon);
        daemon.is_some_and(|daemon| daemon != self.daemon) && !self.kept.contains(id)
    }

    pub(crate) fn daemon(&self) -> &str {
        &self.daemon
    }

    /// Whether `terminal` is the one of an agent whose switch to another one is done, but for its end.
    pub(crate) fn is_replaced(&self, terminal: &Terminal) -> bool {
        self.replaced.contains_key(&terminal.address)
    }

    /// True for the first caller only.
    pub(crate) fn settles_switches(&mut self) -> bool {
        !std::mem::replace(&mut self.settled_switches, true)
    }

    fn is_lost(&self, terminal: &Terminal) -> bool {
        terminal.labels.get(LAUNCH_LABEL).is_some_and(|id| self.lost.contains_key(id))
    }
}

/// A terminal that core started, and the id of that start (`LAUNCH_LABEL`).
pub(crate) struct Launched {
    pub(crate) address: String,
    launch: String,
    /// It takes over from an agent that still runs, so its start is over only after that one's end (`switch_over`).
    replaces: bool,
}

/// Has core start the terminal `spec` describes. An agent terminal gets its `agent launched` line and a place in the launch table.
pub(crate) fn run(inner: &Arc<Inner>, spec: &RunSpec) -> Result<Launched, RpcError> {
    let how = spec.labels.get(ROLE_LABEL).is_some_and(|role| role == Role::Agent.as_str()).then(|| how(inner, spec));
    let launch = inner.state().starts.new_id();
    let mut spec = spec.clone();
    spec.labels.insert(LAUNCH_LABEL.to_owned(), launch.clone());
    match inner.terminals.run(&spec) {
        Ok(address) => {
            if let Some(how) = how {
                launched(&spec, &address, how);
            }
            Ok(Launched { address, launch, replaces: spec.labels.contains_key(REPLACES_LABEL) })
        }
        Err(e) => {
            lose(inner, launch);
            Err(e)
        }
    }
}

/// Keeps that nobody wants the terminal of start `launch`, and ends it when core has it by now: the watcher may have seen it before, and
/// looks again only at the next news. Aside, since a core that was late once can be late again.
fn lose(inner: &Arc<Inner>, launch: String) {
    inner.state().starts.lost.insert(launch.clone(), false);
    let inner = Arc::clone(inner);
    std::thread::spawn(move || match inner.terminals.list(&[(LAUNCH_LABEL.to_owned(), launch)].into(), false) {
        Ok(there) => drop(without_lost(&inner, there)),
        Err(e) => tracing::warn!("cannot look for the terminal of a start that failed: {}", e.message),
    });
}

/// `terminals` without those of starts that failed and of agents that a switch replaced, which this ends. Call it outside the state lock.
pub(crate) fn without_lost(inner: &Arc<Inner>, terminals: Vec<Terminal>) -> Vec<Terminal> {
    sort_left_behind(inner, &terminals);
    let is_lost = |t: &Terminal| t.labels.get(LAUNCH_LABEL).and_then(|id| inner.state().starts.lost.get(id).copied());
    let (lost, known): (Vec<_>, Vec<_>) = terminals.into_iter().partition(|t| is_lost(t).is_some());
    for t in lost.iter().filter(|t| t.is_live() && is_lost(t) == Some(false)) {
        tracing::warn!(terminal = %t.address, "core started a terminal after its start had failed: it ends now");
        match inner.terminals.kill(&t.address) {
            Err(e) if e.kind() != ErrorKind::NotFound => tracing::warn!(terminal = %t.address, "cannot end it: {}", e.message),
            _ => {
                inner.state().starts.lost.insert(t.labels[LAUNCH_LABEL].clone(), true);
            }
        }
    }
    let (replaced, known): (Vec<_>, Vec<_>) = known.into_iter().partition(|t| inner.state().starts.is_replaced(t));
    for t in replaced.iter().filter(|t| t.is_live()) {
        let Some((new, false)) = inner.state().starts.replaced.get(&t.address).cloned() else { continue };
        tracing::info!(terminal = %t.address, "a restart cut off a switch before its old agent ended: it ends now");
        ending(&t.address);
        match inner.terminals.kill(&t.address) {
            Err(e) if e.kind() != ErrorKind::NotFound => tracing::warn!(terminal = %t.address, "cannot end it: {}", e.message),
            _ => {
                inner.state().starts.replaced.insert(t.address.clone(), (new.clone(), true));
                switch_over(inner, &new);
            }
        }
    }
    known
}

/// Decides about the terminals of starts that an earlier daemon left behind: one that its session has a place for is taken over, and one that
/// it has none for counts as lost.
pub(crate) fn sort_left_behind(inner: &Arc<Inner>, terminals: &[Terminal]) {
    let mut taken = Vec::new();
    let mut cut_off = Vec::new();
    let mut missing = Vec::new();
    {
        let mut state = inner.state();
        for t in terminals.iter().filter(|t| t.is_live()) {
            if !state.starts.left_behind(t) || state.starts.is_lost(t) {
                continue;
            }
            let id = t.labels[LAUNCH_LABEL].clone();
            match place_of(inner, &state, t, terminals) {
                Place::Its => {
                    state.starts.kept.insert(id);
                    taken.push(&t.address);
                }
                Place::None => drop(state.starts.lost.insert(id, false)),
                Place::OldStays => {
                    state.starts.lost.insert(id, false);
                    cut_off.push(t);
                }
                Place::ItsAfter(old) => {
                    state.starts.kept.insert(id);
                    if old.is_empty() {
                        taken.push(&t.address);
                    }
                    state.starts.replaced.extend(old.into_iter().map(|old| (old.address.clone(), (t.address.clone(), false))));
                }
                Place::OldMissing(old) => missing.push((t, old)),
                Place::Taken(by) => {
                    state.starts.lost.insert(id, false);
                    keep_conversation(&mut state, t, by);
                }
                Place::Unsettled => {}
            }
        }
    }
    let label = |t: &Terminal, key: &str| t.labels.get(key).cloned().unwrap_or_default();
    for t in cut_off {
        cut_switch::close_new(inner, &label(t, SESSION_LABEL), &label(t, TERMINAL_LABEL));
    }
    for (t, old) in missing {
        if has_ended(inner, &label(t, SESSION_LABEL), &old) && close_missing(inner, t, terminals) {
            taken.push(&t.address);
        }
    }
    for address in taken {
        tracing::info!(terminal = %address, "core started a terminal that an earlier daemon asked for: it goes on");
        switch_over(inner, address);
    }
}

/// What a session has for a terminal that an earlier daemon asked for.
enum Place<'a> {
    Its,
    None,
    /// The agent has this terminal already.
    Taken(&'a Terminal),
    /// A switch to this agent was cut off before the old one closed, so the old one goes on.
    OldStays,
    /// As `Its`, and the old agent of the switch has these terminals, which are to end.
    ItsAfter(Vec<&'a Terminal>),
    /// The old agent of the switch, named here, is to stay, and core has no live terminal of it. If it ended, this one is all there is.
    OldMissing(String),
    /// A start of the agent is under way, and which terminal the agent keeps depends on how it ends.
    Unsettled,
}

/// Whether the terminal of agent `name` ended for good. One that core lost, with a core that stopped for example, can come back with its agent.
fn has_ended(inner: &Inner, session: &str, name: &str) -> bool {
    let all = match inner.terminals.list(&[(SESSION_LABEL.to_owned(), session.to_owned())].into(), true) {
        Ok(all) => all,
        Err(e) => {
            tracing::warn!(session, agent = name, "cannot ask core how the agent's terminal ended: {}", e.message);
            return false;
        }
    };
    let own = |t: &&Terminal| t.labels.get(ROLE_LABEL).is_some_and(|role| role == Role::Agent.as_str()) && t.labels.get(TERMINAL_LABEL).is_some_and(|n| n == name);
    let created = |t: &&Terminal| t.extra.get("created_ms").and_then(serde_json::Value::as_u64);
    let is_final = |t: &Terminal| {
        let ended = !t.is_live() && t.extra.get("reason").and_then(serde_json::Value::as_str).is_some_and(|reason| matches!(reason, "exited" | "killed"));
        ended || (t.is_live() && crate::terminals::own_shell_in_front(t).is_some())
    };
    all.iter().filter(own).max_by_key(created).is_none_or(is_final)
}

/// Closes the row of the old agent of a cut-off switch, which ended, so that the new one in `terminal` goes on. False when that is no longer so.
fn close_missing(inner: &Arc<Inner>, terminal: &Terminal, all: &[Terminal]) -> bool {
    let session = &terminal.labels[SESSION_LABEL];
    let mut state = inner.state();
    // Another call can have decided, or opened the old agent again, while core was asked.
    if !state.starts.left_behind(terminal) || state.starts.is_lost(terminal) {
        return false;
    }
    let Place::OldMissing(old) = place_of(inner, &state, terminal, all) else { return false };
    if let Err(e) = state.sessions.set_agent_state(session, &old, AgentState::Closed, ktrlr_kernel::Timestamp::now()).and_then(|()| state.sessions.clear_agent_token(session, &old)) {
        tracing::warn!(session, agent = %old, error = %e, "cannot close an agent that exited");
        return false;
    }
    state.starts.kept.insert(terminal.labels[LAUNCH_LABEL].clone());
    drop(state);
    tracing::info!(session, agent = %old, "an agent exited while no daemon ran, and a restart cut off its switch to another one: the new one goes on");
    crate::asks::agent_closed(inner, session, &old);
    true
}

/// Goes by what is stored: what an earlier daemon knew of an end or a failure went with it. When that does not say, the terminal has its place.
/// A shell has no row that says that somebody closed it, so an active session keeps it.
fn place_of<'a>(inner: &Inner, state: &State, terminal: &Terminal, all: &'a [Terminal]) -> Place<'a> {
    let label = |key: &str| terminal.labels.get(key).map_or("", String::as_str);
    let (id, name) = (label(SESSION_LABEL), label(TERMINAL_LABEL));
    match state.sessions.get(id) {
        Ok(session) if session.state != SessionState::Active => return Place::None,
        Err(SessionError::NotFound(_)) if state.starts.knows_sessions => return Place::None,
        Err(_) => return Place::Its,
        Ok(_) => {}
    }
    if label(ROLE_LABEL) != Role::Agent.as_str() {
        return Place::Its;
    }
    match state.sessions.agent(id, name) {
        Ok(row) if row.state != AgentState::Running || crate::agent_rows::in_conversation(&row) => return Place::None,
        Err(SessionError::NotFound(_)) => return Place::None,
        _ => {}
    }
    if crate::conversation::launches(inner, id, name) {
        return Place::Unsettled;
    }
    if let Some(replaces) = terminal.labels.get(REPLACES_LABEL).and_then(|label| Replaces::from_label(label)) {
        // An old agent that exited to its code session's shell left its terminal live as an agent's (t-jwd8rdor).
        let is_old = |t: &&Terminal| {
            t.labels.get(SESSION_LABEL).is_some_and(|session| session == id)
                && crate::agent_sessions::agent_terminal(std::slice::from_ref(t), &replaces.agent).is_some()
                && crate::terminals::own_shell_in_front(t).is_none()
        };
        let rows = crate::agent_rows::rows(state, id);
        let old: Vec<&Terminal> = all.iter().filter(is_old).collect();
        let needs_terminal = rows.iter().any(|row| row.name == replaces.agent && !crate::agent_rows::in_conversation(row));
        match replaces.who_stays(&rows) {
            Stays::Old if old.is_empty() && needs_terminal => {
                return if crate::conversation::launches(inner, id, &replaces.agent) { Place::Unsettled } else { Place::OldMissing(replaces.agent) };
            }
            Stays::Old => return Place::OldStays,
            Stays::New => return Place::ItsAfter(old),
            Stays::Both => {}
        }
    }
    let goes_on = |t: &&Terminal| t.address != terminal.address && !t.labels.contains_key(ENDING_VIEW_LABEL) && !state.starts.is_lost(t);
    all.iter()
        .filter(goes_on)
        .filter(|t| t.labels.get(SESSION_LABEL).is_some_and(|session| session == id))
        .find(|t| crate::agent_sessions::agent_terminal(std::slice::from_ref(t), name).is_some())
        .map_or(Place::Its, Place::Taken)
}

/// A new conversation is in its agent's row before core starts the terminal for it. When that terminal ends and the one before goes on, so
/// does the conversation of the one before.
fn keep_conversation(state: &mut State, lost: &Terminal, goes_on: &Terminal) {
    let label = |t: &Terminal, key: &str| t.labels.get(key).filter(|value| !value.is_empty()).cloned();
    let (Some(session), Some(name), Some(held)) = (label(lost, SESSION_LABEL), label(lost, TERMINAL_LABEL), label(goes_on, AGENT_SESSION_LABEL)) else { return };
    let Ok(row) = state.sessions.agent(&session, &name) else { return };
    if row.conversation.as_ref() == Some(&held) || row.conversation != label(lost, AGENT_SESSION_LABEL) {
        return;
    }
    let before = row.conversation.clone();
    if let Err(e) = state.sessions.upsert_agent(&AgentRecord { conversation: Some(held.clone()), ..row }) {
        tracing::warn!(%session, agent = %name, error = %e, "cannot keep the agent's old conversation");
        return;
    }
    crate::share::conversation_moved(state, &session, &name, before.as_deref(), Some(&held));
}

/// Takes `LAUNCH_LABEL` off a terminal whose start is over. Aside, since nothing waits for it, a daemon that stops least of all: while the
/// label stays, a later daemon asks again whether the terminal has its place.
pub(crate) fn over(inner: &Arc<Inner>, address: &str) {
    unlabel(inner, address, &[LAUNCH_LABEL]);
}

/// As `over`, for a terminal that may have taken over from another agent, which ended.
pub(crate) fn switch_over(inner: &Arc<Inner>, address: &str) {
    unlabel(inner, address, &[LAUNCH_LABEL, REPLACES_LABEL]);
}

fn unlabel(inner: &Arc<Inner>, address: &str, labels: &[&str]) {
    let (inner, address) = (Arc::clone(inner), address.to_owned());
    let labels = labels.iter().map(|label| ((*label).to_owned(), String::new())).collect();
    std::thread::spawn(move || {
        if let Err(e) = inner.terminals.label(&address, &labels)
            && e.kind() != ErrorKind::NotFound
        {
            tracing::warn!(terminal = %address, "cannot mark a terminal's start as over: {}", e.message);
        }
    });
}

/// Answers the address of the terminal that core started for a launch, when nothing ended its agent meanwhile. Otherwise it ends that terminal.
pub(crate) fn finish(inner: &Arc<Inner>, starting: Starting, terminal: Launched) -> Result<String, RpcError> {
    let Err(ended) = starting.finish() else {
        if !terminal.replaces {
            over(inner, &terminal.address);
        }
        return Ok(terminal.address);
    };
    end_own(inner, terminal);
    drop(ended);
    Err(ended_meanwhile())
}

/// Ends a terminal that this daemon just started and nobody wants any more. When core does not end it now, the watcher tries again.
pub(crate) fn end_own(inner: &Inner, terminal: Launched) {
    ending(&terminal.address);
    if let Err(e) = inner.terminals.kill(&terminal.address)
        && e.kind() != ErrorKind::NotFound
    {
        tracing::warn!(terminal = %terminal.address, "cannot end a terminal that was ended while it started: {}", e.message);
        inner.state().starts.lost.insert(terminal.launch, false);
    }
}

pub(crate) fn ended_meanwhile() -> RpcError {
    RpcError::new(ErrorKind::Conflict, "it was ended while it started")
}

/// An optional login probe runs after core starts the terminal, so a broken probe cannot hold up session creation.
pub(crate) fn run_checked(inner: &Arc<Inner>, spec: &RunSpec, identity: Option<&Identity>, line: &str) -> Result<Launched, RpcError> {
    let launched = run(inner, spec)?;
    // An injected core has not necessarily launched anything on this daemon's machine.
    if inner.options.terminals.is_some() {
        return Ok(launched);
    }
    let Some(identity) = identity.filter(|identity| identity.wrapper.is_none()) else { return Ok(launched) };
    let registry = inner.agent_drivers.registry();
    let Some(driver) = registry.get(&identity.driver) else { return Ok(launched) };
    let Some(check) = driver.terminal.login.clone() else { return Ok(launched) };
    let Some(command) = login_command(spec, line, &check.args) else { return Ok(launched) };
    let terminal = launched.address.clone();
    let inner = Arc::clone(inner);
    let _ = std::thread::Builder::new().name("ktrl-login-check".into()).spawn(move || {
        if !signed_out(command, &check, Duration::from_secs(2)) {
            return;
        }
        if inner.terminals.get(&terminal).is_ok_and(|t| t.is_live() && !t.reported && t.status.is_none()) {
            let _ = inner.terminals.label(&terminal, &[(LOGIN_LABEL.to_owned(), check.message)].into());
        }
    });
    Ok(launched)
}

fn login_command(spec: &RunSpec, line: &str, args: &[String]) -> Option<Command> {
    use workspaces::command::{program_word, split_words};

    let program = program_word(line)?;
    let start = program.as_ptr() as usize - line.as_ptr() as usize;
    let mut command = Command::new(split_words(program).first()?);
    command.args(args).envs(&spec.env);
    for word in split_words(&line[..start]) {
        if let Some((key, value)) = word.split_once('=') {
            // The probe interprets literal assignments only. Shell expansion may select another login.
            if value.contains(['$', '`', '~']) {
                return None;
            }
            command.env(key, value);
        }
    }
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    Some(command)
}

fn signed_out(command: Command, check: &workspaces::driver::LoginCheck, timeout: Duration) -> bool {
    crate::machines::capture_command_group(command, None, timeout, 4096).is_ok_and(|output| {
        output.code == i32::from(check.signed_out_exit)
            && [&output.stdout, &output.stderr].into_iter().any(|bytes| String::from_utf8_lossy(bytes).lines().any(|line| line.trim() == check.signed_out_line))
    })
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
    tracing::info!(session = label(SESSION_LABEL), terminal = label(TERMINAL_LABEL), program = label(AGENT_DRIVER_LABEL), conversation = label(AGENT_SESSION_LABEL), how, address, "agent launched");
    if let Ok(mut launches) = LAUNCHES.lock() {
        launches.get_or_insert_with(HashMap::new).insert(address.to_owned(), (Instant::now(), how == "resume" || how == "reopen"));
    }
}

/// An agent terminal that was live and is not any more.
pub(crate) struct Ended {
    pub session: String,
    pub address: String,
    pub name: String,
    /// Another terminal of the same agent runs: the agent started a new one before it ended this one (`conversation.new`).
    pub replaced: bool,
}

/// Warns about the agents that ended badly and closes the row of each agent whose terminal ended. Reads core, so call it outside the state lock.
pub(crate) fn ended(inner: &std::sync::Arc<Inner>, ended: Vec<Ended>) {
    for agent in ended {
        let launch = LAUNCHES.lock().ok().and_then(|mut launches| launches.as_mut()?.remove(&agent.address));
        if let Some((at, true)) = launch
            && at.elapsed() < QUICK_EXIT
        {
            let first = inner.terminals.read(&agent.address, 40).ok().and_then(|read| read.text.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned)).unwrap_or_default();
            tracing::warn!(session = %agent.session, terminal = %agent.name, secs = at.elapsed().as_secs_f64(), output = %first, "agent exited right after it resumed a conversation");
        }
        crate::agent_rows::exited(inner, &agent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::store::TranscriptStore;

    #[cfg(unix)]
    #[test]
    fn a_login_check_requires_the_drivers_exit_and_output_and_times_out() {
        let check = workspaces::driver::built_in("codex").unwrap().terminal.login.as_ref().unwrap();
        let probe = |script| {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", script]);
            cmd
        };
        // Long, so a slow shell start under load is not read as a timeout: only the last probe is meant to run out.
        let timeout = Duration::from_secs(60);
        assert!(signed_out(probe("echo 'Not logged in' >&2; exit 1"), check, timeout));
        assert!(!signed_out(probe("echo 'Not logged in'"), check, timeout));
        assert!(!signed_out(probe("echo 'cannot read config' >&2; exit 1"), check, timeout));
        assert!(!signed_out(probe("echo 'Not logged in'; exec sleep 30"), check, Duration::ZERO));
    }

    #[test]
    fn the_probe_uses_the_launch_executable_and_literal_environment() {
        let mut spec = RunSpec::new(vec![]);
        spec.env.insert("EXTRA".into(), "retained".into());
        let command = login_command(&spec, "CODEX_HOME='/some home' '/other bin/codex' --no-daemon", &["login".into(), "status".into()]).unwrap();
        assert_eq!(command.get_program(), "/other bin/codex");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["login", "status"]);
        assert!(command.get_envs().any(|(key, value)| key == "CODEX_HOME" && value.is_some_and(|v| v == "/some home")));
        assert!(login_command(&spec, "CODEX_HOME=$HOME/codex codex", &[]).is_none());
    }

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
        ended(inner, vec![Ended { session: "s".into(), address: address.into(), name: "claude".into(), replaced: false }]);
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
