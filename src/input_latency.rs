//! Times the path from a key press (or a composer edit) to the first frame that shows it.
//! Only instants are kept. A hop that was not observed stays unknown, because an app-side trace
//! sees a round trip, not the core, pty and program separately.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

const SLOW: Duration = Duration::from_millis(250);
/// Input that no output or render followed within this time is dropped, so a late frame is not
/// blamed on an old key.
const EXPIRY: Duration = Duration::from_secs(5);
const REPORT_INTERVAL: Duration = Duration::from_secs(10);
/// A key with no echo for this long has the CPU time of its terminal's program measured, before anyone knows it for a stall:
/// at `SLOW` the program may be done with what kept it.
const MEASURE_AFTER: Duration = Duration::from_millis(50);
const MEASURE_WINDOW_MS: u64 = 200;
/// A stall's line waits this long for the measurement of its key, then goes without: the daemon can be what is slow.
const MEASURE_PATIENCE: Duration = Duration::from_secs(1);
/// A terminal counts as busy while it printed within this time.
const BUSY_WINDOW: Duration = Duration::from_secs(2);
/// Terminals that have not printed for this long leave the table, so closed ones do not pile up.
const FORGET_AFTER: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Surface {
    Terminal,
    Composer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    /// The input started. Set by `Trace::new`.
    Queued,
    /// The bytes were handed to the core's writer queue. The write itself happens later on another thread.
    WriteQueued,
    /// The first change after the input reached the view: output that shows on screen, or the composer edit.
    Applied,
    /// The view rendered after the change. Rendering comes before the frame is painted.
    Rendered,
}

impl Phase {
    const COUNT: usize = 4;
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Trace {
    surface: Surface,
    started: Instant,
    stamps: [Option<Instant>; Phase::COUNT],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SlowKey {
    pub surface: Surface,
    pub total: Duration,
    /// Time from the start of the input to each phase that was observed.
    pub elapsed: [Option<Duration>; Phase::COUNT],
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Done {
    /// Nothing has changed yet. Keep the trace for the next render.
    Pending,
    /// Drawn within the slow threshold, or never applied in time. Drop the trace.
    Quiet,
    Slow(SlowKey),
}

impl Trace {
    pub(crate) fn new(surface: Surface, started: Instant) -> Self {
        let mut trace = Self { surface, started, stamps: [None; Phase::COUNT] };
        trace.mark(Phase::Queued, started);
        trace
    }

    /// Keeps the first observation of each phase. Later changes belong to the same input only
    /// when they are the first ones.
    pub(crate) fn mark(&mut self, phase: Phase, at: Instant) {
        if at >= self.started {
            self.stamps[phase as usize].get_or_insert(at);
        }
    }

    pub(crate) fn rendered(&mut self, at: Instant) -> Done {
        let Some(total) = at.checked_duration_since(self.started) else { return Done::Pending };
        // Output after the expiry belongs to some other change, not to this input.
        if total > EXPIRY {
            return Done::Quiet;
        }
        let Some(applied) = self.stamps[Phase::Applied as usize] else { return Done::Pending };
        if applied > at {
            return Done::Pending;
        }
        self.mark(Phase::Rendered, at);
        if total < SLOW {
            return Done::Quiet;
        }
        let started = self.started;
        Done::Slow(SlowKey { surface: self.surface, total, elapsed: self.stamps.map(|stamp| stamp.filter(|stamp| *stamp <= at).map(|stamp| stamp.duration_since(started))) })
    }
}

#[derive(Default)]
pub(crate) struct Reporter {
    last: Option<Instant>,
    suppressed: u32,
}

impl Reporter {
    /// Returns how many slow keys were left out since the last line, when this one may be logged.
    fn admit(&mut self, now: Instant) -> Option<u32> {
        if self.last.is_some_and(|last| now.saturating_duration_since(last) < REPORT_INTERVAL) {
            self.suppressed += 1;
            return None;
        }
        self.last = Some(now);
        Some(std::mem::take(&mut self.suppressed))
    }
}

/// Records `phase` on the input waiting in `slot`, if any.
pub(crate) fn mark(slot: &Cell<Option<Trace>>, phase: Phase) {
    if let Some(mut trace) = slot.get() {
        let before = trace.stamps;
        trace.mark(phase, Instant::now());
        slot.set(Some(trace));
        if trace.stamps != before {
            follow(&trace);
        }
    }
}

/// Which terminal a slow key went to: its id and machine from its address, and whether an agent runs in it. Never
/// its title or text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    pub terminal: String,
    pub machine: String,
    pub agent: bool,
}

impl Source {
    pub(crate) fn terminal(address: &str, agent: bool) -> Self {
        let (machine, id) = crate::address::split(address);
        Source { terminal: id.to_owned(), machine: machine.unwrap_or(crate::daemon::LOCAL_MACHINE).to_owned(), agent }
    }
}

/// Settles the waiting input at a render. A pending input stays in `slot` until a later render. `source` is asked
/// only for a slow key.
pub(crate) fn finish(slot: &Cell<Option<Trace>>, at: Instant, source: impl FnOnce() -> Option<Source>) {
    let Some(mut trace) = slot.get() else { return };
    let done = trace.rendered(at);
    if done != Done::Pending {
        follow(&trace);
    }
    match done {
        Done::Pending => slot.set(Some(trace)),
        Done::Quiet => slot.set(None),
        Done::Slow(key) => {
            slot.set(None);
            report(key, source());
        }
    }
}

static PAUSES: Mutex<Reporter> = Mutex::new(Reporter { last: None, suppressed: 0 });

/// The oldest input the person still waits to see, kept until a frame with it is on screen. The UI thread sets and moves
/// it; the watch thread reads it, so an input that stalls while the UI thread is free still leaves a line. The slow-key
/// line cannot: it is written at the render, and a key whose echo never comes, or whose frame is drawn and never
/// presented, has no render to write it. The oldest, not the newest: a person keeps typing into a frozen window, and each
/// key would start the clock again.
#[derive(Clone, Debug)]
pub(crate) struct Open {
    trace: Trace,
    handed_on: Option<HandedOn>,
    source: Option<Source>,
    /// A printable key: a program shows it. A key such as an arrow at the end of a line prints nothing, so no output is
    /// no stall for it.
    expects_output: bool,
    told: bool,
    /// Asked for once.
    cpu: Option<Arc<Measurement>>,
}

/// An answer that the daemon still owes, or gave. An answer of None: it could not say.
#[derive(Debug, Default)]
struct Measurement {
    answer: Mutex<Option<Option<Measured>>>,
    answered: Condvar,
}

impl Measurement {
    fn settle(&self, answer: Option<Measured>) {
        *self.answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
        self.answered.notify_all();
    }

    fn wait(&self, patience: Duration) -> Option<Measured> {
        let answer = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
        let (answer, _) = self.answered.wait_timeout_while(answer, patience, |answer| answer.is_none()).unwrap_or_else(PoisonError::into_inner);
        answer.clone().flatten()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Measured {
    cpu: ProgramCpu,
    /// The latest that the window can have started, from the key. Past the stall, the numbers say nothing about it: the
    /// daemon asks the core first, which can wait for the same thing as the key.
    from: Duration,
}

/// The CPU time that the program in front of a terminal used while a key waited for its echo. About all of the window: the
/// program was busy. Next to none: it waited, for the key itself (something before it held the key) or for something else.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct ProgramCpu {
    program: String,
    cpu_ms: u64,
    window_ms: u64,
}

/// The frame a key went out as on its connection, and that connection's count of frames written: the core has the key
/// once the count reaches the frame (`core_client::Core::frames_written`).
#[derive(Clone, Debug)]
pub(crate) struct HandedOn {
    pub frame: u64,
    pub written: Arc<AtomicU64>,
}

/// Whether a program shows these typed bytes: text, not control keys or escape sequences.
pub(crate) fn prints(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(|b| *b >= 0x20 && *b != 0x7f)
}

#[cfg(not(test))]
fn with_open<R>(f: impl FnOnce(&mut Option<Open>) -> R) -> Option<R> {
    static OPEN: Mutex<Option<Open>> = Mutex::new(None);
    OPEN.lock().ok().map(|mut open| f(&mut open))
}

/// One a thread: tests run side by side, and each types into its own terminal.
#[cfg(test)]
fn with_open<R>(f: impl FnOnce(&mut Option<Open>) -> R) -> Option<R> {
    thread_local!(static OPEN: std::cell::RefCell<Option<Open>> = const { std::cell::RefCell::new(None) });
    Some(OPEN.with_borrow_mut(f))
}

static STALLS: Mutex<Reporter> = Mutex::new(Reporter { last: None, suppressed: 0 });

/// Records a new input. It becomes the one the person waits for unless an older input to the same place is still not on
/// screen: that one keeps its start, and this one's phases count for it too.
pub(crate) fn opened(trace: Trace, handed_on: Option<HandedOn>, source: Option<Source>, expects_output: bool) {
    let last_present = presents().map(|p| p.last);
    with_open(|open| {
        if let Some(old) = open.as_mut()
            && old.trace.surface == trace.surface
            && old.source == source
            && !old.told
            && trace.started.saturating_duration_since(old.trace.started) <= EXPIRY
            && !on_screen(old, last_present)
        {
            old.expects_output |= expects_output;
            return;
        }
        *open = Some(Open { trace, handed_on, source, expects_output, told: false, cpu: None });
    });
}

/// Drops the input waiting in `slot` and the open one of the terminal at `address`: it ended or left the screen, so no
/// frame will show it and nobody waits for one.
pub(crate) fn forget(slot: &Cell<Option<Trace>>, address: &str) {
    slot.set(None);
    let (machine, id) = crate::address::split(address);
    let machine = machine.unwrap_or(crate::daemon::LOCAL_MACHINE);
    with_open(|open| {
        // Not the whole source: whether an agent runs there can change after the key.
        if open.as_ref().and_then(|open| open.source.as_ref()).is_some_and(|source| source.terminal == id && source.machine == machine) {
            *open = None;
        }
    });
}

/// Whether the input's view rendered and, where the platform says, a frame was presented after that.
fn on_screen(open: &Open, last_present: Option<Option<Instant>>) -> bool {
    let Some(rendered) = open.trace.stamps[Phase::Rendered as usize] else { return false };
    last_present.is_none_or(|last| last.is_some_and(|at| at >= rendered))
}

/// Adds the phases of `trace` to the open input: a phase seen after a later input to the same place also came after the
/// open one. A phase the open input has keeps its first time.
fn follow(trace: &Trace) {
    with_open(|open| {
        let Some(open) = open.as_mut().filter(|o| o.trace.surface == trace.surface && trace.started >= o.trace.started) else { return };
        for (mine, theirs) in open.trace.stamps.iter_mut().zip(trace.stamps) {
            if mine.is_none() {
                *mine = theirs;
            }
        }
    });
}

/// Where an input that is not on screen stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stall {
    /// The key waits in the app's queue to the core: the core has not seen it.
    NotHandedOn,
    /// The core has the key and no output came back.
    NoEcho,
    /// The output (or the composer's edit) is in the view, and the view has not rendered since.
    NotRendered,
    /// The view rendered, and no window presented a frame since.
    NotPresented,
}

impl Stall {
    fn as_str(self) -> &'static str {
        match self {
            Stall::NotHandedOn => "not_handed_on",
            Stall::NoEcho => "no_echo",
            Stall::NotRendered => "not_rendered",
            Stall::NotPresented => "not_presented",
        }
    }
}

/// What the watch makes of the open input at `now`. `written` is the frames its connection has written, `presented` when a
/// window last presented a frame (None where the platform does not say). `Ok(None)`: still in time. `Err(())`: settled
/// or too old to blame, so forget it.
fn stall_of(open: &Open, now: Instant, written: Option<u64>, presented: Option<Option<Instant>>) -> Result<Option<Stall>, ()> {
    let trace = &open.trace;
    let age = now.saturating_duration_since(trace.started);
    if age > EXPIRY {
        return Err(());
    }
    let stamp = |phase: Phase| trace.stamps[phase as usize];
    let stall = if stamp(Phase::Rendered).is_some() {
        if on_screen(open, presented) {
            return Err(());
        }
        Stall::NotPresented
    } else if let Some(handed_on) = &open.handed_on
        && written.is_some_and(|written| written < handed_on.frame)
    {
        Stall::NotHandedOn
    } else if stamp(Phase::Applied).is_none() {
        if !open.expects_output {
            return Ok(None);
        }
        Stall::NoEcho
    } else {
        Stall::NotRendered
    };
    Ok((age >= SLOW && !open.told).then_some(stall))
}

/// The address of the terminal whose program to measure for the open input at `now`.
fn measure_now(open: &Open, now: Instant) -> Option<String> {
    let age = now.saturating_duration_since(open.trace.started);
    let waits_for_echo = open.expects_output && open.trace.stamps[Phase::Applied as usize].is_none();
    if open.cpu.is_some() || !waits_for_echo || !(MEASURE_AFTER..EXPIRY).contains(&age) {
        return None;
    }
    open.source.as_ref().map(|source| format!("{}/{}", source.machine, source.terminal))
}

/// Asks the terminal's daemon what its program uses now. None when that daemon cannot say.
fn measure(address: &str, key: Instant, call: impl FnOnce(&str, serde_json::Value) -> Result<serde_json::Value, ktrlr_proto::RpcError>) -> Option<Measured> {
    match call("debug.terminal_cpu", serde_json::json!({"terminal": address, "window_ms": MEASURE_WINDOW_MS})) {
        Ok(reply) => {
            let cpu: ProgramCpu = serde_json::from_value(reply).ok()?;
            let from = key.elapsed().saturating_sub(Duration::from_millis(cpu.window_ms));
            Some(Measured { cpu, from })
        }
        Err(e) => {
            tracing::debug!(error = %e.message, "cannot measure the program of a key that waits");
            None
        }
    }
}

/// One measurement at a time: a daemon that answers late must not gather a call for each key. The turn ends with its thread,
/// also when that never started.
struct MeasuringTurn;

static MEASURING: AtomicBool = AtomicBool::new(false);

impl MeasuringTurn {
    fn take() -> Option<Self> {
        (!MEASURING.swap(true, Ordering::AcqRel)).then_some(MeasuringTurn)
    }
}

impl Drop for MeasuringTurn {
    fn drop(&mut self) {
        MEASURING.store(false, Ordering::Release);
    }
}

/// Measures on a thread of its own, so neither the watch nor a stall's line waits longer than it wants to for the daemon.
fn start_measuring(address: String, key: Instant, measurement: Arc<Measurement>, turn: MeasuringTurn) {
    let run = {
        let measurement = Arc::clone(&measurement);
        move || {
            let _turn = turn;
            measurement.settle(measure(&address, key, crate::daemon::call));
        }
    };
    if std::thread::Builder::new().name("program-cpu".into()).spawn(run).is_err() {
        measurement.settle(None);
    }
}

/// An input that is not on screen, as the watch found it.
struct Stalled {
    open: Open,
    stall: Stall,
    open_ms: u64,
    since_present_ms: Option<u64>,
    presents_missed_for_ms: Option<u64>,
    presents_missed: Option<u64>,
    env: Environment,
    suppressed: u32,
}

impl Stalled {
    /// Writes the line, after at most `patience` for the measurement.
    fn log(&self, patience: Duration) {
        let Stalled { open, env, .. } = self;
        let ms = |phase: Phase| open.trace.stamps[phase as usize].map(|at| at.saturating_duration_since(open.trace.started).as_millis() as u64);
        let source = open.source.as_ref();
        let measured = open.cpu.as_ref().and_then(|cpu| cpu.wait(patience));
        let measured = measured.as_ref();
        tracing::warn!(
            surface = ?open.trace.surface,
            stall = self.stall.as_str(),
            open_ms = self.open_ms,
            write_queued_ms = ms(Phase::WriteQueued),
            applied_ms = ms(Phase::Applied),
            rendered_ms = ms(Phase::Rendered),
            since_present_ms = self.since_present_ms,
            presents_missed_for_ms = self.presents_missed_for_ms,
            presents_missed = self.presents_missed,
            load_1m = env.load_1m,
            memory_pressure = env.memory_pressure,
            busy_terminals = env.busy_terminals,
            suppressed = self.suppressed,
            terminal = source.map(|s| s.terminal.as_str()),
            machine = source.map(|s| s.machine.as_str()),
            agent = source.map(|s| s.agent),
            program = measured.map(|m| m.cpu.program.as_str()),
            program_cpu_ms = measured.map(|m| m.cpu.cpu_ms),
            program_cpu_window_ms = measured.map(|m| m.cpu.window_ms),
            program_cpu_from_ms = measured.map(|m| m.from.as_millis() as u64),
            "input not on screen while the UI thread is free"
        );
    }
}

/// Writes the lines of stalls off the watch thread, which must not wait for a measurement.
fn stall_logger() -> &'static Sender<Stalled> {
    static LOGGER: OnceLock<Sender<Stalled>> = OnceLock::new();
    LOGGER.get_or_init(|| {
        let (sender, stalls) = mpsc::channel::<Stalled>();
        // Without the thread, the sends fail and nothing is logged; the app still runs.
        let _ = std::thread::Builder::new().name("input-stalls".into()).spawn(move || stalls.into_iter().for_each(|stalled| stalled.log(MEASURE_PATIENCE)));
        sender
    })
}

/// Called by the watch thread at each look while the UI thread is free: logs, once, an input that has not reached the
/// screen in `SLOW`, and says where it stands. A pause of the UI thread has its own line.
pub(crate) fn look_for_stall() {
    let now = Instant::now();
    let mut to_measure = None;
    let stalled = with_open(|slot| {
        let open = slot.as_mut()?;
        if let Some(address) = measure_now(open, now)
            && let Some(turn) = MeasuringTurn::take()
        {
            to_measure = Some((address, open.trace.started, Arc::clone(open.cpu.insert(Arc::default())), turn));
        }
        // Read under the lock: a present that lands before the lock would make a key on screen look not presented.
        let presents = presents();
        let written = open.handed_on.as_ref().map(|h| h.written.load(Ordering::Acquire));
        match stall_of(open, now, written, presents.map(|p| p.last)) {
            Err(()) => {
                *slot = None;
                None
            }
            Ok(None) => None,
            Ok(Some(stall)) => {
                open.told = true;
                Some((open.clone(), stall, presents))
            }
        }
    });
    if let Some((address, key, measurement, turn)) = to_measure {
        start_measuring(address, key, measurement, turn);
    }
    let Some((open, stall, presents)) = stalled.flatten() else { return };
    let Some(suppressed) = STALLS.lock().ok().and_then(|mut r| r.admit(now)) else { return };
    let since = |at: Option<Instant>| at.map(|at| now.saturating_duration_since(at).as_millis() as u64);
    let _ = stall_logger().send(Stalled {
        stall,
        open_ms: now.saturating_duration_since(open.trace.started).as_millis() as u64,
        since_present_ms: presents.and_then(|p| since(p.last)),
        presents_missed_for_ms: presents.and_then(|p| since(p.missed_since)),
        presents_missed: presents.map(|p| p.missed),
        env: Environment::now(),
        suppressed,
        open,
    });
}

/// The stall the watch would log for this thread's open input after `age`, as if the core had every key.
#[cfg(test)]
pub(crate) fn stall_after(age: Duration) -> Option<Stall> {
    with_open(|open| open.as_ref().and_then(|open| stall_of(open, open.trace.started + age, None, None).ok().flatten())).flatten()
}

/// When the windows last presented a frame, where the platform says.
#[cfg(target_os = "macos")]
fn presents() -> Option<gpui_macos::Presents> {
    Some(gpui_macos::presents())
}

#[cfg(not(target_os = "macos"))]
fn presents() -> Option<Presents> {
    None
}

/// Stands in for `gpui_macos::Presents` where no platform reports presents.
#[cfg(not(target_os = "macos"))]
#[allow(dead_code, reason = "presents() never makes one here; it gives look_for_stall one type on every platform")]
#[derive(Clone, Copy)]
struct Presents {
    last: Option<Instant>,
    missed_since: Option<Instant>,
    missed: u64,
}

/// Frames named in a pause line: enough to reach the app's own code under a system call and its library.
const STACK_FRAMES: usize = 24;

/// Logs a UI thread pause that ended, with where the UI thread was held. Called from the watch thread.
/// `late` is how late the UI thread's own beat came: well under `blocked`, the watch was late and the UI was not.
/// `fire_late` is how late the beat's timer fired, off the UI thread: `late` less that is the wait for the UI thread.
pub(crate) fn pause(blocked: Duration, late: Duration, fire_late: Duration, samples: &[crate::ui_stack::Stack]) {
    let Ok(mut reporter) = PAUSES.lock() else { return };
    let Some(suppressed) = reporter.admit(Instant::now()) else { return };
    drop(reporter);
    let env = Environment::now();
    let held = held_in(samples);
    tracing::warn!(
        blocked_ms = blocked.as_millis() as u64,
        late_ms = late.as_millis() as u64,
        fire_late_ms = fire_late.as_millis() as u64,
        load_1m = env.load_1m,
        memory_pressure = env.memory_pressure,
        busy_terminals = env.busy_terminals,
        suppressed,
        samples = held.samples as u64,
        idle = held.idle as u64,
        same = held.same as u64,
        stack = ?held.stack,
        "the UI thread paused"
    );
}

/// Where the UI thread was over `samples`, its stack cut to the frames a log line names.
pub(crate) fn held_in(samples: &[crate::ui_stack::Stack]) -> crate::ui_stack::Held {
    crate::ui_stack::held_in(samples, STACK_FRAMES)
}

/// Hands one slow key to the logger thread. The UI thread never writes the log itself: app.log is a file.
pub(crate) fn report(key: SlowKey, source: Option<Source>) {
    let _ = logger().send((key, source));
}

fn logger() -> &'static Sender<(SlowKey, Option<Source>)> {
    static LOGGER: OnceLock<Sender<(SlowKey, Option<Source>)>> = OnceLock::new();
    LOGGER.get_or_init(|| {
        let (sender, keys) = mpsc::channel::<(SlowKey, Option<Source>)>();
        // Without the thread, the sends fail and nothing is logged; the app still runs.
        let _ = std::thread::Builder::new().name("input-latency".into()).spawn(move || {
            let mut reporter = Reporter::default();
            for (key, source) in keys {
                if let Some(suppressed) = reporter.admit(Instant::now()) {
                    log_slow(&key, source.as_ref(), suppressed);
                }
            }
        });
        sender
    })
}

fn log_slow(key: &SlowKey, source: Option<&Source>, suppressed: u32) {
    let ms = |phase: Phase| key.elapsed[phase as usize].map(|d| d.as_millis() as u64);
    let env = Environment::now();
    tracing::warn!(
        surface = ?key.surface,
        total_ms = key.total.as_millis() as u64,
        write_queued_ms = ms(Phase::WriteQueued),
        applied_ms = ms(Phase::Applied),
        rendered_ms = ms(Phase::Rendered),
        load_1m = env.load_1m,
        memory_pressure = env.memory_pressure,
        busy_terminals = env.busy_terminals,
        suppressed,
        terminal = source.map(|s| s.terminal.as_str()),
        machine = source.map(|s| s.machine.as_str()),
        agent = source.map(|s| s.agent),
        "slow key to drawn text"
    );
}

static OUTPUT_AT: Mutex<BTreeMap<u64, Instant>> = Mutex::new(BTreeMap::new());

/// Records that the terminal `terminal` printed now. Only the UI thread calls this.
pub(crate) fn note_output(terminal: u64) {
    let now = Instant::now();
    let Ok(mut outputs) = OUTPUT_AT.lock() else { return };
    outputs.insert(terminal, now);
    outputs.retain(|_, at| now.duration_since(*at) < FORGET_AFTER);
}

fn busy_in(outputs: &BTreeMap<u64, Instant>, now: Instant) -> usize {
    outputs.values().filter(|at| now.duration_since(**at) < BUSY_WINDOW).count()
}

/// The numbers that say whether this Mac was busy. Each is None where the system does not report it.
struct Environment {
    load_1m: Option<f64>,
    memory_pressure: Option<&'static str>,
    busy_terminals: usize,
}

impl Environment {
    fn now() -> Self {
        let busy_terminals = OUTPUT_AT.lock().map_or(0, |outputs| busy_in(&outputs, Instant::now()));
        Environment { load_1m: load_1m(), memory_pressure: memory_pressure(), busy_terminals }
    }
}

#[cfg(target_os = "macos")]
fn memory_pressure() -> Option<&'static str> {
    let mut level: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>();
    // SAFETY: the name is a NUL-terminated C string, and the buffer and its length hold one c_int.
    let rc = unsafe { libc::sysctlbyname(c"kern.memorystatus_vm_pressure_level".as_ptr(), (&mut level as *mut libc::c_int).cast(), &mut len, std::ptr::null_mut(), 0) };
    if rc != 0 {
        return None;
    }
    Some(match level {
        1 => "normal",
        2 => "warn",
        4 => "critical",
        _ => "unknown",
    })
}

#[cfg(not(target_os = "macos"))]
fn memory_pressure() -> Option<&'static str> {
    None
}

#[cfg(unix)]
fn load_1m() -> Option<f64> {
    let mut load = [0f64; 1];
    // SAFETY: getloadavg writes at most `nelem` values into the buffer, which holds one.
    let n = unsafe { libc::getloadavg(load.as_mut_ptr(), 1) };
    (n == 1).then_some(load[0])
}

#[cfg(not(unix))]
fn load_1m() -> Option<f64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    fn open_key(start: Instant, frame: u64) -> Open {
        let handed_on = HandedOn { frame, written: Arc::new(AtomicU64::new(0)) };
        Open { trace: Trace::new(Surface::Terminal, start), handed_on: Some(handed_on), source: Some(Source::terminal("box/t7", true)), expects_output: true, told: false, cpu: None }
    }

    #[test]
    fn a_key_with_no_echo_has_its_program_measured_once_before_it_is_a_stall() {
        let start = Instant::now();
        let mut open = open_key(start, 1);
        assert_eq!(measure_now(&open, after(start, 20)), None, "most keys have their echo by then");
        assert_eq!(measure_now(&open, after(start, 100)).as_deref(), Some("box/t7"), "asked by the address of its machine");
        open.expects_output = false;
        assert_eq!(measure_now(&open, after(start, 100)), None, "nothing to wait for");
        open.expects_output = true;
        open.cpu = Some(Arc::default());
        assert_eq!(measure_now(&open, after(start, 200)), None, "asked already");
        open.cpu = None;
        open.trace.mark(Phase::Applied, after(start, 90));
        assert_eq!(measure_now(&open, after(start, 100)), None, "the program answered");
    }

    #[test]
    fn a_measurement_takes_the_daemons_answer_and_does_without_one() {
        let answer = |method: &str, params: serde_json::Value| {
            assert_eq!((method, params["terminal"].as_str()), ("debug.terminal_cpu", Some("box/t7")));
            Ok(serde_json::json!({"machine": "box", "program": "claude", "cpu_ms": 190, "window_ms": 203}))
        };
        let measured = measure("box/t7", Instant::now() - Duration::from_secs(3), answer).unwrap();
        assert_eq!(measured.cpu, ProgramCpu { program: "claude".into(), cpu_ms: 190, window_ms: 203 });
        assert!(measured.from >= Duration::from_millis(2_797), "a window long after the key says so: {measured:?}");
        let refuse = |_: &str, _: serde_json::Value| Err(ktrlr_proto::RpcError::new(ktrlr_proto::ErrorKind::Unavailable, "no"));
        assert_eq!(measure("box/t7", Instant::now(), refuse), None);
    }

    #[test]
    fn a_stall_has_its_line_with_the_program_and_also_when_the_daemon_never_answers() {
        let line = |measurement: Measurement| {
            let mut open = open_key(Instant::now(), 1);
            open.cpu = Some(Arc::new(measurement));
            let stalled = Stalled { open, stall: Stall::NoEcho, open_ms: 260, since_present_ms: None, presents_missed_for_ms: None, presents_missed: None, env: Environment::now(), suppressed: 0 };
            crate::app_log::logged(|| stalled.log(Duration::from_millis(1)))
        };
        let answered = Measurement::default();
        answered.settle(Some(Measured { cpu: ProgramCpu { program: "claude".into(), cpu_ms: 190, window_ms: 203 }, from: Duration::from_millis(104) }));
        let with = line(answered);
        assert!(with.contains(r#"program="claude" program_cpu_ms=190 program_cpu_window_ms=203 program_cpu_from_ms=104"#), "{with}");
        let without = line(Measurement::default());
        assert!(without.contains(r#"stall="no_echo" open_ms=260"#) && !without.contains("program"), "{without}");
    }

    #[test]
    fn a_key_that_prints_nothing_is_no_stall_while_its_output_is_missing() {
        let start = Instant::now();
        let mut open = open_key(start, 1);
        open.expects_output = false;
        assert_eq!(stall_of(&open, after(start, 300), Some(1), None), Ok(None));
        assert!(prints(b"a") && prints("é".as_bytes()));
        assert!(!prints(b"\x1b[A") && !prints(b"\r") && !prints(b"\x7f"));
    }

    #[test]
    fn a_stalled_key_names_the_hop_it_waits_on() {
        let start = Instant::now();
        let mut open = open_key(start, 5);
        let at = after(start, 300);
        assert_eq!(stall_of(&open, after(start, 200), Some(4), None), Ok(None), "in time");
        assert_eq!(stall_of(&open, at, Some(4), None), Ok(Some(Stall::NotHandedOn)), "frame 5 is not written");
        assert_eq!(stall_of(&open, at, Some(5), None), Ok(Some(Stall::NoEcho)));
        open.trace.mark(Phase::Applied, after(start, 20));
        assert_eq!(stall_of(&open, at, Some(5), None), Ok(Some(Stall::NotRendered)));
        open.told = true;
        assert_eq!(stall_of(&open, at, Some(5), None), Ok(None), "told once");
    }

    #[test]
    fn a_rendered_key_waits_for_a_presented_frame_where_the_platform_says() {
        let start = Instant::now();
        let mut open = open_key(start, 1);
        open.trace.mark(Phase::Applied, after(start, 20));
        open.trace.mark(Phase::Rendered, after(start, 30));
        let at = after(start, 300);
        assert_eq!(stall_of(&open, at, Some(1), Some(Some(after(start, 10)))), Ok(Some(Stall::NotPresented)));
        assert_eq!(stall_of(&open, at, Some(1), Some(None)), Ok(Some(Stall::NotPresented)), "nothing presented yet");
        assert_eq!(stall_of(&open, at, Some(1), Some(Some(after(start, 40)))), Err(()), "on screen: settled");
        assert_eq!(stall_of(&open, at, Some(1), None), Err(()), "no present to wait for on this platform");
    }

    #[test]
    fn an_input_too_old_to_blame_is_forgotten() {
        let start = Instant::now();
        assert_eq!(stall_of(&open_key(start, 1), after(start, 5_001), Some(0), None), Err(()));
    }

    #[test]
    fn a_slow_terminal_key_keeps_first_observations_and_no_guessed_hops() {
        let start = Instant::now();
        let mut trace = Trace::new(Surface::Terminal, start);
        trace.mark(Phase::WriteQueued, after(start, 2));
        trace.mark(Phase::Applied, after(start, 220));
        trace.mark(Phase::Applied, after(start, 230));
        let Done::Slow(key) = trace.rendered(after(start, 260)) else { panic!("expected a slow key") };
        assert_eq!(key.surface, Surface::Terminal);
        assert_eq!(key.total, Duration::from_millis(260));
        assert_eq!(key.elapsed, [0, 2, 220, 260].map(|ms| Some(Duration::from_millis(ms))));
    }

    #[test]
    fn a_composer_edit_has_no_write_hop() {
        let start = Instant::now();
        let mut trace = Trace::new(Surface::Composer, start);
        trace.mark(Phase::Applied, after(start, 1));
        let Done::Slow(key) = trace.rendered(after(start, 250)) else { panic!("expected a slow key") };
        assert_eq!(key.elapsed[Phase::WriteQueued as usize], None);
        assert_eq!(key.elapsed[Phase::Applied as usize], Some(Duration::from_millis(1)));
    }

    #[test]
    fn a_fast_key_is_quiet_and_a_render_before_output_keeps_waiting() {
        let start = Instant::now();
        let mut trace = Trace::new(Surface::Terminal, start);
        assert_eq!(trace.rendered(after(start, 100)), Done::Pending);
        trace.mark(Phase::Applied, after(start, 120));
        assert_eq!(trace.rendered(after(start, 130)), Done::Quiet);
    }

    #[test]
    fn a_render_before_the_change_time_is_not_a_result() {
        let start = Instant::now();
        let mut trace = Trace::new(Surface::Composer, start);
        trace.mark(Phase::Applied, after(start, 300));
        assert_eq!(trace.rendered(after(start, 290)), Done::Pending);
        assert!(matches!(trace.rendered(after(start, 310)), Done::Slow(_)));
    }

    #[test]
    fn input_that_never_changes_the_view_expires_instead_of_blaming_later_output() {
        let start = Instant::now();
        let mut trace = Trace::new(Surface::Terminal, start);
        assert_eq!(trace.rendered(after(start, 5_001)), Done::Quiet);
    }

    #[test]
    fn a_terminal_is_busy_only_while_it_prints() {
        let start = Instant::now();
        let outputs = BTreeMap::from([(1, after(start, 0)), (2, after(start, 1_500))]);
        assert_eq!(busy_in(&outputs, after(start, 1_600)), 2);
        assert_eq!(busy_in(&outputs, after(start, 2_500)), 1);
        assert_eq!(busy_in(&outputs, after(start, 3_500)), 0);
    }

    #[test]
    fn output_long_after_the_input_does_not_blame_the_input() {
        let start = Instant::now();
        let mut trace = Trace::new(Surface::Terminal, start);
        trace.mark(Phase::Applied, after(start, 4_000));
        assert_eq!(trace.rendered(after(start, 6_000)), Done::Quiet);
    }

    #[test]
    fn a_slow_key_names_its_terminal_and_machine_but_no_text() {
        assert_eq!(Source::terminal("box/t7", true), Source { terminal: "t7".into(), machine: "box".into(), agent: true });
        assert_eq!(Source::terminal("t3", false), Source { terminal: "t3".into(), machine: "local".into(), agent: false });
        assert_eq!(Source::terminal("local/t3", false).machine, "local");
    }

    #[test]
    fn reports_are_rate_limited_and_count_what_was_left_out() {
        let start = Instant::now();
        let mut reporter = Reporter::default();
        assert_eq!(reporter.admit(start), Some(0));
        assert_eq!(reporter.admit(after(start, 1_000)), None);
        assert_eq!(reporter.admit(after(start, 2_000)), None);
        assert_eq!(reporter.admit(after(start, REPORT_INTERVAL.as_millis() as u64)), Some(2));
    }
}
