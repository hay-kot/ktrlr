//! Schedules of agent workspaces. One thread calls `tick` each minute and
//! whenever the workspaces or the config change; `tick` does all the work, so
//! tests call it with a time of their own.
//!
//! A tick deals with each schedule once per due time: it records the due time
//! first (a fire is at most once, never retried), then fires only when nothing
//! suppresses it. Run now (`schedule.run`) is the retry.
//!
//! Two daemons can serve one workspace folder (an iCloud root on two Macs). Each
//! machine has its own switch per schedule (a job switch in `plugins.json`), and a
//! schedule fires only where it is on: the person picks the machine, nothing in the
//! shared folder decides it.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ::workspaces::manifest::{OnMissed, Schedule};
use jiff::tz::TimeZone;
use jiff::ZonedDateTime;
use ktrlr_ops::agent::schedules::{NEXT_TIMES, ScheduleLast, ScheduleList, ScheduleListIn, ScheduleListOut, ScheduleListRow, SchedulePause, ScheduleRef, ScheduleResume, ScheduleRun, ScheduleRunOut};
use ktrlr_ops::agent::sessions::SessionSpec;
use ktrlr_ops::agent::workspaces::WorkspaceId;
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use ktrlr_kernel::Timestamp;
use ktrlr_kernel::cron::Cron;
use runs::Links;
use serde_json::{Map, Value, json};
use sessions::{Kind, ScheduleState, State as SessionState};

use crate::contain::contain;
use crate::agent_workspaces::{ScheduleSource, local_id, not_found, schedule_sources};
use crate::plugins::{self, Piece};
use crate::run_service::{self, RunSpec};
use crate::{Inner, Router, lock};

/// The run kind of a fire. It has no retry: Run now is the retry.
pub(crate) const RUN_KIND: &str = "chat.schedule";
/// The session prop that names the schedule a chat was started by.
pub(crate) const SCHEDULE_PROP: &str = "ktrlr.schedule";

/// A due time older than this at the tick that sees it came while the daemon was down or asleep: the tick runs every minute.
const MISSED_AFTER_S: i64 = 120;
/// How far back a tick looks for due times. A longer downtime fires once at the newest due time anyway; the limit bounds the work of a frequent cron.
const LOOKBACK: Duration = Duration::from_secs(31 * 24 * 3600);
/// The time the scheduler runs by: now, in the zone cron expressions are read in.
pub type Clock = Arc<dyn Fn() -> ZonedDateTime + Send + Sync>;

pub(crate) fn system_clock() -> Clock {
    Arc::new(|| jiff::Timestamp::now().to_zoned_datetime(TimeZone::system()))
}

pub(crate) struct Scheduler {
    /// A tick, a pause, a resume and a run now take turns, so a state is never read and written by two of them at once.
    turn: Mutex<()>,
    wake: Mutex<Option<Sender<()>>>,
}

impl Scheduler {
    pub(crate) fn new() -> Scheduler {
        Scheduler { turn: Mutex::new(()), wake: Mutex::new(None) }
    }
}

/// Starts the scheduler thread. It ends with the daemon.
pub(crate) fn start(inner: &Arc<Inner>) {
    let (tx, rx) = channel();
    *lock(&inner.scheduler.wake) = Some(tx);
    let inner = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("scheduler".into()).spawn(move || {
        loop {
            let Some(strong) = inner.upgrade() else { return };
            if strong.stopping.load(Ordering::SeqCst) {
                return;
            }
            // `tick` contains each schedule; this catches the rest of a turn, so the thread never stops.
            let wait = contain("a scheduler turn", || {
                let now = (strong.options.clock)();
                tick(&strong, &now);
                crate::tasks::archive_finished(&strong);
                Duration::from_secs(u64::try_from(60 - now.timestamp().as_second().rem_euclid(60)).unwrap_or(60).max(1))
            })
            .unwrap_or(Duration::from_secs(60));
            drop(strong);
            if !wait_for_wake(&rx, wait) {
                return;
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot start the schedule thread");
    }
}

/// Waits for a wake or the next minute. False when the daemon is gone.
fn wait_for_wake(rx: &Receiver<()>, wait: Duration) -> bool {
    match rx.recv_timeout(wait) {
        Ok(()) => {
            while rx.try_recv().is_ok() {}
            true
        }
        Err(RecvTimeoutError::Timeout) => true,
        Err(RecvTimeoutError::Disconnected) => false,
    }
}

/// Makes the thread tick now: the workspaces, their schedules or the config changed, or the daemon is stopping.
pub(crate) fn wake(inner: &Inner) {
    if let Some(tx) = lock(&inner.scheduler.wake).as_ref() {
        let _ = tx.send(());
    }
}

/// Forgets the schedule states of a workspace that was deleted, so a workspace made again under the same name starts clean.
/// Holds the scheduler's turn, so no tick, pause, resume or run now reads or writes a schedule state until the guard drops.
pub(crate) fn hold_turn(inner: &Inner) -> std::sync::MutexGuard<'_, ()> {
    lock(&inner.scheduler.turn)
}

pub(crate) fn forget_workspace(inner: &Arc<Inner>, key: &str) {
    if let Err(e) = inner.state().sessions.retain_schedule_states(LOCAL, key, &[]) {
        tracing::warn!(workspace = key, error = %e, "cannot forget schedule states");
    }
}

/// Deals with every schedule that came due by `now`. Returns how many chats it started.
pub(crate) fn tick(inner: &Arc<Inner>, now: &ZonedDateTime) -> usize {
    if inner.stopping.load(Ordering::SeqCst) {
        return 0;
    }
    let _turn = lock(&inner.scheduler.turn);
    let mut started = 0;
    for source in schedule_sources(inner) {
        let wanted: Vec<String> = source.schedules.iter().map(|s| s.id.clone()).collect();
        if let Err(e) = inner.state().sessions.retain_schedule_states(LOCAL, &source.key, &wanted) {
            tracing::warn!(workspace = %source.key, error = %e, "cannot forget the states of removed schedules");
        }
        for schedule in &source.schedules {
            let job = format!("{}/{}", source.key, schedule.id);
            let dealt = contain(&format!("schedule {job}"), || {
                if let Some(hook) = &inner.options.before_job {
                    hook(&job);
                }
                deal_with(inner, &source, schedule, now)
            });
            match dealt {
                Ok(fired) => {
                    plugins::report_job(inner, piece(&source, schedule), None);
                    started += usize::from(fired);
                }
                Err(error) => {
                    plugins::report_job(inner, piece(&source, schedule), Some(error.clone()));
                    record_failure(inner, &source.key, &schedule.id, now, error);
                }
            }
        }
    }
    started
}

fn piece<'a>(source: &'a ScheduleSource, schedule: &'a Schedule) -> Piece<'a> {
    Piece::Schedule { workspace: &source.key, id: &schedule.id }
}

/// A schedule whose turn panicked: its last fire shows the failure, so `schedule.list` says why it did not run.
fn record_failure(inner: &Arc<Inner>, key: &str, schedule: &str, now: &ZonedDateTime, error: String) {
    let now_s = now.timestamp().as_second();
    update_state(inner, key, schedule, now_s, |s| {
        s.last_at = Some(Timestamp(now_s.saturating_mul(1_000_000_000)));
        s.last_status = Some("failed".into());
        s.last_session = None;
        s.last_error = Some(error);
    });
    publish_changed(inner, key, schedule);
}

fn load_state(inner: &Arc<Inner>, key: &str, schedule: &str) -> Option<ScheduleState> {
    match inner.state().sessions.schedule_state(LOCAL, key, schedule) {
        Ok(state) => state,
        Err(e) => {
            tracing::warn!(workspace = key, schedule, error = %e, "cannot read a schedule state");
            None
        }
    }
}

/// Reads the state (a new one is due now), changes it and saves it.
fn update_state(inner: &Arc<Inner>, key: &str, schedule: &str, now_s: i64, change: impl FnOnce(&mut ScheduleState)) {
    let mut guard = inner.state();
    let mut state = guard.sessions.schedule_state(LOCAL, key, schedule).ok().flatten().unwrap_or_else(|| ScheduleState::new(LOCAL, key, schedule, now_s));
    change(&mut state);
    if let Err(e) = guard.sessions.save_schedule_state(&state) {
        tracing::warn!(workspace = key, schedule, error = %e, "cannot save a schedule state");
    }
}

/// The newest due time in (`since`, `now`]. None when nothing came due.
/// One schedule at one tick. True when it started a chat.
fn deal_with(inner: &Arc<Inner>, source: &ScheduleSource, schedule: &Schedule, now: &ZonedDateTime) -> bool {
    let Ok(cron) = Cron::parse(&schedule.cron) else { return false };
    let now_s = now.timestamp().as_second();
    let Some(state) = load_state(inner, &source.key, &schedule.id) else {
        // A schedule the scheduler has not seen starts from now. Without this, a new schedule (or a first start of the daemon) would fire for a time that passed before it existed.
        update_state(inner, &source.key, &schedule.id, now_s, |_| {});
        return false;
    };
    let Some(due) = cron.latest_due(state.last_due, now, LOOKBACK) else { return false };
    let due_s = due.timestamp().as_second();
    update_state(inner, &source.key, &schedule.id, now_s, |s| s.last_due = due_s);

    let stopped = plugins::stopped(inner, piece(source, schedule));
    let why_not = if let Some(why) = &stopped {
        Some(why.as_str())
    } else if schedule.disabled {
        Some("the schedule is disabled")
    } else if state.paused {
        Some("the schedule is paused")
    } else if now_s - due_s > MISSED_AFTER_S && schedule.on_missed == OnMissed::Skip {
        Some("it came due while the daemon was down and on_missed is skip")
    } else if has_live_chat(inner, &source.key, &schedule.id) {
        Some("the chat of the previous fire is still active")
    } else {
        None
    };
    if let Some(why) = why_not {
        tracing::debug!(workspace = %source.key, schedule = %schedule.id, due = due_s, why, "schedule not fired");
        return false;
    }
    launch(inner, source, schedule, &due, now).is_ok()
}

fn has_live_chat(inner: &Arc<Inner>, key: &str, schedule: &str) -> bool {
    let all = inner.state().sessions.list().unwrap_or_default();
    all.iter().any(|s| s.kind == Kind::Chat && s.workspace.as_deref() == Some(key) && matches!(s.state, SessionState::Active | SessionState::Creating) && s.props.get(SCHEDULE_PROP).and_then(Value::as_str) == Some(schedule))
}

fn clock_text(at: &ZonedDateTime) -> String {
    let dt = at.datetime();
    format!("{:04}-{:02}-{:02} {:02}:{:02}", dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute())
}

/// A session name from the schedule's name and the time: the name rules allow only some characters.
fn chat_name(schedule: &Schedule, at: &ZonedDateTime) -> String {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '.' | ':' | '/' | '-');
    let base: String = schedule.display_name().chars().map(|c| if allowed(c) { c } else { ' ' }).collect();
    let base = base.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let base: String = base.chars().take(40).collect();
    let base = if base.trim().is_empty() { "schedule" } else { base.trim() };
    format!("{base} {}", clock_text(at))
}

/// What a scheduled agent starts with: who it is, that nobody watches, the task, and how to end the chat so the next fire is not blocked.
fn framed_prompt(source: &ScheduleSource, schedule: &Schedule) -> String {
    unattended_prompt(&format!("the scheduled task \"{}\"", schedule.display_name()), &source.name, &schedule.prompt, "A chat left active blocks this schedule's next run.")
}

/// The first message of a chat nobody watches: `started_as` says what started it (`the scheduled task "x"`), and `left_active` what a
/// chat that does not end holds up.
pub(crate) fn unattended_prompt(started_as: &str, workspace: &str, task: &str, left_active: &str) -> String {
    format!(
        "You are running as {started_as} in the \"{workspace}\" workspace. Nobody is watching this chat. Do the task below without asking questions; if something blocks you, say what it is and stop.\n\n{}\n\n\
         When your task is complete you MUST end this session. Run this command, exactly as written, as your last step:\n\n    ktrl session end\n\n\
         ktrlr stops this chat a few seconds later and keeps its record. Anything worth keeping belongs in a file or a document, not in this conversation. {left_active}",
        task.trim_end()
    )
}

/// Starts the chat of a fire and records it: a `chat.schedule` run linked to the chat, and the schedule's last fire.
fn launch(inner: &Arc<Inner>, source: &ScheduleSource, schedule: &Schedule, stamp: &ZonedDateTime, now: &ZonedDateTime) -> Result<ScheduleRunOut, RpcError> {
    let mut props = Map::new();
    props.insert(SCHEDULE_PROP.to_owned(), Value::String(schedule.id.clone()));
    let spec = SessionSpec {
        name: chat_name(schedule, stamp),
        machine: None,
        remote: None,
        path: None,
        clone: None,
        branch: None,
        workspace: Some(WorkspaceId::new(LOCAL, &source.key).to_string()),
        agent: None,
        no_agent: false,
        prompt: Some(framed_prompt(source, schedule)),
        terminals: Vec::new(),
        props: Some(props),
        tags: Vec::new(),
        source_item: None,
    };
    let title = format!("Schedule {} in {}", schedule.display_name(), source.name);
    let leaked = spec.prompt.as_deref().and_then(|prompt| crate::plugin_secrets::leak(inner, "the schedule's prompt", prompt));
    let created = match leaked {
        Some(why) => Err(RpcError::new(ErrorKind::Invalid, why)),
        None => spec.validate().and_then(|()| crate::chats::create(inner, &spec)),
    };
    let at = Timestamp(now.timestamp().as_second().saturating_mul(1_000_000_000));
    let key = source.key.as_str();
    let outcome = match created {
        Ok(view) => {
            let session = view.session.id.clone();
            let recorded = record_run(inner, &title, Some(&session), Ok(()));
            let run_id = recorded.as_ref().map(|r| r.clone()).unwrap_or_default();
            update_state(inner, key, &schedule.id, now.timestamp().as_second(), |s| {
                s.last_at = Some(at);
                s.last_status = Some("started".into());
                s.last_session = Some(session.clone());
                s.last_run = Some(run_id.clone());
                s.last_error = None;
            });
            recorded.map(|run_id| ScheduleRunOut { session, run_id })
        }
        Err(e) => {
            let message = e.message.clone();
            let run_id = record_run(inner, &title, None, Err(message.clone())).unwrap_or_default();
            update_state(inner, key, &schedule.id, now.timestamp().as_second(), |s| {
                s.last_at = Some(at);
                s.last_status = Some("failed".into());
                s.last_session = None;
                s.last_run = Some(run_id.clone());
                s.last_error = Some(message.clone());
            });
            tracing::warn!(workspace = key, schedule = %schedule.id, error = %message, "a scheduled chat did not start");
            Err(e)
        }
    };
    publish_changed(inner, key, &schedule.id);
    outcome
}

fn record_run(inner: &Arc<Inner>, title: &str, session: Option<&str>, outcome: Result<(), String>) -> Result<String, RpcError> {
    let links = Links { session_id: session.map(str::to_owned), ..Links::default() };
    let handle = run_service::start(inner, RunSpec { kind: RUN_KIND.to_owned(), title: title.to_owned(), links })?;
    let id = handle.run().id.clone();
    if let Some(session) = session {
        handle.step("Start chat").log(&format!("started chat {session}"));
    }
    handle.finish(outcome);
    Ok(id)
}

fn publish_changed(inner: &Arc<Inner>, key: &str, schedule: &str) {
    inner.state().hub.publish(Topic::Workspaces, "schedule.changed", json!({ "machine": LOCAL, "workspace": WorkspaceId::new(LOCAL, key).to_string(), "schedule": schedule }));
}

fn next_times(schedule: &Schedule, now: &ZonedDateTime) -> Vec<Timestamp> {
    let Ok(cron) = Cron::parse(&schedule.cron) else { return Vec::new() };
    if schedule.disabled {
        return Vec::new();
    }
    let mut times = Vec::new();
    let mut cursor = now.clone();
    while times.len() < NEXT_TIMES {
        let Some(next) = cron.after(&cursor) else { break };
        times.push(Timestamp(next.timestamp().as_second().saturating_mul(1_000_000_000)));
        cursor = next;
    }
    times
}

fn row(inner: &Arc<Inner>, source: &ScheduleSource, schedule: &Schedule, state: Option<&ScheduleState>, now: &ZonedDateTime) -> ScheduleListRow {
    let last = state.and_then(|state| {
        let at = state.last_at?;
        let status = match (state.last_status.as_deref(), state.last_session.as_deref()) {
            (Some("failed"), _) | (None, _) => "failed",
            (_, Some(session)) if inner.state().sessions.get(session).is_ok_and(|s| matches!(s.state, SessionState::Active | SessionState::Creating)) => "running",
            _ => "ended",
        };
        Some(ScheduleLast { at, status: status.to_owned(), session: state.last_session.clone(), run_id: state.last_run.clone().filter(|id| !id.is_empty()), error: state.last_error.clone() })
    });
    let job = plugins::job_state(inner, piece(source, schedule));
    ScheduleListRow {
        workspace: WorkspaceId::new(LOCAL, &source.key).to_string(),
        machine: LOCAL.to_owned(),
        id: schedule.id.clone(),
        name: schedule.display_name().to_owned(),
        cron: schedule.cron.clone(),
        paused: state.is_some_and(|s| s.paused),
        disabled: schedule.disabled,
        on_missed: (if schedule.on_missed == OnMissed::Skip { "skip" } else { "run" }).to_owned(),
        job: piece(source, schedule).job(),
        on: job.on,
        new: job.new,
        stopped: job.stopped(),
        next: next_times(schedule, now),
        last,
        tags: Vec::new(),
    }
}

fn list(inner: &Arc<Inner>, input: &ScheduleListIn) -> Result<ScheduleListOut, RpcError> {
    if let Some(machine) = input.machine.as_deref().filter(|m| *m != LOCAL) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}")).hint("the hub forwards a schedule list to its machine"));
    }
    let now = (inner.options.clock)();
    let (states, tagged) = {
        let state = inner.state();
        (state.sessions.schedule_states(LOCAL).unwrap_or_default(), state.sessions.tagged(sessions::ItemKind::Schedule).unwrap_or_default())
    };
    let mut rows = Vec::new();
    for source in schedule_sources(inner) {
        for schedule in &source.schedules {
            let state = states.iter().find(|s| s.workspace == source.key && s.schedule_id == schedule.id);
            let target = crate::agent_workspaces::schedule_target(&source.key, &schedule.id);
            let mut row = row(inner, &source, schedule, state, &now);
            row.tags = tagged.iter().find(|(machine, t, _)| machine == sessions::LOCAL_MACHINE && *t == target).map(|(_, _, tags)| tags.clone()).unwrap_or_default();
            rows.push(row);
        }
    }
    rows.sort_by(|a, b| (&a.workspace, &a.id).cmp(&(&b.workspace, &b.id)));
    Ok(ScheduleListOut { schedules: rows, machines: Vec::new() })
}

fn find(inner: &Arc<Inner>, input: &ScheduleRef) -> Result<(ScheduleSource, Schedule), RpcError> {
    let id = crate::agent_workspaces::canonical(inner, local_id(&input.workspace)?);
    let source = schedule_sources(inner).into_iter().find(|s| s.key == id.key).ok_or_else(|| not_found(&id))?;
    let schedule = source.schedules.iter().find(|s| s.id == input.schedule).cloned().ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("workspace {id} has no schedule {:?}", input.schedule)).hint("ktrl schedule list shows them"))?;
    Ok((source, schedule))
}

fn set_paused(inner: &Arc<Inner>, input: &ScheduleRef, paused: bool) -> Result<ScheduleListRow, RpcError> {
    let _turn = lock(&inner.scheduler.turn);
    let (source, schedule) = find(inner, input)?;
    let now = (inner.options.clock)();
    let now_s = now.timestamp().as_second();
    update_state(inner, &source.key, &schedule.id, now_s, |s| {
        s.paused = paused;
        // Times that came due while it was paused are dropped: after a resume the tick must not read them as missed.
        s.last_due = s.last_due.max(now_s);
    });
    publish_changed(inner, &source.key, &schedule.id);
    let state = load_state(inner, &source.key, &schedule.id);
    Ok(row(inner, &source, &schedule, state.as_ref(), &now))
}

/// Run now. A second run in the same minute as the last fire is refused, so a double click starts one chat.
fn run_now(inner: &Arc<Inner>, input: &ScheduleRef) -> Result<ScheduleRunOut, RpcError> {
    let _turn = lock(&inner.scheduler.turn);
    let (source, schedule) = find(inner, input)?;
    let now = (inner.options.clock)();
    let minute_of = |seconds: i64| seconds.div_euclid(60);
    let last_at = load_state(inner, &source.key, &schedule.id).and_then(|state| state.last_at);
    if last_at.is_some_and(|at| minute_of(at.0.div_euclid(1_000_000_000)) == minute_of(now.timestamp().as_second())) {
        return Err(RpcError::new(ErrorKind::Conflict, format!("schedule {:?} already ran this minute", schedule.id)).hint("wait a minute to run it again"));
    }
    launch(inner, &source, &schedule, &now, &now)
}

pub fn schedule_handlers(router: &mut Router) {
    router.bind_free::<ScheduleList>(|inner, _, input| list(inner, &input));
    router.bind_free::<SchedulePause>(|inner, _, input| set_paused(inner, &input, true));
    router.bind_free::<ScheduleResume>(|inner, _, input| set_paused(inner, &input, false));
    router.bind_free::<ScheduleRun>(|inner, _, input| run_now(inner, &input));
}
