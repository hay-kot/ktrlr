//! The subagents that go on after the call that started them: the background runs of pi-subagents 0.90.0, and those any other
//! extension goes on reporting in ktrlr's own widget.
//!
//! A run says how it does in three places. The package's widget lists every run once a second while pi runs. A message says how it
//! ended, live and in pi's session file. The run's own `status.json` has it too when the widget is turned off, and once pi is gone.
//! All three land on the call that started the run.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use ktrlr_ops::agent::conversation::{Item, ItemKind, Subagent, SubagentStatus, ToolCall, ToolStatus};
use serde_json::{Value, json};

use super::transcript::Source;
use super::{
    CONTRACT_VERSION, Children, MAX_CHILDREN, MAX_ID, MAX_TITLE, Report, UNTITLED, first_line, last_step, merge, model_of, one_line, rows, session_title, starts_foreground_children, status_of, text,
    was_stopped,
};
use crate::conversation::{Transcript, adapter, record_time};
use crate::platform;

const SNAPSHOT_WIDGET: &str = "subagent-async";
const SNAPSHOT_LINE: &str = "PI_SUBAGENT_ASYNC_JSON:";
const SNAPSHOT_KIND: &str = "pi-subagents.async-status-snapshot";
const SNAPSHOT_VERSION: u64 = 1;
/// What `site/docs/guides/pi-extensions.md` tells extension authors to write after their call has ended.
const REPORT_WIDGET: &str = "ktrlr-subagents";
const REPORT_LINE: &str = "KTRLR_SUBAGENTS_JSON:";
const NOTICE: &str = "subagent-notify";
/// What the package calls a value in its message that is the path of a session. Others are ids.
const SESSION_FILE: &str = "Session file";
/// Why a workflow stopped, when the pi it ran in is gone.
const OWNER_EXITED: &str = "owner-exited";
/// The package's command that stops a run, or one agent of it.
pub(in crate::conversation) const STOP_COMMAND: &str = "subagents-stop";
pub(in crate::conversation) const NO_STOP: &str = "This extension has no way to stop one subagent.";
const PI_WAITS: &str = "pi waits for this subagent. Stop ends the turn and the subagent.";
const INSIDE_PI: &str = "This subagent runs inside pi and cannot be stopped on its own.";
const NESTED: &str = "Another subagent started this one. Stop that one instead.";
const BAD_ID: &str = "This subagent has an id that a stop command cannot name.";
const UNCLEAR: &str = "The run of this subagent has ended. Ktrlr is looking up how the subagent did.";
/// What the package saves of a slash command that started a run.
const SLASH_RESULT: &str = "subagent-slash-result";
/// The package keeps each run in a folder of its own under one with this name.
const RUNS_FOLDER: &str = "async-subagent-runs";
const MAX_STATUS_FILE: u64 = 8 * 1024 * 1024;
/// The system gives the start of a process in whole seconds, and its clock can be set back a little.
const CLOCK_SLACK: Duration = Duration::from_secs(5);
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
    /// The runs that are agents of a run in `by_id`. The package can list one by itself for a moment when its workflow stops, and
    /// again as ended some seconds later.
    agents: BTreeSet<String>,
    /// The calls of extensions that write ktrlr's own contract and named a command that stops one subagent.
    stop_commands: BTreeMap<String, String>,
    /// The messages about runs that can be agents of a workflow whose status file is still to say so.
    held: Vec<Held>,
    /// Where the transcripts are.
    sources: Sources,
    /// Something changed that decides which subagents can be stopped, or whose transcripts can be read.
    moved: bool,
}

/// What a message says of one run, until it is known whether the run is an agent of a workflow. A row made before that would have to go
/// again, and nothing takes an item back from the clients that have it.
#[derive(Clone)]
struct Held {
    said: Value,
    ended_at: Option<u64>,
    heard_at: Instant,
    /// The last item when the message came, which is where its row belongs.
    after: Option<String>,
}

/// Where the transcript of each subagent is, by call and subagent. A run that ends leaves it: that is when people open one.
pub(in crate::conversation) type Sources = BTreeMap<String, BTreeMap<String, Source>>;

#[derive(Clone)]
struct Run {
    /// The item of the call that started it, or the row the daemon made for it.
    item: String,
    /// The subagent it is of a call that waits for it. The call itself reports that one, so nothing here does.
    waited_for_as: Option<String>,
    /// The subagent it is of a call or a workflow that is over while this one goes on. Until then that one reports it.
    part: Option<String>,
    folder: Option<PathBuf>,
    standing: Standing,
    /// When a snapshot last listed it.
    heard_at: Option<Instant>,
    /// Only its status file can say something that is still open: the transcript of an agent at work, which can be unknown or that of an
    /// earlier try, or whether a run that has ended is an agent of it. A snapshot names neither.
    awaits_file: bool,
    /// When its status file was last read, and whether that was after its end.
    looked_at: Option<Instant>,
    end_read: bool,
    ended_at: Option<u64>,
    /// How many times pi took up again the workflow this run does the rest of. What was done by then is listed with the time of the resume.
    resumes: u32,
    /// The subagents that a resumed run has spoken for.
    names: BTreeSet<String>,
    /// It has one agent, which is the run itself.
    single: bool,
    /// It is the call that waits for it, not an agent of that call.
    is_the_call: bool,
    /// It goes on inside pi, where nothing stops it alone.
    inside_pi: bool,
    /// How the package's own stop names each subagent of it.
    handles: BTreeMap<String, Handle>,
}

#[derive(Clone)]
enum Handle {
    Word(String),
    /// Another agent of the run started it.
    Nested,
    InsidePi,
}

/// The slash command that stops subagents.
#[derive(Debug)]
pub(in crate::conversation) struct Stop {
    pub(in crate::conversation) command: String,
    pub(in crate::conversation) arguments: String,
    pub(in crate::conversation) children: Vec<String>,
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
    /// It has one agent, which is the run itself.
    single: bool,
    /// It can have agents at work that `steps` does not name.
    leaves_out: bool,
}

/// One agent of a run.
#[derive(Default)]
struct Step {
    id: String,
    /// Its id as the package wrote it, which is what the package's own stop takes.
    word: String,
    nested: bool,
    /// Its run, for an agent of a workflow. It is a process of its own, which can outlive the workflow.
    run: Option<String>,
    /// The file of its session.
    file: Option<PathBuf>,
    report: Report,
    started_at: Option<u64>,
    ended_at: Option<u64>,
    /// It goes on inside pi without the run that started it. Only its own message says how it ends.
    detached: bool,
}

/// The subagents of an item that one run speaks for.
struct Share {
    part: Option<String>,
    others: Vec<String>,
    /// Those that a later run of the same workflow speaks for. Only one that was done before is still this run's.
    taken: BTreeSet<String>,
    keeps_done: bool,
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
    items.runs.note_named(id, details);
    if details["ktrlr"]["version"] == CONTRACT_VERSION {
        items.runs.note_stop_command(id, &details["ktrlr"]);
    }
    if !starts_foreground_children(details) {
        return;
    }
    let waited = |child: &str| Run { waited_for_as: Some(child.to_owned()), standing: Standing::Ended, ..Run::of(id) };
    if let Some(run) = details["runId"].as_str() {
        items.runs.add(run, Run { is_the_call: true, ..waited("0") });
    }
    for row in rows(&details["workflowChildren"]["children"]) {
        let (Some(run), Some(child)) = (row["runId"].as_str(), row["childId"].as_str()) else { continue };
        items.runs.add(run, waited(child));
        if row["state"] == "detached"
            && let Some(run) = items.runs.by_id.get_mut(run)
        {
            run.inside_pi = true;
        }
    }
}

/// The call `id` ended with `details`: a run it started in the background goes on, and any other subagent of it that is still open ends
/// with it. Answers the ids of the other items that changed.
pub(in crate::conversation) fn call_ended(items: &mut Transcript, id: &str, details: &Value, aborted: bool) -> Vec<String> {
    if let Some(run) = launched(details) {
        start(items, id, run, details);
    } else {
        call_reports(items, id, details);
        let mut left = detached(details);
        left.retain(|(run, child)| items.runs.let_go(run, child));
        if let Some(tool) = items.get_mut(id).and_then(|item| item.tool.as_mut()) {
            super::end(tool, aborted, |child| left.iter().any(|(_, id)| *id == child));
        }
        if let Some(report) = items.runs.reported.get(id).cloned().flatten() {
            later_report(items, id, &report);
        }
    }
    adopt(items)
}

/// The runs a call waited for until a person or the agent itself detached them, each with the subagent it is of the call.
fn detached(details: &Value) -> Vec<(&str, &str)> {
    if !starts_foreground_children(details) || details["ktrlr"]["version"] == CONTRACT_VERSION {
        return Vec::new();
    }
    let result = &details["results"][0];
    let own = details["runId"].as_str().filter(|_| details["mode"] == "single" && result["detached"] == true && !was_stopped(result)).map(|run| (run, "0"));
    let children = rows(&details["workflowChildren"]["children"]).filter(|row| row["state"] == "detached").filter_map(|row| Some((row["runId"].as_str()?, row["childId"].as_str()?)));
    own.into_iter().chain(children).collect()
}

/// The run a call started in the background. ktrlr's own contract in the same details speaks for the call instead.
fn launched(details: &Value) -> Option<&str> {
    let starts = matches!(details["mode"].as_str(), Some("single" | "parallel" | "chain" | "workflow")) && details["ktrlr"]["version"] != CONTRACT_VERSION;
    text(&details["asyncId"]).filter(|_| starts)
}

fn start(items: &mut Transcript, id: &str, run: &str, details: &Value) {
    let folder = text(&details["asyncDir"]).map(PathBuf::from);
    if !items.runs.add(run, Run { folder, single: details["mode"] == "single", ..Run::of(id) }) {
        return;
    }
    if details["mode"] == "single" {
        items.runs.note_source(id, "0", Source { file: None, run: Some(run.to_owned()) });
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
    changed.extend(place_held(items, false));
    changed.extend(adopt(items));
    changed
}

/// Gives each run that no call started a row of its own. While a call runs, a run can still turn out to be that call's, and it can be an
/// agent of a workflow that has just ended: the package lists that one by itself, with nothing that names the workflow.
pub(in crate::conversation) fn adopt(items: &mut Transcript) -> Vec<String> {
    let call_runs = || items.items.iter().any(|item| item.tool.as_ref().is_some_and(|tool| matches!(tool.status, ToolStatus::Running | ToolStatus::Asking)));
    if items.runs.unclaimed.is_empty() || call_runs() || an_end_is_unclear(items) {
        return Vec::new();
    }
    let mut changed = Vec::new();
    for node in std::mem::take(&mut items.runs.unclaimed) {
        let (Some(id), seen) = (node["id"].as_str(), Seen::listed(&node)) else { continue };
        if let Some((item, part)) = outlived_part(items, &node, &seen) {
            let (folder, now) = (items.runs.folder_of(id), Some(Instant::now()));
            if items.runs.add(id, Run { folder, part: Some(part), heard_at: now, looked_at: now, ..Run::of(&item) }) {
                changed.extend(see(items, id, &seen));
            }
            continue;
        }
        if !seen.steps.is_empty() && !items.runs.agents.contains(id) && own_row(items, id) {
            items.runs.by_id.get_mut(id).expect("just added").heard_at = Some(Instant::now());
            see(items, id, &seen);
            changed.push(row_id(id));
        }
    }
    changed
}

/// Whether a run of several agents has ended and its status file, which names the runs they are, is still to be read. Without a file,
/// its message can still say which run an agent is that shows as open.
fn an_end_is_unclear(items: &Transcript) -> bool {
    let ended = items.runs.by_id.iter().filter(|(_, run)| run.standing == Standing::Ended && run.waited_for_as.is_none() && !run.end_read);
    ended.into_iter().any(|(id, run)| {
        let share = items.runs.share_of(id);
        !run.single && run.folder.is_some()
            || items.get(&run.item).and_then(|item| item.tool.as_ref()).is_some_and(|tool| tool.subagents.iter().any(|child| child.status.open() && share.holds(&child.id)))
    })
}

/// The item and the subagent of an ended workflow that a lone run is, when neither the workflow's status file nor its message said so.
/// The package lists it with the same agent and words as before, and it started while the workflow ran. A run that fits none is another one.
fn outlived_part(items: &Transcript, node: &Value, seen: &Seen) -> Option<(String, String)> {
    let ([step], Some(started)) = (seen.steps.as_slice(), node["startedAt"].as_u64()) else { return None };
    let title = step.report.title.as_ref()?;
    let ended = items.runs.by_id.iter().filter(|(_, run)| run.standing == Standing::Ended && run.waited_for_as.is_none() && run.ended_at.is_some_and(|end| started <= end));
    let fits = ended.flat_map(|(id, run)| {
        let share = items.runs.share_of(id);
        let subagents = items.get(&run.item).and_then(|item| item.tool.as_ref()).map_or(&[][..], |tool| &tool.subagents);
        let same = subagents.iter().filter(move |child| {
            let unsettled = child.status.open() || child.status == SubagentStatus::Lost;
            unsettled && share.holds(&child.id) && child.title == *title && child.kind == step.report.kind && child.started_at.is_some_and(|at| at <= started)
        });
        same.map(|child| (child.started_at, run.item.clone(), child.id.clone()))
    });
    fits.max_by_key(|(at, ..)| *at).map(|(_, item, part)| (item, part))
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
    put_row(items, &id);
    true
}

fn put_row(items: &mut Transcript, id: &str) {
    let tool = ToolCall { name: "subagent".to_owned(), input: json!({}), status: ToolStatus::Done, ..ToolCall::default() };
    items.entry(id, || Item { tool: Some(tool), ..adapter::item(id.to_owned(), ItemKind::Tool) });
}

/// Takes in the message pi-subagents sends when runs have ended, live or from the session file. Answers the items that changed.
pub(in crate::conversation) fn notice(items: &mut Transcript, message: &Value) -> Vec<String> {
    if message["customType"] != NOTICE {
        return Vec::new();
    }
    let ended_at = message["timestamp"].as_u64().or_else(|| record_time(message));
    let mut changed = Vec::new();
    for row in rows(&message["details"]["runs"]) {
        changed.extend(run_ended(items, row, ended_at, true));
    }
    changed.extend(place_held(items, false));
    changed
}

/// Takes in what a message says of the run in `row`. `can_wait`: a status file that is still to be read can name the run as an agent.
fn run_ended(items: &mut Transcript, row: &Value, ended_at: Option<u64>, can_wait: bool) -> Option<String> {
    let (id, status) = (row["runId"].as_str()?, row["status"].as_str().and_then(status_of)?);
    if status.open() || items.runs.by_id.get(id).is_some_and(|run| run.waited_for_as.is_some()) {
        return None;
    }
    let workflow = row["workflowRunId"] == id;
    let steps = if workflow {
        rows(&row["childRuns"]).filter_map(Step::noticed).collect()
    } else if has_several(items, id) {
        // The message of a chain or a parallel run says how the whole ended, not which agent did what.
        Vec::new()
    } else {
        let kind = text(&row["agent"]).filter(|agent| !agent.starts_with("chain:") && !agent.starts_with("parallel:")).map(|agent| one_line(agent, MAX_TITLE));
        let file = Source::named(&row["sessionValue"]).filter(|_| row["sessionLabel"] == SESSION_FILE);
        vec![Step { id: "0".to_owned(), file, report: Report { kind, status: Some(status), ..Report::default() }, ..Step::default() }]
    };
    if !items.runs.by_id.contains_key(id) {
        // An agent of a workflow speaks through the workflow. The message of one whose runner was killed does not name it.
        let is_step = row["workflowRunId"].is_string() && !workflow || items.runs.agents.contains(id);
        if is_step || steps.is_empty() {
            return None;
        }
        let heard_at = Instant::now();
        if can_wait && !workflow && items.runs.held.len() < MAX_RUNS && items.runs.ask_workflows(heard_at) {
            let after = items.items.last().map(|item| item.id.clone());
            items.runs.held.push(Held { said: row.clone(), ended_at, heard_at, after });
            return None;
        }
        if !own_row(items, id) {
            return None;
        }
    }
    let changed = see(items, id, &Seen { status: Some(status), paused: row["status"] == "paused", ended_at, steps, single: !workflow, leaves_out: false });
    // One that a person or the model resumed comes from a command or a call, and has its place there.
    if let Some(next) = row["resumeNotice"].as_str().and_then(|notice| notice.strip_prefix("Auto-resumed as ")) {
        items.runs.resume(id, next.trim_end_matches('.'));
    }
    changed
}

/// Takes in the messages that waited for the status files of workflows, once those are read, or all of them. Answers the items that changed.
fn place_held(items: &mut Transcript, all: bool) -> Vec<String> {
    let mut changed = Vec::new();
    // The oldest is first, and what it waits for the others wait for too.
    while items.runs.held.first().is_some_and(|held| all || items.runs.unread_workflows(held.heard_at).next().is_none()) {
        let Held { said, ended_at, after, .. } = items.runs.held.remove(0);
        let before = items.items.len();
        changed.extend(run_ended(items, &said, ended_at, false));
        if items.items.len() > before {
            // Not the time of the read that it waited for.
            let row = &mut items.items[before];
            (row.started_at, row.ended_at) = (ended_at, ended_at);
            let row = row.id.clone();
            items.move_after(before, after.as_deref());
            // Rows that belong at the same place keep the order of their messages.
            for held in items.runs.held.iter_mut().filter(|held| held.after == after) {
                held.after = Some(row.clone());
            }
        }
    }
    changed
}

/// Whether `run` speaks for more than one subagent.
fn has_several(items: &Transcript, run: &str) -> bool {
    let Some(tool) = items.runs.by_id.get(run).and_then(|run| items.get(&run.item)?.tool.as_ref()) else { return false };
    let share = items.runs.share_of(run);
    tool.subagents.iter().filter(|child| share.holds(&child.id)).count() > 1
}

/// Takes in, from the session file, the message of a slash command that started a run in the background. Live, the widget lists that run.
pub(in crate::conversation) fn slash_result(items: &mut Transcript, entry: &Value) {
    let details = &entry["details"]["result"]["details"];
    let Some(run) = launched(details).filter(|run| entry["customType"] == SLASH_RESULT && !items.runs.by_id.contains_key(*run)) else { return };
    let id = row_id(run);
    put_row(items, &id);
    start(items, &id, run, details);
}

/// Puts what `seen` says about `run` on its item. Answers the item when that changed it.
fn see(items: &mut Transcript, run: &str, seen: &Seen) -> Option<String> {
    let known = items.runs.by_id.get_mut(run)?;
    let room = MAX_RUNS.saturating_sub(items.runs.agents.len());
    items.runs.agents.extend(seen.steps.iter().filter_map(|step| step.run.clone()).filter(|agent| agent.len() <= MAX_ID).take(room));
    let open = seen.status.is_none_or(SubagentStatus::open);
    // The widget is up to a second behind the message that says how a run ended.
    if open && known.standing == Standing::Ended {
        return None;
    }
    items.runs.moved = true;
    known.single = seen.single;
    known.standing = match open {
        true => Standing::Live,
        false if seen.paused => Standing::Paused,
        false => Standing::Ended,
    };
    known.ended_at = seen.ended_at.or(known.ended_at);
    let (id, will_be_read) = (known.item.clone(), known.folder.is_some());
    if !open {
        items.runs.go_on_without(run, &seen.steps);
    }
    let share = items.runs.share_of(run);
    if open {
        items.runs.by_id.get_mut(run)?.handles.extend(seen.steps.iter().map(|step| (share.name(&step.id, seen.single), step.handle())));
    }
    let before = items.get(&id)?.tool.as_ref()?.subagents.clone();
    let mut awaits_transcript = false;
    for step in seen.steps.iter().filter(|step| !step.nested) {
        let name = share.name(&step.id, seen.single);
        // A resumed workflow lists again what was done before it, with the run that did it.
        if items.runs.source_of(&id, &name).is_none() || share.holds(&name) {
            let itself = seen.single.then(|| run.to_owned());
            items.runs.note_source(&id, &name, Source { file: step.file.clone(), run: step.run.clone().or(itself) });
        }
        // A resumed workflow can wait for the first try of an agent before it starts another, so the known transcript can be that of the first.
        let can_change = share.keeps_done || items.runs.source_of(&id, &name).is_none();
        awaits_transcript |= step.report.status == Some(SubagentStatus::Running) && can_change;
    }
    items.runs.by_id.get_mut(run)?.awaits_file |= awaits_transcript;
    let tool = items.get_mut(&id)?.tool.as_mut()?;
    seen.put(&mut tool.subagents, &share, seen.leaves_out && will_be_read);
    let changed = tool.subagents != before;
    if share.keeps_done {
        let held: BTreeSet<&str> = tool.subagents.iter().map(|child| child.id.as_str()).collect();
        let names: Vec<String> = seen.steps.iter().map(|step| share.name(&step.id, seen.single)).filter(|name| held.contains(name.as_str())).collect();
        items.runs.by_id.get_mut(run)?.names.extend(names);
    }
    changed.then_some(id)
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
        // An agent that outlives its workflow is not among the workflow's, but a run beside it.
        Seen { leaves_out: workflow, ..Seen::of(&node["state"], node, workflow, steps) }
    }

    /// A run as its own status file has it. Gates are not among its steps.
    fn filed(file: &Value) -> Seen {
        let mut steps: Vec<Step> = rows(&file["steps"]).enumerate().map(|(at, row)| Step::filed(row, at)).collect();
        // The next pi to start marks every open agent of a workflow whose pi is gone as failed, at the time of the workflow's own end.
        // Such an agent is a process of its own and can still be at work: its own file says how it does.
        if file["workflow"]["stopCause"] == OWNER_EXITED {
            for step in steps.iter_mut().filter(|step| step.run.is_some() && step.report.status == Some(SubagentStatus::Failed) && step.ended_at == file["endedAt"].as_u64()) {
                (step.report.status, step.report.error, step.ended_at) = (Some(SubagentStatus::Running), None, None);
            }
        }
        Seen::of(&file["state"], file, file["mode"] == "workflow", steps)
    }

    fn of(state: &Value, run: &Value, workflow: bool, mut steps: Vec<Step>) -> Seen {
        let status = state.as_str().and_then(status_of);
        let ended_at = run["endedAt"].as_u64().filter(|_| status.is_some_and(|status| !status.open()));
        // The step of a single run can still read as queued or running when the run has ended.
        let first = |step: &Step| step.id.parse::<usize>().map_or(true, |at| at == 0);
        let single = !workflow && steps.len() <= 1 && steps.first().is_none_or(first);
        if single {
            let mut only = steps.pop().unwrap_or_default();
            only.id = "0".to_owned();
            only.report.status = status;
            only.report.error = only.report.error.or_else(|| text(&run["error"]).and_then(first_line));
            only.started_at = run["startedAt"].as_u64().or(only.started_at);
            only.ended_at = ended_at;
            steps.push(only);
        }
        Seen { status, paused: state == "paused", ended_at, steps, single, leaves_out: false }
    }

    /// `some_left`: agents that `steps` does not name stay as they are when the run is over.
    fn put(&self, subagents: &mut Vec<Subagent>, share: &Share, some_left: bool) {
        let named: Vec<String> = self.steps.iter().map(|step| share.name(&step.id, self.single)).collect();
        let mut children = Children::of(subagents);
        for (step, id) in self.steps.iter().zip(&named) {
            let was_done = share.taken.contains(id) && step.report.status == Some(SubagentStatus::Done);
            let taken = !share.holds(id) && !was_done && children.at.contains_key(id);
            let Some(child) = children.child(id) else { continue };
            // The words of the call that started it say more than what the package calls its session, and that more than a key.
            let title = step.report.title.clone().filter(|_| child.title == UNTITLED || child.title == step.id);
            // Another run says how it did. This one can still know its name, and when it started. An agent that was at work when its
            // workflow stopped has worked since then, and the resumed workflow gives the time of the resume. An agent that outlived its
            // workflow has the start in its own file, unless it has none to read.
            if taken {
                merge(child, Report { title, ..Report::default() });
                let start = step.started_at.filter(|_| step.report.status.is_some_and(SubagentStatus::open));
                child.started_at = if share.taken.contains(id) { child.started_at.into_iter().chain(start).min() } else { child.started_at.or(start) };
                continue;
            }
            if share.keeps_done && child.status == SubagentStatus::Done {
                merge(child, Report { title, ..Report::default() });
                child.started_at = child.started_at.or(step.started_at);
                continue;
            }
            merge(child, Report { title, ..step.report.clone() });
            child.started_at = step.started_at.or(child.started_at);
            if !child.status.open() {
                // The end of the whole is the latest this one can have ended. For a message that is when pi heard of it, some seconds late.
                child.ended_at = step.ended_at.or(child.ended_at).or(self.ended_at);
            }
        }
        let Some(end) = self.status.filter(|status| !status.open()) else { return };
        // A paused workflow waits for the end of the agent that detached from it.
        let waits_for = |id: &String| self.paused && self.steps.iter().zip(&named).any(|(step, name)| step.detached && name == id);
        let is_over = |child: &Subagent| (child.status.open() || child.status == SubagentStatus::Lost) && share.holds(&child.id) && !waits_for(&child.id) && (!some_left || named.contains(&child.id));
        for child in subagents.iter_mut().filter(|child| is_over(child)) {
            let never_ran = child.status == SubagentStatus::Queued && end == SubagentStatus::Failed;
            merge(child, Report { status: Some(if never_ran { SubagentStatus::Stopped } else { end }), ..Report::default() });
            child.ended_at = self.ended_at.or(child.ended_at);
        }
    }
}

impl Step {
    fn handle(&self) -> Handle {
        match self {
            Step { detached: true, .. } => Handle::InsidePi,
            Step { nested: true, .. } => Handle::Nested,
            Step { word, .. } => Handle::Word(word.clone()),
        }
    }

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
        let word = id.to_owned();
        // Named as the status file names it: by its place, when it has no key.
        let id = format!("{inside}{}", id.strip_prefix("step:").unwrap_or(id));
        let (started_at, ended_at) = (node["startedAt"].as_u64(), node["endedAt"].as_u64());
        Some(Step { id, word, nested: !inside.is_empty(), run: None, file: None, report, started_at, ended_at, detached: node["state"] == "detached" })
    }

    fn filed(row: &Value, at: usize) -> Step {
        let (agent, key) = (text(&row["agent"]), text(&row["workflowKey"]));
        let label = text(&row["label"]).filter(|label| Some(*label) != agent);
        let labelled = |label: &str| one_line(label, MAX_TITLE);
        let tokens = &row["tokens"];
        let used = tokens["input"].as_u64().zip(tokens["output"].as_u64()).map(|(input, output)| input.saturating_add(output));
        let report = Report {
            // A label that only repeats the key says less than the session's name, which starts with the task.
            title: label.filter(|label| Some(*label) != key).map(labelled).or_else(|| session_title(row, agent)).or_else(|| label.map(labelled)),
            kind: agent.map(|agent| one_line(agent, MAX_TITLE)),
            status: row["status"].as_str().and_then(status_of),
            last: last_step(row),
            error: text(&row["error"]).and_then(first_line),
            tokens: used.filter(|tokens| *tokens > 0),
            model: model_of(row),
        };
        let run = text(&row["runId"]);
        let (id, word) = key.or(run).map_or_else(|| (at.to_string(), format!("step:{at}")), |id| (id.to_owned(), id.to_owned()));
        Step {
            id,
            word,
            nested: false,
            run: run.map(str::to_owned),
            file: Source::named(&row["sessionFile"]),
            report,
            started_at: row["startedAt"].as_u64(),
            ended_at: row["endedAt"].as_u64(),
            detached: row["status"] == "detached",
        }
    }

    fn noticed(row: &Value) -> Option<Step> {
        let run = text(&row["runId"]);
        let id = text(&row["workflowKey"]).or(run)?;
        let status = row["status"].as_str().and_then(status_of);
        let report = Report {
            title: Some(one_line(id, MAX_TITLE)),
            // The package gives one that still runs the name "workflow".
            kind: text(&row["agent"]).filter(|_| status.is_some_and(|status| !status.open())).map(|agent| one_line(agent, MAX_TITLE)),
            status,
            ..Report::default()
        };
        Some(Step { id: id.to_owned(), run: run.map(str::to_owned), report, detached: row["status"] == "detached", ..Step::default() })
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
        items.runs.note_stop_command(&call, &report);
        items.runs.note_named(&call, &json!({ "ktrlr": &report }));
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
    let live: Vec<String> = items.runs.by_id.iter().filter(|(_, run)| matches!(run.standing, Standing::Live | Standing::Paused)).map(|(id, _)| id.clone()).collect();
    for id in live {
        let run = items.runs.by_id.get_mut(&id).expect("listed above");
        (run.heard_at, run.looked_at) = (None, None);
        // A detached subagent runs inside pi and has no folder. A paused workflow has one, but what it waits for runs there too.
        if run.folder.is_none() || run.standing == Standing::Paused {
            changed |= lose(items, &id).is_some();
        }
    }
    changed
}

/// Ends the subagents `run` speaks for, when nothing says how they did. Answers the item when one was open.
fn lose(items: &mut Transcript, run: &str) -> Option<String> {
    let known = items.runs.by_id.get_mut(run)?;
    if known.standing == Standing::Live {
        known.standing = Standing::Lost;
    }
    let (id, share) = (known.item.clone(), items.runs.share_of(run));
    let tool = items.get_mut(&id)?.tool.as_mut()?;
    let mut lost = false;
    for child in tool.subagents.iter_mut().filter(|child| child.status.open() && share.holds(&child.id)) {
        (child.status, lost) = (SubagentStatus::Lost, true);
    }
    lost.then_some(id)
}

impl Share {
    /// What the item calls the agent `id` of the run.
    fn name(&self, id: &str, single: bool) -> String {
        match &self.part {
            None => id.to_owned(),
            Some(part) if single => part.clone(),
            Some(part) => format!("{part}/{id}"),
        }
    }

    fn holds(&self, child: &str) -> bool {
        let is_of = |part: &String| child.strip_prefix(part.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        self.part.as_ref().is_none_or(is_of) && !self.others.iter().chain(&self.taken).any(is_of)
    }
}

/// Whether a subagent is at work that no call waits for. The records that say how it does would be lost on a replay from here on.
pub(in crate::conversation) fn at_work(items: &Transcript) -> bool {
    let open = |call: &String| items.get(call).and_then(|item| item.tool.as_ref()).is_some_and(|tool| tool.subagents.iter().any(|child| child.status.open()));
    items.runs.by_id.values().any(|run| run.standing == Standing::Live || open(&run.item)) || items.runs.reported.keys().any(open) || !items.runs.held.is_empty()
}

impl Run {
    fn of(item: &str) -> Run {
        Run {
            item: item.to_owned(),
            waited_for_as: None,
            part: None,
            folder: None,
            standing: Standing::Live,
            heard_at: None,
            awaits_file: false,
            looked_at: None,
            end_read: false,
            ended_at: None,
            resumes: 0,
            names: BTreeSet::new(),
            single: false,
            is_the_call: false,
            inside_pi: false,
            handles: BTreeMap::new(),
        }
    }

    fn is_due(&self, every: Duration) -> bool {
        let lately = |at: Option<Instant>| at.is_some_and(|at| at.elapsed() < every);
        match self.standing {
            // The first look finds what the widget does not say, such as its title.
            Standing::Live => !lately(self.looked_at) && (self.looked_at.is_none() || self.awaits_file || !lately(self.heard_at)),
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
            self.moved = true;
        }
        room
    }

    /// The call that waited for `id` goes on without it, so it is followed as `child` of that call. False when it is not known.
    /// pi gives the result of a call twice, as the end of the tool and as a message, so the second time it is let go already.
    fn let_go(&mut self, id: &str, child: &str) -> bool {
        let Some(run) = self.by_id.get_mut(id) else { return false };
        if run.waited_for_as.as_deref() == Some(child) {
            (run.waited_for_as, run.part, run.standing, run.inside_pi) = (None, Some(child.to_owned()), Standing::Live, true);
            self.moved = true;
        }
        run.waited_for_as.is_none() && run.part.as_deref() == Some(child)
    }

    /// The run `id` is over. An agent of it that is still at work is followed as the run it is, unless a resumed run speaks for it.
    fn go_on_without(&mut self, id: &str, steps: &[Step]) {
        let Some(over) = self.by_id.get(id).cloned() else { return };
        let taken = self.taken_from(&over);
        for step in steps.iter().filter(|step| step.report.status.is_some_and(SubagentStatus::open)) {
            let Some(run) = &step.run else { continue };
            let part = over.part.as_ref().map_or_else(|| step.id.clone(), |part| format!("{part}/{}", step.id));
            if taken.contains(&part) {
                continue;
            }
            let folder = if step.detached { None } else { self.folder_of(run) };
            self.add(run, Run { folder, part: Some(part), inside_pi: step.detached, ..Run::of(&over.item) });
        }
    }

    /// A new pi goes on with the workflow `id`, which ended with the old one, as the run `next`. No call started that one.
    fn resume(&mut self, id: &str, next: &str) {
        let Some(over) = self.by_id.get(id).cloned() else { return };
        let folder = self.folder_of(next);
        self.add(next, Run { folder, part: over.part, resumes: over.resumes + 1, ..Run::of(&over.item) });
    }

    /// The runs of several agents whose status file can still name a run that was heard of `at` that time.
    fn unread_workflows(&self, at: Instant) -> impl Iterator<Item = &String> {
        let unread = move |run: &Run| match run.standing {
            Standing::Live => run.looked_at.is_none_or(|looked| looked < at),
            Standing::Ended => !run.end_read,
            Standing::Paused | Standing::Lost => false,
        };
        self.by_id.iter().filter(move |(_, run)| !run.single && run.folder.is_some() && run.waited_for_as.is_none() && unread(run)).map(|(id, _)| id)
    }

    /// Has the files of `unread_workflows` read soon. False when there is none to wait for.
    fn ask_workflows(&mut self, at: Instant) -> bool {
        let unread: Vec<String> = self.unread_workflows(at).cloned().collect();
        for id in &unread {
            self.by_id.get_mut(id).expect("listed above").awaits_file = true;
        }
        !unread.is_empty()
    }

    fn share_of(&self, id: &str) -> Share {
        let Some(run) = self.by_id.get(id) else { return Share { part: None, others: Vec::new(), taken: BTreeSet::new(), keeps_done: false } };
        // A resumed workflow can run an agent that failed once more.
        let speaks = |other: &&Run| other.item == run.item && other.part != run.part && (run.resumes == 0 || other.standing == Standing::Live);
        let others = self.by_id.values().filter(speaks);
        Share { part: run.part.clone(), others: others.filter_map(|other| other.part.clone()).collect(), taken: self.taken_from(run), keeps_done: run.resumes > 0 }
    }

    /// The subagents of `run` that a later run of the same workflow has spoken for.
    fn taken_from(&self, run: &Run) -> BTreeSet<String> {
        let later = self.by_id.values().filter(|other| other.item == run.item && other.part == run.part && other.resumes > run.resumes);
        later.flat_map(|other| other.names.iter().cloned()).collect()
    }

    /// Where the package keeps `run`, for one whose call did not say: beside the others, else in its usual place.
    fn folder_of(&self, run: &str) -> Option<PathBuf> {
        if !run.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-') {
            return None;
        }
        let beside = self.by_id.values().find_map(|other| Some(other.folder.as_ref()?.parent()?.to_owned()));
        let usual = || Some(std::env::temp_dir().join(format!("pi-subagents-uid-{}", platform::user_id()?)).join(RUNS_FOLDER));
        Some(beside.or_else(usual)?.join(run))
    }

    pub(in crate::conversation) fn source_of(&self, call: &str, child: &str) -> Option<&Source> {
        self.sources.get(call)?.get(child)
    }

    /// Adds to what is known of the transcript of `child`. A subagent that ran again has a new one, and the file of the old one is not its own.
    fn note_source(&mut self, call: &str, child: &str, source: Source) {
        let known = self.source_of(call, child).cloned();
        let room = child.len() <= MAX_ID && (known.is_some() || self.sources.get(call).is_none_or(|children| children.len() < MAX_CHILDREN));
        if source == Source::default() || !room {
            return;
        }
        let new = match &known {
            Some(known) if source.run.is_none() || known.run.is_none() || source.run == known.run => {
                Source { file: source.file.or_else(|| known.file.clone()), run: source.run.or_else(|| known.run.clone()) }
            }
            _ => source,
        };
        if known.as_ref() != Some(&new) {
            self.sources.entry(call.to_owned()).or_default().insert(child.to_owned(), new);
            self.moved = true;
        }
    }

    /// Notes the transcripts that the details of `call` name: those of the subagents it waits for, or any in ktrlr's own contract.
    fn note_named(&mut self, call: &str, details: &Value) {
        if details["ktrlr"]["version"] == CONTRACT_VERSION {
            for row in rows(&details["ktrlr"]["subagents"]) {
                if let Some(child) = row["id"].as_str() {
                    self.note_source(call, child, Source::of(&row["session_file"], None));
                }
            }
        } else if starts_foreground_children(details) && details["mode"] == "workflow" {
            for row in rows(&details["workflowChildren"]["children"]) {
                if let Some(child) = row["childId"].as_str() {
                    self.note_source(call, child, Source::of(&row["sessionFile"], row["runId"].as_str()));
                }
            }
        } else if starts_foreground_children(details) {
            if details["mode"] == "single" {
                self.note_source(call, "0", Source::of(&Value::Null, details["runId"].as_str()));
            }
            for (at, row) in rows(&details["results"]).enumerate() {
                let child = row["index"].as_u64().unwrap_or(at as u64).to_string();
                self.note_source(call, &child, Source::of(&row["sessionFile"], None));
            }
        }
    }

    pub(in crate::conversation) fn sources(&self) -> &Sources {
        &self.sources
    }

    /// The calls whose subagents can have become stoppable, or the other way round, or got a transcript, since the last time this was asked.
    pub(in crate::conversation) fn take_moved(&mut self) -> BTreeSet<String> {
        if !std::mem::take(&mut self.moved) {
            return BTreeSet::new();
        }
        self.by_id.values().map(|run| run.item.clone()).chain(self.stop_commands.keys().chain(self.sources.keys()).cloned()).collect()
    }

    /// Keeps the command that a report in ktrlr's own contract names. A later report that leaves it out changes nothing.
    fn note_stop_command(&mut self, call: &str, contract: &Value) {
        let Some(command) = text(&contract["stop_command"]).filter(|command| is_word(command)) else { return };
        if self.stop_commands.get(call).is_none_or(|known| known != command) {
            self.stop_commands.insert(call.to_owned(), command.to_owned());
            self.moved = true;
        }
    }

    /// The run in the background that speaks for the subagent `child` of `call` now.
    fn speaker(&self, call: &str, child: &str) -> Option<(&String, &Run)> {
        let speaks = |(id, run): &(&String, &Run)| run.item == call && matches!(run.standing, Standing::Live | Standing::Paused) && self.share_of(id).holds(child);
        self.by_id.iter().filter(speaks).max_by_key(|(_, run)| run.resumes)
    }

    /// Whether a status file has more to say.
    pub(in crate::conversation) fn to_watch(&self) -> bool {
        self.by_id.values().any(|run| run.folder.is_some() && (run.standing == Standing::Live || run.is_due(Duration::ZERO)))
    }

    /// The runs whose status file is to be read now: those no snapshot listed for `every` or whose file is waited for, and each one once
    /// after its end.
    pub(in crate::conversation) fn due(&self, every: Duration) -> Vec<Look> {
        self.looks(|run| run.is_due(every))
    }

    fn looks(&self, is_due: impl Fn(&Run) -> bool) -> Vec<Look> {
        let mut due: Vec<_> = self.by_id.iter().filter(|(_, run)| is_due(run)).collect();
        // A resumed run first: it names the agents that the run before it must leave alone.
        due.sort_by_key(|(_, run)| std::cmp::Reverse(run.resumes));
        due.into_iter().filter_map(|(id, run)| Some(Look { run: id.clone(), folder: run.folder.clone()?, ended: run.standing == Standing::Ended })).collect()
    }
}

/// Whether `word` is one argument of a slash command. An extension writes these, and a line break or a space would make it another command.
fn is_word(word: &str) -> bool {
    !word.is_empty() && word.len() <= MAX_ID && word.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
}

fn package_stop(arguments: String, children: Vec<String>) -> Stop {
    Stop { command: STOP_COMMAND.to_owned(), arguments, children }
}

/// What stops the subagent `child` of `call` and nothing else, or why nothing does.
pub(in crate::conversation) fn stop_of(items: &Transcript, call: &str, child: &str) -> Result<Stop, &'static str> {
    let runs = &items.runs;
    let children = vec![child.to_owned()];
    if let Some(command) = runs.stop_commands.get(call) {
        return if is_word(child) { Ok(Stop { command: command.clone(), arguments: child.to_owned(), children }) } else { Err(BAD_ID) };
    }
    if let Some((id, run)) = runs.speaker(call, child) {
        let itself = run.single || run.handles.is_empty() && run.part.as_deref() == Some(child);
        let arguments = match run.handles.get(child) {
            _ if run.inside_pi => return Err(INSIDE_PI),
            // Named as a step too, it would end as failed instead of stopped.
            _ if itself => id.clone(),
            Some(Handle::Word(word)) if is_word(word) => format!("{id} {word}"),
            Some(Handle::Word(_)) => return Err(BAD_ID),
            Some(Handle::Nested) => return Err(NESTED),
            Some(Handle::InsidePi) => return Err(INSIDE_PI),
            None => return Err(UNCLEAR),
        };
        return if is_word(id) { Ok(package_stop(arguments, children)) } else { Err(BAD_ID) };
    }
    let mine = || runs.by_id.iter().filter(|(_, run)| run.item == call);
    let waited = mine().find(|(_, run)| !run.is_the_call && run.waited_for_as.as_deref() == Some(child));
    match waited {
        Some((_, run)) if run.inside_pi => Err(INSIDE_PI),
        Some((id, _)) if is_word(id) => Ok(package_stop(id.clone(), children)),
        Some(_) => Err(BAD_ID),
        None if mine().any(|(_, run)| run.is_the_call && run.waited_for_as.is_some()) => Err(PI_WAITS),
        None if mine().next().is_some() => Err(UNCLEAR),
        None => Err(NO_STOP),
    }
}

/// What stops every open subagent of `call`: each background run as a whole, and any other subagent by itself. Fails with the reason
/// of the first one when none of them can be stopped.
pub(in crate::conversation) fn stops_of(items: &Transcript, call: &str) -> Result<Vec<Stop>, &'static str> {
    let subagents = items.get(call).and_then(|item| item.tool.as_ref()).map_or(&[][..], |tool| &tool.subagents);
    let mut stops: Vec<Stop> = Vec::new();
    let mut refused = None;
    for child in subagents.iter().filter(|child| child.status.open()) {
        let whole = items.runs.speaker(call, &child.id).filter(|(id, run)| !items.runs.stop_commands.contains_key(call) && !run.inside_pi && is_word(id));
        let stop = whole.map_or_else(|| stop_of(items, call, &child.id), |(id, _)| Ok(package_stop(id.clone(), vec![child.id.clone()])));
        match stop {
            Ok(stop) => match stops.iter_mut().find(|other| other.arguments == stop.arguments) {
                Some(other) => other.children.extend(stop.children),
                None => stops.push(stop),
            },
            Err(why) => refused = refused.or(Some(why)),
        }
    }
    if stops.is_empty() { Err(refused.unwrap_or(NO_STOP)) } else { Ok(stops) }
}

impl Look {
    /// Reads the status file. The path came from an extension, so only a run's own folder of the package counts, one that this user owns.
    pub(in crate::conversation) fn read(&self) -> Found {
        let Some((file, written)) = self.file() else { return Found::Nothing };
        let seen = Seen::filed(&file);
        match runner_lives(&file, written) {
            // The runner writes the end before it goes, which can be between the two looks.
            Some(false) if seen.status.is_none_or(SubagentStatus::open) => Found::Status(self.file().map_or(seen, |(file, _)| Seen::filed(&file)), Some(false)),
            alive => Found::Status(seen, alive),
        }
    }

    /// The status file and when it was last written.
    fn file(&self) -> Option<(Value, SystemTime)> {
        let folder = dunce::canonicalize(&self.folder).ok()?;
        if folder.parent()?.file_name()? != RUNS_FOLDER || !platform::is_own(&std::fs::metadata(&folder).ok()?) {
            return None;
        }
        let path = folder.join("status.json");
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > MAX_STATUS_FILE || !platform::is_own(&meta) {
            return None;
        }
        let file: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        (file["runId"] == self.run.as_str()).then_some((file, meta.modified().ok()?))
    }
}

/// Whether the process that a status file names still runs. None when the file names none, or one that this daemon cannot see. How old
/// the file is says nothing by itself: a quiet run writes nothing for long.
fn runner_lives(file: &Value, written: SystemTime) -> Option<bool> {
    let pid = file["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok()).filter(|pid| *pid > 0)?;
    let (theirs, ours) = (text(&file["pidNamespaceScope"]), platform::pid_namespace());
    if theirs.is_some() && theirs != ours.as_deref() {
        return None;
    }
    let before_a_reboot = theirs == ours.as_deref() && text(&file["bootId"]).zip(platform::boot_id()).is_some_and(|(then, now)| then != now);
    // The runner was there when the file was written, so a process that started later only has its id.
    let reused = || platform::started_at(pid).is_some_and(|started| started > written + CLOCK_SLACK);
    Some(!before_a_reboot && platform::alive(pid) && !reused())
}

/// Takes in what the status file of a run said. `agent_gone`: no process of the agent is left that could say more. Answers the items that changed.
pub(in crate::conversation) fn found(items: &mut Transcript, look: &Look, found: &Found, agent_gone: bool) -> Vec<String> {
    let Some(run) = items.runs.by_id.get_mut(&look.run) else { return Vec::new() };
    run.looked_at = Some(Instant::now());
    run.end_read = look.ended;
    // Only a look answers it: a widget can say that the agent has ended before any look named its transcript.
    run.awaits_file = false;
    let mut changed: Vec<String> = Vec::new();
    match found {
        Found::Status(seen, alive) => {
            let open = seen.status.is_none_or(SubagentStatus::open);
            let over = open && run.standing != Standing::Ended && alive.map_or(agent_gone, |alive| !alive);
            changed.extend(see(items, &look.run, seen));
            if over {
                items.runs.go_on_without(&look.run, &seen.steps);
                changed.extend(lose(items, &look.run));
            }
        }
        // Only its file tells of an agent that outlived its workflow, and of what a snapshot left out of an ended one.
        Found::Nothing if look.ended || run.part.is_some() || agent_gone && run.standing == Standing::Live => changed.extend(lose(items, &look.run)),
        Found::Nothing => {}
    }
    changed.extend(place_held(items, false));
    changed.extend(adopt(items));
    changed
}

/// Finds how the background runs of a conversation read back from its file did. That file has their start, and their end only when pi heard of it.
pub(in crate::conversation) fn look_up(items: &mut Transcript) {
    let folderless: Vec<String> = items.runs.by_id.iter().filter(|(_, run)| run.standing == Standing::Live && run.folder.is_none()).map(|(id, _)| id.clone()).collect();
    for run in folderless {
        lose(items, &run);
    }
    // A workflow's file can name agents that outlived it, and those have files too.
    let mut read = BTreeSet::new();
    loop {
        // A paused run has said how it stands, but only its file has when it started and when the agents did that it waits for.
        let looks = items.runs.looks(|run| run.is_due(Duration::ZERO) || run.standing == Standing::Paused && run.waited_for_as.is_none());
        let due: Vec<Look> = looks.into_iter().filter(|look| read.insert((look.run.clone(), look.ended))).collect();
        if due.is_empty() {
            if items.runs.held.is_empty() {
                break;
            }
            place_held(items, true);
        }
        for look in due {
            let status = look.read();
            found(items, &look, &status, true);
        }
    }
    // A slash command's message names no agent of its run, so without the run's file there is nothing to show.
    let empty = |item: &Item| item.id.starts_with("run-") && item.tool.as_ref().is_some_and(|tool| tool.subagents.is_empty());
    let gone: BTreeSet<String> = items.items.iter().filter(|item| empty(item)).map(|item| item.id.clone()).collect();
    items.runs.by_id.retain(|_, run| !gone.contains(&run.item));
    items.retain(|item| !gone.contains(&item.id));
    // No client has this list yet, so none has to take it again for a row that moved.
    items.restarted = false;
    items.nested.clear();
}

/// The rows a replay from here on could not build again: pi's session file does not have what a widget or a status file said.
pub(in crate::conversation) fn kept(items: &Transcript) -> Vec<Item> {
    let runs = items.runs.by_id.values().filter(|run| run.waited_for_as.is_none()).map(|run| &run.item);
    let ids: BTreeSet<&String> = runs.chain(items.runs.reported.keys()).collect();
    items.items.iter().filter(|item| ids.contains(&item.id)).cloned().collect()
}

/// Puts back what `kept` and `Runs::sources` gave, over what the session file has.
pub(in crate::conversation) fn restore(items: &mut Transcript, kept: Vec<Item>, sources: Sources) {
    for (call, children) in sources {
        for (child, source) in children {
            items.runs.note_source(&call, &child, source);
        }
    }
    for item in kept {
        if let Some(run) = item.id.strip_prefix("run-") {
            items.runs.add(run, Run::of(&item.id));
        }
        for run in items.runs.by_id.values_mut().filter(|run| run.item == item.id) {
            (run.standing, run.end_read) = (Standing::Ended, true);
        }
        if !items.runs.by_id.values().any(|run| run.item == item.id && run.waited_for_as.is_none()) {
            items.runs.reported.insert(item.id.clone(), None);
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

    /// The file and the run that are known for the transcript of a subagent.
    fn source<'a>(items: &'a Transcript, call: &str, child: &str) -> Option<(Option<&'a str>, Option<&'a str>)> {
        items.runs.source_of(call, child).map(|source| (source.file.as_ref().and_then(|file| file.to_str()), source.run.as_deref()))
    }

    #[test]
    fn a_background_run_is_known_by_its_id_and_later_by_the_file_its_status_and_its_end_name() {
        let mut items = launched_run();
        assert_eq!(source(&items, "c", "0"), Some((None, Some("r"))), "the call saves no more");
        let status = json!({"runId": "r", "mode": "single", "state": "running", "steps": [{"agent": "worker", "status": "running", "sessionFile": "/s/r.jsonl"}]});
        see(&mut items, "r", &Seen::filed(&status));
        list(&mut items, json!([single("running", "running")]));
        assert_eq!(source(&items, "c", "0"), Some((Some("/s/r.jsonl"), Some("r"))), "a widget that names none takes none away");

        let mut told = launched_run();
        notify(&mut told, json!({"runId": "r", "agent": "worker", "status": "completed", "sessionLabel": "Session file", "sessionValue": "/s/r.jsonl"}));
        assert_eq!(source(&told, "c", "0"), Some((Some("/s/r.jsonl"), Some("r"))));
        let mut elsewhere = launched_run();
        notify(&mut elsewhere, json!({"runId": "r", "agent": "worker", "status": "completed", "sessionLabel": "Session", "sessionValue": "an id"}));
        assert_eq!(source(&elsewhere, "c", "0"), Some((None, Some("r"))));
    }

    #[test]
    fn each_child_of_a_background_workflow_is_known_by_its_own_run_also_when_it_outlives_the_workflow() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
        list(
            &mut items,
            json!([{"id": "w", "kind": "workflow", "state": "running", "children": [{"id": "a", "kind": "step", "state": "running", "agent": "worker"}, {"id": "b", "kind": "step", "state": "running", "agent": "worker"}]}]),
        );
        assert_eq!(source(&items, "c", "a"), None, "the widget names no run");
        notify(
            &mut items,
            json!({"runId": "w", "workflowRunId": "w", "status": "failed", "childRuns": [{"runId": "ra", "workflowKey": "a", "status": "completed"}, {"runId": "rb", "workflowKey": "b", "status": "running"}]}),
        );
        assert_eq!((source(&items, "c", "a"), source(&items, "c", "b")), (Some((None, Some("ra"))), Some((None, Some("rb")))));
        notify(&mut items, json!({"runId": "rb", "agent": "worker", "status": "completed", "sessionLabel": "Session file", "sessionValue": "/s/rb.jsonl"}));
        assert_eq!(source(&items, "c", "b"), Some((Some("/s/rb.jsonl"), Some("rb"))));
        assert_eq!(source(&items, "c", "w"), None, "a workflow is no subagent");
    }

    #[test]
    fn the_children_a_call_waits_for_are_known_by_the_files_in_its_details() {
        let mut items = Transcript::default();
        call(&mut items, "one", json!({}));
        let lone = |results: Value| json!({"mode": "single", "runId": "r1", "progress": [{"index": 0, "agent": "worker", "status": "running"}], "results": results});
        call_reports(&mut items, "one", &lone(json!([])));
        assert_eq!(source(&items, "one", "0"), Some((None, Some("r1"))));
        end(&mut items, "one", lone(json!([{"index": 0, "agent": "worker", "exitCode": 0, "detached": true, "sessionFile": "/s/r1.jsonl"}])));
        assert_eq!(source(&items, "one", "0"), Some((Some("/s/r1.jsonl"), Some("r1"))));
        notify(&mut items, json!({"runId": "r1", "agent": "worker", "status": "completed"}));
        assert_eq!(source(&items, "one", "0"), Some((Some("/s/r1.jsonl"), Some("r1"))), "a detached one keeps its file");

        call(&mut items, "two", json!({}));
        let row = |key: &str, state: &str| json!({"childId": key, "state": state, "runId": format!("r{key}"), "sessionFile": format!("/s/{key}.jsonl")});
        end(&mut items, "two", json!({"mode": "workflow", "runId": "w", "results": [], "workflowChildren": {"children": [row("a", "completed"), row("b", "failed")]}}));
        assert_eq!((source(&items, "two", "a"), source(&items, "two", "b")), (Some((Some("/s/a.jsonl"), Some("ra"))), Some((Some("/s/b.jsonl"), Some("rb")))));
    }

    #[test]
    fn a_subagent_that_ran_again_has_the_transcript_of_its_new_run() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        let row = |run: &str, file: Value| json!({"mode": "workflow", "runId": "w", "results": [], "workflowChildren": {"children": [{"childId": "a", "state": "running", "runId": run, "sessionFile": file}]}});
        call_reports(&mut items, "c", &row("r1", json!("/s/r1.jsonl")));
        call_reports(&mut items, "c", &row("r2", Value::Null));
        assert_eq!(source(&items, "c", "a"), Some((None, Some("r2"))));
    }

    #[test]
    fn an_extension_names_the_transcript_in_its_details_or_in_its_widget() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        let report = |file: &str| json!({"version": 1, "call": "c", "subagents": [{"id": "a", "status": "running", "session_file": file}, {"id": "b", "status": "running"}]});
        end(&mut items, "c", json!({"ktrlr": report("/s/a.jsonl")}));
        assert_eq!((source(&items, "c", "a"), source(&items, "c", "b")), (Some((Some("/s/a.jsonl"), None)), None));
        widget(&mut items, &json!({"widgetKey": REPORT_WIDGET, "widgetLines": [format!("{REPORT_LINE}{}", report("/s/later.jsonl"))]}));
        assert_eq!(source(&items, "c", "a"), Some((Some("/s/later.jsonl"), None)));
    }

    #[test]
    fn a_transcript_is_still_known_after_a_compacted_replay() {
        let mut items = launched_run();
        notify(&mut items, json!({"runId": "r", "agent": "worker", "status": "completed", "sessionLabel": "Session file", "sessionValue": "/s/r.jsonl"}));
        list(&mut items, json!([{"id": "own", "kind": "subagent", "label": "scout", "state": "complete"}]));
        let (rows, sources) = (kept(&items), items.runs.sources().clone());
        let sources: Sources = serde_json::from_value(serde_json::to_value(sources).unwrap()).unwrap();
        let mut read = Transcript::default();
        restore(&mut read, rows, sources);
        assert_eq!((source(&read, "c", "0"), source(&read, "run-own", "0")), (Some((Some("/s/r.jsonl"), Some("r"))), Some((None, Some("own")))));
    }

    /// How each kind of subagent is stopped, as real stops of 0.90.0 showed.
    #[test]
    fn a_stop_names_the_run_that_speaks_for_the_subagent() {
        let stop = |items: &Transcript, child: &str| stop_of(items, "c", child).map(|stop| format!("{} {}", stop.command, stop.arguments));
        let to = |arguments: &str| Ok(format!("subagents-stop {arguments}"));

        let mut items = launched_run();
        assert_eq!(stop(&items, "0"), to("r"), "before anything else is known of it");
        list(&mut items, json!([single("running", "running")]));
        assert_eq!(stop(&items, "0"), to("r"), "named as step:0 it ends as failed");

        let started = |run: &str| {
            let mut items = Transcript::default();
            call(&mut items, "c", json!({}));
            end(&mut items, "c", json!({"mode": "workflow", "runId": run, "asyncId": run, "asyncDir": format!("/nowhere/async-subagent-runs/{run}"), "results": []}));
            items
        };
        let step = |id: &str, state: &str| json!({"id": id, "kind": "step", "label": id, "state": state, "agent": "worker"});
        let workflow = |id: &str, state: &str, children: Value| json!({"id": id, "kind": "workflow", "state": state, "children": children});
        let mut one = started("w");
        list(&mut one, json!([workflow("w", "running", json!([step("only", "running")]))]));
        assert_eq!(stop(&one, "only"), to("w only"), "the workflow can start more");

        let mut many = started("w");
        let inner = json!({"id": "in", "kind": "workflow", "state": "running", "children": [step("deep", "running")]});
        list(&mut many, json!([workflow("w", "running", json!([step("map", "running"), step("7", "running"), step("step:2", "queued"), step("a b", "running"), step("away", "detached"), inner]))]));
        assert_eq!([stop(&many, "map"), stop(&many, "7"), stop(&many, "2")], [to("w map"), to("w 7"), to("w step:2")], "a bare place is refused");
        assert_eq!([stop(&many, "a b"), stop(&many, "away"), stop(&many, "in/deep")], [Err(BAD_ID), Err(INSIDE_PI), Err(NESTED)]);
        assert_eq!(stop(&many, "nobody"), Err(UNCLEAR), "never a stop of the whole run");

        let mut resumed = started("w");
        list(&mut resumed, json!([workflow("w", "running", json!([step("map", "running")]))]));
        notify(&mut resumed, json!({"agent": "workflow", "status": "failed", "runId": "w", "workflowRunId": "w", "resumeNotice": "Auto-resumed as n."}));
        list(&mut resumed, json!([workflow("n", "running", json!([step("map", "running")]))]));
        assert_eq!(stop(&resumed, "map"), to("n map"));

        let mut outlived = started("w");
        list(&mut outlived, json!([workflow("w", "running", json!([step("slow", "running"), step("quick", "running")]))]));
        let left = json!([{"runId": "s", "workflowKey": "slow", "agent": "workflow", "status": "running"}, {"runId": "q", "workflowKey": "quick", "agent": "worker", "status": "completed"}]);
        notify(&mut outlived, json!({"agent": "workflow", "status": "completed", "runId": "w", "workflowRunId": "w", "childRuns": left}));
        assert_eq!(stop(&outlived, "slow"), to("s"), "the package refuses the id of a workflow that has ended");
    }

    #[test]
    fn a_subagent_a_call_waits_for_is_stopped_only_when_it_has_a_run_of_its_own() {
        let stop = |items: &Transcript, child: &str| stop_of(items, "c", child).map(|stop| stop.arguments);
        let running = |details: Value| {
            let mut items = Transcript::default();
            call(&mut items, "c", json!({}));
            crate::conversation::pi::subagents::report(items.get_mut("c").unwrap().tool.as_mut().unwrap(), &details);
            call_reports(&mut items, "c", &details);
            items
        };
        let alone = running(json!({"mode": "single", "runId": "r", "progress": [{"index": 0, "agent": "worker", "status": "running"}], "results": []}));
        assert_eq!(stop(&alone, "0"), Err(PI_WAITS));
        let children = json!([{"childId": "a", "runId": "r1", "state": "running"}, {"childId": "b", "state": "pending"}, {"childId": "0", "runId": "r2", "state": "running"}, {"childId": "d", "runId": "r3", "state": "detached"}]);
        let several = running(json!({"mode": "workflow", "runId": "w", "results": [], "workflow": {"trace": []}, "workflowChildren": {"children": children}}));
        assert_eq!([stop(&several, "a"), stop(&several, "0")], [Ok("r1".to_owned()), Ok("r2".to_owned())]);
        assert_eq!([stop(&several, "b"), stop(&several, "d")], [Err(PI_WAITS), Err(INSIDE_PI)]);
        let whole: Vec<String> = stops_of(&several, "c").unwrap_or_default().into_iter().map(|stop| stop.arguments).collect();
        assert_eq!(whole, ["r1", "r2"], "pi's command does not take the id of a workflow it waits for");
        assert_eq!(stops_of(&alone, "c").err(), Some(PI_WAITS));
        let example = json!({"mode": "single", "isError": false, "results": [{"agent": "scout", "agentSource": "user", "task": "Look", "status": "running"}]});
        assert_eq!(stop(&running(example), "0"), Err(NO_STOP));
    }

    #[test]
    fn a_stop_of_a_call_names_each_run_once() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
        let step = |id: &str, state: &str| json!({"id": id, "kind": "step", "label": id, "state": state, "agent": "worker"});
        list(&mut items, json!([{"id": "w", "kind": "workflow", "state": "running", "children": [step("a", "running"), step("b", "queued"), step("done", "complete")]}]));
        let stops = stops_of(&items, "c").unwrap_or_default();
        assert_eq!(stops.iter().map(|stop| (stop.arguments.as_str(), stop.children.clone())).collect::<Vec<_>>(), [("w", vec!["a".to_owned(), "b".to_owned()])]);
    }

    #[test]
    fn an_extension_names_its_own_stop_in_the_call_or_in_the_widget() {
        let stop = |items: &Transcript, call: &str, child: &str| stop_of(items, call, child).map(|stop| format!("{} {}", stop.command, stop.arguments));
        let mut items = Transcript::default();
        for id in ["c1", "c2"] {
            call(&mut items, id, json!({}));
        }
        let children = json!([{"id": "a", "status": "running"}, {"id": "b c", "status": "running"}]);
        call_reports(&mut items, "c1", &json!({"ktrlr": {"version": 1, "stop_command": "my-stop", "subagents": children}}));
        assert_eq!([stop(&items, "c1", "a"), stop(&items, "c1", "b c")], [Ok("my-stop a".to_owned()), Err(BAD_ID)]);
        end(&mut items, "c2", json!({"ktrlr": {"version": 1, "subagents": children}}));
        for command in [json!("/my-stop"), json!("my stop"), json!("a\nb"), json!(7), Value::Null] {
            later(&mut items, &[json!({"version": 1, "call": "c2", "stop_command": command, "subagents": children})]);
            assert_eq!(stop(&items, "c2", "a"), Err(NO_STOP), "{command}");
        }
        later(&mut items, &[json!({"version": 1, "call": "c2", "stop_command": "my-stop", "subagents": children})]);
        later(&mut items, &[json!({"version": 1, "call": "c2", "subagents": children})]);
        assert_eq!(stop(&items, "c2", "a"), Ok("my-stop a".to_owned()), "a line that leaves it out changes nothing");
    }

    #[test]
    fn a_workflow_that_failed_since_one_agent_was_stopped_leaves_that_one_stopped() {
        let mut items = Transcript::default();
        let step = |id: &str, state: &str| json!({"id": id, "kind": "step", "label": id, "state": state, "agent": "worker"});
        let run = |state: &str, one: &str, two: &str| json!([{"id": "w", "kind": "workflow", "state": state, "endedAt": 90, "children": [step("one", one), step("two", two)]}]);
        for said in [run("running", "running", "running"), run("running", "stopped", "running"), run("failed", "stopped", "complete")] {
            list(&mut items, said);
        }
        assert_eq!(children(&items), [("one", "one", SubagentStatus::Stopped), ("two", "two", SubagentStatus::Done)]);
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
        assert_eq!(children(&items), [("a", "Subagent", LIVE)]);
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

    /// The records of a real run of 0.90.0, trimmed: a workflow starts "slow" without waiting for it, then waits for "quick" and ends.
    /// From then on the widget lists "slow" by itself.
    #[test]
    fn a_subagent_that_outlives_its_workflow_stays_on_the_call_and_gets_no_row() {
        let step = |id: &str, state: &str| json!({"id": id, "kind": "step", "label": format!("The {id} one"), "state": state, "agent": "delegate", "startedAt": 10});
        let run = |state: &str, steps: Value| json!({"id": "w", "kind": "workflow", "label": "delegate", "state": state, "startedAt": 5, "endedAt": 50, "children": steps});
        let alone = |state: &str| json!({"id": "s", "kind": "subagent", "label": "delegate", "state": state, "startedAt": 12, "endedAt": 90, "children": [{"id": "step:0", "kind": "step", "label": "The slow one", "state": state, "agent": "delegate"}]});
        let started = || {
            let mut items = Transcript::default();
            call(&mut items, "c", json!({"workflow": "./wf.js"}));
            end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
            list(&mut items, json!([run("running", json!([step("slow", "running"), step("quick", "running")]))]));
            items
        };
        let is = |items: &Transcript, slow: SubagentStatus| {
            assert_eq!(children(items), [("slow", "The slow one", slow), ("quick", "The quick one", SubagentStatus::Done)]);
            assert_eq!(items.items.len(), 1, "no row of its own");
        };
        let over = |items: &mut Transcript| list(items, json!([alone("running"), run("complete", json!([step("quick", "complete")]))]));
        let steps = json!([{"agent": "delegate", "label": "The slow one", "workflowKey": "slow", "runId": "s", "status": "running"}, {"agent": "delegate", "label": "The quick one", "workflowKey": "quick", "runId": "q", "status": "completed"}]);
        let filed = Found::Status(Seen::filed(&json!({"runId": "w", "mode": "workflow", "state": "complete", "endedAt": 50, "steps": steps})), Some(true));
        let end_look = Look { run: "w".into(), folder: PathBuf::new(), ended: true };

        let mut items = started();
        over(&mut items);
        is(&items, LIVE);
        assert!(at_work(&items));
        found(&mut items, &end_look, &filed, false);
        over(&mut items);
        is(&items, LIVE);
        assert!(at_work(&items) && items.runs.to_watch());
        list(&mut items, json!([alone("complete")]));
        is(&items, SubagentStatus::Done);
        assert_eq!(items.items[0].tool.as_ref().unwrap().subagents[0].ended_at, Some(90));

        let mut told = started();
        let row = json!({"agent": "workflow", "status": "completed", "runId": "w", "workflowRunId": "w", "childRuns": [{"runId": "s", "workflowKey": "slow", "agent": "workflow", "status": "running"}, {"runId": "q", "workflowKey": "quick", "agent": "delegate", "status": "completed"}]});
        notify(&mut told, row);
        is(&told, LIVE);
        assert_eq!(told.items[0].tool.as_ref().unwrap().subagents[0].kind.as_deref(), Some("delegate"));
        notify(&mut told, json!({"agent": "delegate", "status": "failed", "runId": "s"}));
        is(&told, SubagentStatus::Failed);

        let mut unread = started();
        over(&mut unread);
        found(&mut unread, &end_look, &Found::Nothing, false);
        is(&unread, LIVE);
        list(&mut unread, json!([alone("complete")]));
        is(&unread, SubagentStatus::Done);
    }

    /// The records of two real stops of 0.90.0, trimmed. For a moment the widget lists the agents of the stopped workflow as runs of their
    /// own that still run, beside a workflow without agents, and ten seconds later once more as stopped.
    #[test]
    fn the_agents_of_a_stopped_workflow_get_no_row_of_their_own() {
        let agents = [("task-1", "First one", "a", 301), ("task-2", "Second one", "b", 314)];
        let lone = |at: usize, state: &str, step: &str| {
            let (_, title, run, started) = agents[at];
            json!({"id": run, "kind": "subagent", "label": "delegate", "state": state, "startedAt": started, "children": [{"id": "step:0", "kind": "step", "label": title, "state": step, "agent": "delegate"}]})
        };
        let workflow = |state: &str, listed: usize| {
            let steps: Vec<Value> =
                agents[..listed].iter().map(|(key, title, _, started)| json!({"id": key, "kind": "step", "label": title, "state": state, "startedAt": started, "agent": "delegate"})).collect();
            json!({"id": "w", "kind": "workflow", "label": "delegate, delegate", "state": state, "startedAt": 251, "endedAt": (state == "stopped").then_some(2691), "children": steps})
        };
        let filed = |state: &str| {
            let steps: Vec<Value> =
                agents.iter().map(|(key, title, run, started)| json!({"workflowKey": key, "label": title, "runId": run, "status": state, "agent": "delegate", "startedAt": started})).collect();
            Found::Status(Seen::filed(&json!({"runId": "w", "mode": "workflow", "state": state, "endedAt": (state == "stopped").then_some(2691), "steps": steps})), Some(true))
        };
        let look = |ended: bool| Look { run: "w".into(), folder: PathBuf::new(), ended };
        let notice = json!({"agent": "workflow", "status": "stopped", "runId": "w", "workflowRunId": "w", "childRuns": agents.map(|(key, ..)| json!({"runId": "unavailable", "workflowKey": key, "agent": "workflow", "status": "stopped"}))});
        let idle = [
            json!([lone(1, "running", "queued"), lone(0, "running", "queued"), workflow("stopped", 0)]),
            notice.clone(),
            json!([lone(1, "running", "queued"), workflow("stopped", 1)]),
            json!([workflow("stopped", 2)]),
            json!([lone(0, "stopped", "stopped"), lone(1, "stopped", "stopped")]),
            json!([lone(1, "stopped", "stopped")]),
        ];
        let busy = [
            json!([lone(1, "running", "queued"), lone(0, "running", "queued"), workflow("stopped", 0)]),
            json!([workflow("stopped", 2)]),
            json!([lone(0, "stopped", "stopped"), lone(1, "stopped", "stopped")]),
            json!([lone(1, "stopped", "stopped")]),
            notice,
        ];
        for (name, said) in [("idle", &idle[..]), ("during a turn", &busy[..])] {
            for (looked_before, end_read_after) in [(true, 0), (true, 1), (true, 2), (false, 0), (false, 1), (false, 2)] {
                let mut items = Transcript::default();
                call(&mut items, "c", json!({"workflow": "parallel"}));
                end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
                list(&mut items, json!([workflow("running", 2)]));
                if looked_before {
                    found(&mut items, &look(false), &filed("running"), false);
                }
                for (at, record) in said.iter().enumerate() {
                    if record.is_array() {
                        list(&mut items, record.clone());
                    } else {
                        notify(&mut items, record.clone());
                    }
                    let rows: Vec<&str> = items.items.iter().map(|item| item.id.as_str()).collect();
                    assert_eq!(rows, ["c"], "{name}, record {at}, looked before: {looked_before}, end read after {end_read_after}");
                    if at == end_read_after {
                        found(&mut items, &look(true), &filed("stopped"), false);
                    }
                }
                assert_eq!(children(&items), [("task-1", "First one", SubagentStatus::Stopped), ("task-2", "Second one", SubagentStatus::Stopped)]);
                assert_eq!(items.items.len(), 1);
                assert!(!at_work(&items));
            }
        }
    }

    /// With no status file to read, only its agent, words and start tell whose a lone run is. One that differs in any of them is not a
    /// subagent the call shows, so on the call it would overwrite another's status, and with no row nobody would see it.
    #[test]
    fn a_lone_run_that_is_no_subagent_of_an_ended_workflow_gets_a_row() {
        let step = |id: &str, title: &str, agent: &str| json!({"id": id, "kind": "step", "label": title, "state": "running", "agent": agent, "startedAt": 10});
        for (title, agent, started) in [("Other words", "delegate", 12), ("The slow one", "scout", 12), ("The slow one", "delegate", 60)] {
            let mut items = Transcript::default();
            call(&mut items, "c", json!({}));
            end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
            let workflow = |state: &str, steps: Value| json!({"id": "w", "kind": "workflow", "state": state, "startedAt": 5, "endedAt": 50, "children": steps});
            list(&mut items, json!([workflow("running", json!([step("slow", "The slow one", "delegate")]))]));
            let lone = json!({"id": "s", "kind": "subagent", "label": agent, "state": "running", "startedAt": started, "children": [step("step:0", title, agent)]});
            list(&mut items, json!([lone, workflow("complete", json!([]))]));
            found(&mut items, &Look { run: "w".into(), folder: PathBuf::new(), ended: true }, &Found::Nothing, false);
            assert_eq!(children(&items), [("slow", "The slow one", SubagentStatus::Lost), ("0", title, LIVE)]);
            assert_eq!(items.items.len(), 2);
        }
    }

    /// A workflow runs in pi's own process, and its agents do not.
    #[test]
    fn the_subagents_of_a_workflow_go_on_when_pi_is_gone() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
        let steps = json!([{"agent": "scout", "workflowKey": "map", "runId": "m", "status": "running"}, {"agent": "worker", "workflowKey": "fix", "status": "pending"}]);
        let look = |run: &str| Look { run: run.into(), folder: PathBuf::new(), ended: false };
        let filed = Found::Status(Seen::filed(&json!({"runId": "w", "mode": "workflow", "state": "running", "steps": steps})), Some(false));
        assert!(agent_gone(&mut items) || at_work(&items));
        found(&mut items, &look("w"), &filed, true);
        let states = |items: &Transcript| children(items).iter().map(|(id, _, status)| format!("{id} {status:?}")).collect::<Vec<_>>();
        assert_eq!(states(&items), ["map Running", "fix Lost"]);
        let own = json!({"runId": "m", "mode": "single", "state": "complete", "endedAt": 9, "steps": [{"agent": "scout", "status": "complete"}]});
        found(&mut items, &look("m"), &Found::Status(Seen::filed(&own), Some(false)), true);
        assert_eq!(states(&items), ["map Done", "fix Lost"]);
    }

    #[test]
    fn a_message_does_not_move_an_end_that_the_widget_gave() {
        let run = |state: &str| json!({"id": "r", "kind": "subagent", "label": "scout", "state": state, "startedAt": 5, "endedAt": 50, "children": [{"id": "step:0", "kind": "step", "label": "Map it", "state": state, "agent": "scout"}]});
        let ended_at = |items: &Transcript| items.items[0].tool.as_ref().unwrap().subagents[0].ended_at;
        let done = json!({"agent": "scout", "status": "completed", "runId": "r"});

        let mut items = Transcript::default();
        list(&mut items, json!([run("running")]));
        list(&mut items, json!([run("complete")]));
        notify(&mut items, done.clone());
        assert_eq!(ended_at(&items), Some(50));

        let mut unheard = Transcript::default();
        list(&mut unheard, json!([run("running")]));
        notify(&mut unheard, done);
        assert_eq!(ended_at(&unheard), Some(70), "the only time there is");
        list(&mut unheard, json!([run("complete")]));
        assert_eq!(ended_at(&unheard), Some(50));
    }

    /// The records of a real run of 0.90.0, trimmed: pi was killed, and the next one goes on with its workflow under another id.
    #[test]
    fn a_workflow_that_a_new_pi_resumes_stays_on_its_call() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
        let look = |run: &str| Look { run: run.into(), folder: PathBuf::new(), ended: false };
        let filed = |file: Value| Found::Status(Seen::filed(&file), Some(false));
        let step =
            |key: &str, run: &str, status: &str, started: u64| json!({"agent": "worker", "label": format!("Do {key}"), "workflowKey": key, "runId": run, "status": status, "startedAt": started});
        let steps = json!([step("one", "r1", "running", 10), step("two", "r2", "running", 11), step("three", "r3", "running", 12)]);
        found(&mut items, &look("w"), &filed(json!({"runId": "w", "mode": "workflow", "state": "running", "steps": steps})), true);
        let alone = |run: &str, state: &str, end: u64| filed(json!({"runId": run, "mode": "single", "state": state, "endedAt": end, "steps": [{"agent": "worker", "status": state}]}));
        found(&mut items, &look("r1"), &alone("r1", "complete", 20), true);
        found(&mut items, &look("r3"), &alone("r3", "failed", 21), true);

        notify(&mut items, json!({"agent": "delegate", "status": "failed", "runId": "w", "workflowRunId": "w", "resumeNotice": "Auto-resumed as w2."}));
        let listed = |key: &str, state: &str| json!({"id": key, "kind": "step", "label": format!("Do {key}"), "state": state, "agent": "worker", "startedAt": 40, "endedAt": 41});
        let resumed = |state: &str, two: &str, three: &str| json!({"id": "w2", "kind": "workflow", "label": "workflow", "state": state, "startedAt": 40, "children": [listed("one", "complete"), listed("two", two), listed("three", three)]});
        list(&mut items, json!([resumed("running", "running", "running")]));
        let rows = |items: &Transcript| {
            items.items.iter().flat_map(|item| &item.tool.as_ref().unwrap().subagents).map(|child| (child.id.clone(), child.status, child.started_at, child.ended_at)).collect::<Vec<_>>()
        };
        assert_eq!(items.items.len(), 1, "no row of its own");
        let one = ("one".to_owned(), SubagentStatus::Done, Some(10), Some(20));
        assert_eq!(rows(&items), [one.clone(), ("two".to_owned(), LIVE, Some(11), None), ("three".to_owned(), LIVE, Some(40), None)], "one is done, two goes on, and three runs again");
        found(&mut items, &look("r2"), &alone("r2", "complete", 50), false);
        list(&mut items, json!([resumed("complete", "complete", "complete")]));
        assert_eq!(rows(&items), [one, ("two".to_owned(), SubagentStatus::Done, Some(11), Some(50)), ("three".to_owned(), SubagentStatus::Done, Some(40), Some(41))]);
        assert_eq!(items.items.len(), 1);
    }

    #[test]
    fn two_subagents_of_the_same_words_wait_for_the_file_to_tell_them_apart() {
        let step = |id: &str, started: u64| json!({"id": id, "kind": "step", "label": "Same", "state": "running", "agent": "worker", "startedAt": started});
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
        list(&mut items, json!([{"id": "w", "kind": "workflow", "state": "running", "children": [step("a", 10), step("b", 11)]}]));
        let lone = json!({"id": "r", "kind": "subagent", "label": "worker", "state": "running", "startedAt": 12, "children": [step("step:0", 12)]});
        list(&mut items, json!([lone, {"id": "w", "kind": "workflow", "state": "complete", "endedAt": 50, "children": []}]));
        let steps = json!([{"agent": "worker", "workflowKey": "a", "runId": "r", "status": "running"}, {"agent": "worker", "workflowKey": "b", "runId": "q", "status": "completed"}]);
        let file = json!({"runId": "w", "mode": "workflow", "state": "complete", "endedAt": 50, "steps": steps});
        found(&mut items, &Look { run: "w".into(), folder: PathBuf::new(), ended: true }, &Found::Status(Seen::filed(&file), Some(true)), false);
        list(&mut items, json!([lone]));
        assert_eq!(children(&items), [("a", "Same", LIVE), ("b", "Same", SubagentStatus::Done)]);
    }

    #[test]
    fn a_key_for_a_label_gives_way_to_what_the_subagent_was_asked() {
        let mut items = Transcript::default();
        list(&mut items, json!([{"id": "w", "kind": "workflow", "state": "running", "children": [{"id": "run", "kind": "step", "label": "run", "state": "running", "agent": "worker"}]}]));
        assert_eq!(children(&items)[0].1, "run");
        let file = json!({"runId": "w", "mode": "workflow", "state": "running", "steps": [{"agent": "worker", "label": "run", "workflowKey": "run", "sessionName": "worker: Find the limiter", "status": "running"}]});
        found(&mut items, &Look { run: "w".into(), folder: PathBuf::new(), ended: false }, &Found::Status(Seen::filed(&file), Some(true)), false);
        assert_eq!(children(&items)[0].1, "Find the limiter");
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
        assert_eq!(found(&mut items, &look, &Found::Status(Seen::filed(&file), Some(false)), false), ["run-w"]);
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

    #[cfg(unix)]
    #[test]
    fn a_process_id_from_before_a_reboot_or_of_a_later_process_is_not_the_runner() {
        let pid = std::process::id();
        let started = platform::started_at(pid).expect("the system tells when this test started");
        let here = json!({"pid": pid, "bootId": platform::boot_id().expect("the system names this boot"), "pidNamespaceScope": platform::pid_namespace()});
        let with = |key: &str, value: Value| {
            let mut file = here.clone();
            file[key] = value;
            file
        };
        assert_eq!(runner_lives(&here, started), Some(true), "however long ago it wrote");
        assert_eq!(runner_lives(&with("bootId", Value::Null), started), Some(true), "an older package names no boot");
        assert_eq!(runner_lives(&with("bootId", json!("another")), started), Some(false));
        assert_eq!(runner_lives(&here, started - Duration::from_secs(3_600)), Some(false), "it started after the file was written");
        assert_eq!(runner_lives(&with("pidNamespaceScope", json!("pid:[1]")), started), None, "a container's process");
        assert_eq!(runner_lives(&with("pid", Value::Null), started), None);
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
        restore(&mut read, kept, Sources::new());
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

    #[test]
    fn the_workflow_that_was_resumed_does_not_overwrite_the_run_that_went_on() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(RUNS_FOLDER);
        // The run that goes on sorts before the old one, so `look_up` reads it first. Real ids are random.
        let file = |run: &str, state: &str, step: &str| {
            std::fs::create_dir_all(root.join(run)).unwrap();
            let status = json!({"runId": run, "mode": "workflow", "state": state, "endedAt": 90,
                "steps": [{"agent": "worker", "workflowKey": "two", "runId": format!("{run}s"), "status": step}]});
            std::fs::write(root.join(run).join("status.json"), status.to_string()).unwrap();
        };
        file("w1", "failed", "failed");
        file("a2", "complete", "completed");

        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w1", "asyncId": "w1", "asyncDir": root.join("w1"), "results": []}));
        // What the session file has, then the status files: the order `load` uses.
        notify(&mut items, json!({"agent": "delegate", "status": "failed", "runId": "w1", "workflowRunId": "w1", "resumeNotice": "Auto-resumed as a2."}));
        let steps = json!([{"runId": "a2s", "workflowKey": "two", "agent": "worker", "status": "completed"}]);
        notify(&mut items, json!({"agent": "workflow", "status": "completed", "runId": "a2", "workflowRunId": "a2", "childRuns": steps}));
        assert_eq!(children(&items)[0].2, SubagentStatus::Done);
        look_up(&mut items);
        assert_eq!(children(&items)[0].2, SubagentStatus::Done);
    }

    #[test]
    fn the_message_of_a_chain_keeps_each_step_as_it_ended() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "chain", "runId": "r", "asyncId": "r", "asyncDir": "/nowhere/async-subagent-runs/r", "results": []}));
        let step = |n: u64, label: &str, state: &str, agent: &str| json!({"id": format!("step:{n}"), "kind": "step", "label": label, "state": state, "agent": agent});
        list(
            &mut items,
            json!([{"id": "r", "kind": "chain", "state": "failed", "startedAt": 5, "endedAt": 90, "children": [step(0, "First", "complete", "delegate"), step(1, "Second", "failed", "worker")]}]),
        );
        notify(&mut items, json!({"agent": "chain:delegate->worker", "status": "failed", "runId": "r"}));
        let kinds: Vec<_> = items.items[0].tool.as_ref().unwrap().subagents.iter().map(|child| child.kind.clone()).collect();
        assert_eq!(children(&items), [("0", "First", SubagentStatus::Done), ("1", "Second", SubagentStatus::Failed)], "kinds: {kinds:?}");
        assert_eq!(kinds, [Some("delegate".to_owned()), Some("worker".to_owned())]);
    }

    #[test]
    fn what_a_widget_reported_stays_after_a_second_restart() {
        // The call as pi's session file has it: the daemon reads this back after each restart.
        let history = || {
            let mut items = Transcript::default();
            call(&mut items, "c", json!({}));
            end(&mut items, "c", json!({"ktrlr": {"version": 1, "subagents": [{"id": "a", "status": "running"}]}}));
            items
        };
        let mut first = history();
        let done = json!({"version": 1, "call": "c", "subagents": [{"id": "a", "status": "done"}]});
        widget(&mut first, &json!({"widgetKey": "ktrlr-subagents", "widgetLines": [format!("{REPORT_LINE}{done}")]}));
        assert_eq!(children(&first), [("a", "Subagent", SubagentStatus::Done)]);

        let mut second = history();
        restore(&mut second, kept(&first), Sources::new()); // compaction, then the first restart
        assert_eq!(children(&second), [("a", "Subagent", SubagentStatus::Done)]);

        let mut third = history();
        restore(&mut third, kept(&second), Sources::new()); // the next compaction, then a second restart
        assert_eq!(children(&third), [("a", "Subagent", SubagentStatus::Done)]);
    }

    #[cfg(unix)]
    #[test]
    fn only_a_small_plain_status_file_of_a_real_run_folder_is_read() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let runs = root.path().join(RUNS_FOLDER);
        let elsewhere = root.path().join("elsewhere");
        let file = |run: &str| json!({"runId": run, "mode": "single", "state": "complete"}).to_string();
        let read = |run: &str| !matches!(Look { run: run.into(), folder: runs.join(run), ended: false }.read(), Found::Nothing);
        for dir in [runs.join("ok"), runs.join("big"), runs.join("link"), elsewhere.join("away")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(runs.join("ok/status.json"), file("ok")).unwrap();
        assert!(read("ok"), "control");
        std::fs::write(elsewhere.join("away/status.json"), file("away")).unwrap();
        symlink(elsewhere.join("away"), runs.join("away")).unwrap();
        assert!(!read("away"), "symlinked folder");
        let padded = json!({"runId": "big", "state": "complete", "pad": "x".repeat(MAX_STATUS_FILE as usize)});
        std::fs::write(runs.join("big/status.json"), padded.to_string()).unwrap();
        assert!(!read("big"), "too big");
        std::fs::write(elsewhere.join("status.json"), file("link")).unwrap();
        symlink(elsewhere.join("status.json"), runs.join("link/status.json")).unwrap();
        assert!(!read("link"), "symlinked file");
    }

    #[test]
    fn a_run_with_no_folder_ends_with_pi() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({"agent": "worker", "task": "x"}));
        end(&mut items, "c", json!({"mode": "single", "runId": "r", "asyncId": "r", "results": []}));
        assert_eq!(children(&items)[0].2, LIVE);
        agent_gone(&mut items);
        assert_eq!(children(&items)[0].2, SubagentStatus::Lost);
    }

    #[test]
    fn an_outlived_agent_with_no_readable_file_is_lost() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
        let steps = json!([{"agent": "worker", "workflowKey": "slow", "runId": "s", "status": "running"}]);
        let filed = Found::Status(Seen::filed(&json!({"runId": "w", "mode": "workflow", "state": "complete", "endedAt": 50, "steps": steps})), Some(true));
        found(&mut items, &Look { run: "w".into(), folder: PathBuf::new(), ended: true }, &filed, false);
        assert_eq!(children(&items)[0].2, LIVE);
        found(&mut items, &Look { run: "s".into(), folder: PathBuf::new(), ended: false }, &Found::Nothing, false);
        assert_eq!(children(&items)[0].2, SubagentStatus::Lost);
    }

    #[cfg(unix)]
    #[test]
    fn a_clock_set_back_a_little_does_not_lose_the_runner() {
        let pid = std::process::id();
        let started = platform::started_at(pid).unwrap();
        assert_eq!(runner_lives(&json!({"pid": pid}), started - Duration::from_secs(2)), Some(true));
    }

    /// The records of a real /subagents-detach of 0.90.0, trimmed. The widget does not list such a run.
    #[test]
    fn a_detached_subagent_stays_at_work_until_its_message_or_the_end_of_pi() {
        let detach = || {
            let mut items = Transcript::default();
            call(&mut items, "c", json!({"agent": "delegate", "async": false}));
            end(&mut items, "c", json!({"mode": "single", "runId": "r", "results": [{"index": 0, "agent": "delegate", "sessionName": "delegate: Say late", "exitCode": -2, "detached": true}]}));
            items
        };
        let mut items = detach();
        assert_eq!((children(&items), at_work(&items), items.runs.to_watch()), (vec![("0", "Say late", LIVE)], true, false));
        assert_eq!(stop_of(&items, "c", "0").err(), Some(INSIDE_PI));
        notify(&mut items, json!({"agent": "delegate", "status": "completed", "runId": "r"}));
        assert_eq!((children(&items), at_work(&items)), (vec![("0", "Say late", SubagentStatus::Done)], false));
        agent_gone(&mut items);
        assert_eq!(children(&items)[0].2, SubagentStatus::Done);

        let mut items = detach();
        assert!(agent_gone(&mut items));
        assert_eq!((children(&items)[0].2, at_work(&items)), (SubagentStatus::Lost, false), "it ran inside pi");
        let mut read = detach();
        look_up(&mut read);
        assert_eq!(children(&read)[0].2, SubagentStatus::Lost, "a session file with no end of it");
    }

    #[test]
    fn a_paused_workflow_keeps_the_agent_that_detached_from_it_at_work() {
        let pause = || {
            let mut items = Transcript::default();
            call(&mut items, "c", json!({}));
            end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
            let steps = json!([{"runId": "s", "workflowKey": "ask", "agent": "worker", "status": "detached"}, {"runId": "t", "workflowKey": "map", "agent": "scout", "status": "completed"}]);
            notify(&mut items, json!({"agent": "workflow", "status": "paused", "runId": "w", "workflowRunId": "w", "childRuns": steps}));
            items
        };
        let mut items = pause();
        assert_eq!(children(&items), [("ask", "ask", LIVE), ("map", "map", SubagentStatus::Done)]);
        notify(&mut items, json!({"agent": "worker", "status": "completed", "runId": "s"}));
        assert_eq!(children(&items), [("ask", "ask", SubagentStatus::Done), ("map", "map", SubagentStatus::Done)]);
        let mut items = pause();
        agent_gone(&mut items);
        assert_eq!((children(&items)[0].2, at_work(&items)), (SubagentStatus::Lost, false));
    }

    /// The files of a real run of 0.90.0, trimmed. A pi that starts marks the workflow of a pi that is gone as failed, with all its open
    /// agents. Those have a process of their own and can still be at work.
    #[test]
    fn the_agents_of_a_workflow_whose_pi_is_gone_are_as_their_own_files_say() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(RUNS_FOLDER);
        let file = |run: &str, status: Value| {
            std::fs::create_dir_all(root.join(run)).unwrap();
            std::fs::write(root.join(run).join("status.json"), status.to_string()).unwrap();
        };
        let step = |key: &str, run: &str, ended: u64| json!({"agent": "delegate", "workflowKey": key, "label": key, "runId": run, "status": "failed", "error": "The Pi process exited", "startedAt": 10, "endedAt": ended});
        let steps = json!([step("done", "d", 90), step("works", "l", 90), step("broke", "b", 40), step("inside", "i", 90)]);
        file("w", json!({"runId": "w", "mode": "workflow", "state": "failed", "startedAt": 5, "endedAt": 90, "pid": 1, "workflow": {"stopCause": "owner-exited"}, "steps": steps}));
        file("d", json!({"runId": "d", "mode": "single", "state": "complete", "startedAt": 11, "endedAt": 60, "steps": [{"agent": "delegate", "status": "complete"}]}));
        file("l", json!({"runId": "l", "mode": "single", "state": "running", "startedAt": 11, "pid": std::process::id(), "steps": [{"agent": "delegate", "status": "running"}]}));
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": root.join("w"), "results": []}));
        look_up(&mut items);
        let states = [("done", "done", SubagentStatus::Done), ("works", "works", LIVE), ("broke", "broke", SubagentStatus::Failed), ("inside", "inside", SubagentStatus::Lost)];
        assert_eq!(children(&items), states, "one that ran inside pi has no file");
        list(
            &mut items,
            json!([{"id": "l", "kind": "subagent", "label": "works", "state": "running", "startedAt": 11, "children": [{"id": "step:0", "kind": "step", "label": "works", "state": "running", "agent": "delegate"}]}]),
        );
        assert_eq!(items.items.len(), 1, "it has no row of its own");
    }

    /// The records of a real run of 0.90.0, trimmed: pi was killed, and the next one took up the workflow again.
    #[test]
    fn a_resumed_workflow_read_back_has_the_words_and_the_start_its_files_give() {
        // The files are read in the order of the run ids, which the package draws at random.
        for (old, new) in [("a", "b"), ("b", "a")] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join(RUNS_FOLDER);
            let file = |run: &str, status: Value| {
                std::fs::create_dir_all(root.join(run)).unwrap();
                std::fs::write(root.join(run).join("status.json"), status.to_string()).unwrap();
            };
            let step = |key: &str, label: &str, status: &str, started: u64, ended: Option<u64>| json!({"agent": "delegate", "workflowKey": key, "label": label, "runId": key, "status": status, "startedAt": started, "endedAt": ended});
            let before = json!([step("task-1", "First one", "complete", 10, Some(40)), step("task-2", "Second one", "failed", 11, Some(90))]);
            file(old, json!({"runId": old, "mode": "workflow", "state": "failed", "startedAt": 5, "endedAt": 90, "workflow": {"stopCause": "owner-exited"}, "steps": before}));
            let after = json!([step("task-1", "First one", "completed", 95, None), step("task-2", "Second one", "completed", 96, None)]);
            file(new, json!({"runId": new, "mode": "workflow", "state": "complete", "startedAt": 94, "endedAt": 120, "steps": after}));

            let mut items = Transcript::default();
            call(&mut items, "c", json!({}));
            end(&mut items, "c", json!({"mode": "workflow", "runId": old, "asyncId": old, "asyncDir": root.join(old), "results": []}));
            notify(&mut items, json!({"agent": "delegate", "status": "failed", "runId": old, "workflowRunId": old, "resumeNotice": format!("Auto-resumed as {new}.")}));
            let ended = ["task-1", "task-2"].map(|key| json!({"runId": key, "workflowKey": key, "agent": "delegate", "status": "completed"}));
            notify(&mut items, json!({"agent": "workflow", "status": "completed", "runId": new, "workflowRunId": new, "childRuns": ended}));
            look_up(&mut items);
            assert_eq!(children(&items), [("task-1", "First one", SubagentStatus::Done), ("task-2", "Second one", SubagentStatus::Done)], "{old} went on as {new}");
            let starts: Vec<_> = items.items[0].tool.as_ref().unwrap().subagents.iter().map(|child| child.started_at).collect();
            assert_eq!(starts, [Some(10), Some(11)], "{old} went on as {new}: each worked on since its first start");
        }
    }

    /// A real workflow says that its agent started some time before the agent's own file does.
    #[test]
    fn an_agent_that_outlived_its_workflow_keeps_the_start_of_its_own_file() {
        for (workflow, agent) in [("a", "b"), ("b", "a")] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join(RUNS_FOLDER);
            let file = |run: &str, status: Value| {
                std::fs::create_dir_all(root.join(run)).unwrap();
                std::fs::write(root.join(run).join("status.json"), status.to_string()).unwrap();
            };
            let step = json!({"agent": "delegate", "workflowKey": "slow", "label": "The slow one", "runId": agent, "status": "running", "startedAt": 10});
            file(workflow, json!({"runId": workflow, "mode": "workflow", "state": "complete", "startedAt": 5, "endedAt": 20, "steps": [step]}));
            file(agent, json!({"runId": agent, "mode": "single", "state": "complete", "startedAt": 12, "endedAt": 60, "steps": [{"agent": "delegate", "status": "complete"}]}));
            let mut items = Transcript::default();
            call(&mut items, "c", json!({}));
            end(&mut items, "c", json!({"mode": "workflow", "runId": workflow, "asyncId": workflow, "asyncDir": root.join(workflow), "results": []}));
            let left = json!([{"runId": agent, "workflowKey": "slow", "agent": "workflow", "status": "running"}]);
            notify(&mut items, json!({"agent": "workflow", "status": "completed", "runId": workflow, "workflowRunId": workflow, "childRuns": left}));
            notify(&mut items, json!({"agent": "delegate", "status": "completed", "runId": agent}));
            look_up(&mut items);
            let child = &items.items[0].tool.as_ref().unwrap().subagents[0];
            assert_eq!((child.status, child.started_at, child.ended_at), (SubagentStatus::Done, Some(12), Some(60)), "{agent} is an agent of {workflow}");
        }
    }

    /// Read back, the message comes before the workflow's file, and that file is the only one that has the start of a detached agent.
    #[test]
    fn a_detached_agent_of_an_ended_workflow_has_the_start_its_workflow_gives() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
        let left = json!([{"runId": "s", "workflowKey": "ask", "agent": "worker", "status": "detached"}]);
        notify(&mut items, json!({"agent": "workflow", "status": "completed", "runId": "w", "workflowRunId": "w", "childRuns": left}));
        let steps = json!([{"agent": "worker", "workflowKey": "ask", "runId": "s", "status": "detached", "startedAt": 10}]);
        let file = json!({"runId": "w", "mode": "workflow", "state": "complete", "endedAt": 50, "steps": steps});
        found(&mut items, &Look { run: "w".into(), folder: PathBuf::new(), ended: true }, &Found::Status(Seen::filed(&file), Some(false)), false);
        let child = &items.items[0].tool.as_ref().unwrap().subagents[0];
        assert_eq!((child.status, child.started_at), (SubagentStatus::Running, Some(10)));
        assert_eq!(stop_of(&items, "c", "ask").err(), Some(INSIDE_PI));
    }

    #[test]
    fn an_agent_that_the_resumed_run_tried_again_is_not_failed_by_its_first_try() {
        for (old, new) in [("a", "b"), ("b", "a")] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join(RUNS_FOLDER);
            let file = |run: &str, status: Value| {
                std::fs::create_dir_all(root.join(run)).unwrap();
                std::fs::write(root.join(run).join("status.json"), status.to_string()).unwrap();
            };
            let step =
                |run: &str, status: &str, ended: u64| json!({"agent": "delegate", "workflowKey": "two", "label": "Second one", "runId": run, "status": status, "startedAt": 10, "endedAt": ended});
            file(old, json!({"runId": old, "mode": "workflow", "state": "failed", "endedAt": 90, "workflow": {"stopCause": "owner-exited"}, "steps": [step("s2", "failed", 90)]}));
            file(new, json!({"runId": new, "mode": "workflow", "state": "complete", "startedAt": 94, "endedAt": 130, "steps": [step("s3", "completed", 125)]}));
            file("s2", json!({"runId": "s2", "mode": "single", "state": "failed", "startedAt": 10, "endedAt": 95, "steps": [{"agent": "delegate", "status": "failed"}]}));

            let mut items = Transcript::default();
            call(&mut items, "c", json!({}));
            end(&mut items, "c", json!({"mode": "workflow", "runId": old, "asyncId": old, "asyncDir": root.join(old), "results": []}));
            notify(&mut items, json!({"agent": "delegate", "status": "failed", "runId": old, "workflowRunId": old, "resumeNotice": format!("Auto-resumed as {new}.")}));
            look_up(&mut items);
            assert_eq!(children(&items), [("two", "Second one", SubagentStatus::Done)], "{old} went on as {new}");
        }
    }

    #[test]
    fn what_was_done_before_a_resume_keeps_the_time_the_old_run_gives() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
        notify(&mut items, json!({"agent": "workflow", "status": "failed", "runId": "w", "workflowRunId": "w", "resumeNotice": "Auto-resumed as n."}));
        notify(&mut items, json!({"agent": "workflow", "status": "completed", "runId": "n", "workflowRunId": "n", "childRuns": [{"runId": "a", "workflowKey": "one", "status": "completed"}]}));
        let old = json!({"runId": "w", "mode": "workflow", "state": "failed", "endedAt": 50, "steps": [{"agent": "worker", "workflowKey": "one", "runId": "a", "status": "completed", "startedAt": 10, "endedAt": 20}]});
        found(&mut items, &Look { run: "w".into(), folder: PathBuf::new(), ended: true }, &Found::Status(Seen::filed(&old), Some(false)), true);
        let child = &items.items[0].tool.as_ref().unwrap().subagents[0];
        assert_eq!((child.status, child.started_at, child.ended_at), (SubagentStatus::Done, Some(10), Some(20)));
    }

    #[test]
    fn a_child_the_first_look_at_a_running_workflow_missed_still_gets_its_transcript() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
        // The look right after the launch: the workflow has started no agent yet.
        let filed = Found::Status(Seen::filed(&json!({"runId": "w", "mode": "workflow", "state": "running", "steps": []})), Some(true));
        found(&mut items, &Look { run: "w".into(), folder: PathBuf::new(), ended: false }, &filed, false);
        let every = Duration::from_secs(3);
        items.runs.by_id.get_mut("w").unwrap().looked_at = Instant::now().checked_sub(every * 2);
        let step = |id: &str| json!({"id": id, "kind": "step", "label": id, "state": "running", "agent": "worker"});
        list(&mut items, json!([{"id": "w", "kind": "workflow", "state": "running", "children": [step("a"), step("b")]}]));
        assert_eq!(children(&items).len(), 2);
        assert_eq!(items.runs.due(every).len(), 1, "the widget lists the run and names no transcript");
        let step = |id: &str| json!({"agent": "worker", "workflowKey": id, "runId": format!("r{id}"), "status": "running"});
        let filed = Found::Status(Seen::filed(&json!({"runId": "w", "mode": "workflow", "state": "running", "steps": [step("a"), step("b")]})), Some(true));
        found(&mut items, &Look { run: "w".into(), folder: PathBuf::new(), ended: false }, &filed, false);
        items.runs.by_id.get_mut("w").unwrap().looked_at = Instant::now().checked_sub(every * 2);
        assert_eq!((source(&items, "c", "a"), source(&items, "c", "b")), (Some((None, Some("ra"))), Some((None, Some("rb")))));
        assert!(items.runs.due(every).is_empty(), "then the widget is enough again");
    }

    #[test]
    fn a_child_that_a_resumed_workflow_ran_again_has_the_transcript_of_that_run() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
        notify(&mut items, json!({"agent": "workflow", "status": "failed", "runId": "w", "workflowRunId": "w", "resumeNotice": "Auto-resumed as n."}));
        let filed = |run: &str, state: &str, child: &str, status: &str| {
            let step = json!({"agent": "worker", "workflowKey": "two", "runId": child, "status": status, "startedAt": 10, "endedAt": 20});
            Found::Status(Seen::filed(&json!({"runId": run, "mode": "workflow", "state": state, "endedAt": 50, "steps": [step]})), Some(false))
        };
        let look = |run: &str| Look { run: run.into(), folder: PathBuf::new(), ended: true };
        found(&mut items, &look("w"), &filed("w", "failed", "first", "failed"), true);
        assert_eq!(source(&items, "c", "two"), Some((None, Some("first"))));
        let node = |state: &str| json!([{"id": "n", "kind": "workflow", "state": state, "children": [{"id": "two", "kind": "step", "label": "two", "state": state, "agent": "worker"}]}]);
        list(&mut items, node("running"));
        list(&mut items, node("complete"));
        found(&mut items, &look("n"), &filed("n", "complete", "second", "completed"), false);
        assert_eq!(children(&items)[0].2, SubagentStatus::Done);
        assert_eq!(source(&items, "c", "two"), Some((None, Some("second"))), "it shows the failed try");
    }

    /// 0.90.0 lists such an agent as running before it has a run, or with its first run while it waits to see how that one ended.
    #[test]
    fn a_child_that_a_resumed_workflow_runs_again_has_its_new_transcript_while_it_works() {
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": "/nowhere/async-subagent-runs/w", "results": []}));
        let every = Duration::from_secs(3);
        let look = |items: &mut Transcript, run: &str, state: &str, child: Option<&str>| {
            let step = json!({"agent": "worker", "workflowKey": "two", "runId": child, "status": state});
            let filed = Seen::filed(&json!({"runId": run, "mode": "workflow", "state": state, "steps": [step]}));
            found(items, &Look { run: run.into(), folder: PathBuf::new(), ended: state != "running" }, &Found::Status(filed, Some(true)), false);
            items.runs.by_id.get_mut(run).unwrap().looked_at = Instant::now().checked_sub(every * 2);
        };
        notify(&mut items, json!({"agent": "workflow", "status": "failed", "runId": "w", "workflowRunId": "w", "resumeNotice": "Auto-resumed as n."}));
        look(&mut items, "w", "failed", Some("first"));
        let node = json!([{"id": "n", "kind": "workflow", "state": "running", "children": [{"id": "two", "kind": "step", "label": "two", "state": "running", "agent": "worker"}]}]);
        for named in [None, Some("first")] {
            look(&mut items, "n", "running", named);
            list(&mut items, node.clone());
            assert_eq!(items.runs.due(every).len(), 1, "its file named {named:?}, which is not the new run");
        }
        list(&mut items, json!([{"id": "n", "kind": "workflow", "state": "running", "children": [{"id": "two", "kind": "step", "label": "two", "state": "failed", "agent": "worker"}]}]));
        assert_eq!(items.runs.due(every).len(), 1, "the new try ended before a look at the file");
        look(&mut items, "n", "running", Some("second"));
        assert_eq!(children(&items)[0].2, LIVE);
        assert_eq!(source(&items, "c", "two"), Some((None, Some("second"))));
    }

    /// A conversation whose call "c" started the background workflow "w".
    fn workflow(items: &mut Transcript, folder: PathBuf) {
        call(items, "c", json!({"workflow": "./wf.js"}));
        end(items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": folder, "results": []}));
    }

    /// What 0.90.0 says of an agent whose runner was killed: nothing in it names the workflow.
    fn killed(items: &mut Transcript) -> Vec<String> {
        notify(items, json!({"agent": "delegate", "status": "failed", "runId": "s"}))
    }

    fn look_at_workflow(items: &mut Transcript, agent: Option<&str>) {
        let steps = json!([{"agent": "delegate", "workflowKey": "again", "label": "again", "runId": agent, "status": if agent.is_some() { "failed" } else { "running" }}, {"agent": "delegate", "workflowKey": "steady", "label": "steady", "runId": "t", "status": "running"}]);
        let status = json!({"runId": "w", "mode": "workflow", "state": "running", "steps": steps});
        found(items, &Look { run: "w".into(), folder: PathBuf::new(), ended: false }, &Found::Status(Seen::filed(&status), Some(true)), false);
    }

    const KILLED: [(&str, &str, SubagentStatus); 2] = [("again", "again", SubagentStatus::Failed), ("steady", "steady", LIVE)];

    #[test]
    fn a_killed_agent_that_its_workflow_has_named_gets_no_row_of_its_own() {
        let mut items = Transcript::default();
        workflow(&mut items, "/nowhere/async-subagent-runs/w".into());
        look_at_workflow(&mut items, Some("s"));
        assert!(killed(&mut items).is_empty());
        assert_eq!((children(&items), items.items.len()), (KILLED.to_vec(), 1));
    }

    /// So it is after a daemon restart too: the new daemon hears every message again before it reads a file.
    #[test]
    fn a_killed_agent_waits_for_the_file_of_its_workflow_and_gets_no_row() {
        let every = Duration::from_secs(3);
        for looked_before in [false, true] {
            let mut items = Transcript::default();
            workflow(&mut items, "/nowhere/async-subagent-runs/w".into());
            if looked_before {
                look_at_workflow(&mut items, None);
                items.runs.by_id.get_mut("w").unwrap().looked_at = Instant::now().checked_sub(every * 2);
                list(&mut items, json!([{"id": "w", "kind": "workflow", "state": "running", "children": [{"id": "again", "kind": "step", "state": "running", "agent": "delegate"}]}]));
            }
            assert!(killed(&mut items).is_empty(), "looked before: {looked_before}");
            assert_eq!(items.items.len(), 1);
            assert!(at_work(&items));
            assert_eq!(items.runs.due(every).len(), 1, "the file is read soon, also while the widget lists the workflow");
            look_at_workflow(&mut items, Some("s"));
            assert_eq!((children(&items), items.items.len()), (KILLED.to_vec(), 1), "looked before: {looked_before}");
        }
    }

    #[test]
    fn a_killed_agent_read_back_gets_no_row_of_its_own() {
        for (state, pid) in [("running", std::process::id()), ("failed", 1)] {
            let temp = tempfile::tempdir().unwrap();
            let folder = temp.path().join(RUNS_FOLDER).join("w");
            std::fs::create_dir_all(&folder).unwrap();
            let steps = json!([{"agent": "delegate", "workflowKey": "again", "label": "again", "runId": "s", "status": "failed"}]);
            std::fs::write(folder.join("status.json"), json!({"runId": "w", "mode": "workflow", "state": state, "pid": pid, "steps": steps}).to_string()).unwrap();
            let mut items = Transcript::default();
            workflow(&mut items, folder);
            killed(&mut items);
            look_up(&mut items);
            assert_eq!((children(&items), items.items.len()), (vec![KILLED[0]], 1), "the workflow is {state}");
        }
    }

    #[test]
    fn a_lone_run_that_ends_beside_a_workflow_gets_its_row_where_its_message_came() {
        let ids = |items: &Transcript| items.items.iter().map(|item| item.id.clone()).collect::<Vec<_>>();
        let start = || {
            let mut items = Transcript::default();
            workflow(&mut items, "/nowhere/async-subagent-runs/w".into());
            for run in ["x", "y"] {
                notify(&mut items, json!({"agent": "worker", "status": "completed", "runId": run}));
            }
            call(&mut items, "d", json!({}));
            items.get_mut("d").unwrap().tool.as_mut().unwrap().status = ToolStatus::Done;
            items
        };
        let mut live = start();
        look_at_workflow(&mut live, Some("s"));
        let mut read = start();
        look_up(&mut read);
        for items in [&mut live, &mut read] {
            assert_eq!(ids(items), ["c", "run-x", "run-y", "d"]);
            let row = items.get("run-x").unwrap().tool.as_ref().unwrap();
            assert_eq!((row.subagents[0].status, row.subagents[0].ended_at), (SubagentStatus::Done, Some(70)));
        }
    }

    #[test]
    fn a_held_message_gets_its_row_when_the_file_cannot_be_read() {
        for pi_gone in [true, false] {
            let mut items = Transcript::default();
            workflow(&mut items, "/nowhere/async-subagent-runs/w".into());
            killed(&mut items);
            if pi_gone {
                agent_gone(&mut items);
            }
            let looks = items.runs.due(Duration::from_secs(3));
            assert_eq!(looks.len(), 1, "pi gone: {pi_gone}");
            found(&mut items, &looks[0], &looks[0].read(), pi_gone);
            assert!(items.get("run-s").is_some() && items.runs.held.is_empty(), "pi gone: {pi_gone}");
        }
    }

    #[test]
    fn a_held_message_does_not_wait_for_a_paused_workflow() {
        for by_widget in [true, false] {
            let mut items = Transcript::default();
            workflow(&mut items, "/nowhere/async-subagent-runs/w".into());
            killed(&mut items);
            if by_widget {
                list(&mut items, json!([{"id": "w", "kind": "workflow", "state": "paused", "children": []}]));
            } else {
                notify(&mut items, json!({"agent": "workflow", "status": "paused", "runId": "w", "workflowRunId": "w", "childRuns": []}));
            }
            assert!(items.get("run-s").is_some() && items.runs.held.is_empty(), "by widget: {by_widget}");
        }
    }

    /// A replay that started after the message would never hear of it.
    #[test]
    fn a_held_message_alone_keeps_the_conversation_at_work() {
        let mut items = Transcript::default();
        workflow(&mut items, "/nowhere/async-subagent-runs/w".into());
        notify(&mut items, json!({"agent": "workflow", "status": "completed", "runId": "w", "workflowRunId": "w", "childRuns": []}));
        assert!(!at_work(&items));
        killed(&mut items);
        assert!(at_work(&items));
    }

    #[test]
    fn a_message_that_finds_no_room_to_wait_still_gets_its_row() {
        let mut items = Transcript::default();
        workflow(&mut items, "/nowhere/async-subagent-runs/w".into());
        let runs: Vec<Value> = (0..=MAX_RUNS).map(|n| json!({"agent": "worker", "status": "completed", "runId": format!("r{n}")})).collect();
        notice(&mut items, &json!({"customType": NOTICE, "timestamp": 70, "details": {"runs": runs}}));
        assert_eq!(items.items.last().unwrap().id, format!("run-r{MAX_RUNS}"));
    }

    #[test]
    fn a_detached_agent_of_a_paused_workflow_read_back_has_its_start() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(RUNS_FOLDER);
        std::fs::create_dir_all(root.join("w")).unwrap();
        let steps = json!([{"agent": "worker", "workflowKey": "ask", "runId": "s", "status": "detached", "startedAt": 10}]);
        std::fs::write(root.join("w/status.json"), json!({"runId": "w", "mode": "workflow", "state": "paused", "endedAt": 50, "steps": steps}).to_string()).unwrap();
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": root.join("w"), "results": []}));
        let left = json!([{"runId": "s", "workflowKey": "ask", "agent": "worker", "status": "detached"}]);
        notify(&mut items, json!({"agent": "workflow", "status": "paused", "runId": "w", "workflowRunId": "w", "childRuns": left}));
        look_up(&mut items);
        let child = &items.items[0].tool.as_ref().unwrap().subagents[0];
        assert_eq!((child.status, child.started_at), (SubagentStatus::Lost, Some(10)));
    }

    /// The row shows the second try: its state, its words and its transcript. So it has that try's start, as the widget gives it live, and
    /// not the time in between, when nothing ran.
    #[test]
    fn an_agent_tried_again_has_the_start_of_the_try_it_shows() {
        let look = |run: &str| Look { run: run.into(), folder: PathBuf::new(), ended: true };
        let file = |run: &str, state: &str, step: Value| Found::Status(Seen::filed(&json!({"runId": run, "mode": "workflow", "state": state, "endedAt": 130, "steps": [step]})), Some(false));
        let first = || file("w", "failed", json!({"agent": "worker", "workflowKey": "two", "runId": "s2", "status": "failed", "startedAt": 10, "endedAt": 40}));
        let second = || file("n", "complete", json!({"agent": "worker", "workflowKey": "two", "runId": "s3", "status": "completed", "startedAt": 96}));
        for old_first in [true, false] {
            let mut items = Transcript::default();
            workflow(&mut items, "/nowhere/async-subagent-runs/w".into());
            notify(&mut items, json!({"agent": "workflow", "status": "failed", "runId": "w", "workflowRunId": "w", "resumeNotice": "Auto-resumed as n."}));
            let mut looks = vec![("w", first()), ("n", second())];
            if !old_first {
                looks.reverse();
            }
            for (run, status) in looks {
                found(&mut items, &look(run), &status, true);
            }
            let child = &items.items[0].tool.as_ref().unwrap().subagents[0];
            assert_eq!((child.status, child.started_at), (SubagentStatus::Done, Some(96)), "the old file first: {old_first}");
        }
    }

    #[test]
    fn a_paused_outlived_agent_keeps_the_start_of_its_own_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(RUNS_FOLDER);
        let file = |run: &str, status: Value| {
            std::fs::create_dir_all(root.join(run)).unwrap();
            std::fs::write(root.join(run).join("status.json"), status.to_string()).unwrap();
        };
        let step = json!({"agent": "delegate", "workflowKey": "slow", "runId": "s", "status": "running", "startedAt": 10});
        file("w", json!({"runId": "w", "mode": "workflow", "state": "complete", "endedAt": 20, "steps": [step]}));
        file("s", json!({"runId": "s", "mode": "single", "state": "paused", "startedAt": 12, "endedAt": 60, "steps": [{"agent": "delegate", "status": "paused"}]}));
        let mut items = Transcript::default();
        call(&mut items, "c", json!({}));
        end(&mut items, "c", json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": root.join("w"), "results": []}));
        let left = json!([{"runId": "s", "workflowKey": "slow", "agent": "workflow", "status": "running"}]);
        notify(&mut items, json!({"agent": "workflow", "status": "completed", "runId": "w", "workflowRunId": "w", "childRuns": left}));
        notify(&mut items, json!({"agent": "delegate", "status": "paused", "runId": "s"}));
        look_up(&mut items);
        assert_eq!(items.items[0].tool.as_ref().unwrap().subagents[0].started_at, Some(12));
    }
}
