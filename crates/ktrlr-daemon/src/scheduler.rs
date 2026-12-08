//! Schedules of agent workspaces. One thread calls `tick` each minute and
//! whenever the workspaces or the config change; `tick` does all the work, so
//! tests call it with a time of their own.
//!
//! A tick deals with each schedule once per due time: it records the due time
//! first (a fire is at most once, never retried), then fires only when nothing
//! suppresses it. Run now (`schedule.run`) is the retry.
//!
//! Two daemons can serve one workspace folder (an iCloud root on two Macs), and a
//! schedule must run on exactly one of them. Each schedule has an owner file,
//! `<workspace>/.ktrlr/owners/<schedule>`, with the owner's machine id and host name.
//! The first daemon that sees a schedule creates it with `create_new` (long before the
//! first due time, so the folder has time to sync), and a fire happens only on the
//! daemon the file names. `schedule.own` moves the schedule to the daemon that serves it.
//! A schedule from before owner files gets one at the next tick, and does not fire in
//! that tick, so the other daemon's file has time to arrive.
//!
//! Before a fire starts, the owner also creates `<workspace>/.ktrlr/claims/<schedule>@<due>`
//! with `create_new`. If the file exists, a daemon fired that due time already. This is
//! the second guard, for an owner change that had not synced to the old owner yet.

use std::io::{ErrorKind as IoKind, Write};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use ::workspaces::manifest::{OnMissed, Schedule};
use jiff::tz::TimeZone;
use jiff::ZonedDateTime;
use ktrlr_ops::agent::schedules::{NEXT_TIMES, ScheduleLast, ScheduleList, ScheduleListIn, ScheduleListOut, ScheduleListRow, ScheduleOwn, SchedulePause, ScheduleRef, ScheduleResume, ScheduleRun, ScheduleRunOut};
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
const CLAIM_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 3600);
const CLAIMS_DIR: &str = ".ktrlr/claims";
const OWNERS_DIR: &str = ".ktrlr/owners";
const MACHINE_ID_FILE: &str = "machine_id";

/// The time the scheduler runs by: now, in the zone cron expressions are read in.
pub type Clock = Arc<dyn Fn() -> ZonedDateTime + Send + Sync>;

pub(crate) fn system_clock() -> Clock {
    Arc::new(|| jiff::Timestamp::now().to_zoned_datetime(TimeZone::system()))
}

pub(crate) struct Scheduler {
    /// A tick, a pause, a resume and a run now take turns, so a state is never read and written by two of them at once.
    turn: Mutex<()>,
    wake: Mutex<Option<Sender<()>>>,
    /// Names this daemon in the claim files it writes. It lives in the data home, so it stays the same across restarts and differs between daemons.
    machine_id: String,
    /// Shown as the owner of the schedules this daemon owns. Another machine reads it from the owner file.
    host: String,
}

impl Scheduler {
    pub(crate) fn new(data_home: &Path) -> Scheduler {
        Scheduler { turn: Mutex::new(()), wake: Mutex::new(None), machine_id: machine_id(data_home), host: host_name() }
    }
}

fn machine_id(data_home: &Path) -> String {
    let file = data_home.join(MACHINE_ID_FILE);
    if let Ok(text) = std::fs::read_to_string(&file) {
        let id = text.trim();
        if !id.is_empty() {
            return id.to_owned();
        }
    }
    let id = sessions::new_uuid();
    if let Err(e) = std::fs::write(&file, format!("{id}\n")) {
        tracing::warn!(file = %file.display(), error = %e, "cannot save the machine id; claim files name this run of the daemon only");
    }
    id
}

/// The name of this computer, for people to read. It is display only: ownership goes by the machine id.
/// `KTRLR_HOST_NAME` replaces it, so screenshots and recordings never show the real computer's name.
pub(crate) fn host_name() -> String {
    if let Some(name) = std::env::var("KTRLR_HOST_NAME").ok().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()) {
        return name;
    }
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer is valid for its length, and gethostname writes at most that many bytes.
        let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
        if ok {
            let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
            let name = String::from_utf8_lossy(&buf[..end]).trim().to_owned();
            if !name.is_empty() {
                return name;
            }
        }
    }
    // Windows has no gethostname in std; COMPUTERNAME is the NetBIOS name Windows sets for the computer.
    std::env::var("COMPUTERNAME").ok().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "unknown".to_owned())
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Owner {
    pub machine_id: String,
    pub host: String,
}

#[derive(Debug, PartialEq)]
pub(crate) enum OwnerFile {
    Missing,
    /// The file exists but does not hold a machine id (empty, half synced, or edited by hand).
    Unreadable,
    Taken(Owner),
}

fn owner_path(workspace: &Path, schedule: &str) -> std::path::PathBuf {
    workspace.join(OWNERS_DIR).join(schedule)
}

fn owner_text(owner: &Owner) -> String {
    format!("{}\n{}\n", owner.machine_id, owner.host)
}

pub(crate) fn read_owner(workspace: &Path, schedule: &str) -> OwnerFile {
    match std::fs::read_to_string(owner_path(workspace, schedule)) {
        Ok(text) => {
            let mut lines = text.lines().map(str::trim);
            match lines.next().filter(|id| !id.is_empty()) {
                Some(id) => OwnerFile::Taken(Owner { machine_id: id.to_owned(), host: lines.next().unwrap_or_default().to_owned() }),
                None => OwnerFile::Unreadable,
            }
        }
        Err(e) if e.kind() == IoKind::NotFound => OwnerFile::Missing,
        Err(_) => OwnerFile::Unreadable,
    }
}

/// Creates the owner file. False when one exists: someone owns the schedule, and theirs stays.
pub(crate) fn create_owner(workspace: &Path, schedule: &str, owner: &Owner) -> std::io::Result<bool> {
    let path = owner_path(workspace, schedule);
    std::fs::create_dir_all(path.parent().unwrap_or(workspace))?;
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
        // One write, so a reader on a synced folder sees all of it or an empty file.
        Ok(mut file) => file.write_all(owner_text(owner).as_bytes()).map(|()| true),
        Err(e) if e.kind() == IoKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// Replaces the owner file. The rename keeps a reader from seeing half a file.
pub(crate) fn write_owner(workspace: &Path, schedule: &str, owner: &Owner) -> std::io::Result<()> {
    let path = owner_path(workspace, schedule);
    let dir = path.parent().unwrap_or(workspace);
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!(".{schedule}.{}.tmp", owner.machine_id));
    std::fs::write(&temp, owner_text(owner))?;
    std::fs::rename(&temp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

/// Makes this daemon the owner of the schedules a workspace write named, when they have no owner yet: the
/// machine that adds a schedule runs it. A machine that does not run schedules leaves them for one that does.
pub(crate) fn own_written(inner: &Arc<Inner>, workspace: &Path, schedules: &[String]) {
    if !lock(&inner.config).agent_workspaces.schedules {
        return;
    }
    let me = this_owner(inner);
    for schedule in schedules {
        if let Err(e) = create_owner(workspace, schedule, &me) {
            tracing::warn!(workspace = %workspace.display(), schedule, error = %e, "cannot write an owner file; the first daemon to see the schedule takes it");
        }
    }
}

enum Ownership {
    Here,
    Elsewhere,
    /// This tick wrote the owner file, so it does not fire.
    JustTaken,
    Unknown,
}

fn this_owner(inner: &Arc<Inner>) -> Owner {
    Owner { machine_id: inner.scheduler.machine_id.clone(), host: inner.scheduler.host.clone() }
}

/// Reads the owner file fresh. A missing or unreadable file is taken for this daemon.
fn settle_ownership(inner: &Arc<Inner>, source: &ScheduleSource, schedule: &Schedule) -> Ownership {
    let me = this_owner(inner);
    let taken = match read_owner(&source.path, &schedule.id) {
        OwnerFile::Taken(owner) if owner.machine_id == me.machine_id => return Ownership::Here,
        OwnerFile::Taken(_) => return Ownership::Elsewhere,
        OwnerFile::Missing => create_owner(&source.path, &schedule.id, &me),
        // A rewrite, not create_new: the file exists, and nothing in it is worth keeping.
        OwnerFile::Unreadable => write_owner(&source.path, &schedule.id, &me).map(|()| true),
    };
    match taken {
        Ok(true) => Ownership::JustTaken,
        // Lost the race to a daemon that created it between our read and our create.
        Ok(false) => Ownership::Elsewhere,
        Err(e) => {
            tracing::warn!(workspace = %source.key, schedule = %schedule.id, error = %e, "cannot write an owner file, so the schedule does not fire");
            Ownership::Unknown
        }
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
        // The owner is fixed now, long before the first due time, so a shared folder has time to sync it. A daemon that does not run schedules takes none.
        if source.enabled {
            settle_ownership(inner, source, schedule);
        }
        return false;
    };
    let ownership = if source.enabled { Some(settle_ownership(inner, source, schedule)) } else { None };
    let Some(due) = cron.latest_due(state.last_due, now, LOOKBACK) else { return false };
    let due_s = due.timestamp().as_second();
    update_state(inner, &source.key, &schedule.id, now_s, |s| s.last_due = due_s);

    let plugin_stopped = plugins::stopped(inner, piece(source, schedule));
    let why_not = if !source.enabled {
        Some("this machine does not run schedules")
    } else if let Some(why) = &plugin_stopped {
        Some(why.as_str())
    } else if matches!(ownership, Some(Ownership::Elsewhere)) {
        Some("another machine owns it")
    } else if matches!(ownership, Some(Ownership::JustTaken)) {
        Some("it had no owner until this tick, so the other machines get time to see the new owner file")
    } else if matches!(ownership, Some(Ownership::Unknown)) {
        Some("its owner file cannot be written")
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
    match claim(inner, source, schedule, &due_s.to_string()) {
        Ok(true) => {}
        Ok(false) => {
            tracing::info!(workspace = %source.key, schedule = %schedule.id, due = due_s, "another daemon claimed this fire");
            return false;
        }
        Err(e) => {
            tracing::warn!(workspace = %source.key, schedule = %schedule.id, error = %e, "cannot claim a fire, so it does not start");
            return false;
        }
    }
    launch(inner, source, schedule, &due, now).is_ok()
}

fn has_live_chat(inner: &Arc<Inner>, key: &str, schedule: &str) -> bool {
    let all = inner.state().sessions.list().unwrap_or_default();
    all.iter().any(|s| s.kind == Kind::Chat && s.workspace.as_deref() == Some(key) && matches!(s.state, SessionState::Active | SessionState::Creating) && s.props.get(SCHEDULE_PROP).and_then(Value::as_str) == Some(schedule))
}

/// Creates the claim file of a fire. False when it exists: another daemon (or an earlier run of this one) took the fire.
fn claim(inner: &Arc<Inner>, source: &ScheduleSource, schedule: &Schedule, key: &str) -> std::io::Result<bool> {
    let dir = source.path.join(CLAIMS_DIR);
    std::fs::create_dir_all(&dir)?;
    prune_claims(&dir);
    let file = dir.join(format!("{}@{key}", schedule.id));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&file) {
        Ok(mut file) => {
            writeln!(file, "{}", inner.scheduler.machine_id)?;
            Ok(true)
        }
        Err(e) if e.kind() == IoKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

fn prune_claims(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).is_ok_and(|at| SystemTime::now().duration_since(at).is_ok_and(|age| age > CLAIM_MAX_AGE));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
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

/// Starts the chat of a fire and records it: a `chat.schedule` run linked to the chat, and the schedule's last fire. A claim is held already.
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
    let created = spec.validate().and_then(|()| crate::chats::create(inner, &spec));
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
    let (owner, owned_here) = match read_owner(&source.path, &schedule.id) {
        OwnerFile::Taken(owner) => {
            let here = owner.machine_id == inner.scheduler.machine_id;
            (Some(owner.host).filter(|h| !h.is_empty()), here)
        }
        _ => (None, false),
    };
    ScheduleListRow {
        workspace: WorkspaceId::new(LOCAL, &source.key).to_string(),
        machine: LOCAL.to_owned(),
        id: schedule.id.clone(),
        name: schedule.display_name().to_owned(),
        cron: schedule.cron.clone(),
        paused: state.is_some_and(|s| s.paused),
        disabled: schedule.disabled,
        on_missed: (if schedule.on_missed == OnMissed::Skip { "skip" } else { "run" }).to_owned(),
        enabled_here: source.enabled,
        owner,
        owned_here,
        stopped: plugins::stopped(inner, piece(source, schedule)),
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
    let id = local_id(&input.workspace)?;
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

/// Makes this daemon the owner. The other owner's daemon stops firing when the new file reaches it.
fn take_ownership(inner: &Arc<Inner>, input: &ScheduleRef) -> Result<ScheduleListRow, RpcError> {
    let _turn = lock(&inner.scheduler.turn);
    let (source, schedule) = find(inner, input)?;
    write_owner(&source.path, &schedule.id, &this_owner(inner)).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot write the owner file in {}: {e}", source.path.display())))?;
    publish_changed(inner, &source.key, &schedule.id);
    let now = (inner.options.clock)();
    let state = load_state(inner, &source.key, &schedule.id);
    Ok(row(inner, &source, &schedule, state.as_ref(), &now))
}

/// Run now. The claim key is the minute (`manual-<unix minute>`), apart from the keys of due times, so a click never takes the place of a cron fire and a second click in the same minute is refused.
fn run_now(inner: &Arc<Inner>, input: &ScheduleRef) -> Result<ScheduleRunOut, RpcError> {
    let _turn = lock(&inner.scheduler.turn);
    let (source, schedule) = find(inner, input)?;
    let now = (inner.options.clock)();
    let minute = now.timestamp().as_second().div_euclid(60) * 60;
    match claim(inner, &source, &schedule, &format!("manual-{minute}")) {
        Ok(true) => {}
        Ok(false) => return Err(RpcError::new(ErrorKind::Conflict, format!("schedule {:?} already ran now this minute", schedule.id)).hint("wait a minute to run it again")),
        Err(e) => return Err(RpcError::new(ErrorKind::Unavailable, format!("cannot claim the run in {}: {e}", source.path.display()))),
    }
    launch(inner, &source, &schedule, &now, &now)
}

pub fn schedule_handlers(router: &mut Router) {
    router.bind_free::<ScheduleList>(|inner, _, input| list(inner, &input));
    router.bind_free::<SchedulePause>(|inner, _, input| set_paused(inner, &input, true));
    router.bind_free::<ScheduleResume>(|inner, _, input| set_paused(inner, &input, false));
    router.bind_free::<ScheduleOwn>(|inner, _, input| take_ownership(inner, &input));
    router.bind_free::<ScheduleRun>(|inner, _, input| run_now(inner, &input));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(id: &str, host: &str) -> Owner {
        Owner { machine_id: id.to_owned(), host: host.to_owned() }
    }

    #[test]
    fn a_missing_owner_file_reads_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_owner(dir.path(), "daily"), OwnerFile::Missing);
    }

    #[test]
    fn create_owner_keeps_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(create_owner(dir.path(), "daily", &owner("a", "mac-a")).unwrap());
        assert!(!create_owner(dir.path(), "daily", &owner("b", "mac-b")).unwrap());
        assert_eq!(read_owner(dir.path(), "daily"), OwnerFile::Taken(owner("a", "mac-a")));
    }

    #[test]
    fn garbage_and_empty_owner_files_are_unreadable_and_a_write_replaces_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = owner_path(dir.path(), "daily");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();
        assert_eq!(read_owner(dir.path(), "daily"), OwnerFile::Unreadable);
        std::fs::write(&path, "\n\n").unwrap();
        assert_eq!(read_owner(dir.path(), "daily"), OwnerFile::Unreadable);
        std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(read_owner(dir.path(), "daily"), OwnerFile::Unreadable);
        assert!(!create_owner(dir.path(), "daily", &owner("a", "mac-a")).unwrap(), "create_new never replaces a file");
        write_owner(dir.path(), "daily", &owner("a", "mac-a")).unwrap();
        assert_eq!(read_owner(dir.path(), "daily"), OwnerFile::Taken(owner("a", "mac-a")));
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
    }

    #[test]
    fn write_owner_replaces_a_file_with_an_owner() {
        let dir = tempfile::tempdir().unwrap();
        create_owner(dir.path(), "daily", &owner("a", "mac-a")).unwrap();
        write_owner(dir.path(), "daily", &owner("b", "mac-b")).unwrap();
        assert_eq!(read_owner(dir.path(), "daily"), OwnerFile::Taken(owner("b", "mac-b")));
    }

    #[test]
    fn an_owner_file_without_a_host_line_still_names_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let path = owner_path(dir.path(), "daily");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "a\n").unwrap();
        assert_eq!(read_owner(dir.path(), "daily"), OwnerFile::Taken(owner("a", "")));
    }
}
