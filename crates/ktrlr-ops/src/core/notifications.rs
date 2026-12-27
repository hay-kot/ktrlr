//! Notifications: the history of alerts about agents, tasks, mods and the system.
//! The daemon the client talks to keeps one list for targets on any machine, so every
//! client of that daemon shows the same history and the same unread count.

use crate::invalid;
use clap::{Args, ValueEnum};
use ktrlr_kernel::notifications::{Notification, NotificationTarget};
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Effect, Layer, Op, Spec, Validate};

// The sessions toolset, so `ktrl mcp --tools sessions` still selects these ops beside the session ops.
const TOOLSET: &str = "sessions";

/// The most rows `notification.list` answers, and the most the history keeps.
pub const MAX_LIMIT: u32 = ktrlr_kernel::notifications::KEEP as u32;
const DEFAULT_LIMIT: u32 = 200;
const MAX_TITLE: usize = 200;
const MAX_BODY: usize = 4000;

/// `needs` asks the person to act; `info` only tells. `error` says something failed and `success` says something worked; neither asks the person to act.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    #[default]
    Info,
    /// Asks the person to act.
    Needs,
    /// Something failed. Does not ask the person to act.
    Error,
    /// Something worked. Does not ask the person to act.
    Success,
}

impl From<Level> for ktrlr_kernel::notifications::NotificationLevel {
    fn from(level: Level) -> Self {
        match level {
            Level::Info => ktrlr_kernel::notifications::NotificationLevel::Info,
            Level::Needs => ktrlr_kernel::notifications::NotificationLevel::Needs,
            Level::Error => ktrlr_kernel::notifications::NotificationLevel::Error,
            Level::Success => ktrlr_kernel::notifications::NotificationLevel::Success,
        }
    }
}

/// What a raised notification counts as. Agent notifications come from the daemon's own watch of the agents, never from a caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum RaiseKind {
    System,
    Mod,
    Task,
}

impl From<RaiseKind> for ktrlr_kernel::notifications::NotificationKind {
    fn from(kind: RaiseKind) -> Self {
        match kind {
            RaiseKind::System => ktrlr_kernel::notifications::NotificationKind::System,
            RaiseKind::Mod => ktrlr_kernel::notifications::NotificationKind::Mod,
            RaiseKind::Task => ktrlr_kernel::notifications::NotificationKind::Task,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ListKind {
    Agent,
    Task,
    Mod,
    System,
    Inbox,
}

impl From<ListKind> for ktrlr_kernel::notifications::NotificationKind {
    fn from(kind: ListKind) -> Self {
        match kind {
            ListKind::Agent => ktrlr_kernel::notifications::NotificationKind::Agent,
            ListKind::Task => ktrlr_kernel::notifications::NotificationKind::Task,
            ListKind::Mod => ktrlr_kernel::notifications::NotificationKind::Mod,
            ListKind::System => ktrlr_kernel::notifications::NotificationKind::System,
            ListKind::Inbox => ktrlr_kernel::notifications::NotificationKind::Inbox,
        }
    }
}

/// The machine and bare ids of a target. An id with its machine (`box/s-1a2b`) names that machine; it must agree with `machine` unless that is `local`, its default.
pub fn resolve_target(machine: &str, session: &Option<String>, agent: &Option<String>, terminal: &Option<String>, task: &Option<String>) -> Result<(String, NotificationTarget), RpcError> {
    if machine.trim().is_empty() {
        return Err(invalid("give the machine's name"));
    }
    let mut found: Option<String> = None;
    let mut split = |id: &Option<String>, what: &str| -> Result<Option<String>, RpcError> {
        let Some(id) = id else { return Ok(None) };
        let (named, bare) = match id.split_once('/') {
            Some((named, bare)) => (Some(named), bare),
            None => (None, id.as_str()),
        };
        if bare.is_empty() || bare.contains('/') || named == Some("") {
            return Err(invalid(format!("{what} is an id such as s-1a2b, or one with its machine, such as box/s-1a2b; got {id:?}")));
        }
        if let Some(named) = named {
            if found.as_deref().is_some_and(|f| f != named) || (machine != ktrlr_kernel::LOCAL_MACHINE && machine != named) {
                return Err(invalid(format!("{what} {id} is on {named}, but the target is on {}", found.as_deref().unwrap_or(machine))));
            }
            found = Some(named.to_owned());
        }
        Ok(Some(bare.to_owned()))
    };
    let target = NotificationTarget { session: split(session, "session")?, agent: None, terminal: split(terminal, "terminal")?, task: split(task, "task")?, ..NotificationTarget::default() };
    let agent = match agent.as_deref().map(str::trim) {
        None => None,
        Some(name) if name.is_empty() || name.contains('/') => return Err(invalid(format!("agent is a name in the session, such as claude or pi; got {name:?}"))),
        Some(_) if target.session.is_none() => return Err(invalid("an agent belongs to a session").hint("give the session too")),
        Some(name) => Some(name.to_owned()),
    };
    Ok((found.unwrap_or_else(|| machine.to_owned()), NotificationTarget { agent, ..target }))
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct NotificationRaiseIn {
    /// The machine of the target. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = ktrlr_kernel::LOCAL_MACHINE)]
    pub machine: String,
    /// One line that says what happened.
    #[arg(long)]
    pub title: String,
    /// More detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub body: Option<String>,
    /// `needs` asks the person to act. Default: info.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub level: Option<Level>,
    /// What raised it, such as `ktrl` or a mod's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub source: Option<String>,
    /// How the history files it. Default: system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub kind: Option<RaiseKind>,
    /// The session it is about: `s-1a2b` on machine, or with its machine, `box/s-1a2b`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// The agent of the session it is about, by its name (`claude`, `pi`): its row in the bell opens that agent's pane. Needs the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The terminal it is about: `t7` on machine, or `box/t7`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The task it is about: `t-1a2b` on machine, or `box/t-1a2b`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub task: Option<String>,
}

impl NotificationRaiseIn {
    pub fn target(&self) -> Result<(String, NotificationTarget), RpcError> {
        resolve_target(&self.machine, &self.session, &self.agent, &self.terminal, &self.task)
    }
}

impl Validate for NotificationRaiseIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.title.trim().is_empty() {
            return Err(invalid("give a title"));
        }
        if self.title.chars().count() > MAX_TITLE {
            return Err(invalid(format!("the title is at most {MAX_TITLE} characters")));
        }
        if self.body.as_deref().is_some_and(|b| b.chars().count() > MAX_BODY) {
            return Err(invalid(format!("the body is at most {MAX_BODY} characters")));
        }
        if self.source.as_deref().is_some_and(|s| s.trim().is_empty()) {
            return Err(invalid("source is not empty"));
        }
        self.target().map(|_| ())
    }
}

pub struct NotificationRaise;

impl Op for NotificationRaise {
    const SPEC: Spec = Spec {
        name: "notification.raise",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Raise a notification for the person",
        guidance: "Answer with the stored row. The row names the machine of its target, and its ids are bare ids on that machine. \
                   Use level needs only when the person has to act. The history keeps the newest 1000 rows. Clients get a `notification` event on the `notifications` topic.",
    };
    type In = NotificationRaiseIn;
    type Out = Notification;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct NotificationListIn {
    /// Only rows with an id below this one: the id of the oldest row of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub before: Option<i64>,
    /// The most rows to answer. Default 200, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub limit: Option<u32>,
    /// Only rows nobody has read.
    #[serde(default)]
    #[arg(long)]
    pub unread: bool,
    /// Only this kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_enum)]
    pub kind: Option<ListKind>,
    /// Only the rows whose target is on this machine. Default: every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl NotificationListIn {
    pub fn limit(&self) -> usize {
        self.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT) as usize
    }
}

impl Validate for NotificationListIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.limit == Some(0) {
            return Err(invalid("limit is at least 1"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NotificationListOut {
    /// Newest first.
    pub notifications: Vec<Notification>,
    /// Every unread row of the history, whatever the filters.
    pub unread: u64,
    /// The ids of the listed unread rows whose agent no longer waits, since someone answered it elsewhere. The rows stay unread.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settled: Vec<i64>,
}

pub struct NotificationList;

impl Op for NotificationList {
    const SPEC: Spec = Spec {
        name: "notification.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List notifications, newest first",
        guidance: "Answer with a page of rows and the unread count of the whole history. For the next page, pass the id of the last row as before.",
    };
    type In = NotificationListIn;
    type Out = NotificationListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct NotificationReadIn {
    /// The machine of the target, for session, terminal and task. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = ktrlr_kernel::LOCAL_MACHINE)]
    pub machine: String,
    /// Mark these rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_delimiter = ',')]
    pub ids: Option<Vec<i64>>,
    /// Mark the rows about this session: `s-1a2b`, or `box/s-1a2b`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub session: Option<String>,
    /// Mark the rows about this agent of the session, by its name. Needs the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// Mark the rows about this terminal: `t7`, or `box/t7`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// Mark the rows about this task: `t-1a2b`, or `box/t-1a2b`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub task: Option<String>,
    /// Mark every unread row.
    #[serde(default)]
    #[arg(long)]
    pub all: bool,
}

/// Which rows a read marks, from the one way the input chose.
pub enum ReadSelection {
    Ids(Vec<i64>),
    Target { machine: String, target: NotificationTarget },
    All,
}

impl NotificationReadIn {
    pub fn selection(&self) -> Result<ReadSelection, RpcError> {
        let (machine, target) = resolve_target(&self.machine, &self.session, &self.agent, &self.terminal, &self.task)?;
        let ways = usize::from(self.ids.is_some()) + usize::from(!target.is_empty()) + usize::from(self.all);
        if ways != 1 {
            return Err(invalid("give exactly one of ids, a target (session, agent, terminal or task) or all"));
        }
        Ok(match (&self.ids, self.all) {
            (Some(ids), _) => ReadSelection::Ids(ids.clone()),
            (None, true) => ReadSelection::All,
            (None, false) => ReadSelection::Target { machine, target },
        })
    }
}

impl Validate for NotificationReadIn {
    fn validate(&self) -> Result<(), RpcError> {
        self.selection().map(|_| ())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NotificationReadOut {
    /// How many unread rows it marked. Rows that were read already do not count.
    pub changed: u64,
}

pub struct NotificationRead;

impl Op for NotificationRead {
    const SPEC: Spec = Spec {
        name: "notification.read",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Mark notifications as read",
        guidance: "Give exactly one of ids, a target or all. Answer with how many unread rows changed; a read row keeps its first read time.",
    };
    type In = NotificationReadIn;
    type Out = NotificationReadOut;
}

/// The longest app id `input.active` takes.
pub const MAX_APP_ID: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct InputActiveIn {
    /// The app the person just used: `app-` and 8 lowercase letters or digits, made once when the app starts.
    #[arg(long)]
    pub app: String,
    /// Set by a daemon that passes the report on to a machine it links to. Callers leave it out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long, hide = true)]
    pub relayed: bool,
    /// The sessions the app shows now, on any machine. Their git status stays current to 5 s; a quiet session that no app shows
    /// is checked less often. Leave it out when you do not know: then every session counts as shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_delimiter = ',')]
    pub sessions: Option<Vec<String>>,
    /// The person did not use the app just now: the report is only about `sessions`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub no_input: bool,
}

impl InputActiveIn {
    /// The bare ids of the shown sessions on `machine`. A bare id is this machine's. None when the app did not say.
    pub fn sessions_on(&self, machine: &str) -> Option<std::collections::BTreeSet<String>> {
        let on = |id: &String| {
            let (its, bare) = id.split_once('/').unwrap_or((super::machines::LOCAL, id));
            (its == machine).then(|| bare.to_owned())
        };
        self.sessions.as_ref().map(|ids| ids.iter().filter_map(on).collect())
    }
}

impl Validate for InputActiveIn {
    fn validate(&self) -> Result<(), RpcError> {
        let well_formed = !self.app.is_empty() && self.app.len() <= MAX_APP_ID && self.app.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !well_formed {
            return Err(RpcError::new(ErrorKind::InvalidParams, format!("app is 1 to {MAX_APP_ID} characters of a-z, 0-9 and -")));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InputActiveOut {}

pub struct InputActive;

impl Op for InputActive {
    const SPEC: Spec = Spec {
        name: "input.active",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Report the app the person is using",
        guidance: "An app calls this when its window gets keyboard or mouse input, at most every 30 s, and with no_input when the sessions it shows change and every few minutes after. The daemon keeps the newest report of each app \
                   and passes it to the machines it links to. A notification a workflow raises names the app with the newest report, so only that app shows it. Answers an empty object.",
    };
    type In = InputActiveIn;
    type Out = InputActiveOut;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(machine: &str, session: Option<&str>, terminal: Option<&str>) -> Result<(String, NotificationTarget), RpcError> {
        resolve_target(machine, &session.map(str::to_owned), &None, &terminal.map(str::to_owned), &None)
    }

    #[test]
    fn a_report_gives_each_machine_the_bare_ids_of_its_own_sessions() {
        let shown = |sessions: Option<&[&str]>| InputActiveIn { app: "app-a".into(), relayed: false, sessions: sessions.map(|ids| ids.iter().map(|id| (*id).to_owned()).collect()), no_input: false };
        let on = |machine: &str| shown(Some(&["s-1", "local/s-2", "box/s-3"])).sessions_on(machine).unwrap().into_iter().collect::<Vec<_>>();
        assert_eq!((on("local"), on("box"), on("vps")), (vec!["s-1".to_owned(), "s-2".into()], vec!["s-3".to_owned()], vec![]));
        assert_eq!(shown(None).sessions_on("local"), None, "not said is not the same as none shown");
    }

    #[test]
    fn a_qualified_id_names_its_machine_and_must_agree_with_the_rest() {
        assert_eq!(
            resolve("local", Some("box/s-1"), Some("box/t7")).unwrap(),
            ("box".into(), NotificationTarget { session: Some("s-1".into()), agent: None, terminal: Some("t7".into()), task: None, ..NotificationTarget::default() })
        );
        assert_eq!(resolve("box", Some("s-1"), None).unwrap().0, "box");
        assert_eq!(resolve("local", Some("local/s-1"), None).unwrap().0, "local");
        assert_eq!(resolve("local", Some("s-1"), None).unwrap().0, "local");
        assert!(resolve("vps", Some("box/s-1"), None).is_err());
        assert!(resolve("local", Some("box/s-1"), Some("vps/t7")).is_err());
        for bad in ["", "/s-1", "box/", "box/a/b"] {
            assert!(resolve("local", Some(bad), None).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_agent_is_a_bare_name_that_needs_its_session() {
        let target = |session: Option<&str>, agent: &str| resolve_target("local", &session.map(str::to_owned), &Some(agent.to_owned()), &None, &None);
        assert_eq!(target(Some("s-1"), " pi ").unwrap().1, NotificationTarget { session: Some("s-1".into()), agent: Some("pi".into()), terminal: None, task: None, ..NotificationTarget::default() });
        assert!(target(None, "pi").is_err(), "an agent belongs to a session");
        for bad in ["", "  ", "box/pi"] {
            assert!(target(Some("s-1"), bad).is_err(), "{bad:?}");
        }
        let read = NotificationReadIn { machine: "local".into(), ids: None, session: Some("s-1".into()), agent: Some("pi".into()), terminal: None, task: None, all: false };
        assert!(matches!(read.selection(), Ok(ReadSelection::Target { target, .. }) if target.agent.as_deref() == Some("pi")));
    }

    #[test]
    fn a_read_gives_exactly_one_way_to_choose_rows() {
        let read = |ids: Option<Vec<i64>>, session: Option<&str>, all: bool| NotificationReadIn {
            machine: "local".into(),
            ids,
            session: session.map(str::to_owned),
            agent: None,
            terminal: None,
            task: None,
            all,
        };
        assert!(read(None, None, false).selection().is_err());
        assert!(read(Some(vec![1]), Some("s-1"), false).selection().is_err());
        assert!(read(None, None, true).selection().is_ok());
        assert!(read(Some(vec![]), None, true).selection().is_err());
        assert!(matches!(read(None, Some("box/s-1"), false).selection(), Ok(ReadSelection::Target { machine, .. }) if machine == "box"));
    }
}
