//! The app's one tree: section, then machine, then repository or workspace, then session, then its parts. Pure, so the structure is
//! table-tested without a hub. Swift keeps only what the person folded, typed and opened last.
//!
//! The sections are the desktop sidebar's (Chats, Sessions, Terminals), and inside one its order holds (`src/sessions/tree.rs`): the hub,
//! then the other machines A-Z, offline ones last with the hub's last copy of their rows; repositories or workspaces A-Z in natural order,
//! folders outside git last; running sessions before stopped ones, which fold behind one row. Unlike the desktop, a repository or
//! workspace with nothing running comes after all that have something running.

use crate::model::{self, LooseTerminal, Session, SessionAgent, SessionTerminal, Snapshot, WorkspaceName};
use crate::needs_you::{NeedsYouItem, NeedsYouSource};
use crate::new_session::HUB_MACHINE;
use std::cmp::Ordering;
use std::collections::BTreeMap;

/// What a tap on a part opens.
#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum PartTarget {
    Chat {
        agent: String,
    },
    Terminal {
        address: String,
    },
    /// The agent does not run, so there is no screen of its own to open.
    Stopped,
}

/// One agent or terminal of a session. An agent that runs in a terminal is one part, not two.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TreePart {
    /// Stable across refreshes: `agent:<name>` or `terminal:<address>`.
    pub id: String,
    pub name: String,
    /// The program whose icon it wears (`claude`, `codex`, `pi`), or `terminal`.
    pub program: String,
    /// The agent's name in its session; None for a plain terminal.
    pub agent: Option<String>,
    pub target: PartTarget,
    /// It waits on the person.
    pub asks: bool,
    /// The desktop's layout has a place for its name.
    #[uniffi(default = false)]
    pub can_rename: bool,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TreeSession {
    pub session: Session,
    /// The agents, oldest first, then the plain terminals.
    pub parts: Vec<TreePart>,
    /// Something in it waits on the person, also when no listed part does (an ask from outside its agents).
    pub asks: bool,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TreeLoose {
    pub terminal: LooseTerminal,
    /// The name a person gave it, else its command.
    pub name: String,
    pub asks: bool,
    pub can_rename: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, uniffi::Enum)]
pub enum SectionKind {
    Chats,
    Sessions,
    /// Terminals that no session owns.
    Terminals,
}

/// A repository, a workspace, or the folders outside git.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TreeGroup {
    /// Stable across refreshes, for list identity and folds: `box/repo:acme/api`.
    pub id: String,
    pub label: String,
    pub running: Vec<TreeSession>,
    pub stopped: Vec<TreeSession>,
}

/// What one machine has in a section.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TreeMachine {
    /// `local` is the hub itself.
    pub name: String,
    /// Its rows are the hub's last copy.
    pub offline: bool,
    pub groups: Vec<TreeGroup>,
    /// Filled only in the Terminals section, which has no groups.
    pub loose: Vec<TreeLoose>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TreeSection {
    pub kind: SectionKind,
    /// Its sessions or terminals, stopped ones included, as the desktop's headings count.
    pub count: u32,
    /// Whether the machines need their names over their rows: as soon as a row is not on the hub, as on the desktop.
    pub names_machines: bool,
    pub machines: Vec<TreeMachine>,
}

/// One choice of the filter menu: the token a tap writes into the field, and how many rows it leaves.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct FilterChoice {
    pub label: String,
    pub token: String,
    pub count: u32,
}

/// The filter menu, only with choices that have something behind them.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct FilterChoices {
    /// Empty with one machine: there is nothing to choose.
    pub machines: Vec<FilterChoice>,
    /// Most used first.
    pub tags: Vec<FilterChoice>,
}

/// Case-insensitive natural order: runs of digits compare as numbers, so `hive-2` comes before `hive-10`.
fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut n = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        n.push(c);
                        it.next();
                    }
                    n
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let order = m.len().cmp(&n.len()).then_with(|| m.cmp(n));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(c), Some(d)) => {
                let order = c.to_lowercase().cmp(d.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// A chat's workspace as a heading: the name its hub gives it, else its key (`box/workspace/homelab` is `homelab`), as on the desktop.
fn workspace_label(workspace: &str, names: &[WorkspaceName]) -> String {
    if let Some(named) = names.iter().find(|w| w.id == workspace && !w.name.is_empty()) {
        return named.name.clone();
    }
    match workspace.trim_end_matches('/').rsplit('/').next() {
        Some(key) if !key.is_empty() => key.to_owned(),
        _ => "No workspace".into(),
    }
}

/// Where a session belongs, in words: its repository, or a chat's workspace. Empty for a folder outside git.
#[uniffi::export]
pub fn session_place(snapshot: &Snapshot, session: &Session) -> String {
    match &session.workspace {
        Some(workspace) if session.kind == "chat" => workspace_label(workspace, &snapshot.workspaces),
        _ => session.repo.clone(),
    }
}

/// A stopped session folds behind its group's "N stopped" row, unless a terminal of it still runs: that one must stay in reach.
fn is_stopped(session: &Session) -> bool {
    session.state == "stopped" && session.terminals.is_empty()
}

fn by_name(a: &TreeSession, b: &TreeSession) -> Ordering {
    natural(&a.session.name, &b.session.name).then_with(|| a.session.id.cmp(&b.session.id))
}

/// The group of a session: its stable key on its machine, its heading, and whether it sorts after the named ones.
struct Place {
    key: String,
    label: String,
    last: bool,
}

impl Place {
    fn of(session: &Session, names: &[WorkspaceName]) -> Place {
        if session.kind == "chat" {
            let workspace = session.workspace.as_deref().unwrap_or_default();
            return Place { key: format!("workspace:{workspace}"), label: workspace_label(workspace, names), last: false };
        }
        match session.repo.as_str() {
            "" => Place { key: "folders".into(), label: "Other folders".into(), last: true },
            repo => Place { key: format!("repo:{repo}"), label: repo.into(), last: false },
        }
    }
}

/// What the filter field says: words, and the tokens the menu writes. Every one must match.
#[derive(Debug, Default, PartialEq)]
struct Query {
    words: Vec<String>,
    machines: Vec<String>,
    tags: Vec<String>,
    show: Vec<String>,
}

impl Query {
    fn parse(text: &str) -> Query {
        let mut query = Query::default();
        for token in tokens(text) {
            let token = token.to_lowercase();
            match token.split_once(':') {
                Some(("machine", value)) if !value.is_empty() => query.machines.push(value.to_owned()),
                Some(("tag", value)) if !value.is_empty() => query.tags.push(value.to_owned()),
                Some(("show", value)) if !value.is_empty() => query.show.push(value.to_owned()),
                // A token still being typed narrows nothing yet.
                Some(("machine" | "tag" | "show", _)) => {}
                _ => query.words.push(token),
            }
        }
        query
    }

    fn shows(&self, what: &str) -> bool {
        self.show.is_empty() || self.show.iter().any(|s| s == what)
    }

    fn on_machine(&self, machine: &str) -> bool {
        self.machines.is_empty() || self.machines.iter().any(|m| *m == as_typed(machine))
    }

    fn takes(&self, session: &Session) -> bool {
        self.shows(if session.kind == "chat" { "chats" } else { "sessions" }) && self.on_machine(&session.machine) && self.tags.iter().all(|tag| session.tags.iter().any(|t| as_typed(t) == *tag))
    }

    /// The words that none of `texts` holds.
    fn missing_in(&self, texts: &[&str]) -> Vec<&str> {
        let texts: Vec<String> = texts.iter().map(|t| t.to_lowercase()).collect();
        self.words.iter().map(String::as_str).filter(|word| !texts.iter().any(|t| t.contains(word))).collect()
    }
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\u{201c}' | '\u{201d}')
}

/// A name as a token of the filter holds it: the field has no way to write a quote inside a name, so names compare without them.
fn as_typed(name: &str) -> String {
    name.replace(is_quote, "").to_lowercase()
}

/// Splits on spaces outside double quotes and drops the quotes: `tag:"on hold" api` is two tokens.
fn tokens(text: &str) -> Vec<String> {
    let (mut tokens, mut token, mut quoted) = (Vec::new(), String::new(), false);
    for c in text.chars() {
        match c {
            c if is_quote(c) => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !token.is_empty() {
                    tokens.push(std::mem::take(&mut token));
                }
            }
            c => token.push(c),
        }
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    tokens
}

/// Whether the filter looks for particular rows, by words or a tag. What it finds then shows even inside a fold.
#[uniffi::export]
pub fn filter_seeks(query: String) -> bool {
    let query = Query::parse(&query);
    !query.words.is_empty() || !query.tags.is_empty()
}

/// The plain words of the filter field, for the marks on what they match.
#[uniffi::export]
pub fn filter_words(query: String) -> Vec<String> {
    Query::parse(&query).words
}

fn token(key: &str, value: &str) -> String {
    let value = value.replace(is_quote, "");
    if value.contains(char::is_whitespace) { format!("{key}:\"{value}\"") } else { format!("{key}:{value}") }
}

/// Whether `item` is this part's. An item names its agent or its terminal, and an agent that moved views keeps its name.
fn is_about(item: &NeedsYouItem, agent: Option<&str>, address: Option<&str>) -> bool {
    (agent.is_some() && item.agent.as_deref() == agent) || (address.is_some() && item.terminal.as_deref() == address)
}

/// The name of a part, the person's over its own, and whether it can be renamed.
fn named(session: &Session, id: &str, own: &str) -> (String, bool) {
    let held = session.held.iter().find(|part| part.id == id);
    (held.and_then(|part| part.name.as_deref()).unwrap_or(own).to_owned(), held.is_some() && !session.stale)
}

fn agent_part(session: &Session, agent: &SessionAgent, items: &[&NeedsYouItem]) -> TreePart {
    let target = match (&agent.terminal, agent.in_conversation()) {
        // A stopped agent in the conversation view still shows its conversation.
        (_, true) => PartTarget::Chat { agent: agent.name.clone() },
        (Some(address), false) => PartTarget::Terminal { address: address.clone() },
        (None, false) => PartTarget::Stopped,
    };
    let id = format!("agent:{}", agent.name);
    let (name, can_rename) = named(session, &id, &agent.name);
    TreePart {
        id,
        name,
        can_rename,
        program: agent.driver.clone().unwrap_or_else(|| "terminal".into()),
        agent: Some(agent.name.clone()),
        target,
        asks: items.iter().any(|item| is_about(item, Some(&agent.name), agent.terminal.as_deref())),
    }
}

fn terminal_part(session: &Session, terminal: &SessionTerminal, items: &[&NeedsYouItem]) -> TreePart {
    let id = format!("terminal:{}", terminal.address);
    let (name, can_rename) = named(session, &id, if terminal.name.is_empty() { "terminal" } else { &terminal.name });
    TreePart {
        id,
        name,
        can_rename,
        program: "terminal".into(),
        agent: None,
        target: PartTarget::Terminal { address: terminal.address.clone() },
        asks: items.iter().any(|item| is_about(item, None, Some(&terminal.address))),
    }
}

/// The parts of a session: its agents that are not closed, oldest first, then every terminal that is no agent's.
#[uniffi::export]
pub fn session_parts(session: &Session, needs_you: Vec<NeedsYouItem>) -> Vec<TreePart> {
    parts_of(session, &needs_you)
}

fn parts_of(session: &Session, needs_you: &[NeedsYouItem]) -> Vec<TreePart> {
    let items: Vec<&NeedsYouItem> = needs_you.iter().filter(|item| item.session.as_deref() == Some(session.id.as_str())).collect();
    let open: Vec<&SessionAgent> = session.agents.iter().filter(|a| a.is_open()).collect();
    let plain = session.terminals.iter().filter(|t| !open.iter().any(|a| a.terminal.as_deref() == Some(t.address.as_str())));
    open.iter().map(|agent| agent_part(session, agent, &items)).chain(plain.map(|terminal| terminal_part(session, terminal, &items))).collect()
}

/// What a session's questions mean for the part on screen.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct PartNeeds {
    /// The questions this screen shows: the part's own, and those that name no part of the session, which have no other place. A chat's
    /// own requests are left out, because the chat docks them from its view.
    pub here: Vec<NeedsYouItem>,
    /// The id of the other part that has waited longest, None when no other part asks.
    pub elsewhere: Option<String>,
}

#[uniffi::export]
pub fn part_needs(items: Vec<NeedsYouItem>, session: &Session, shown: Option<String>) -> PartNeeds {
    let parts = parts_of(session, &[]);
    let address = |part: &TreePart| match (&part.target, &part.agent) {
        (PartTarget::Terminal { address }, _) => Some(address.clone()),
        (_, Some(name)) => session.agents.iter().find(|a| a.name == *name).and_then(|a| a.terminal.clone()),
        _ => None,
    };
    let part_of = |item: &NeedsYouItem| parts.iter().find(|part| is_about(item, part.agent.as_deref(), address(part).as_deref()));
    let chat = parts.iter().find(|part| Some(&part.id) == shown.as_ref()).and_then(|part| match &part.target {
        PartTarget::Chat { agent } => Some(agent.as_str()),
        _ => None,
    });
    let (mut here, mut waiting) = (Vec::new(), Vec::new());
    for item in items.into_iter().filter(|item| item.session.as_deref() == Some(session.id.as_str())) {
        match part_of(&item).map(|part| part.id.clone()) {
            Some(id) if Some(&id) != shown.as_ref() => waiting.push((item.at_ms, id)),
            _ => {
                let readable = match item.source {
                    NeedsYouSource::Ask | NeedsYouSource::TerminalQuestion => true,
                    NeedsYouSource::ConversationQuestion | NeedsYouSource::Permission => item.agent.is_none() || item.agent.as_deref() != chat,
                    NeedsYouSource::PluginApproval | NeedsYouSource::Blocked => false,
                };
                if readable {
                    here.push(item);
                }
            }
        }
    }
    // An item without a time says nothing about how long it waited, so it comes after the ones that do.
    let elsewhere = waiting.into_iter().min_by_key(|(at, _)| (*at <= 0, *at)).map(|(_, id)| id);
    PartNeeds { here, elsewhere }
}

/// The id of the part a session opens on: `asked` (a part id, or the address of a terminal) while the session has it, else the part the
/// person used last, else its last-active agent, else its first part.
#[uniffi::export]
pub fn opening_part(session: &Session, asked: Option<String>, last: Option<String>) -> Option<String> {
    let parts = parts_of(session, &[]);
    let find = |wanted: &str| parts.iter().find(|p| p.id == wanted || matches!(&p.target, PartTarget::Terminal { address } if address == wanted)).map(|p| p.id.clone());
    asked
        .and_then(|asked| find(&asked))
        .or_else(|| last.and_then(|last| find(&last)))
        .or_else(|| model::default_agent(session.agents.clone()).and_then(|name| find(&format!("agent:{name}"))))
        .or_else(|| parts.first().map(|p| p.id.clone()))
}

/// The tree under what the filter field says. A match on a session, or on the repository or workspace it sits in, keeps all its parts;
/// a match on a part keeps that part alone, under its session. Empty groups, machines and sections are left out.
#[uniffi::export]
pub fn trunk(snapshot: &Snapshot, query: String) -> Vec<TreeSection> {
    let query = Query::parse(&query);
    let mut sections: BTreeMap<SectionKind, BTreeMap<String, Branches>> = BTreeMap::new();

    for session in snapshot.sessions.iter().filter(|s| query.takes(s)) {
        let place = Place::of(session, &snapshot.workspaces);
        let mut parts = parts_of(session, &snapshot.needs_you);
        let missing = query.missing_in(&[&session.name, &place.label]);
        if !missing.is_empty() {
            parts.retain(|part| missing.iter().all(|word| part.name.to_lowercase().contains(word)));
            if parts.is_empty() {
                continue;
            }
        }
        let asks = snapshot.needs_you.iter().any(|item| item.session.as_deref() == Some(session.id.as_str()));
        let kind = if session.kind == "chat" { SectionKind::Chats } else { SectionKind::Sessions };
        let machine = sections.entry(kind).or_default().entry(session.machine.clone()).or_default();
        let id = format!("{}/{}", session.machine, place.key);
        let group = &mut machine.groups.entry(id.clone()).or_insert_with(|| (place.last, TreeGroup { id, label: place.label, running: Vec::new(), stopped: Vec::new() })).1;
        let rows = if is_stopped(session) { &mut group.stopped } else { &mut group.running };
        rows.push(TreeSession { session: session.clone(), parts, asks });
    }
    for terminal in &snapshot.loose_terminals {
        let name = terminal.held.as_ref().and_then(|held| held.name.clone()).unwrap_or_else(|| terminal.name.clone());
        let wanted = query.shows("terminals") && query.tags.is_empty() && query.on_machine(&terminal.machine) && query.missing_in(&[&name]).is_empty();
        if wanted {
            let asks = snapshot.needs_you.iter().any(|item| item.session.is_none() && item.terminal.as_deref() == Some(terminal.address.as_str()));
            sections.entry(SectionKind::Terminals).or_default().entry(terminal.machine.clone()).or_default().loose.push(TreeLoose {
                name,
                can_rename: terminal.held.is_some(),
                terminal: terminal.clone(),
                asks,
            });
        }
    }
    sections.into_iter().map(|(kind, machines)| section(kind, machines, snapshot)).collect()
}

/// A machine's rows while they are collected. A group carries whether it sorts last.
#[derive(Default)]
struct Branches {
    groups: BTreeMap<String, (bool, TreeGroup)>,
    loose: Vec<TreeLoose>,
}

fn section(kind: SectionKind, machines: BTreeMap<String, Branches>, snapshot: &Snapshot) -> TreeSection {
    let mut machines: Vec<TreeMachine> = machines
        .into_iter()
        .map(|(name, Branches { groups, loose })| {
            let mut groups: Vec<(bool, TreeGroup)> = groups.into_values().collect();
            groups.sort_by(|(a_last, a), (b_last, b)| {
                let rank = |last: &bool, group: &TreeGroup| (group.running.is_empty(), *last);
                rank(a_last, a).cmp(&rank(b_last, b)).then_with(|| natural(&a.label, &b.label)).then_with(|| a.id.cmp(&b.id))
            });
            let mut groups: Vec<TreeGroup> = groups.into_iter().map(|(_, group)| group).collect();
            for group in &mut groups {
                group.running.sort_by(by_name);
                group.stopped.sort_by(by_name);
            }
            let offline = snapshot.machines.iter().any(|m| m.name == name && m.stale) || snapshot.sessions.iter().any(|s| s.machine == name && s.stale);
            TreeMachine { name, offline, groups, loose }
        })
        .collect();
    machines.sort_by(|a, b| {
        let hub = |m: &TreeMachine| m.name != HUB_MACHINE;
        a.offline.cmp(&b.offline).then_with(|| hub(a).cmp(&hub(b))).then_with(|| natural(&a.name, &b.name))
    });
    let count = machines.iter().map(|m| m.loose.len() + m.groups.iter().map(|g| g.running.len() + g.stopped.len()).sum::<usize>()).sum::<usize>() as u32;
    TreeSection { kind, count, names_machines: machines.iter().any(|m| m.name != HUB_MACHINE), machines }
}

/// Names by use, most used first, under the spelling met first.
fn counted(names: impl Iterator<Item = String>) -> Vec<(String, u32)> {
    let mut counts: BTreeMap<String, (String, u32)> = BTreeMap::new();
    for name in names {
        counts.entry(name.to_lowercase()).or_insert_with(|| (name, 0)).1 += 1;
    }
    let mut counted: Vec<(String, u32)> = counts.into_values().collect();
    counted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| natural(&a.0, &b.0)));
    counted
}

#[uniffi::export]
pub fn filter_choices(snapshot: &Snapshot) -> FilterChoices {
    let machines = counted(snapshot.sessions.iter().map(|s| s.machine.clone()).chain(snapshot.loose_terminals.iter().map(|t| t.machine.clone())));
    let choices = |key: &str, names: Vec<(String, u32)>| names.into_iter().map(|(name, count)| FilterChoice { token: token(key, &name), label: name, count }).collect::<Vec<_>>();
    FilterChoices { machines: if machines.len() > 1 { choices("machine", machines) } else { Vec::new() }, tags: choices("tag", counted(snapshot.sessions.iter().flat_map(|s| s.tags.iter().cloned()))) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Machine;
    use crate::needs_you::NeedsYouSource;

    fn code(id: &str, name: &str, repo: &str) -> Session {
        Session { id: id.into(), name: name.into(), machine: id.split('/').next().unwrap().into(), kind: "code".into(), state: "active".into(), repo: repo.into(), ..Session::default() }
    }

    fn chat(id: &str, name: &str, workspace: &str) -> Session {
        Session { kind: "chat".into(), workspace: Some(workspace.into()), ..code(id, name, "") }
    }

    fn terminal(address: &str, name: &str) -> SessionTerminal {
        SessionTerminal { address: address.into(), name: name.into(), ..SessionTerminal::default() }
    }

    fn agent(name: &str, view: &str, state: &str, terminal: Option<&str>) -> SessionAgent {
        SessionAgent {
            name: name.into(),
            driver: Some(name.split('-').next().unwrap().into()),
            view: view.into(),
            state: state.into(),
            terminal: terminal.map(str::to_owned),
            ..SessionAgent::default()
        }
    }

    fn item(session: Option<&str>, agent: Option<&str>, terminal: Option<&str>) -> NeedsYouItem {
        NeedsYouItem {
            id: "i".into(),
            source: NeedsYouSource::Blocked,
            machine: "local".into(),
            session: session.map(str::to_owned),
            title: String::new(),
            repo: String::new(),
            terminal: terminal.map(str::to_owned),
            agent: agent.map(str::to_owned),
            question: String::new(),
            options: Vec::new(),
            header: None,
            multi: false,
            other: false,
            at_ms: 0,
            seen: None,
            round: 0,
            ask: None,
        }
    }

    fn snapshot(sessions: Vec<Session>) -> Snapshot {
        Snapshot { sessions, ..Snapshot::default() }
    }

    /// `Section machine > group: session[part,part] (stopped)`, one line per group, and one per machine's loose terminals.
    fn outline(snapshot: &Snapshot, query: &str) -> Vec<String> {
        let session = |s: &TreeSession| {
            let parts: Vec<&str> = s.parts.iter().map(|p| p.name.as_str()).collect();
            if parts.is_empty() { s.session.name.clone() } else { format!("{}[{}]", s.session.name, parts.join(",")) }
        };
        let mut lines = Vec::new();
        for section in trunk(snapshot, query.into()) {
            for machine in &section.machines {
                let place = format!("{:?} {}", section.kind, machine.name);
                for group in &machine.groups {
                    let rows: Vec<String> = group.running.iter().map(session).chain(group.stopped.iter().map(|s| format!("({})", session(s)))).collect();
                    lines.push(format!("{place} > {}: {}", group.label, rows.join(" ")));
                }
                if !machine.loose.is_empty() {
                    lines.push(format!("{place}: {}", machine.loose.iter().map(|l| l.terminal.name.as_str()).collect::<Vec<_>>().join(" ")));
                }
            }
        }
        lines
    }

    fn htop() -> LooseTerminal {
        LooseTerminal { address: "t9".into(), name: "htop".into(), machine: "local".into(), status: None, held: None }
    }

    #[test]
    fn chats_sessions_and_terminals_are_sections_and_an_empty_one_is_left_out() {
        let mut all = snapshot(vec![
            code("local/1", "scratch", ""),
            chat("local/2", "pm", "local/workspace/homelab"),
            code("local/3", "tags", "acme/Recipes-10"),
            code("local/4", "alias", "acme/recipes-2"),
            code("box/5", "sync", "acme/recipes-2"),
        ]);
        all.loose_terminals = vec![htop()];
        assert_eq!(
            outline(&all, ""),
            [
                "Chats local > homelab: pm",
                "Sessions local > acme/recipes-2: alias",
                "Sessions local > acme/Recipes-10: tags",
                "Sessions local > Other folders: scratch",
                "Sessions box > acme/recipes-2: sync",
                "Terminals local: htop"
            ]
        );
        let sections = trunk(&all, String::new());
        assert_eq!(sections.iter().map(|s| (s.count, s.names_machines)).collect::<Vec<_>>(), [(1, false), (4, true), (1, false)], "only a section with another machine's rows names machines");
        assert!(trunk(&snapshot(Vec::new()), String::new()).is_empty());
    }

    #[test]
    fn a_chats_heading_is_its_workspaces_name_and_two_of_one_name_stay_apart() {
        let mut all = snapshot(vec![
            chat("local/1", "lead", "local/workspace/orchestration:orchestration"),
            chat("local/2", "notes", "local/workspace/a:desk"),
            chat("local/3", "todo", "local/workspace/b:desk"),
            chat("local/4", "lost", ""),
        ]);
        let name = |id: &str, name: &str| WorkspaceName { id: format!("local/workspace/{id}"), name: name.into() };
        assert_eq!(outline(&all, "")[2], "Chats local > No workspace: lost");
        assert_eq!(outline(&all, "")[3], "Chats local > orchestration:orchestration: lead", "the key, until the hub names it");
        all.workspaces = vec![name("orchestration:orchestration", "Orchestrator"), name("a:desk", "Desk"), name("b:desk", "Desk")];
        assert_eq!(outline(&all, ""), ["Chats local > Desk: notes", "Chats local > Desk: todo", "Chats local > No workspace: lost", "Chats local > Orchestrator: lead"]);
        assert_eq!(outline(&all, "orchestrator"), ["Chats local > Orchestrator: lead"], "the filter finds the shown name");
        assert_eq!(session_place(&all, &all.sessions[0]), "Orchestrator");
        assert_eq!(session_place(&all, &code("local/5", "api", "acme/api")), "acme/api");
    }

    #[test]
    fn the_hub_comes_first_and_an_offline_machine_last() {
        let mut old = code("attic/1", "old", "acme/api");
        old.stale = true;
        let mut all = snapshot(vec![old, code("box/2", "b", "acme/api"), code("local/3", "a", "acme/api")]);
        all.machines = vec![Machine { name: "attic".into(), stale: true, ..Machine::default() }];
        let tree = trunk(&all, String::new());
        assert_eq!(tree[0].machines.iter().map(|m| (m.name.as_str(), m.offline)).collect::<Vec<_>>(), [("local", false), ("box", false), ("attic", true)]);
    }

    #[test]
    fn a_stopped_session_with_a_live_terminal_shows_it_and_does_not_fold_away() {
        let service = |address: &str, name: &str| SessionTerminal { address: address.into(), name: name.into(), role: "terminal".into(), machine: "local".into(), ..Default::default() };
        let stopped = |id: &str, name: &str| Session { state: "stopped".into(), ..code(id, name, "acme/api") };
        let all = snapshot(vec![Session { terminals: vec![service("t1", "api"), service("t2", "ui")], ..stopped("local/1", "menus") }, stopped("local/2", "old")]);
        assert_eq!(outline(&all, ""), ["Sessions local > acme/api: menus[api,ui] (old)"]);
    }

    #[test]
    fn stopped_sessions_sit_apart_from_running_ones_and_names_sort_naturally() {
        let stopped = |id: &str, name: &str| Session { state: "stopped".into(), ..code(id, name, "acme/api") };
        let all = snapshot(vec![stopped("local/1", "a-first"), code("local/2", "job-10", "acme/api"), code("local/3", "job-2", "acme/api"), stopped("local/4", "Old-2")]);
        assert_eq!(outline(&all, ""), ["Sessions local > acme/api: job-2 job-10 (a-first) (Old-2)"]);
        assert_eq!(outline(&all, "old"), ["Sessions local > acme/api: (Old-2)"]);
        assert_eq!(trunk(&all, String::new())[0].count, 4, "the band counts stopped sessions too");
    }

    #[test]
    fn a_repository_with_something_running_comes_before_those_with_only_stopped_sessions() {
        let stopped = |id: &str, repo: &str| Session { state: "stopped".into(), ..code(id, "old", repo) };
        let all = snapshot(vec![
            stopped("local/1", "acme/api"),
            code("local/2", "tmp", ""),
            stopped("local/3", "acme/web"),
            code("local/4", "new", "acme/web"),
            stopped("local/5", "acme/docs"),
            code("local/6", "new", "acme/cli"),
        ]);
        assert_eq!(
            outline(&all, ""),
            ["Sessions local > acme/cli: new", "Sessions local > acme/web: new (old)", "Sessions local > Other folders: tmp", "Sessions local > acme/api: (old)", "Sessions local > acme/docs: (old)"]
        );
    }

    #[test]
    fn words_and_tags_look_for_rows_and_a_kind_or_a_machine_does_not() {
        for (query, seeks) in [("", false), ("show:chats", false), ("machine:box", false), ("tag:", false), ("tag:lane", true), ("show:chats pm", true)] {
            assert_eq!(filter_seeks(query.into()), seeks, "{query}");
        }
    }

    #[test]
    fn an_agent_in_a_terminal_is_one_part_and_a_closed_agent_is_none() {
        let session = Session {
            terminals: vec![terminal("box/t1", "shell"), terminal("box/t2", "codex")],
            agents: vec![
                agent("claude", "conversation", "running", None),
                agent("codex", "terminal", "running", Some("box/t2")),
                agent("pi", "terminal", "closed", None),
                agent("pi-2", "terminal", "stopped", None),
            ],
            ..code("box/1", "api", "acme/api")
        };
        let parts = session_parts(&session, Vec::new());
        assert_eq!(
            parts.iter().map(|p| (p.id.as_str(), p.program.as_str(), p.target.clone())).collect::<Vec<_>>(),
            [
                ("agent:claude", "claude", PartTarget::Chat { agent: "claude".into() }),
                ("agent:codex", "codex", PartTarget::Terminal { address: "box/t2".into() }),
                ("agent:pi-2", "pi", PartTarget::Stopped),
                ("terminal:box/t1", "terminal", PartTarget::Terminal { address: "box/t1".into() }),
            ]
        );
    }

    #[test]
    fn the_mark_names_the_part_that_asks_and_always_its_session() {
        let session = Session {
            terminals: vec![terminal("t1", "shell"), terminal("t2", "codex")],
            agents: vec![agent("claude", "conversation", "running", None), agent("codex", "terminal", "running", Some("t2"))],
            ..code("local/1", "api", "acme/api")
        };
        let asking = |items: Vec<NeedsYouItem>| {
            let all = Snapshot { needs_you: items, ..snapshot(vec![session.clone()]) };
            let tree = trunk(&all, String::new());
            let row = &tree[0].machines[0].groups[0].running[0];
            (row.asks, row.parts.iter().filter(|p| p.asks).map(|p| p.name.clone()).collect::<Vec<_>>())
        };
        assert_eq!(asking(vec![item(Some("local/1"), Some("claude"), None)]), (true, vec!["claude".to_owned()]));
        assert_eq!(asking(vec![item(Some("local/1"), None, Some("t2"))]), (true, vec!["codex".to_owned()]));
        assert_eq!(asking(vec![item(Some("local/1"), None, Some("t1"))]), (true, vec!["shell".to_owned()]));
        assert_eq!(asking(vec![item(Some("local/1"), None, None)]), (true, Vec::new()), "an ask that names no part still marks the session");
        assert_eq!(asking(vec![item(Some("local/2"), Some("claude"), None)]), (false, Vec::new()), "another session's agent of the same name");
    }

    #[test]
    fn a_part_shows_its_own_questions_and_the_mark_leads_to_the_one_that_waits_longest() {
        let session = Session {
            terminals: vec![terminal("t1", "shell"), terminal("t2", "codex")],
            agents: vec![agent("claude", "conversation", "running", None), agent("pi", "conversation", "running", None), agent("codex", "terminal", "running", Some("t2"))],
            ..code("local/1", "api", "acme/api")
        };
        let asks = |id: &str, source: NeedsYouSource, agent: Option<&str>, terminal: Option<&str>, at_ms: i64| NeedsYouItem { id: id.into(), source, at_ms, ..item(Some("local/1"), agent, terminal) };
        let items = vec![
            asks("menu", NeedsYouSource::TerminalQuestion, None, Some("t2"), 30),
            asks("request", NeedsYouSource::Permission, Some("claude"), None, 20),
            asks("undated", NeedsYouSource::Ask, Some("pi"), None, 0),
            asks("script", NeedsYouSource::Ask, None, None, 10),
            NeedsYouItem { id: "other".into(), ..item(Some("local/2"), Some("claude"), None) },
        ];
        let on = |part: &str| {
            let needs = part_needs(items.clone(), &session, Some(part.into()));
            (needs.here.into_iter().map(|i| i.id).collect::<Vec<_>>().join(","), needs.elsewhere)
        };
        assert_eq!(on("terminal:t1"), ("script".into(), Some("agent:claude".into())));
        assert_eq!(on("agent:claude"), ("script".into(), Some("agent:codex".into())), "the chat docks its own request");
        assert_eq!(on("agent:codex"), ("menu,script".into(), Some("agent:claude".into())), "its terminal's menu is the agent's");
        assert_eq!(on("agent:pi"), ("undated,script".into(), Some("agent:claude".into())));
        let quiet = part_needs(vec![asks("b", NeedsYouSource::Blocked, None, Some("t1"), 5)], &session, Some("terminal:t1".into()));
        assert_eq!((quiet.here.len(), quiet.elsewhere), (0, None), "a status with nothing to read gets no card, and the part on screen no mark");
    }

    #[test]
    fn the_phones_agent_icons_are_the_desktops() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let drawn = |path: String| {
            let svg = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
            svg.split(" d=\"").skip(1).map(|rest| rest.split('"').next().unwrap().to_owned()).collect::<Vec<_>>()
        };
        for program in ["claude", "codex", "pi"] {
            let desktop = drawn(format!("{root}/defaults/icons/{program}.svg"));
            assert!(!desktop.is_empty());
            assert_eq!(drawn(format!("{root}/ios/Ktrlr/Assets.xcassets/agent-{program}.imageset/{program}.svg")), desktop, "{program}");
        }
    }

    #[test]
    fn a_match_on_a_session_keeps_its_parts_and_a_match_on_a_part_keeps_that_part() {
        let with = |session: Session, names: &[&str]| Session { terminals: names.iter().map(|n| terminal(&format!("{}-{n}", session.id), n)).collect(), ..session };
        let mut all = snapshot(vec![
            with(code("local/1", "Trim noisy log lines", "acme/recipes"), &["shell", "ci"]),
            with(code("box/2", "Weekly plan sync", "acme/planner"), &["shell", "worker logs"]),
            with(code("box/3", "Dark mode", "acme/planner"), &["shell"]),
        ]);
        all.loose_terminals = vec![LooseTerminal { address: "t9".into(), name: "tail api.log".into(), machine: "local".into(), status: None, held: None }];
        assert_eq!(
            outline(&all, "LOG"),
            ["Sessions local > acme/recipes: Trim noisy log lines[shell,ci]", "Sessions box > acme/planner: Weekly plan sync[worker logs]", "Terminals local: tail api.log"]
        );
        assert_eq!(outline(&all, "planner shell"), ["Sessions box > acme/planner: Dark mode[shell] Weekly plan sync[shell]"], "words match across the repository and the part");
        assert!(outline(&all, "saffron").is_empty());
    }

    #[test]
    fn tokens_narrow_by_machine_tag_and_kind_and_an_unfinished_one_by_nothing() {
        let mut tagged = code("local/1", "api", "acme/api");
        tagged.tags = vec!["On Hold".into(), "release".into()];
        let mut all = snapshot(vec![tagged, code("box/2", "web", "acme/web"), chat("local/3", "pm", "homelab")]);
        all.loose_terminals = vec![htop()];
        assert_eq!(filter_words("machine:box Log tag:\"on hold\"".into()), ["log"]);
        let cases: [(&str, &[&str]); 7] = [
            ("machine:box", &["Sessions box > acme/web: web"]),
            ("tag:\"on hold\"", &["Sessions local > acme/api: api"]),
            ("tag:release machine:box", &[]),
            ("show:chats", &["Chats local > homelab: pm"]),
            ("show:terminals", &["Terminals local: htop"]),
            ("show:sessions web", &["Sessions box > acme/web: web"]),
            ("machine: web", &["Sessions box > acme/web: web"]),
        ];
        for (query, want) in cases {
            assert_eq!(outline(&all, query), want, "{query}");
        }
    }

    #[test]
    fn a_menu_choice_writes_a_token_that_finds_what_it_counted() {
        let mut a = code("local/1", "a", "acme/api");
        a.tags = vec!["On Hold".into(), "Lane".into(), "5\" pipe".into(), "7\"".into()];
        let mut b = code("box/2", "b", "acme/api");
        b.tags = vec!["lane".into()];
        let all = snapshot(vec![a, b, chat("local/3", "pm", "homelab"), code("Ünal/4", "c", "acme/api")]);
        let choices = filter_choices(&all);
        assert_eq!(choices.tags.iter().map(|c| (c.label.as_str(), c.count)).collect::<Vec<_>>(), [("Lane", 2), ("5\" pipe", 1), ("7\"", 1), ("On Hold", 1)]);
        for choice in choices.machines.iter().chain(&choices.tags) {
            let found: u32 = trunk(&all, choice.token.clone()).iter().map(|s| s.count).sum();
            assert_eq!(found, choice.count, "{}", choice.token);
        }
        assert!(filter_choices(&snapshot(vec![code("local/1", "a", "acme/api")])).machines.is_empty(), "one machine is no choice");
    }

    #[test]
    fn a_session_opens_on_what_was_asked_then_used_last_then_its_active_agent() {
        let session = Session {
            terminals: vec![terminal("t1", "shell"), terminal("t2", "codex")],
            agents: vec![agent("claude", "conversation", "running", None), agent("codex", "terminal", "running", Some("t2"))],
            ..code("local/1", "api", "acme/api")
        };
        let open = |asked: Option<&str>, last: Option<&str>| opening_part(&session, asked.map(str::to_owned), last.map(str::to_owned));
        assert_eq!(open(Some("t2"), Some("terminal:t1")).as_deref(), Some("agent:codex"), "a question names the terminal its agent runs in");
        assert_eq!(open(Some("agent:claude"), Some("terminal:t1")).as_deref(), Some("agent:claude"));
        assert_eq!(open(Some("gone"), Some("terminal:t1")).as_deref(), Some("terminal:t1"));
        assert_eq!(open(None, Some("gone")).as_deref(), Some("agent:codex"), "equal stamps: the later agent");
        assert_eq!(opening_part(&Session { agents: Vec::new(), ..session.clone() }, None, None).as_deref(), Some("terminal:t1"));
        assert_eq!(opening_part(&code("local/2", "empty", ""), None, None), None);
    }
}
