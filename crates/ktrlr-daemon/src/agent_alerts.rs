//! Agent alerts for the history: one row when an agent needs the person, finishes or stops.
//! The daemon watches every terminal its local core lists, including other machines' terminals
//! the core forwards, so the history is complete for code sessions, chats, path sessions and
//! plain terminals, whether or not an app pane shows them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use core_client::startup::is_startup_prompt;
use core_client::types::{Labels, Terminal};
use core_client::watch::{Change, EventKind};
use ktrlr_kernel::notifications::KEEP;
use ktrlr_ops::agent::conversation::AgentView;
use serde_json::Value;
use sessions::view::{ROLE_LABEL, Role, SESSION_LABEL, TERMINAL_LABEL};
use sessions::{LOCAL_MACHINE, NewNotification, NotificationEvent, NotificationTarget, machine_of};

use crate::{Inner, State};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Alert {
    NeedsYou,
    Finished,
    Stopped,
}

/// The app's attention rule for one status change, minus its `looking` input: the daemon cannot
/// know what the person sees, so it records finished and stopped always and the app marks the
/// row read when the person was looking.
/// A status that clears while busy is an agent that ended: core clears it when the shell is back in front.
pub(crate) fn alert(prev: Option<&str>, new: Option<&str>) -> Option<Alert> {
    let blocked = |w: Option<&str>| matches!(w, Some("blocked" | "error"));
    let busy = |w: Option<&str>| matches!(w, Some("working" | "blocked" | "error"));
    if blocked(new) && !blocked(prev) {
        Some(Alert::NeedsYou)
    } else if busy(prev) && new.is_some() && !busy(new) {
        Some(Alert::Finished)
    } else if busy(prev) && new.is_none() {
        Some(Alert::Stopped)
    } else {
        None
    }
}

/// What the daemon knows about a terminal that raised an alert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Raised {
    pub alert: Alert,
    pub machine: String,
    /// Bare on its machine. None for an agent in the conversation view, which has no core terminal.
    pub terminal: Option<String>,
    pub session: Option<String>,
    /// The agent's name in its session, which the row targets. None for a terminal that is no agent of a session.
    pub agent_name: Option<String>,
    /// What the row calls the agent when its session has no name to give: the program's own name, for a terminal outside any session.
    pub agent: Option<String>,
    pub msg: Option<String>,
    pub title: Option<String>,
}

#[derive(Default)]
struct Tracked {
    pid: Option<u64>,
    word: Option<String>,
    /// `word` is a question the agent asked before it started.
    at_startup: bool,
    msg: Option<String>,
    app: Option<String>,
    name: Option<String>,
    title: Option<String>,
    session: Option<String>,
    /// The agent terminal's name in its session (`ktrlr.terminal`), which is the agent's name.
    agent_name: Option<String>,
    sub_agent: bool,
}

impl Tracked {
    /// The word to compare `new` with. An answered startup question leaves nothing that could finish or stop: the
    /// agent only starts now.
    fn word_before(&self, new: Option<&str>) -> Option<&str> {
        self.word.as_deref().filter(|_| !self.at_startup || new == Some("blocked"))
    }

    fn from_record(t: &Terminal, before: Option<&Tracked>) -> Tracked {
        let text = |key: &str| t.extra.get(key).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_owned);
        Tracked {
            pid: t.extra.get("pid").and_then(|v| v.as_u64()),
            word: t.status.as_ref().map(|s| s.state.clone()),
            at_startup: is_startup_prompt(t.status.as_ref(), &t.records),
            msg: t.status.as_ref().and_then(|s| s.msg.clone()),
            app: t.status.as_ref().and_then(|s| s.app.clone()).filter(|a| !a.is_empty()).or_else(|| before.and_then(|b| b.app.clone())),
            name: text("name"),
            title: text("title"),
            session: t.labels.get(SESSION_LABEL).filter(|s| !s.is_empty()).cloned(),
            agent_name: agent_name(&t.labels),
            sub_agent: text("parent").is_some(),
        }
    }
}

fn agent_name(labels: &Labels) -> Option<String> {
    let is_agent = labels.get(ROLE_LABEL).is_some_and(|role| role == Role::Agent.as_str());
    labels.get(TERMINAL_LABEL).filter(|name| is_agent && !name.is_empty()).cloned()
}

/// Every local-core terminal's last seen status, and the alerts its changes raise.
#[derive(Default)]
pub(crate) struct Tracker {
    terminals: BTreeMap<String, Tracked>,
    /// The first snapshot is the state before the daemon looked: it is not news.
    primed: bool,
    /// The addresses whose agent stopped waiting since the last `take_answered`.
    answered: Vec<String>,
    /// The agents that waited when core stopped listing them, by bare terminal and process. Core drops the terminals of a linked
    /// machine that it renames, and those of one it cannot reach when it starts again, and later lists them anew.
    unlisted: BTreeMap<(String, u64), Tracked>,
}

fn waits(word: Option<&str>) -> bool {
    matches!(word, Some("blocked" | "error"))
}

impl Tracker {
    pub(crate) fn apply(&mut self, change: &Change) -> Vec<Raised> {
        let mut raised = Vec::new();
        match change {
            Change::Snapshot(terminals) => {
                let quiet = !self.primed;
                self.primed = true;
                let gone: Vec<String> = self.terminals.keys().filter(|address| !terminals.iter().any(|t| &t.address == *address && t.is_live())).cloned().collect();
                gone.iter().for_each(|address| self.forget(address));
                for t in terminals {
                    self.record(t, quiet, &mut raised);
                }
            }
            Change::Event(event) => match &event.kind {
                EventKind::Created(t) | EventKind::Restarted(t) => self.record(t, false, &mut raised),
                EventKind::Labels { record: Some(t), .. } => self.record(t, false, &mut raised),
                EventKind::Labels { labels, record: None } => {
                    if let Some(known) = self.terminals.get_mut(&event.terminal) {
                        known.session = labels.get(SESSION_LABEL).filter(|s| !s.is_empty()).cloned();
                        known.agent_name = agent_name(labels);
                    }
                }
                EventKind::Status { status, records, .. } => {
                    if let Some(known) = self.terminals.get_mut(&event.terminal) {
                        let new = status.as_ref().map(|s| s.state.clone());
                        let found = (!known.sub_agent).then(|| alert(known.word_before(new.as_deref()), new.as_deref())).flatten();
                        if waits(known.word.as_deref()) && !waits(new.as_deref()) {
                            self.answered.push(event.terminal.clone());
                        }
                        known.word = new;
                        known.at_startup = is_startup_prompt(status.as_ref(), records);
                        known.msg = status.as_ref().and_then(|s| s.msg.clone());
                        if let Some(app) = status.as_ref().and_then(|s| s.app.clone()).filter(|a| !a.is_empty()) {
                            known.app = Some(app);
                        }
                        if let Some(found) = found {
                            raised.push(raise(&event.terminal, known, found));
                        }
                    }
                }
                EventKind::Title { title } => {
                    if let Some(known) = self.terminals.get_mut(&event.terminal) {
                        known.title = Some(title.clone()).filter(|t| !t.is_empty());
                    }
                }
                EventKind::Finished { .. } | EventKind::Removed => self.forget(&event.terminal),
                EventKind::Turn { .. } | EventKind::Lost | EventKind::Other { .. } => {}
            },
            Change::Closed => {}
        }
        raised
    }

    pub(crate) fn take_answered(&mut self) -> Vec<String> {
        std::mem::take(&mut self.answered)
    }

    /// Whether the agent of each terminal waits for the person now. None before core first listed them.
    fn waiting(&self) -> Option<BTreeMap<String, bool>> {
        self.primed.then(|| self.terminals.iter().map(|(address, known)| (address.clone(), waits(known.word.as_deref()) && !known.sub_agent)).collect())
    }

    fn forget(&mut self, address: &str) {
        let Some(known) = self.terminals.remove(address).filter(|known| waits(known.word.as_deref())) else { return };
        self.answered.push(address.to_owned());
        if let Some(pid) = known.pid {
            self.unlisted.insert((bare(address).to_owned(), pid), known);
        }
    }

    fn record(&mut self, t: &Terminal, quiet: bool, raised: &mut Vec<Raised>) {
        // A finished terminal's status clears with its program; that is not an agent that stopped.
        if !t.is_live() {
            self.forget(&t.address);
            return;
        }
        let pid = t.extra.get("pid").and_then(|v| v.as_u64());
        let listed_anew = pid.and_then(|pid| self.unlisted.remove(&(bare(&t.address).to_owned(), pid)));
        let before = self.terminals.get(&t.address).or(listed_anew.as_ref());
        let mut now = Tracked::from_record(t, before);
        if before.is_some_and(|b| waits(b.word.as_deref())) && !waits(now.word.as_deref()) {
            self.answered.push(t.address.clone());
        }
        // A core restart resumes terminals without a status, under a new process: not an agent that stopped.
        let same_process = now.pid.is_some() && before.is_some_and(|b| b.pid == now.pid);
        let prev = before.filter(|_| same_process).and_then(|b| b.word_before(now.word.as_deref()));
        if !quiet && !now.sub_agent {
            if let Some(found) = alert(prev, now.word.as_deref()) {
                raised.push(raise(&t.address, &now, found));
            }
        }
        // Core hands back a record without the program's name between reports.
        if now.app.is_none() {
            now.app = before.and_then(|b| b.app.clone());
        }
        self.terminals.insert(t.address.clone(), now);
    }
}

fn bare(address: &str) -> &str {
    address.split_once('/').map_or(address, |(_, bare)| bare)
}

fn raise(address: &str, t: &Tracked, alert: Alert) -> Raised {
    let machine = machine_of(address).to_owned();
    let terminal = bare(address).to_owned();
    let agent_name = t.session.as_ref().and_then(|_| t.agent_name.clone());
    Raised { alert, machine, terminal: Some(terminal), session: t.session.clone(), agent_name, agent: t.name.clone().or_else(|| t.app.clone()), msg: t.msg.clone(), title: t.title.clone() }
}

/// The agent's title without the status glyph it puts first ("✳ Fix the build").
fn clean(text: &str) -> String {
    text.trim_start_matches(|c: char| !c.is_alphanumeric() && !"([{\"'`~/".contains(c)).trim().to_owned()
}

/// The history row for an alert. `session_name` is the session's name when the daemon knows it.
pub(crate) fn notification(raised: &Raised, session_name: Option<&str>) -> NewNotification {
    let name = session_name.or(raised.agent.as_deref()).filter(|n| !n.is_empty()).unwrap_or("An agent");
    let target = NotificationTarget { session: raised.session.clone(), agent: raised.agent_name.clone(), terminal: raised.terminal.clone(), task: None, ..NotificationTarget::default() };
    let (mut row, detail) = match raised.alert {
        Alert::NeedsYou => (NewNotification::needs_you(&raised.machine, name, target), &raised.msg),
        Alert::Finished => (NewNotification::finished(&raised.machine, name, target), &raised.title),
        Alert::Stopped => (NewNotification::stopped(&raised.machine, name, target), &raised.title),
    };
    row.body = detail.as_deref().map(clean).filter(|b| !b.is_empty());
    row
}

/// Raises the alert an agent in the conversation view earns when its status moves, by the rule an agent terminal's status follows. The agent
/// has no core terminal, so the watcher over core's terminals never sees it. An agent that stops working is not alerted: a conversation
/// ends its process on a stop or a switch, and neither is news to the person who asked for it.
pub(crate) fn view_agent_moved(state: &mut State, session: &str, agent: &str) {
    if state.conversations.is_replaying(session, agent) {
        return;
    }
    let key = (session.to_owned(), agent.to_owned());
    let in_view = state.sessions.agent(session, agent).is_ok_and(|row| crate::agent_rows::in_conversation(&row) && row.state == sessions::AgentState::Running);
    let word = in_view.then(|| state.conversations.alert_status(session, agent)).flatten();
    let outside_turn = state.conversations.asks_outside_turn(session, agent);
    let prev = match word {
        Some(word) => state.live.view_agent_words.insert(key, (word, outside_turn)),
        None => state.live.view_agent_words.remove(&key),
    };
    // Whatever was known before: a queued note can be from before this daemon started.
    if !waits(word) {
        crate::push::agent_answered(state, LOCAL_MACHINE, session, agent);
    }
    let (prev, asked_outside_turn) = prev.unzip();
    let Some(found) = word.and_then(|word| alert(prev, Some(word))).filter(|found| *found != Alert::Finished || asked_outside_turn != Some(true)) else { return };
    let Ok(record) = state.sessions.get(session) else { return };
    let raised = Raised {
        alert: found,
        machine: LOCAL_MACHINE.to_owned(),
        terminal: None,
        session: Some(session.to_owned()),
        agent_name: Some(agent.to_owned()),
        agent: None,
        msg: state.conversations.question(session, agent),
        title: None,
    };
    let wait = state.conversations.wait(session, agent);
    append_view_agent(state, notification(&raised, Some(&record.name)), wait);
}

/// Records the alert of an agent in the conversation view, unless its newest row is about the same wait: when this daemon or the
/// agent's own starts again, the agent shows up as blocked once more.
fn append_view_agent(state: &mut State, mut row: NewNotification, wait: Option<String>) {
    row.wait = wait.filter(|_| row.event == NotificationEvent::NeedsYou);
    if let (Some(wait), Some(session), Some(agent)) = (&row.wait, &row.target.session, &row.target.agent)
        && state.sessions.last_wait(&row.machine, session, agent).is_ok_and(|last| last.as_ref() == Some(wait))
    {
        return;
    }
    if let Err(e) = crate::notifications::append(state, &row) {
        tracing::error!(error = %e.message, machine = %row.machine, "cannot record an agent alert");
    }
}

/// Whether the agent in the conversation view waits for the person now. None for one this daemon does not know. One that nobody can
/// tell about yet, since its replay still runs, counts as waiting.
pub(crate) fn conversation_waits(state: &State, machine: &str, session: &str, agent: &str) -> Option<bool> {
    let key = (session.to_owned(), agent.to_owned());
    if machine == LOCAL_MACHINE {
        if state.conversations.is_replaying(session, agent) {
            return Some(true);
        }
        return state.live.view_agent_words.get(&key).map(|(word, _)| waits(Some(word)));
    }
    state.linked_agents.agents.get(machine)?.get(&key).map(|known| known.replaying || waits(known.word.as_deref()))
}

/// Forgets a machine that core no longer lists, and the notes about its agents that did not go out yet. Another machine can get its name.
pub(crate) fn forget_machine(state: &mut State, machine: &str) {
    state.linked_agents.forget(machine);
    crate::push::machine_gone(state, machine);
}

/// Moves what is known about the agents of a machine to its new name.
pub(crate) fn rename_machine(state: &mut State, from: &str, to: &str) {
    state.linked_agents.rename(from, to);
    crate::push::machine_renamed(state, from, to);
}

/// Forgets the agents of the machine's sessions that `keep` refuses.
pub(crate) fn keep_linked_sessions(state: &mut State, machine: &str, keep: impl Fn(&str) -> bool) {
    drop_linked(state, machine, |session, _| keep(session));
}

/// An agent that is gone has nothing to answer, so its note must not go out.
fn drop_linked(state: &mut State, machine: &str, keep: impl Fn(&str, &str) -> bool) {
    for (session, agent) in state.linked_agents.retain(machine, keep) {
        crate::push::agent_answered(state, machine, &session, &agent);
    }
}

/// Whether two names of what an agent waits for are of two waits. A ktrl older than the names gives none, and then nobody can tell.
fn is_another_wait(before: Option<&str>, now: Option<&str>) -> bool {
    before.zip(now).is_some_and(|(before, now)| before != now)
}

#[derive(Default)]
struct LinkedAgent {
    word: Option<String>,
    /// What it waits for (`SessionAgent::wait`).
    wait: Option<String>,
    /// Its session shows a starting conversation as working, which must not end with a "finished".
    starting: bool,
    /// What it last waited for came from no turn, so its answer finishes none.
    asked_outside_turn: bool,
    /// Its daemon started again and cannot tell yet if it waits (`SessionAgent::replaying`). The rest is from before.
    replaying: bool,
}

/// The conversation agents of linked machines, by machine, then session and agent. A linked machine's terminals reach the watch
/// above through core; its conversation agents show only in its session events.
#[derive(Default)]
pub(crate) struct Linked {
    agents: BTreeMap<String, BTreeMap<(String, String), LinkedAgent>>,
    /// The machines this daemon run had a snapshot of. What changed on one of them while its link was down is news.
    seen: BTreeSet<String>,
    pub(crate) ship_rows: Taken,
    pub(crate) notify_rows: Taken,
    /// The waiting asks of each machine that raised a row here. The history can drop the row while the ask still waits.
    pub(crate) raised_asks: BTreeMap<String, BTreeSet<String>>,
}

/// The newest notification of one kind that this hub took from each machine, by its id there.
#[derive(Default)]
pub(crate) struct Taken(BTreeMap<String, i64>);

impl Taken {
    /// The hub took the notification `id` from an event. An older ktrl's event has no id, and then the machine's next snapshot cannot tell
    /// which rows the hub had, so it counts as the first.
    pub(crate) fn took(&mut self, machine: &str, id: Option<i64>) {
        match id {
            Some(id) => self.0.insert(machine.to_owned(), id),
            None => self.0.remove(machine),
        };
    }

    /// Of the unread notifications a snapshot of the machine lists, the ones that came while the hub did not hear it, at most as many as the
    /// history keeps. None of them the first time: the hub cannot tell which are old. `newest` is the last id the machine gave out: below the
    /// one the hub had, the machine's ids started again, and that is a first time too.
    pub(crate) fn missed(&mut self, machine: &str, rows: &[Value], newest: Option<i64>) -> Vec<Value> {
        let id = |row: &Value| row["notification"].as_i64().unwrap_or_default();
        let last = self.0.get(machine).copied().filter(|last| newest.is_none_or(|newest| *last <= newest));
        // Not below `last`: a machine with many rows lists only some, and one left out now can be in a later list.
        let mark = rows.iter().map(id).chain(last).chain(newest).max().unwrap_or_default();
        self.0.insert(machine.to_owned(), mark);
        newest_kept(rows).iter().filter(|row| last.is_some_and(|last| id(row) > last)).cloned().collect()
    }

    fn rename(&mut self, from: &str, to: &str) {
        if let Some(id) = self.0.remove(from) {
            self.0.insert(to.to_owned(), id);
        }
    }
}

/// The end of a linked machine's list, oldest first: as many rows as the history keeps. The machine sets the length of its list.
pub(crate) fn newest_kept(rows: &[Value]) -> &[Value] {
    &rows[rows.len().saturating_sub(KEEP as usize)..]
}

impl Linked {
    /// Whether this is the first snapshot of `machine` in this daemon run. It shows the state before the hub looked, which is not news.
    pub(crate) fn first_look(&mut self, machine: &str) -> bool {
        self.seen.insert(machine.to_owned())
    }

    /// Whether a snapshot of `machine` came in this daemon run.
    pub(crate) fn has_seen(&self, machine: &str) -> bool {
        self.seen.contains(machine)
    }

    fn forget(&mut self, machine: &str) {
        self.agents.remove(machine);
        self.seen.remove(machine);
        self.ship_rows.0.remove(machine);
        self.notify_rows.0.remove(machine);
        self.raised_asks.remove(machine);
    }

    fn rename(&mut self, from: &str, to: &str) {
        if let Some(agents) = self.agents.remove(from) {
            self.agents.insert(to.to_owned(), agents);
        }
        if self.seen.remove(from) {
            self.seen.insert(to.to_owned());
        }
        self.ship_rows.rename(from, to);
        self.notify_rows.rename(from, to);
        if let Some(asks) = self.raised_asks.remove(from) {
            self.raised_asks.insert(to.to_owned(), asks);
        }
    }

    /// Keeps the machine's agents that `keep` accepts by session and name. Answers the others.
    fn retain(&mut self, machine: &str, keep: impl Fn(&str, &str) -> bool) -> Vec<(String, String)> {
        let mut dropped = Vec::new();
        if let Some(agents) = self.agents.get_mut(machine) {
            agents.retain(|(session, agent), _| {
                let kept = keep(session, agent);
                if !kept {
                    dropped.push((session.clone(), agent.clone()));
                }
                kept
            });
        }
        dropped
    }

    /// Forgets which conversations were starting or asked outside a turn: the event that ends either may have come while the link was down.
    pub(crate) fn forget_starts(&mut self, machine: &str) {
        self.agents.get_mut(machine).into_iter().flat_map(|agents| agents.values_mut()).for_each(|known| (known.starting, known.asked_outside_turn) = (false, false));
    }

    /// A `conversation.changed` of the machine, which alone tells a start from work, and for an older ktrl whether a turn asked.
    pub(crate) fn conversation(&mut self, machine: &str, view: &Value) {
        let agent = view["agent_name"].as_str().or_else(|| view["terminal"].as_str());
        let (Some(session), Some(agent)) = (view["session"].as_str(), agent) else { return };
        let key = (session.to_owned(), agent.to_owned());
        let known = self.agents.entry(machine.to_owned()).or_default().entry(key).or_default();
        known.starting = view["status"] == "starting";
        // The session row that ends the wait can come after the event that does, so an idle view leaves this as it was.
        match view["status"].as_str() {
            Some("blocked") => known.asked_outside_turn = view["turn_started_at"].is_null(),
            Some("working") => known.asked_outside_turn = false,
            _ => {}
        }
    }
}

/// The alerts of the conversation agents in a linked machine's session row, by the rule of `view_agent_moved`. An agent in
/// the terminal view has its alerts from the watch of core's terminals. `quiet` records without alerting.
pub(crate) fn linked_session(state: &mut State, machine: &str, row: &Value, quiet: bool) {
    let Some(session) = row["id"].as_str() else { return };
    let Some(agents) = row["agents"].as_array() else { return };
    drop_linked(state, machine, |of, name| of != session || agents.iter().any(|view| view["name"].as_str() == Some(name)));
    for view in agents {
        let Some(name) = view["name"].as_str() else { continue };
        let known = state.linked_agents.agents.entry(machine.to_owned()).or_default().entry((session.to_owned(), name.to_owned())).or_default();
        let in_view = view["view"] == AgentView::Conversation.as_str();
        known.replaying = in_view && view["replaying"] == true;
        if known.replaying {
            continue;
        }
        let word = in_view.then(|| view["status"].as_str().map(|word| if known.starting { "idle" } else { word }.to_owned())).flatten();
        let prev = std::mem::replace(&mut known.word, word.clone());
        let wait = view["wait"].as_str().map(str::to_owned);
        let no_turn_ended = known.asked_outside_turn && prev.as_deref() == Some("blocked");
        let asks_anew = is_another_wait(known.wait.as_deref(), wait.as_deref());
        known.wait.clone_from(&wait);
        // An older ktrl leaves it out, and then only its conversation event tells.
        if let Some(outside_turn) = view["outside_turn"].as_bool() {
            known.asked_outside_turn = outside_turn;
        }
        // Whatever was known before: a queued note can be about an agent this hub no longer knew.
        if !waits(word.as_deref()) {
            crate::push::agent_answered(state, machine, session, name);
        }
        let Some(found) = word.as_deref().and_then(|word| alert(prev.as_deref().filter(|_| !asks_anew), Some(word))).filter(|found| !quiet && (*found != Alert::Finished || !no_turn_ended)) else {
            continue;
        };
        let raised = Raised {
            alert: found,
            machine: machine.to_owned(),
            terminal: None,
            session: Some(session.to_owned()),
            agent_name: Some(name.to_owned()),
            agent: None,
            msg: view["question"].as_str().map(str::to_owned),
            title: None,
        };
        append_view_agent(state, notification(&raised, row["name"].as_str()), wait);
    }
}

pub(crate) fn start(inner: &Arc<Inner>) {
    let inner = Arc::clone(inner);
    let spawned = std::thread::Builder::new().name("ktrl-agent-alerts".into()).spawn(move || watch(&inner));
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start the agent alert watcher");
    }
}

fn watch(inner: &Arc<Inner>) {
    let mut backoff = Duration::from_secs(1);
    // Kept across streams: a status change while core was unreachable shows in the next snapshot.
    let mut tracker = Tracker::default();
    let mut waiting = None;
    while !inner.stopping.load(Ordering::SeqCst) {
        match inner.terminals.watch() {
            Ok(mut stream) => {
                backoff = Duration::from_secs(1);
                loop {
                    let changes = stream.next();
                    // One change at a time: an agent answered and asking again in one batch keeps its new note.
                    for change in &changes {
                        let raised = tracker.apply(change);
                        let now = tracker.waiting();
                        if now != waiting {
                            inner.state().push.terminals.clone_from(&now);
                            waiting = now;
                        }
                        answered(inner, &tracker.take_answered());
                        record(inner, &raised);
                    }
                    if changes.iter().any(|c| matches!(c, Change::Closed)) {
                        break;
                    }
                }
            }
            Err(e) => tracing::warn!("cannot watch herdr-core terminals for agent alerts: {}", e.message),
        }
        inner.nap(backoff);
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

fn answered(inner: &Arc<Inner>, addresses: &[String]) {
    if addresses.is_empty() {
        return;
    }
    let mut state = inner.state();
    for address in addresses {
        crate::push::terminal_answered(&mut state, machine_of(address), bare(address));
    }
}

fn record(inner: &Arc<Inner>, raised: &[Raised]) {
    if raised.is_empty() {
        return;
    }
    let mut state = inner.state();
    for found in raised {
        // Another machine's session ids are not in this store; its rows fall back to the agent's name.
        let name = (found.machine == LOCAL_MACHINE).then(|| found.session.as_deref().and_then(|id| state.sessions.get(id).ok())).flatten().map(|s| s.name);
        if let Err(e) = crate::notifications::append(&mut state, &notification(found, name.as_deref())) {
            tracing::error!(error = %e.message, "cannot record an agent alert");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_client::types::Status;
    use core_client::watch::Event;
    use serde_json::json;

    fn status(state: &str) -> Option<Status> {
        Some(Status { state: state.into(), ..Status::default() })
    }

    /// The hub sees only the status word in a machine's session row, so the machine's conversation event says whether a turn waits.
    #[test]
    fn a_linked_agent_that_asked_outside_a_turn_has_not_finished_once_answered() {
        for (turn, expected) in [(Value::Null, vec![NotificationEvent::NeedsYou]), (json!(5), vec![NotificationEvent::Finished, NotificationEvent::NeedsYou])] {
            let dir = tempfile::tempdir().unwrap();
            let daemon = crate::Daemon::open_for_test(dir.path());
            let mut state = daemon.inner.state();
            for (status, wait) in [("blocked", json!("w1")), ("idle", Value::Null)] {
                let started = if status == "blocked" { turn.clone() } else { Value::Null };
                state.linked_agents.conversation("box", &json!({"session": "s-1", "agent_name": "pi", "status": status, "turn_started_at": started}));
                linked_session(&mut state, "box", &json!({"id": "s-1", "name": "Fix login", "agents": [{"name": "pi", "view": "conversation", "status": status, "wait": wait}]}), false);
            }
            let events: Vec<_> = state.sessions.notifications(None, 10, false, None, None).unwrap().into_iter().map(|row| row.event).collect();
            assert_eq!(events, expected);
        }
    }

    /// The hub's first look at a machine is a session row, with no conversation event before it.
    #[test]
    fn a_hub_that_started_while_a_linked_agent_asked_outside_a_turn_raises_no_finished() {
        for (outside_turn, expected) in [(json!(true), vec![]), (json!(false), vec![NotificationEvent::Finished]), (Value::Null, vec![NotificationEvent::Finished])] {
            let dir = tempfile::tempdir().unwrap();
            let daemon = crate::Daemon::open_for_test(dir.path());
            let mut state = daemon.inner.state();
            let row = |status: &str, wait: Value, outside: &Value| json!({"id": "s-1", "name": "Fix login", "agents": [{"name": "pi", "view": "conversation", "status": status, "wait": wait, "outside_turn": outside}]});
            linked_session(&mut state, "box", &row("blocked", json!("w1"), &outside_turn), true);
            state.linked_agents.conversation("box", &json!({"session": "s-1", "agent_name": "pi", "status": "idle"}));
            linked_session(&mut state, "box", &row("idle", Value::Null, &Value::Null), false);
            let events: Vec<_> = state.sessions.notifications(None, 10, false, None, None).unwrap().into_iter().map(|row| row.event).collect();
            assert_eq!(events, expected, "outside_turn {outside_turn}");
        }
    }

    fn terminal(address: &str, pid: u64, word: Option<&str>) -> Terminal {
        let mut t = Terminal { address: address.into(), state: "live".into(), status: word.and_then(status), ..Terminal::default() };
        t.extra.insert("pid".into(), json!(pid));
        t
    }

    fn report(address: &str, word: Option<&str>) -> Change {
        Change::Event(Event { seq: 0, terminal: address.into(), kind: EventKind::Status { status: word.and_then(status), records: BTreeMap::new(), reported: true, status_ms: None } })
    }

    fn event(address: &str, kind: EventKind) -> Change {
        Change::Event(Event { seq: 0, terminal: address.into(), kind })
    }

    fn primed(terminals: Vec<Terminal>) -> Tracker {
        let mut tracker = Tracker::default();
        assert!(tracker.apply(&Change::Snapshot(terminals)).is_empty(), "the first snapshot is not news");
        tracker
    }

    fn kinds(raised: &[Raised]) -> Vec<Alert> {
        raised.iter().map(|r| r.alert).collect()
    }

    #[test]
    fn a_startup_question_needs_the_person_and_its_answer_is_no_news() {
        let asks = || {
            let question = Status { state: "blocked".into(), app: Some("codex".into()), kind: Some("permission".into()), ..Status::default() };
            let records = BTreeMap::from([("startup/trust".to_owned(), question.clone())]);
            event("t1", EventKind::Status { status: Some(question), records, reported: true, status_ms: None })
        };
        for answered in [vec![report("t1", None), report("t1", Some("idle"))], vec![report("t1", Some("idle"))]] {
            let mut tracker = primed(vec![terminal("t1", 10, None)]);
            assert_eq!(kinds(&tracker.apply(&asks())), [Alert::NeedsYou]);
            assert!(tracker.apply(&asks()).is_empty(), "the same question again");
            for change in &answered {
                assert!(tracker.apply(change).is_empty(), "codex only starts now: it did not finish or stop");
            }
            tracker.apply(&report("t1", Some("working")));
            assert_eq!(kinds(&tracker.apply(&report("t1", Some("idle")))), [Alert::Finished]);
        }
    }

    #[test]
    fn the_rule_covers_each_transition() {
        assert_eq!(alert(Some("working"), Some("blocked")), Some(Alert::NeedsYou));
        assert_eq!(alert(None, Some("error")), Some(Alert::NeedsYou));
        assert_eq!(alert(Some("idle"), Some("blocked")), Some(Alert::NeedsYou));
        assert_eq!(alert(Some("blocked"), Some("error")), None);
        assert_eq!(alert(Some("working"), Some("idle")), Some(Alert::Finished));
        assert_eq!(alert(Some("blocked"), Some("done")), Some(Alert::Finished));
        assert_eq!(alert(Some("working"), Some("working")), None);
        assert_eq!(alert(Some("working"), None), Some(Alert::Stopped));
        assert_eq!(alert(Some("idle"), None), None);
        assert_eq!(alert(None, Some("idle")), None);
        assert_eq!(alert(Some("idle"), Some("working")), None);
    }

    #[test]
    fn a_status_sequence_raises_needs_you_then_finished() {
        let mut tracker = primed(vec![terminal("t1", 10, Some("idle"))]);
        assert!(tracker.apply(&report("t1", Some("working"))).is_empty());
        assert_eq!(kinds(&tracker.apply(&report("t1", Some("blocked")))), [Alert::NeedsYou]);
        assert!(tracker.apply(&report("t1", Some("blocked"))).is_empty(), "a repeated report makes no row");
        assert_eq!(kinds(&tracker.apply(&report("t1", Some("idle")))), [Alert::Finished]);
        assert!(tracker.apply(&report("t1", Some("idle"))).is_empty());
    }

    #[test]
    fn a_status_that_clears_while_busy_is_stopped() {
        let mut tracker = primed(vec![terminal("t1", 10, Some("working"))]);
        assert_eq!(kinds(&tracker.apply(&report("t1", None))), [Alert::Stopped]);
        assert!(tracker.apply(&report("t1", None)).is_empty());
    }

    #[test]
    fn a_new_process_has_no_previous_status() {
        let mut tracker = primed(vec![terminal("t1", 10, Some("working"))]);
        let restarted = tracker.apply(&Change::Snapshot(vec![terminal("t1", 11, None)]));
        assert!(restarted.is_empty(), "a core restart resumes terminals without status");
        let resumed = tracker.apply(&event("t1", EventKind::Restarted(terminal("t1", 12, None))));
        assert!(resumed.is_empty());
        let same = tracker.apply(&Change::Snapshot(vec![terminal("t1", 12, Some("blocked"))]));
        assert_eq!(kinds(&same), [Alert::NeedsYou]);
    }

    #[test]
    fn a_later_snapshot_with_the_same_process_compares_to_the_last_status() {
        let mut tracker = primed(vec![terminal("t1", 10, Some("working"))]);
        assert_eq!(kinds(&tracker.apply(&Change::Snapshot(vec![terminal("t1", 10, Some("idle"))]))), [Alert::Finished]);
    }

    #[test]
    fn removed_and_finished_terminals_make_no_row() {
        let mut tracker = primed(vec![terminal("t1", 10, Some("working")), terminal("t2", 20, Some("working"))]);
        assert!(tracker.apply(&event("t1", EventKind::Removed)).is_empty());
        assert!(tracker.apply(&event("t2", EventKind::Finished { exit_code: Some(0), reason: None })).is_empty());
        assert!(tracker.apply(&report("t1", None)).is_empty(), "a removed terminal is forgotten");
        assert!(tracker.apply(&Change::Snapshot(vec![])).is_empty());
    }

    #[test]
    fn sub_agents_make_no_row() {
        let mut child = terminal("t2", 20, Some("working"));
        child.extra.insert("parent".into(), json!("t1"));
        let mut tracker = primed(vec![child]);
        assert!(tracker.apply(&report("t2", Some("blocked"))).is_empty());
        assert!(tracker.apply(&report("t2", Some("idle"))).is_empty());
    }

    #[test]
    fn a_forwarded_terminal_names_its_machine_and_a_bare_id() {
        let mut tracker = primed(vec![terminal("box/t7", 10, Some("working"))]);
        let raised = tracker.apply(&report("box/t7", Some("blocked")));
        assert_eq!((raised[0].machine.as_str(), raised[0].terminal.as_deref().unwrap()), ("box", "t7"));
        let local = primed(vec![terminal("t7", 10, Some("working"))]).apply(&report("t7", Some("blocked")));
        assert_eq!((local[0].machine.as_str(), local[0].terminal.as_deref().unwrap()), ("local", "t7"));
    }

    #[test]
    fn a_row_names_the_session_else_the_agent_and_carries_the_message() {
        let mut t = terminal("t1", 10, Some("working"));
        t.labels.insert(SESSION_LABEL.into(), "s-1".into());
        let mut tracker = primed(vec![t]);
        let blocked = Some(Status { state: "blocked".into(), app: Some("claude".into()), msg: Some("approve rm".into()), ..Status::default() });
        let raised = tracker.apply(&Change::Event(Event { seq: 0, terminal: "t1".into(), kind: EventKind::Status { status: blocked, records: BTreeMap::new(), reported: true, status_ms: None } }));
        let named = notification(&raised[0], Some("fix-menu"));
        assert_eq!(
            (named.title.as_str(), named.body.as_deref(), named.target.session.as_deref(), named.target.terminal.as_deref()),
            ("fix-menu needs you", Some("approve rm"), Some("s-1"), Some("t1"))
        );
        let unnamed = notification(&raised[0], None);
        assert_eq!(unnamed.title, "claude needs you");
    }

    #[test]
    fn an_agent_terminal_of_a_session_targets_its_agent_by_name_and_a_shell_targets_none() {
        let labelled = |address: &str, role: &str, name: &str| {
            let mut t = terminal(address, 10, Some("working"));
            for (key, value) in [(SESSION_LABEL, "s-1"), (ROLE_LABEL, role), (TERMINAL_LABEL, name)] {
                t.labels.insert(key.into(), value.into());
            }
            t
        };
        let mut tracker = primed(vec![labelled("t1", "agent", "pi"), labelled("t2", "shell", "shell")]);
        let mut target = |address: &str| {
            let raised = tracker.apply(&report(address, Some("blocked")));
            notification(&raised[0], Some("fix-menu")).target
        };
        assert_eq!(target("t1"), NotificationTarget { session: Some("s-1".into()), agent: Some("pi".into()), terminal: Some("t1".into()), task: None, ..NotificationTarget::default() });
        assert_eq!(target("t2"), NotificationTarget { session: Some("s-1".into()), agent: None, terminal: Some("t2".into()), task: None, ..NotificationTarget::default() });
        let mut renamed = labelled("t3", "agent", "pi");
        renamed.labels.remove(SESSION_LABEL);
        let mut tracker = primed(vec![renamed]);
        let raised = tracker.apply(&report("t3", Some("blocked")));
        assert_eq!(notification(&raised[0], None).target.agent, None, "a terminal that is no session's has no agent of one");
    }

    /// What core 0.1.23 sent between two linked scratch cores.
    #[test]
    fn a_waiting_agent_that_core_lists_anew_is_no_news() {
        let blocked = |address: &str, pid: u64| terminal(address, pid, Some("blocked"));
        let created = |t: Terminal| event(&t.address.clone(), EventKind::Created(t));
        let lost_link = vec![created(blocked("box/t7", 10)), Change::Snapshot(vec![blocked("box/t7", 10)])];
        let core_started_again = vec![Change::Closed, Change::Snapshot(vec![]), created(blocked("box/t7", 10)), Change::Snapshot(vec![blocked("box/t7", 10)])];
        let renamed = vec![event("box/t7", EventKind::Removed), created(blocked("box2/t7", 10))];
        for changes in [lost_link, core_started_again, renamed] {
            let mut tracker = primed(vec![blocked("box/t7", 10)]);
            for change in &changes {
                assert!(tracker.apply(change).is_empty(), "{changes:?}");
            }
            assert!(tracker.waiting().unwrap().values().all(|waits| *waits), "{changes:?}");
        }
        let mut tracker = primed(vec![blocked("box/t7", 10)]);
        tracker.apply(&event("box/t7", EventKind::Removed));
        assert_eq!(kinds(&tracker.apply(&created(blocked("box/t7", 11)))), [Alert::NeedsYou], "another process");
    }

    #[test]
    fn nobody_can_tell_what_waits_before_core_first_listed_its_terminals() {
        let mut tracker = Tracker::default();
        tracker.apply(&Change::Closed);
        assert_eq!(tracker.waiting(), None, "a watch that ended before its first list says nothing");
        tracker.apply(&Change::Snapshot(vec![terminal("t1", 10, Some("blocked"))]));
        assert_eq!(tracker.waiting(), Some(BTreeMap::from([("t1".to_owned(), true)])));
    }

    #[test]
    fn only_two_named_waits_can_differ() {
        for (before, now, differs) in [(Some("a"), Some("b"), true), (Some("a"), Some("a"), false), (None, Some("a"), false), (Some("a"), None, false), (None, None, false)] {
            assert_eq!(is_another_wait(before, now), differs, "{before:?} {now:?}");
        }
    }
}
