//! The subagents that go on after the call that started them: the background runs of pi-subagents 0.90.0, and those any other
//! extension goes on reporting in ktrlr's own widget.
//!
//! A run says how it does in three places. The package's widget lists every run once a second while pi runs. A message says how it
//! ended, live and in pi's session file. The run's own `status.json` has it too when the widget is turned off, and once pi is gone.
//! All three land on the call that started the run.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ktrlr_ops::agent::conversation::{Item, ItemKind, Subagent, SubagentStatus, ToolCall, ToolStatus};
use serde_json::{Value, json};

use super::{CONTRACT_VERSION, Children, MAX_ID, MAX_TITLE, Report, UNTITLED, first_line, last_step, merge, model_of, one_line, rows, session_title, starts_foreground_children, status_of, text};
use crate::conversation::{Transcript, adapter, record_time};

const SNAPSHOT_WIDGET: &str = "subagent-async";
const SNAPSHOT_LINE: &str = "PI_SUBAGENT_ASYNC_JSON:";
const SNAPSHOT_KIND: &str = "pi-subagents.async-status-snapshot";
const SNAPSHOT_VERSION: u64 = 1;
/// What `site/docs/guides/pi-extensions.md` tells extension authors to write after their call has ended.
const REPORT_WIDGET: &str = "ktrlr-subagents";
const REPORT_LINE: &str = "KTRLR_SUBAGENTS_JSON:";
const NOTICE: &str = "subagent-notify";
/// The package keeps each run in a folder of its own under one with this name.
const RUNS_FOLDER: &str = "async-subagent-runs";
const MAX_STATUS_FILE: u64 = 8 * 1024 * 1024;
/// An extension decides how many runs it lists, and each one no call started is a row.
const MAX_RUNS: usize = 4096;

/// What a conversation knows about its background subagents beside their rows. It lives with the items, not in the fold: it
/// outlives the process, and a run can outlive it too.
#[derive(Default, Clone)]
pub(in crate::conversation) struct Runs {
    by_id: BTreeMap<String, Run>,
    /// The runs of the last snapshot that no call has named. The package lists a run before the call that starts it answers.
    unclaimed: Vec<Value>,
    /// The calls ktrlr's own widget reports on, with their last report while the widget holds one.
    reported: BTreeMap<String, Option<Value>>,
}

#[derive(Clone)]
struct Run {
    /// The item of the call that started it, or the row the daemon made for it.
    item: String,
    /// The subagent it is of a call that waits for it. The call itself reports that one, so nothing here does.
    waited_for_as: Option<String>,
    folder: Option<PathBuf>,
    standing: Standing,
    /// When a snapshot last listed it.
    heard_at: Option<Instant>,
    /// When its status file was last read, and whether that was after its end.
    looked_at: Option<Instant>,
    end_read: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Standing {
    Live,
    /// It can go on.
    Paused,
    /// Nobody could say how it did. A later word about its end still counts.
    Lost,
    Ended,
}

/// What one source says about a run.
#[derive(Default)]
pub(in crate::conversation) struct Seen {
    status: Option<SubagentStatus>,
    paused: bool,
    ended_at: Option<u64>,
    steps: Vec<Step>,
}

/// One agent of a run.
#[derive(Default)]
struct Step {
    id: String,
    report: Report,
    started_at: Option<u64>,
    ended_at: Option<u64>,
}

/// A run whose status file is due.
pub(in crate::conversation) struct Look {
    run: String,
    folder: PathBuf,
    ended: bool,
}

pub(in crate::conversation) enum Found {
    /// What the file says, and whether the run's process lives, when the file names one.
    Status(Seen, Option<bool>),
    /// No file to read, or not one of the package.
    Nothing,
}

/// Takes in what the call `id` says while it runs. The runs it waits for are its own: the package lists them among its background runs too.
pub(in crate::conversation) fn call_reports(items: &mut Transcript, id: &str, details: &Value) {
    if !starts_foreground_children(details) {
        return;
    }
    let own = details["runId"].as_str().map(|run| (run, "0"));
    let children = rows(&details["workflowChildren"]["children"]).filter_map(|row| Some((row["runId"].as_str()?, row["childId"].as_str()?)));
    for (run, child) in own.into_iter().chain(children) {
        items.runs.add(run, Run { waited_for_as: Some(child.to_owned()), standing: Standing::Ended, ..Run::of(id) });
    }
}

/// The call `id` ended with `details`: a run it started in the background goes on, and any other subagent of it that is still open ends
/// with it. Answers the ids of the other items that changed.
pub(in crate::conversation) fn call_ended(items: &mut Transcript, id: &str, details: &Value, aborted: bool) -> Vec<String> {
    if let Some(run) = launched(details) {
        start(items, id, run, details);
    } else {
        call_reports(items, id, details);
        if let Some(tool) = items.get_mut(id).and_then(|item| item.tool.as_mut()) {
            super::end(tool, aborted);
        }
        if let Some(report) = items.runs.reported.get(id).cloned().flatten() {
            later_report(items, id, &report);
        }
    }
    adopt(items)
}

/// The run a call started in the background. ktrlr's own contract in the same details speaks for the call instead.
fn launched(details: &Value) -> Option<&str> {
    let starts = matches!(details["mode"].as_str(), Some("single" | "parallel" | "chain" | "workflow")) && details["ktrlr"]["version"] != CONTRACT_VERSION;
    text(&details["asyncId"]).filter(|_| starts)
}

fn start(items: &mut Transcript, id: &str, run: &str, details: &Value) {
    let folder = text(&details["asyncDir"]).map(PathBuf::from);
    if !items.runs.add(run, Run { folder, ..Run::of(id) }) {
        return;
    }
    // Its one subagent is known at once, by the words the call gave it. Those of several come with the first report.
    if details["mode"] == "single"
        && let Some(tool) = items.get_mut(id).and_then(|item| item.tool.as_mut())
        && let Some(child) = Children::of(&mut tool.subagents).child("0")
    {
        let title = text(&tool.input["task"]).and_then(first_line).map(|line| one_line(&line, MAX_TITLE));
        let kind = text(&tool.input["agent"]).map(|agent| one_line(agent, MAX_TITLE));
        merge(child, Report { title, kind, status: Some(SubagentStatus::Running), ..Report::default() });
    }
    let listed = items.runs.unclaimed.iter().position(|node| node["id"] == run).map(|at| items.runs.unclaimed.remove(at));
    if let Some(node) = listed {
        see(items, run, &Seen::listed(&node));
    }
}

/// Takes in a widget that holds data about subagents. Answers the ids of the items that changed.
pub(in crate::conversation) fn widget(items: &mut Transcript, request: &Value) -> Vec<String> {
    match request["widgetKey"].as_str() {
        Some(SNAPSHOT_WIDGET) => snapshot(items, request),
        Some(REPORT_WIDGET) => later_reports(items, request),
        _ => Vec::new(),
    }
}

fn snapshot(items: &mut Transcript, request: &Value) -> Vec<String> {
    let line = rows(&request["widgetLines"]).find_map(|line| line.as_str()?.strip_prefix(SNAPSHOT_LINE));
    let Some(snapshot) = line.and_then(|line| serde_json::from_str::<Value>(line).ok()) else { return Vec::new() };
    if snapshot["kind"] != SNAPSHOT_KIND || snapshot["version"] != SNAPSHOT_VERSION {
        return Vec::new();
    }
    // It lists eight agents of a run at most. The status file has the others.
    let whole = snapshot["omitted"]["children"].as_u64().unwrap_or(0) == 0;
    let mut changed = Vec::new();
    items.runs.unclaimed.clear();
    for node in rows(&snapshot["runs"]) {
        let Some(id) = node["id"].as_str() else { continue };
        match items.runs.by_id.get_mut(id) {
            None => items.runs.unclaimed.push(node.clone()),
            Some(run) if run.waited_for_as.is_some() => {}
            Some(run) => {
                run.heard_at = whole.then(Instant::now).or(run.heard_at);
                changed.extend(see(items, id, &Seen::listed(node)));
            }
        }
    }
    changed.extend(adopt(items));
    changed
}

/// Gives each run that no call started a row of its own. While a call runs, a run can still turn out to be that call's.
pub(in crate::conversation) fn adopt(items: &mut Transcript) -> Vec<String> {
    let call_runs = || items.items.iter().any(|item| item.tool.as_ref().is_some_and(|tool| matches!(tool.status, ToolStatus::Running | ToolStatus::Asking)));
    if items.runs.unclaimed.is_empty() || call_runs() {
        return Vec::new();
    }
    let mut changed = Vec::new();
    for node in std::mem::take(&mut items.runs.unclaimed) {
        let (Some(id), seen) = (node["id"].as_str(), Seen::listed(&node)) else { continue };
        if !seen.steps.is_empty() && own_row(items, id) {
            items.runs.by_id.get_mut(id).expect("just added").heard_at = Some(Instant::now());
            see(items, id, &seen);
            changed.push(row_id(id));
        }
    }
    changed
}

fn row_id(run: &str) -> String {
    format!("run-{run}")
}

/// Makes the row of a run that no call started. False when the run has a place already, or there is no room.
fn own_row(items: &mut Transcript, run: &str) -> bool {
    let id = row_id(run);
    let folder = items.runs.folder_of(run);
    if !items.runs.add(run, Run { folder, ..Run::of(&id) }) {
        return false;
    }
    let tool = ToolCall { name: "subagent".to_owned(), input: json!({}), status: ToolStatus::Done, ..ToolCall::default() };
    items.entry(&id, || Item { tool: Some(tool), ..adapter::item(id.clone(), ItemKind::Tool) });
    true
}

/// Takes in the message pi-subagents sends when runs have ended, live or from the session file. Answers the items that changed.
pub(in crate::conversation) fn notice(items: &mut Transcript, message: &Value) -> Vec<String> {
    if message["customType"] != NOTICE {
        return Vec::new();
    }
    let ended_at = message["timestamp"].as_u64().or_else(|| record_time(message));
    let mut changed = Vec::new();
    for row in rows(&message["details"]["runs"]) {
        let (Some(id), Some(status)) = (row["runId"].as_str(), row["status"].as_str().and_then(status_of)) else { continue };
        if status.open() || status == SubagentStatus::Lost {
            continue;
        }
        if let Some((item, child)) = items.runs.by_id.get(id).and_then(|run| Some((run.item.clone(), run.waited_for_as.clone()?))) {
            changed.extend(let_go(items, &item, &child, status, ended_at));
            continue;
        }
        let steps = if row["workflowRunId"] == id {
            rows(&row["childRuns"]).filter_map(Step::noticed).collect()
        } else {
            vec![Step {
                id: "0".to_owned(),
                report: Report { kind: text(&row["agent"]).map(|agent| one_line(agent, MAX_TITLE)), status: Some(status), ..Report::default() },
                ended_at,
                ..Step::default()
            }]
        };
        // A step of a workflow speaks through the workflow's own end.
        let is_step = row["workflowRunId"].is_string() && row["workflowRunId"] != id;
        if !items.runs.by_id.contains_key(id) && (is_step || steps.is_empty() || !own_row(items, id)) {
            continue;
        }
        changed.extend(see(items, id, &Seen { status: Some(status), paused: row["status"] == "paused", ended_at, steps }));
    }
    changed
}

/// The end of a subagent that its call had let go on without it.
fn let_go(items: &mut Transcript, item: &str, child: &str, status: SubagentStatus, ended_at: Option<u64>) -> Option<String> {
    let tool = items.get_mut(item)?.tool.as_mut()?;
    let child = tool.subagents.iter_mut().find(|c| c.id == child && c.status == SubagentStatus::Lost)?;
    (child.status, child.ended_at) = (status, ended_at);
    Some(item.to_owned())
}

/// Puts what `seen` says about `run` on its item. Answers the item when that changed it.
fn see(items: &mut Transcript, run: &str, seen: &Seen) -> Option<String> {
    let known = items.runs.by_id.get_mut(run)?;
    let open = seen.status.is_none_or(SubagentStatus::open);
    // The widget is up to a second behind the message that says how a run ended.
    if open && known.standing == Standing::Ended {
        return None;
    }
    known.standing = match open {
        true => Standing::Live,
        false if seen.paused => Standing::Paused,
        false => Standing::Ended,
    };
    let id = known.item.clone();
    let tool = items.get_mut(&id)?.tool.as_mut()?;
    let before = tool.subagents.clone();
    seen.put(&mut tool.subagents);
    (tool.subagents != before).then_some(id)
}

impl Seen {
    /// A run as a snapshot lists it.
    fn listed(node: &Value) -> Seen {
        let mut steps = Vec::new();
        let workflow = node["kind"] == "workflow";
        if workflow {
            Step::of_workflow(node, "", &mut steps);
        } else {
            // What a subagent started itself is listed beside its step.
            steps.extend(rows(&node["children"]).filter(|child| child["kind"] == "step").filter_map(|child| Step::listed(child, "")));
        }
        Seen::of(&node["state"], node, workflow, steps)
    }

    /// A run as its own status file has it. Gates are not among its steps.
    fn filed(file: &Value) -> Seen {
        let steps = rows(&file["steps"]).enumerate().map(|(at, row)| Step::filed(row, at)).collect();
        Seen::of(&file["state"], file, file["mode"] == "workflow", steps)
    }

    fn of(state: &Value, run: &Value, workflow: bool, mut steps: Vec<Step>) -> Seen {
        let status = state.as_str().and_then(status_of);
        let ended_at = run["endedAt"].as_u64().filter(|_| status.is_some_and(|status| !status.open()));
        // The step of a single run can still read as queued or running when the run has ended.
        let first = |step: &Step| step.id.parse::<usize>().map_or(true, |at| at == 0);
        if !workflow && steps.len() <= 1 && steps.first().is_none_or(first) {
            let mut only = steps.pop().unwrap_or_default();
            only.id = "0".to_owned();
            only.report.status = status;
            only.report.error = only.report.error.or_else(|| text(&run["error"]).and_then(first_line));
            only.started_at = run["startedAt"].as_u64().or(only.started_at);
            only.ended_at = ended_at;
            steps.push(only);
        }
        Seen { status, paused: state == "paused", ended_at, steps }
    }

    fn put(&self, subagents: &mut Vec<Subagent>) {
        let mut children = Children::of(subagents);
        for step in &self.steps {
            let Some(child) = children.child(&step.id) else { continue };
            // The words of the call that started it say more than what the package calls its session.
            let title = step.report.title.clone().filter(|_| child.title == UNTITLED);
            merge(child, Report { title, ..step.report.clone() });
            child.started_at = step.started_at.or(child.started_at);
            if !child.status.open() {
                child.ended_at = step.ended_at.or(child.ended_at);
            }
        }
        let Some(end) = self.status.filter(|status| !status.open()) else { return };
        for child in subagents.iter_mut().filter(|child| child.status.open() || child.status == SubagentStatus::Lost) {
            let never_ran = child.status == SubagentStatus::Queued && end == SubagentStatus::Failed;
            merge(child, Report { status: Some(if never_ran { SubagentStatus::Stopped } else { end }), ..Report::default() });
            child.ended_at = self.ended_at.or(child.ended_at);
        }
    }
}

impl Step {
    /// The agents of a workflow, with those of the workflows inside it. A gate (`host-step`) runs a command, not an agent.
    fn of_workflow(node: &Value, inside: &str, steps: &mut Vec<Step>) {
        for child in rows(&node["children"]) {
            match child["kind"].as_str() {
                Some("step" | "subagent") => steps.extend(Step::listed(child, inside)),
                Some("workflow") => Step::of_workflow(child, &format!("{inside}{}/", child["id"].as_str().unwrap_or_default()), steps),
                _ => {}
            }
        }
    }

    fn listed(node: &Value, inside: &str) -> Option<Step> {
        let id = node["id"].as_str()?;
        let agent = text(&node["agent"]);
        let report = Report {
            title: text(&node["label"]).filter(|label| Some(*label) != agent).map(|label| one_line(label, MAX_TITLE)),
            kind: agent.map(|agent| one_line(agent, MAX_TITLE)),
            status: node["state"].as_str().and_then(status_of),
            last: last_step(&node["activity"]),
            model: model_of(node),
            ..Report::default()
        };
        // Named as the status file names it: by its place, when it has no key.
        let id = format!("{inside}{}", id.strip_prefix("step:").unwrap_or(id));
        Some(Step { id, report, started_at: node["startedAt"].as_u64(), ended_at: node["endedAt"].as_u64() })
    }

    fn filed(row: &Value, at: usize) -> Step {
        let agent = text(&row["agent"]);
        let tokens = &row["tokens"];
        let used = tokens["input"].as_u64().zip(tokens["output"].as_u64()).map(|(input, output)| input.saturating_add(output));
        let report = Report {
            title: text(&row["label"]).filter(|label| Some(*label) != agent).map(|label| one_line(label, MAX_TITLE)).or_else(|| session_title(row, agent)),
            kind: agent.map(|agent| one_line(agent, MAX_TITLE)),
            status: row["status"].as_str().and_then(status_of),
            last: last_step(row),
            error: text(&row["error"]).and_then(first_line),
            tokens: used.filter(|tokens| *tokens > 0),
            model: model_of(row),
        };
        let id = text(&row["workflowKey"]).or_else(|| text(&row["runId"])).map_or_else(|| at.to_string(), str::to_owned);
        Step { id, report, started_at: row["startedAt"].as_u64(), ended_at: row["endedAt"].as_u64() }
    }

    fn noticed(row: &Value) -> Option<Step> {
        let id = text(&row["workflowKey"]).or_else(|| text(&row["runId"]))?;
        let report = Report {
            title: Some(one_line(id, MAX_TITLE)),
            kind: text(&row["agent"]).map(|agent| one_line(agent, MAX_TITLE)),
            status: row["status"].as_str().and_then(status_of).filter(|status| *status != SubagentStatus::Lost),
            ..Report::default()
        };
        Some(Step { id: id.to_owned(), report, ..Step::default() })
    }
}

/// Takes in ktrlr's own widget: one line for each call that has ended and still has subagents at work. Those of a call it no
/// longer has a line for are over. A line of a version ktrlr does not know says nothing, not even that.
fn later_reports(items: &mut Transcript, request: &Value) -> Vec<String> {
    let mut said: BTreeMap<String, Value> = BTreeMap::new();
    for line in rows(&request["widgetLines"]).filter_map(Value::as_str) {
        let Some(report) = line.strip_prefix(REPORT_LINE).and_then(|line| serde_json::from_str::<Value>(line).ok()) else { return Vec::new() };
        if report["version"] != CONTRACT_VERSION {
            return Vec::new();
        }
        if let Some(call) = report["call"].as_str().filter(|call| items.get(call).is_some_and(|item| item.tool.is_some())) {
            said.insert(call.to_owned(), report);
        }
    }
    let mut changed = Vec::new();
    let silent: Vec<String> = items.runs.reported.iter().filter(|(call, last)| last.is_some() && !said.contains_key(*call)).map(|(call, _)| call.clone()).collect();
    for call in silent {
        items.runs.reported.insert(call.clone(), None);
        if lose_later(items, &call) {
            changed.push(call);
        }
    }
    for (call, report) in said {
        if later_report(items, &call, &report) {
            changed.push(call.clone());
        }
        items.runs.reported.insert(call, Some(report));
    }
    changed
}

/// While the call runs, its own details speak for it.
fn later_report(items: &mut Transcript, call: &str, report: &Value) -> bool {
    let Some(tool) = items.get_mut(call).and_then(|item| item.tool.as_mut()).filter(|tool| tool.status != ToolStatus::Running) else { return false };
    let before = tool.subagents.clone();
    super::report(tool, &json!({ "ktrlr": report }));
    tool.subagents != before
}

/// Ends the subagents of an ended call that nothing reports any more. Answers whether any was open.
fn lose_later(items: &mut Transcript, id: &str) -> bool {
    let Some(tool) = items.get_mut(id).and_then(|item| item.tool.as_mut()).filter(|tool| tool.status != ToolStatus::Running) else { return false };
    let open = tool.subagents.iter().any(|child| child.status.open());
    adapter::lose_subagents(tool);
    open
}

/// The agent's process is gone. A run of pi-subagents is a process of its own and goes on, and its status file says how. Nothing
/// else reports any more. Answers whether an item changed.
pub(in crate::conversation) fn agent_gone(items: &mut Transcript) -> bool {
    items.runs.unclaimed.clear();
    let mut changed = false;
    for (call, _) in std::mem::take(&mut items.runs.reported) {
        changed |= lose_later(items, &call);
        items.runs.reported.insert(call, None);
    }
    let live: Vec<String> = items.runs.by_id.iter().filter(|(_, run)| run.standing == Standing::Live).map(|(id, _)| id.clone()).collect();
    for id in live {
        let run = items.runs.by_id.get_mut(&id).expect("listed above");
        (run.heard_at, run.looked_at) = (None, None);
        if run.folder.is_none() {
            changed |= lose(items, &id).is_some();
        }
    }
    changed
}

fn lose(items: &mut Transcript, run: &str) -> Option<String> {
    let known = items.runs.by_id.get_mut(run)?;
    known.standing = Standing::Lost;
    let id = known.item.clone();
    lose_later(items, &id).then_some(id)
}

/// Whether a subagent is at work that no call waits for. The records that say how it does would be lost on a replay from here on.
pub(in crate::conversation) fn at_work(items: &Transcript) -> bool {
    let open = |call: &String| items.get(call).and_then(|item| item.tool.as_ref()).is_some_and(|tool| tool.subagents.iter().any(|child| child.status.open()));
    items.runs.by_id.values().any(|run| run.standing == Standing::Live) || items.runs.reported.keys().any(open)
}

impl Run {
    fn of(item: &str) -> Run {
        Run { item: item.to_owned(), waited_for_as: None, folder: None, standing: Standing::Live, heard_at: None, looked_at: None, end_read: false }
    }

    fn is_due(&self, every: Duration) -> bool {
        let lately = |at: Option<Instant>| at.is_some_and(|at| at.elapsed() < every);
        match self.standing {
            // The first look finds what the widget does not say, such as its title.
            Standing::Live => !lately(self.looked_at) && (self.looked_at.is_none() || !lately(self.heard_at)),
            Standing::Ended => self.waited_for_as.is_none() && !self.end_read,
            Standing::Paused | Standing::Lost => false,
        }
    }
}

impl Runs {
    /// False when the run has a place already, or there is no room for it.
    fn add(&mut self, id: &str, run: Run) -> bool {
        let room = self.by_id.len() < MAX_RUNS && id.len() <= MAX_ID && !self.by_id.contains_key(id);
        if room {
            self.by_id.insert(id.to_owned(), run);
        }
        room
    }

    /// Where the package keeps `run`, for one whose call did not say: beside the others, else in its usual place.
    fn folder_of(&self, run: &str) -> Option<PathBuf> {
        if !run.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-') {
            return None;
        }
        let beside = self.by_id.values().find_map(|other| Some(other.folder.as_ref()?.parent()?.to_owned()));
        let usual = || Some(std::env::temp_dir().join(format!("pi-subagents-uid-{}", crate::platform::user_id()?)).join(RUNS_FOLDER));
        Some(beside.or_else(usual)?.join(run))
    }

    /// Whether a status file has more to say.
    pub(in crate::conversation) fn to_watch(&self) -> bool {
        self.by_id.values().any(|run| run.folder.is_some() && (run.standing == Standing::Live || run.is_due(Duration::ZERO)))
    }

    /// The runs whose status file is to be read now: those no snapshot listed for `every`, and each one once after its end.
    pub(in crate::conversation) fn due(&self, every: Duration) -> Vec<Look> {
        let due = self.by_id.iter().filter(|(_, run)| run.is_due(every));
        due.filter_map(|(id, run)| Some(Look { run: id.clone(), folder: run.folder.clone()?, ended: run.standing == Standing::Ended })).collect()
    }
}

impl Look {
    /// Reads the status file. The path came from an extension, so only a run's own folder of the package counts, one that this user owns.
    pub(in crate::conversation) fn read(&self) -> Found {
        let Some(file) = self.file() else { return Found::Nothing };
        let runner = |file: &Value| file["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok()).filter(|pid| *pid > 0);
        let seen = Seen::filed(&file);
        // How old the file is says nothing: a quiet run writes nothing for long.
        match runner(&file).map(crate::platform::alive) {
            // The runner writes the end before it goes, which can be between the two looks.
            Some(false) if seen.status.is_none_or(SubagentStatus::open) => Found::Status(self.file().as_ref().map_or(seen, Seen::filed), Some(false)),
            alive => Found::Status(seen, alive),
        }
    }

    fn file(&self) -> Option<Value> {
        let folder = dunce::canonicalize(&self.folder).ok()?;
        if folder.parent()?.file_name()? != RUNS_FOLDER || !crate::platform::is_own(&std::fs::metadata(&folder).ok()?) {
            return None;
        }
        let path = folder.join("status.json");
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > MAX_STATUS_FILE || !crate::platform::is_own(&meta) {
            return None;
        }
        let file: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        (file["runId"] == self.run.as_str()).then_some(file)
    }
}

/// Takes in what the status file of a run said. `agent_gone`: no process of the agent is left that could say more. Answers the item when it changed.
pub(in crate::conversation) fn found(items: &mut Transcript, look: &Look, found: &Found, agent_gone: bool) -> Option<String> {
    let run = items.runs.by_id.get_mut(&look.run)?;
    run.looked_at = Some(Instant::now());
    run.end_read = look.ended;
    match found {
        Found::Status(seen, alive) => {
            let open = seen.status.is_none_or(SubagentStatus::open);
            let over = open && run.standing != Standing::Ended && alive.map_or(agent_gone, |alive| !alive);
            let changed = see(items, &look.run, seen);
            if over { lose(items, &look.run).or(changed) } else { changed }
        }
        Found::Nothing if agent_gone && run.standing == Standing::Live => lose(items, &look.run),
        Found::Nothing => None,
    }
}

/// Finds how the background runs of a conversation read back from its file did. That file has their start, and their end only when pi heard of it.
pub(in crate::conversation) fn look_up(items: &mut Transcript) {
    let folderless: Vec<String> = items.runs.by_id.iter().filter(|(_, run)| run.standing == Standing::Live && run.folder.is_none()).map(|(id, _)| id.clone()).collect();
    for run in folderless {
        lose(items, &run);
    }
    for look in items.runs.due(Duration::ZERO) {
        let status = look.read();
        found(items, &look, &status, true);
    }
}

/// The rows a replay from here on could not build again: pi's session file does not have what a widget or a status file said.
pub(in crate::conversation) fn kept(items: &Transcript) -> Vec<Item> {
    let runs = items.runs.by_id.values().filter(|run| run.waited_for_as.is_none()).map(|run| &run.item);
    let ids: std::collections::BTreeSet<&String> = runs.chain(items.runs.reported.keys()).collect();
    items.items.iter().filter(|item| ids.contains(&item.id)).cloned().collect()
}

/// Puts back what `kept` gave, over what the session file has.
pub(in crate::conversation) fn restore(items: &mut Transcript, kept: Vec<Item>) {
    for item in kept {
        if let Some(run) = item.id.strip_prefix("run-") {
            items.runs.add(run, Run::of(&item.id));
        }
        for run in items.runs.by_id.values_mut().filter(|run| run.item == item.id) {
            (run.standing, run.end_read) = (Standing::Ended, true);
        }
        match (items.get_mut(&item.id).and_then(|mine| mine.tool.as_mut()), &item.tool) {
            (Some(mine), Some(tool)) => mine.subagents.clone_from(&tool.subagents),
            _ => drop(items.entry(&item.id.clone(), || item)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE: SubagentStatus = SubagentStatus::Running;

    fn call(items: &mut Transcript, id: &str, input: Value) {
        let tool = ToolCall { name: "subagent".into(), input, status: ToolStatus::Running, ..ToolCall::default() };
        items.entry(id, || Item { tool: Some(tool), ..adapter::item(id, ItemKind::Tool) });
    }

    fn end(items: &mut Transcript, id: &str, details: Value) {
        let tool = items.get_mut(id).unwrap().tool.as_mut().unwrap();
        crate::conversation::pi::subagents::report(tool, &details);
        tool.status = ToolStatus::Done;
        call_ended(items, id, &details, false);
    }

    /// A conversation whose call "c" started the background run "r" of one agent.
    fn launched_run() -> Transcript {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({"agent": "worker", "task": "Find the limiter\nand say where"}));
        end(&mut items, "c", json!({"mode": "single", "runId": "r", "asyncId": "r", "asyncDir": "/nowhere/async-subagent-runs/r", "results": []}));
        items
    }

    fn list(items: &mut Transcript, runs: Value) -> Vec<String> {
        list_as(items, json!({"kind": SNAPSHOT_KIND, "version": 1, "omitted": {"runs": 0, "children": 0}, "runs": runs}))
    }

    fn list_as(items: &mut Transcript, snapshot: Value) -> Vec<String> {
        widget(items, &json!({"widgetKey": "subagent-async", "widgetLines": [format!("{SNAPSHOT_LINE}{snapshot}")]}))
    }

    fn single(state: &str, step: &str) -> Value {
        json!({"id": "r", "kind": "subagent", "label": "worker", "state": state, "startedAt": 5, "endedAt": 90, "children": [{"id": "step:0", "kind": "step", "label": "worker", "state": step, "agent": "worker", "model": "fake/fake"}]})
    }

    fn notify(items: &mut Transcript, run: Value) -> Vec<String> {
        notice(items, &json!({"role": "custom", "customType": NOTICE, "display": false, "timestamp": 70, "details": {"runs": [run]}}))
    }

    fn children(items: &Transcript) -> Vec<(&str, &str, SubagentStatus)> {
        items.items.iter().flat_map(|item| &item.tool.as_ref().unwrap().subagents).map(|child| (child.id.as_str(), child.title.as_str(), child.status)).collect()
    }

    #[test]
    fn a_background_launch_has_its_subagent_at_work_after_the_call() {
        let items = launched_run();
        assert_eq!(children(&items), [("0", "Find the limiter", LIVE)]);
        assert_eq!(items.items[0].tool.as_ref().unwrap().subagents[0].kind.as_deref(), Some("worker"));
        assert!(at_work(&items) && items.runs.to_watch());
    }

    #[test]
    fn a_single_runs_own_state_decides_not_its_steps() {
        let mut items = launched_run();
        assert_eq!(list(&mut items, json!([single("running", "queued")])), ["c"]);
        assert_eq!(children(&items)[0].2, LIVE);
        assert!(list(&mut items, json!([single("running", "queued")])).is_empty(), "the same again changes nothing, though it comes each second");
        list(&mut items, json!([single("complete", "running")]));
        let child = items.items[0].tool.as_ref().unwrap().subagents[0].clone();
        assert_eq!((child.status, child.started_at, child.ended_at, child.model.as_deref()), (SubagentStatus::Done, Some(5), Some(90), Some("fake/fake")));
        assert!(!at_work(&items));
    }

    #[test]
    fn a_snapshot_behind_the_end_of_a_run_does_not_start_it_again() {
        let mut items = launched_run();
        assert_eq!(notify(&mut items, json!({"agent": "worker", "status": "stopped", "runId": "r"})), ["c"]);
        assert!(list(&mut items, json!([single("running", "running")])).is_empty());
        let child = &items.items[0].tool.as_ref().unwrap().subagents[0];
        assert_eq!((child.status, child.ended_at), (SubagentStatus::Stopped, Some(70)));
    }

    #[test]
    fn a_paused_run_can_go_on() {
        let mut items = launched_run();
        notify(&mut items, json!({"agent": "worker", "status": "paused", "runId": "r"}));
        assert_eq!((children(&items)[0].2, at_work(&items)), (SubagentStatus::Stopped, false));
        list(&mut items, json!([single("running", "running")]));
        let child = &items.items[0].tool.as_ref().unwrap().subagents[0];
        assert_eq!((child.status, child.ended_at, at_work(&items)), (LIVE, None, true));
    }

    #[test]
    fn a_snapshot_ktrlr_cannot_read_changes_nothing() {
        let mut items = launched_run();
        let run = json!([single("complete", "complete")]);
        for snapshot in [json!({"kind": SNAPSHOT_KIND, "version": 2, "runs": run}), json!({"kind": "another", "version": 1, "runs": run}), json!({"runs": run}), json!(7)] {
            assert!(list_as(&mut items, snapshot).is_empty());
        }
        assert!(widget(&mut items, &json!({"widgetKey": "subagent-async"})).is_empty(), "the widget went");
        assert_eq!(children(&items)[0].2, LIVE);
    }

    /// The package lists what a call waits for among its background runs, with nothing that names the call.
    #[test]
    fn the_subagents_a_call_waits_for_get_no_row_of_their_own() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        let node = |id: &str| json!({"id": id, "kind": "subagent", "label": "worker", "state": "running"});
        list(&mut items, json!([node("r1")]));
        assert_eq!(items.items.len(), 1, "the call that runs can still name it");
        let details = json!({"mode": "workflow", "runId": "w", "results": [], "workflow": {"trace": []}, "workflowChildren": {"children": [{"childId": "a", "runId": "r1", "state": "detached"}]}});
        end(&mut items, "c", details);
        list(&mut items, json!([node("r1"), node("w")]));
        assert_eq!(children(&items), [("a", "Subagent", SubagentStatus::Lost)]);
        assert_eq!(notify(&mut items, json!({"agent": "worker", "status": "completed", "runId": "r1"})), ["c"], "the call let it go on, and this says how it ended");
        assert_eq!(children(&items), [("a", "Subagent", SubagentStatus::Done)]);
    }

    #[test]
    fn a_run_only_its_end_tells_of_has_a_row_and_a_workflow_none_for_itself() {
        let mut items = Transcript::default();
        assert_eq!(notify(&mut items, json!({"agent": "worker", "status": "completed", "runId": "r"})), ["run-r"]);
        assert!(notify(&mut items, json!({"agent": "workflow", "status": "completed", "runId": "w", "workflowRunId": "w"})).is_empty());
        assert!(notify(&mut items, json!({"agent": "scout", "status": "completed", "runId": "s", "workflowRunId": "w"})).is_empty());
        let steps = json!([{"runId": "s", "workflowKey": "map", "agent": "scout", "status": "completed"}, {"runId": "t", "workflowKey": "fix", "agent": "worker", "status": "failed"}]);
        notify(&mut items, json!({"agent": "workflow", "status": "failed", "runId": "w", "workflowRunId": "w", "childRuns": steps}));
        assert_eq!(children(&items), [("0", "Subagent", SubagentStatus::Done), ("map", "map", SubagentStatus::Done), ("fix", "fix", SubagentStatus::Failed)]);
        assert!(notice(&mut items, &json!({"customType": "another", "details": {"runs": [{"runId": "x", "status": "completed"}]}})).is_empty());
    }

    #[test]
    fn a_workflow_that_failed_leaves_no_step_open_and_none_failed_that_never_ran() {
        let mut items = Transcript::default();
        let step = |id: &str, state: &str| json!({"id": id, "kind": "step", "label": id, "state": state, "agent": "worker"});
        let inner = json!({"id": "in", "kind": "workflow", "label": "in", "state": "running", "children": [step("a", "complete")]});
        let run = |state: &str| json!([{"id": "w", "kind": "workflow", "label": "w", "state": state, "children": [step("a", "running"), step("b", "queued"), inner, {"id": "g", "kind": "host-step", "state": "running"}]}]);
        list(&mut items, run("running"));
        list(&mut items, run("failed"));
        assert_eq!(children(&items), [("a", "a", SubagentStatus::Failed), ("b", "b", SubagentStatus::Stopped), ("in/a", "a", SubagentStatus::Done)]);
    }

    #[test]
    fn a_status_file_names_a_run_as_the_widget_does() {
        let mut items = Transcript::default();
        list(
            &mut items,
            json!([{"id": "w", "kind": "workflow", "state": "running", "children": [{"id": "map", "kind": "step", "label": "Map it", "state": "running", "agent": "scout"}, {"id": "step:1", "kind": "step", "state": "queued"}]}]),
        );
        let steps = json!([{"agent": "scout", "workflowKey": "map", "status": "complete", "tokens": {"input": 5, "output": 2}}, {"agent": "worker", "sessionName": "worker: Fix it", "status": "failed", "error": "rate limited\nretry"}]);
        let file = json!({"runId": "w", "mode": "workflow", "state": "failed", "endedAt": 90, "steps": steps});
        let look = Look { run: "w".into(), folder: PathBuf::new(), ended: true };
        assert_eq!(found(&mut items, &look, &Found::Status(Seen::filed(&file), Some(false)), false).as_deref(), Some("run-w"));
        assert_eq!(children(&items), [("map", "Map it", SubagentStatus::Done), ("1", "Fix it", SubagentStatus::Failed)]);
        let rows = &items.items[0].tool.as_ref().unwrap().subagents;
        assert_eq!((rows[0].tokens, rows[1].error.as_deref()), (Some(7), Some("rate limited")));
        assert!(!items.runs.to_watch(), "its end was read");
    }

    /// The pid decides while the file has no end. Without one, a run goes on for as long as the agent could still say more.
    #[test]
    fn a_run_without_an_end_is_lost_with_its_runner_and_a_later_word_still_counts() {
        let running = || Seen::filed(&json!({"mode": "single", "state": "running", "steps": [{"agent": "worker", "status": "running"}]}));
        let look = Look { run: "r".into(), folder: PathBuf::new(), ended: false };
        let after = |status: Found, gone: bool| {
            let mut items = launched_run();
            found(&mut items, &look, &status, gone);
            let status = children(&items)[0].2;
            (items, status)
        };
        assert_eq!(after(Found::Status(running(), Some(true)), true).1, LIVE);
        assert_eq!(after(Found::Status(running(), None), false).1, LIVE);
        assert_eq!(after(Found::Status(running(), None), true).1, SubagentStatus::Lost);
        assert_eq!(after(Found::Nothing, false).1, LIVE);
        assert_eq!(after(Found::Nothing, true).1, SubagentStatus::Lost);
        let (mut items, lost) = after(Found::Status(running(), Some(false)), false);
        assert_eq!((lost, at_work(&items)), (SubagentStatus::Lost, false));
        notify(&mut items, json!({"agent": "worker", "status": "failed", "runId": "r"}));
        assert_eq!(children(&items)[0].2, SubagentStatus::Failed);
    }

    #[test]
    fn a_run_is_read_when_no_snapshot_lists_it_and_once_after_its_end() {
        let every = Duration::from_secs(3_600);
        let due = |items: &Transcript| items.runs.due(every).len();
        let look = |ended: bool| Look { run: "r".into(), folder: PathBuf::new(), ended };
        let mut items = launched_run();
        assert_eq!(due(&items), 1, "the first look has what the widget leaves out");
        found(&mut items, &look(false), &Found::Nothing, false);
        assert_eq!(due(&items), 0);
        items.runs.by_id.get_mut("r").unwrap().looked_at = Instant::now().checked_sub(every);
        assert_eq!(due(&items), 1, "no widget");
        let run = json!([single("running", "running")]);
        list_as(&mut items, json!({"kind": SNAPSHOT_KIND, "version": 1, "omitted": {"runs": 0, "children": 3}, "runs": run}));
        assert_eq!(due(&items), 1, "a widget that left agents out");
        list(&mut items, run);
        assert_eq!(due(&items), 0, "a widget that lists it all");
        notify(&mut items, json!({"agent": "worker", "status": "completed", "runId": "r"}));
        assert_eq!(due(&items), 1);
        found(&mut items, &look(true), &Found::Nothing, false);
        assert_eq!((due(&items), items.runs.to_watch()), (0, false));
    }

    fn later(items: &mut Transcript, lines: &[Value]) -> Vec<String> {
        let lines: Vec<String> = lines.iter().map(|line| format!("{REPORT_LINE}{line}")).collect();
        widget(items, &json!({"widgetKey": "ktrlr-subagents", "widgetLines": lines}))
    }

    #[test]
    fn an_extension_reports_its_subagents_after_their_call() {
        let mut items = Transcript::default();
        let started = |id: &str| json!({"ktrlr": {"version": 1, "subagents": [{"id": id, "title": id, "status": "running"}]}});
        for call_id in ["c1", "c2"] {
            call(&mut items, call_id, json!({}));
            end(&mut items, call_id, started(call_id));
        }
        assert_eq!(children(&items)[0].2, SubagentStatus::Lost, "no widget reports it");
        let line = |id: &str, status: &str| json!({"version": 1, "call": id, "subagents": [{"id": id, "status": status}]});
        assert_eq!(later(&mut items, &[line("c1", "running"), line("c2", "running"), line("nobody", "running")]), ["c1", "c2"]);
        assert_eq!(children(&items), [("c1", "c1", LIVE), ("c2", "c2", LIVE)], "a call nobody knows adds nothing");
        assert!(at_work(&items));
        assert!(later(&mut items, &[json!({"version": 2, "call": "c1", "subagents": []})]).is_empty(), "a later version says nothing");
        assert_eq!(later(&mut items, &[line("c2", "done")]), ["c1", "c2"]);
        assert_eq!(children(&items), [("c1", "c1", SubagentStatus::Lost), ("c2", "c2", SubagentStatus::Done)]);
        later(&mut items, &[line("c1", "running")]);
        assert!(agent_gone(&mut items));
        assert_eq!(children(&items)[0].2, SubagentStatus::Lost, "it ended with pi");
    }

    #[test]
    fn what_a_replay_could_not_build_again_is_kept() {
        let mut items = launched_run();
        list(&mut items, json!([single("complete", "complete"), {"id": "own", "kind": "subagent", "label": "scout", "state": "complete"}]));
        let kept = kept(&items);
        let mut read = launched_run();
        look_up(&mut read);
        assert_eq!(children(&read)[0].2, SubagentStatus::Lost, "its file is gone");
        restore(&mut read, kept);
        assert_eq!(children(&read), children(&items));
        assert!(list(&mut read, json!([{"id": "own", "kind": "subagent", "label": "scout", "state": "running"}])).is_empty(), "and it knows them for ended");
        assert!(!at_work(&read) && !read.runs.to_watch());
    }

    #[test]
    fn an_extension_cannot_fill_the_conversation_with_runs() {
        let mut items = Transcript::default();
        let runs: Vec<Value> = (0..MAX_RUNS + 5).map(|n| json!({"id": n.to_string(), "kind": "subagent", "state": "running"})).collect();
        list(&mut items, json!(runs));
        list(&mut items, json!([{"id": "x".repeat(MAX_ID + 1), "kind": "subagent", "state": "running"}]));
        assert_eq!(items.items.len(), MAX_RUNS);
    }
}
