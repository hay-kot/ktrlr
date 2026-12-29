//! Runs (core layer): background work with steps and a line log. The records
//! live in `runs::RunStore` inside the daemon state; this module is the
//! producer API (`start`, `RunHandle`, `StepHandle`), the process handling
//! behind `StepHandle::exec`, and the `run.*` ops.
//!
//! Log lines are batched: a run's lines wait in one buffer and are written
//! and published together about every 250 ms, and at the end of each step and
//! of the run. The store is written and the event published under one hold of
//! the state lock, so a reader never sees an event for a line the store lacks.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ktrlr_kernel::Timestamp;
use ktrlr_ops::core::runs::{DEFAULT_LIST_LIMIT, DEFAULT_LOG_LIMIT, RunCancel, RunExec, RunExecIn, RunList, RunListOut, RunLogs, RunLogsOut, RunOut, RunRetry, RunShow};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use runs::{Links, NewLine, Run, RunDetail, RunError, RunFilter, RunStore, Status, Step, StepStatus, Stream};
use serde_json::Value;
use sessions::ItemKind;

use crate::errors::store_error;
use crate::{Inner, Router, State, lock};

const COMMAND_KIND: &str = "command";
const BATCH_INTERVAL: Duration = Duration::from_millis(250);
const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// How long a cancelled process gets to end after the polite stop (SIGTERM, or Ctrl+Break on Windows) before its tree is killed.
const TERM_GRACE: Duration = Duration::from_secs(2);
/// After the process ends, how long to wait for its pipes to close. A
/// grandchild that left the process tree can hold them open for good.
const PIPE_GRACE: Duration = Duration::from_millis(500);
/// A line this long is split: one unbroken stream of output must not become one huge row.
const LINE_BYTES: u64 = 64 << 10;

/// Starts a run of one kind again. Returns the new run, linked to the old one by `retry_of`.
pub(crate) type Retry = Arc<dyn Fn(&Arc<Inner>, &Run) -> Result<Run, RpcError> + Send + Sync>;

/// The runs the daemon is working on, and how to start each kind again.
pub(crate) struct Runs {
    active: Mutex<HashMap<String, Arc<Control>>>,
    retry: Mutex<BTreeMap<String, Retry>>,
}

impl Runs {
    pub(crate) fn new() -> Self {
        let runs = Runs { active: Mutex::default(), retry: Mutex::default() };
        runs.register_retry(COMMAND_KIND, Arc::new(retry_command));
        runs.register_retry(crate::session_runs::CREATE_KIND, Arc::new(crate::session_runs::retry_create));
        runs
    }

    /// Sets how `run.retry` starts runs of `kind`. A kind with no entry cannot be retried.
    pub(crate) fn register_retry(&self, kind: &str, retry: Retry) {
        lock(&self.retry).insert(kind.to_owned(), retry);
    }
}

/// What the producer's thread and `run.cancel` share.
struct Control {
    cancelled: AtomicBool,
    /// The last non-empty stderr line of the newest command that failed. It is the run's error when the run fails: git's own reason, not the producer's wrapped chain.
    headline: Mutex<Option<String>>,
}

pub(crate) struct RunSpec {
    pub kind: String,
    pub title: String,
    pub links: Links,
}

fn detail(state: &State, mut run: Run) -> Result<RunDetail, RunError> {
    let steps = state.runs.steps(&run.id)?;
    run.tags = tags_of(state, &run.id);
    Ok(RunDetail { run, steps })
}

fn tags_of(state: &State, run: &str) -> Vec<String> {
    state.sessions.item_tags((sessions::LOCAL_MACHINE, ItemKind::Run, run)).unwrap_or_else(|e| {
        tracing::error!(run, error = %e, "cannot read a run's tags");
        Vec::new()
    })
}

/// Fills each run's tags from one read of the tagged runs.
fn with_tags(state: &State, mut runs: Vec<Run>) -> Vec<Run> {
    let tagged: HashMap<String, Vec<String>> = match state.sessions.tagged(ItemKind::Run) {
        Ok(rows) => rows.into_iter().map(|(_, target, tags)| (target, tags)).collect(),
        Err(e) => {
            tracing::error!(error = %e, "cannot read the tagged runs");
            HashMap::new()
        }
    };
    for run in &mut runs {
        run.tags = tagged.get(&run.id).cloned().unwrap_or_default();
    }
    runs
}

pub(crate) fn publish_detail(state: &mut State, kind: &str, run_id: &str) {
    let built = state.runs.get_run(run_id).and_then(|run| detail(state, run));
    match built {
        Ok(detail) => state.hub.publish(Topic::Runs, kind, serde_json::to_value(detail).expect("a run is JSON")),
        Err(e) => tracing::error!(run = run_id, error = %e, "cannot publish a run"),
    }
}

/// The runs that have not ended, as the `runs` snapshot has them.
pub(crate) fn snapshot(state: &State) -> Result<Vec<Value>, RpcError> {
    let active = state.runs.active().map_err(store_error)?;
    active.into_iter().map(|run| detail(state, run).map_err(store_error).and_then(|d| serde_json::to_value(d).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string())))).collect()
}

/// How long stop waits for cancelled runs to end: their processes get the polite stop's grace first.
const STOP_WAIT: Duration = Duration::from_secs(3);

/// Cancels every run on stop and waits a little for them to end, so their
/// processes do not outlive the daemon and their records end `cancelled`.
pub(crate) fn cancel_all(inner: &Inner) {
    for control in lock(&inner.runs.active).values() {
        control.cancelled.store(true, Ordering::SeqCst);
    }
    let deadline = Instant::now() + STOP_WAIT;
    while !lock(&inner.runs.active).is_empty() && Instant::now() < deadline {
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Marks runs a previous daemon left unfinished as failed. Their processes are not ours to adopt, and a run is never replayed.
pub(crate) fn fail_leftovers(store: &mut RunStore) {
    match store.fail_unfinished("the daemon restarted", Timestamp::now()) {
        Ok(failed) if !failed.is_empty() => tracing::warn!(runs = failed.len(), "marked runs left by a previous daemon as failed"),
        Ok(_) => {}
        Err(e) => tracing::error!(error = %e, "cannot mark leftover runs as failed"),
    }
}

/// Lines shared by a run's steps, written out in batches.
struct Sink {
    inner: Arc<Inner>,
    run_id: String,
    pending: Mutex<Vec<NewLine>>,
    last_flush: Mutex<Instant>,
}

impl Sink {
    fn push(&self, step: u32, stream: Stream, text: String) {
        lock(&self.pending).push(NewLine { step, stream, text, at: Timestamp::now() });
        self.flush_if_due();
    }

    fn flush_if_due(&self) {
        if lock(&self.last_flush).elapsed() >= BATCH_INTERVAL {
            self.flush();
        }
    }

    fn flush(&self) {
        *lock(&self.last_flush) = Instant::now();
        let lines = std::mem::take(&mut *lock(&self.pending));
        if lines.is_empty() {
            return;
        }
        let mut state = self.inner.state();
        match state.runs.append_lines(&self.run_id, &lines) {
            Ok(written) => state.hub.publish(Topic::Runs, "run.log", serde_json::json!({ "run_id": self.run_id, "lines": written })),
            Err(e) => tracing::error!(run = %self.run_id, error = %e, "cannot write run log lines"),
        }
    }
}

/// Creates the run, already running, and answers `run.created`. The producer then adds steps and ends the run with `finish`.
pub(crate) fn start(inner: &Arc<Inner>, spec: RunSpec) -> Result<RunHandle, RpcError> {
    let now = Timestamp::now();
    let run = Run {
        id: runs::new_id(),
        machine: sessions::LOCAL_MACHINE.to_owned(),
        kind: spec.kind,
        title: spec.title,
        status: Status::Running,
        links: spec.links,
        error: None,
        created_at: now,
        started_at: Some(now),
        ended_at: None,
        tags: Vec::new(),
    };
    {
        let mut state = inner.state();
        state.runs.insert_run(&run).map_err(store_error)?;
        publish_detail(&mut state, "run.created", &run.id);
    }
    // The title stays out of the log: a command run's title is its command line.
    tracing::info!(run = %run.id, kind = %run.kind, session = run.links.session_id.as_deref(), retry_of = run.links.retry_of.as_deref(), batch = run.links.batch_id.as_deref(), "run started");
    let control = Arc::new(Control { cancelled: AtomicBool::new(false), headline: Mutex::new(None) });
    lock(&inner.runs.active).insert(run.id.clone(), Arc::clone(&control));
    let sink = Arc::new(Sink { inner: Arc::clone(inner), run_id: run.id.clone(), pending: Mutex::default(), last_flush: Mutex::new(Instant::now()) });
    Ok(RunHandle { sink, control, run, started: Instant::now(), next_step: AtomicU32::new(0), last_step: Mutex::new(None), ended: AtomicBool::new(false) })
}

/// The producer's side of one run. Ending it is `finish`; a handle dropped
/// without it fails the run, so a panic in a producer never leaves one running.
pub(crate) struct RunHandle {
    sink: Arc<Sink>,
    control: Arc<Control>,
    run: Run,
    started: Instant,
    next_step: AtomicU32,
    last_step: Mutex<Option<u32>>,
    ended: AtomicBool,
}

impl RunHandle {
    pub(crate) fn run(&self) -> &Run {
        &self.run
    }

    /// `run.cancel` was called. A producer that does more than `exec` checks it between steps.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.control.cancelled.load(Ordering::SeqCst)
    }

    /// Starts the next step.
    pub(crate) fn step(&self, title: &str) -> StepHandle {
        let idx = self.next_step.fetch_add(1, Ordering::SeqCst);
        *lock(&self.last_step) = Some(idx);
        *lock(&self.control.headline) = None;
        let step = Step {
            run_id: self.run.id.clone(),
            idx,
            title: title.to_owned(),
            command: None,
            cwd: None,
            env: BTreeMap::new(),
            status: StepStatus::Running,
            exit_code: None,
            started_at: Some(Timestamp::now()),
            ended_at: None,
        };
        save_step(&self.sink.inner, &step);
        StepHandle { sink: Arc::clone(&self.sink), control: Arc::clone(&self.control), step: Mutex::new(step), ended: AtomicBool::new(false), last_stderr: Mutex::new(None) }
    }

    /// Ends the run. A cancelled run ends `cancelled` whatever `outcome` says.
    pub(crate) fn finish(self, outcome: Result<(), String>) {
        self.end(outcome);
    }

    /// Ends a run that never started its work as `cancelled`, as `run.cancel` would have.
    pub(crate) fn cancel(self) {
        self.control.cancelled.store(true, Ordering::SeqCst);
        self.end(Ok(()));
    }

    fn end(&self, outcome: Result<(), String>) {
        if self.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        let headline = lock(&self.control.headline).take();
        let (status, error, chain) = match (self.is_cancelled(), outcome) {
            (true, _) => (Status::Cancelled, None, None),
            (false, Ok(())) => (Status::Succeeded, None, None),
            (false, Err(message)) => match headline {
                Some(headline) if headline != message => (Status::Failed, Some(headline), Some(message)),
                _ => (Status::Failed, Some(message), None),
            },
        };
        // The outcome line goes in before the status, so a reader that sees the status sees the whole log.
        if let Some(step) = *lock(&self.last_step) {
            match (&status, &error) {
                (Status::Cancelled, _) => self.sink.push(step, Stream::System, "the run was cancelled".to_owned()),
                (_, Some(message)) => self.sink.push(step, Stream::System, format!("the run failed: {}", chain.as_deref().unwrap_or(message))),
                _ => {}
            }
        }
        self.sink.flush();
        log_end(&self.run, &status, self.started.elapsed());
        let ended_at = Timestamp::now();
        {
            let mut state = self.sink.inner.state();
            let run_id = &self.run.id;
            let ended = state.runs.get_run(run_id).and_then(|mut run| {
                for mut step in state.runs.steps(run_id)?.into_iter().filter(|s| !s.status.is_final()) {
                    step.status = match status {
                        Status::Cancelled => StepStatus::Cancelled,
                        Status::Succeeded => StepStatus::Succeeded,
                        _ => StepStatus::Failed,
                    };
                    step.ended_at = Some(ended_at);
                    state.runs.save_step(&step)?;
                }
                run.status = status;
                run.error = error;
                run.ended_at = Some(ended_at);
                state.runs.update_run(&run)
            });
            match ended {
                Ok(()) => publish_detail(&mut state, "run.updated", run_id),
                Err(e) => tracing::error!(run = %run_id, error = %e, "cannot end a run"),
            }
            match state.runs.prune(runs::RETAINED_RUNS) {
                Ok(gone) => {
                    for id in gone {
                        if let Err(e) = state.sessions.set_item_tags((sessions::LOCAL_MACHINE, ItemKind::Run, &id), &[]) {
                            tracing::error!(run = %id, error = %e, "cannot forget a pruned run's tags");
                        }
                    }
                }
                Err(e) => tracing::error!(error = %e, "cannot prune finished runs"),
            }
        }
        lock(&self.sink.inner.runs.active).remove(&self.run.id);
    }
}

/// A run's end, by id, kind and outcome. The error stays out of the log: it can quote what a command printed, and
/// `ktrl run show <id>` has it.
fn log_end(run: &Run, status: &Status, took: Duration) {
    let took_ms = took.as_millis() as u64;
    match status {
        Status::Failed => tracing::warn!(run = %run.id, kind = %run.kind, took_ms, "run failed"),
        _ => tracing::info!(run = %run.id, kind = %run.kind, status = status.as_str(), took_ms, "run ended"),
    }
}

impl Drop for RunHandle {
    fn drop(&mut self) {
        self.end(Err("the producer ended without finishing the run".to_owned()));
    }
}

fn save_step(inner: &Arc<Inner>, step: &Step) {
    let mut state = inner.state();
    match state.runs.save_step(step) {
        Ok(()) => publish_detail(&mut state, "run.updated", &step.run_id),
        Err(e) => tracing::error!(run = %step.run_id, step = step.idx, error = %e, "cannot save a run step"),
    }
}

/// Why `StepHandle::exec` did not return an exit code.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ExecError {
    /// `run.cancel` stopped the process.
    Cancelled,
    /// The process did not start, or its output could not be read.
    Failed(String),
}

/// What `StepHandle::exec_capture` read from the process, line by line with `\n` after each.
#[derive(Debug, Default)]
pub(crate) struct Captured {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// What a process may do beyond `exec`'s plain run.
#[derive(Default)]
struct Limits<'a> {
    hidden_env: &'a [(String, String)],
    timeout: Option<Duration>,
}

/// `1m`, `5s` or `500ms`: the form action files use.
fn describe(timeout: Duration) -> String {
    let ms = timeout.as_millis();
    if ms >= 60_000 && ms % 60_000 == 0 {
        format!("{}m", ms / 60_000)
    } else if ms >= 1000 && ms % 1000 == 0 {
        format!("{}s", ms / 1000)
    } else {
        format!("{ms}ms")
    }
}

pub(crate) struct StepHandle {
    sink: Arc<Sink>,
    control: Arc<Control>,
    step: Mutex<Step>,
    ended: AtomicBool,
    last_stderr: Mutex<Option<String>>,
}

impl StepHandle {
    /// Writes a `system` line to the step's log. Producers that run no process use it for what they do.
    pub(crate) fn log(&self, text: &str) {
        self.sink.push(lock(&self.step).idx, Stream::System, text.to_owned());
    }

    /// Runs `argv` in its own process tree (`spawn::tree`) and copies its stdout and stderr
    /// into the log line by line. `env` is added to the daemon's environment
    /// and recorded on the step; the daemon's own variables are not recorded.
    /// Returns the exit code, or -1 when a signal ended the process (Unix).
    pub(crate) fn exec(&self, argv: &[String], cwd: Option<&Path>, env: &[(String, String)]) -> Result<i32, ExecError> {
        self.run_process(argv, cwd, env, None, &Limits::default())
    }

    /// Like `exec`, with two additions. `hidden_env` reaches the process after `env` and is not recorded on the step: it holds data that can be large
    /// or private (an inbox item's message). A process still running after `timeout` is stopped like a cancelled one (the polite stop to its tree, then a kill
    /// after `TERM_GRACE`), and the call answers `ExecError::Failed("... did not finish in ...")`.
    pub(crate) fn exec_limited(&self, argv: &[String], cwd: Option<&Path>, env: &[(String, String)], hidden_env: &[(String, String)], timeout: Duration) -> Result<i32, ExecError> {
        self.run_process(argv, cwd, env, None, &Limits { hidden_env, timeout: Some(timeout) })
    }

    /// Like `exec`, and also returns what the process wrote, for callers that parse it
    /// or put its error in their own. The log gets every line as it does for `exec`.
    pub(crate) fn exec_capture(&self, argv: &[String], cwd: Option<&Path>, env: &[(String, String)]) -> Result<Captured, ExecError> {
        let mut captured = Captured::default();
        let code = self.run_process(argv, cwd, env, Some(&mut captured), &Limits::default())?;
        Ok(Captured { code, ..captured })
    }

    fn run_process(&self, argv: &[String], cwd: Option<&Path>, env: &[(String, String)], mut capture: Option<&mut Captured>, limits: &Limits<'_>) -> Result<i32, ExecError> {
        let Some((program, args)) = argv.split_first() else { return Err(ExecError::Failed("no command to run".into())) };
        let idx = {
            let mut step = lock(&self.step);
            step.command = Some(argv.to_vec());
            step.cwd = cwd.map(|c| c.to_string_lossy().into_owned());
            step.env = env.iter().cloned().collect();
            step.idx
        };
        save_step(&self.sink.inner, &lock(&self.step));
        *lock(&self.last_stderr) = None;

        let mut command = Command::new(program);
        command.args(args).envs(env.iter().chain(limits.hidden_env).map(|(k, v)| (k, v))).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        spawn::tree::own_tree(&mut command);
        let mut child = match spawn::spawn(&mut command) {
            Ok(child) => child,
            Err(e) => {
                let message = format!("cannot start {program}: {e}");
                self.sink.push(idx, Stream::System, message.clone());
                return Err(ExecError::Failed(message));
            }
        };
        let tree = spawn::tree::Tree::attach(&child);
        let (tx, rx) = channel();
        if let Some(out) = child.stdout.take() {
            let tx = tx.clone();
            std::thread::spawn(move || copy_lines(out, Stream::Stdout, tx));
        }
        if let Some(err) = child.stderr.take() {
            let tx = tx.clone();
            std::thread::spawn(move || copy_lines(err, Stream::Stderr, tx));
        }
        drop(tx);
        let deadline = limits.timeout.map(|timeout| Instant::now() + timeout);
        let (status, timed_out) = self.watch(&mut child, &tree, &rx, idx, &mut capture, deadline).map_err(|e| ExecError::Failed(e.to_string()))?;

        let cancelled = self.control.cancelled.load(Ordering::SeqCst);
        let code = status.code();
        lock(&self.step).exit_code = code;
        let outcome = match (cancelled, timed_out, code) {
            (true, _, _) => "stopped because the run was cancelled".to_owned(),
            (false, true, _) => "stopped because it did not finish in time".to_owned(),
            (false, false, _) => spawn::tree::describe_exit(&status),
        };
        self.sink.push(idx, Stream::System, outcome);
        if !cancelled && code != Some(0) && capture.is_some() {
            *lock(&self.control.headline) = lock(&self.last_stderr).take();
        }
        match (cancelled, timed_out, limits.timeout) {
            (true, _, _) => Err(ExecError::Cancelled),
            (false, true, Some(timeout)) => Err(ExecError::Failed(format!("the command did not finish in {} and was stopped", describe(timeout)))),
            _ => Ok(code.unwrap_or(-1)),
        }
    }

    fn record(&self, idx: u32, stream: Stream, text: String, capture: &mut Option<&mut Captured>) {
        if stream == Stream::Stderr && !text.trim().is_empty() {
            *lock(&self.last_stderr) = Some(text.trim().to_owned());
        }
        if let Some(captured) = capture {
            let into = if stream == Stream::Stderr { &mut captured.stderr } else { &mut captured.stdout };
            into.push_str(&text);
            into.push('\n');
        }
        self.sink.push(idx, stream, text);
    }

    /// Feeds the log until the process and both of its pipes have ended, and
    /// stops the process tree when the run is cancelled or `deadline` passes.
    /// Answers the exit status and whether the deadline stopped the process.
    fn watch(
        &self,
        child: &mut Child,
        tree: &spawn::tree::Tree,
        lines: &Receiver<(Stream, String)>,
        idx: u32,
        capture: &mut Option<&mut Captured>,
        deadline: Option<Instant>,
    ) -> std::io::Result<(ExitStatus, bool)> {
        let mut timed_out = false;
        let mut exited: Option<(ExitStatus, Instant)> = None;
        let mut pipes_open = true;
        let mut stop_sent: Option<Instant> = None;
        let mut killed = false;
        loop {
            if pipes_open {
                match lines.recv_timeout(POLL_INTERVAL) {
                    Ok((stream, text)) => self.record(idx, stream, text, capture),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => pipes_open = false,
                }
            } else {
                std::thread::sleep(POLL_INTERVAL);
            }
            self.sink.flush_if_due();

            let mut cancelled = self.control.cancelled.load(Ordering::SeqCst);
            if exited.is_none() {
                timed_out |= deadline.is_some_and(|deadline| Instant::now() >= deadline);
                // A deadline is a stop like a cancel: the same polite stop, then the same kill.
                cancelled |= timed_out;
                if cancelled {
                    match stop_sent {
                        None => {
                            tree.stop();
                            stop_sent = Some(Instant::now());
                        }
                        Some(at) if !killed && at.elapsed() >= TERM_GRACE => {
                            tree.kill();
                            killed = true;
                        }
                        Some(_) => {}
                    }
                }
                if let Some(status) = child.try_wait()? {
                    exited = Some((status, Instant::now()));
                    if cancelled {
                        // Members of the tree that ignored the polite stop would keep the pipes open.
                        tree.kill();
                    }
                }
            }
            let Some((status, at)) = exited else { continue };
            if !pipes_open {
                return Ok((status, timed_out));
            }
            if at.elapsed() >= PIPE_GRACE {
                for (stream, text) in lines.try_iter() {
                    self.record(idx, stream, text, capture);
                }
                return Ok((status, timed_out));
            }
        }
    }

    /// Records the exit code of a process that ran outside the step, such as a command in a terminal.
    pub(crate) fn set_exit_code(&self, code: i32) {
        lock(&self.step).exit_code = Some(code);
    }

    /// Ends the step with `status`. The step's log is written first.
    pub(crate) fn finish(&self, status: StepStatus) {
        if self.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        self.sink.flush();
        let step = {
            let mut step = lock(&self.step);
            step.status = status;
            step.ended_at = Some(Timestamp::now());
            step.clone()
        };
        save_step(&self.sink.inner, &step);
    }
}

impl Drop for StepHandle {
    fn drop(&mut self) {
        self.finish(StepStatus::Failed);
    }
}

fn copy_lines(source: impl Read, stream: Stream, tx: Sender<(Stream, String)>) {
    let mut reader = BufReader::new(source);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match (&mut reader).take(LINE_BYTES).read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        while matches!(buf.last(), Some(b'\n' | b'\r')) {
            buf.pop();
        }
        if tx.send((stream, String::from_utf8_lossy(&buf).into_owned())).is_err() {
            return;
        }
    }
}

/// Starts `argv` as a `command` run on a thread and returns the run as created.
fn spawn_command(inner: &Arc<Inner>, title: String, argv: Vec<String>, cwd: Option<String>, retry_of: Option<String>) -> Result<Run, RpcError> {
    let links = Links { retry_of, ..Links::default() };
    let handle = start(inner, RunSpec { kind: COMMAND_KIND.to_owned(), title, links })?;
    let run = handle.run().clone();
    let spawned = std::thread::Builder::new().name("ktrl-run".into()).spawn(move || {
        let step = handle.step(&argv.join(" "));
        let outcome = match step.exec(&argv, cwd.as_deref().map(Path::new), &[]) {
            Ok(0) => {
                step.finish(StepStatus::Succeeded);
                Ok(())
            }
            Ok(code) => {
                step.finish(StepStatus::Failed);
                Err(format!("the command exited with code {code}"))
            }
            Err(ExecError::Cancelled) => {
                step.finish(StepStatus::Cancelled);
                Ok(())
            }
            Err(ExecError::Failed(message)) => {
                step.finish(StepStatus::Failed);
                Err(message)
            }
        };
        handle.finish(outcome);
    });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start a run thread");
        return Err(RpcError::new(ErrorKind::Internal, "internal error"));
    }
    Ok(run)
}

fn retry_command(inner: &Arc<Inner>, old: &Run) -> Result<Run, RpcError> {
    let step = inner.state().runs.steps(&old.id).map_err(store_error)?.into_iter().find(|s| s.command.is_some());
    let Some((argv, cwd)) = step.and_then(|s| s.command.map(|argv| (argv, s.cwd))) else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("run {} has no command to repeat", old.id)));
    };
    spawn_command(inner, old.title.clone(), argv, cwd, Some(old.id.clone()))
}

fn exec(inner: &Arc<Inner>, input: RunExecIn) -> Result<RunOut, RpcError> {
    let title = input.title.map(|t| t.trim().to_owned()).unwrap_or_else(|| input.argv.join(" "));
    spawn_command(inner, title, input.argv, input.cwd, None).map(|run| RunOut { run })
}

fn cancel(inner: &Arc<Inner>, id: &str) -> Result<RunOut, RpcError> {
    let run = inner.state().runs.get_run(id).map_err(store_error)?;
    if run.status.is_final() {
        return Err(RpcError::new(ErrorKind::Conflict, format!("run {id} already ended ({})", run.status.as_str())));
    }
    let control = lock(&inner.runs.active).get(id).cloned();
    match control {
        Some(control) => control.cancelled.store(true, Ordering::SeqCst),
        None => return Err(RpcError::new(ErrorKind::Conflict, format!("run {id} is not running in this daemon"))),
    }
    Ok(RunOut { run })
}

fn retry(inner: &Arc<Inner>, id: &str) -> Result<RunOut, RpcError> {
    let run = inner.state().runs.get_run(id).map_err(store_error)?;
    if !run.status.is_final() {
        return Err(RpcError::new(ErrorKind::Conflict, format!("run {id} has not ended")));
    }
    let producer = lock(&inner.runs.retry).get(&run.kind).cloned();
    let Some(producer) = producer else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("runs of kind {:?} cannot be started again: nothing is registered to start them", run.kind)));
    };
    producer(inner, &run).map(|run| RunOut { run })
}

pub fn run_handlers(router: &mut Router) {
    router.bind::<RunList>(|ctx, input| {
        let filter = RunFilter {
            session: input.session,
            batch: input.batch,
            kind: input.kind,
            status: input.status.map(|s| s.status()),
            machine: input.machine,
            limit: Some(input.limit.unwrap_or(DEFAULT_LIST_LIMIT)),
        };
        let runs = ctx.state.runs.list(&filter).map_err(store_error)?;
        Ok(RunListOut { runs: with_tags(ctx.state, runs), machines: Vec::new() })
    });

    router.bind::<RunShow>(|ctx, input| {
        let run = ctx.state.runs.get_run(&input.run).map_err(store_error)?;
        detail(ctx.state, run).map_err(store_error)
    });

    router.bind::<RunLogs>(|ctx, input| {
        let run = ctx.state.runs.get_run(&input.run).map_err(store_error)?;
        let after = input.after.unwrap_or(0);
        let page = ctx.state.runs.lines(&input.run, after, input.limit.unwrap_or(DEFAULT_LOG_LIMIT)).map_err(store_error)?;
        let next = page.lines.last().map_or(after, |line| line.id);
        Ok(RunLogsOut { lines: page.lines, next, finished: run.status.is_final() && !page.more })
    });

    router.bind_free::<RunCancel>(|inner, _, input| cancel(inner, &input.run));
    router.bind_free::<RunRetry>(|inner, _, input| retry(inner, &input.run));
    router.bind_free::<RunExec>(|inner, _, input| exec(inner, input));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_daemon() -> (tempfile::TempDir, crate::TestDaemon) {
        let dir = tempfile::tempdir().unwrap();
        let paths = ktrlr_proto::Paths::under(dir.path());
        std::fs::create_dir_all(&paths.data_home).unwrap();
        let mut options = crate::DaemonOptions::new(paths);
        options.built_in_plugin = false;
        (dir, crate::TestDaemon(crate::Daemon::open(options).unwrap()))
    }

    fn spec() -> RunSpec {
        RunSpec { kind: "test".to_owned(), title: "a test run".to_owned(), links: Links::default() }
    }

    fn ended(inner: &Inner, id: &str) -> (Run, Vec<StepStatus>, Vec<String>) {
        let state = inner.state();
        let run = state.runs.get_run(id).unwrap();
        let steps = state.runs.steps(id).unwrap().into_iter().map(|s| s.status).collect();
        let system = state.runs.lines(id, 0, 100).unwrap().lines.into_iter().filter(|l| l.stream == Stream::System).map(|l| l.text).collect();
        (run, steps, system)
    }

    #[test]
    fn a_run_that_ends_with_a_step_still_open_closes_the_step_with_the_runs_outcome() {
        let (_dir, daemon) = open_daemon();
        let inner = &daemon.inner;
        let outcomes: [(fn(RunHandle), Status, StepStatus, &[&str]); 3] = [
            (|h| h.finish(Ok(())), Status::Succeeded, StepStatus::Succeeded, &[]),
            (|h| h.finish(Err("it broke".to_owned())), Status::Failed, StepStatus::Failed, &["the run failed: it broke"]),
            (RunHandle::cancel, Status::Cancelled, StepStatus::Cancelled, &["the run was cancelled"]),
        ];
        for (end, status, step_status, system) in outcomes {
            let handle = start(inner, spec()).unwrap();
            let id = handle.run().id.clone();
            let _open = handle.step("work");
            end(handle);
            let (run, steps, lines) = ended(inner, &id);
            assert_eq!((run.status, steps, lines), (status, vec![step_status], system.iter().map(|s| s.to_string()).collect::<Vec<_>>()));
            assert!(run.ended_at.is_some());
            assert!(!lock(&inner.runs.active).contains_key(&id), "an ended run is no longer active");
        }
    }

    #[test]
    fn a_handle_dropped_without_finish_fails_its_run() {
        let (_dir, daemon) = open_daemon();
        let inner = &daemon.inner;
        let handle = start(inner, spec()).unwrap();
        let id = handle.run().id.clone();
        drop(handle);
        let (run, _, _) = ended(inner, &id);
        assert_eq!((run.status, run.error.as_deref()), (Status::Failed, Some("the producer ended without finishing the run")));
    }

    #[test]
    fn a_runs_detail_carries_its_tags() {
        let (_dir, daemon) = open_daemon();
        let inner = &daemon.inner;
        let handle = start(inner, spec()).unwrap();
        let id = handle.run().id.clone();
        handle.finish(Ok(()));
        let mut state = inner.state();
        state.sessions.set_item_tags((sessions::LOCAL_MACHINE, ItemKind::Run, &id), &["nightly".to_owned(), "ci".to_owned()]).unwrap();
        let run = state.runs.get_run(&id).unwrap();
        let mut tags = detail(&state, run).unwrap().run.tags;
        tags.sort();
        assert_eq!(tags, ["ci", "nightly"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_process_a_signal_ended_answers_minus_one() {
        let (_dir, daemon) = open_daemon();
        let handle = start(&daemon.inner, spec()).unwrap();
        let step = handle.step("signal");
        let argv: Vec<String> = ["sh", "-c", "kill -9 $$"].map(str::to_owned).to_vec();
        assert_eq!(step.exec(&argv, None, &[]), Ok(-1));
        handle.finish(Ok(()));
    }

    #[test]
    fn a_step_dropped_without_finish_fails() {
        let (_dir, daemon) = open_daemon();
        let inner = &daemon.inner;
        let handle = start(inner, spec()).unwrap();
        let id = handle.run().id.clone();
        drop(handle.step("work"));
        let (_, steps, _) = ended(inner, &id);
        assert_eq!(steps, [StepStatus::Failed]);
        handle.finish(Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn a_process_that_ignores_the_polite_stop_is_killed_after_the_grace() {
        let (_dir, daemon) = open_daemon();
        let handle = start(&daemon.inner, spec()).unwrap();
        let step = handle.step("stubborn");
        let argv: Vec<String> = ["sh", "-c", "trap \"\" TERM; while :; do sleep 0.1; done"].map(str::to_owned).to_vec();
        let answer = step.exec_limited(&argv, None, &[], &[], Duration::from_millis(100));
        assert_eq!(answer, Err(ExecError::Failed("the command did not finish in 100ms and was stopped".to_owned())));
        handle.finish(Ok(()));
    }

    #[test]
    fn a_timeout_reads_in_the_largest_whole_unit() {
        let cases = [(0, "0ms"), (500, "500ms"), (1500, "1500ms"), (5_000, "5s"), (59_000, "59s"), (60_000, "1m"), (90_000, "90s"), (120_000, "2m")];
        for (ms, want) in cases {
            assert_eq!(describe(Duration::from_millis(ms)), want, "{ms}ms");
        }
    }
}
