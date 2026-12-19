//! Times the path from a key press (or a composer edit) to the first frame that shows it.
//! Only instants are kept. A hop that was not observed stays unknown, because an app-side trace
//! sees a round trip, not the core, pty and program separately.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const SLOW: Duration = Duration::from_millis(250);
/// Input that no output or render followed within this time is dropped, so a late frame is not
/// blamed on an old key.
const EXPIRY: Duration = Duration::from_secs(5);
const REPORT_INTERVAL: Duration = Duration::from_secs(10);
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
    /// The first change after the input reached the view: output applied, or the composer edit applied.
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
        trace.mark(phase, Instant::now());
        slot.set(Some(trace));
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
    match trace.rendered(at) {
        Done::Pending => slot.set(Some(trace)),
        Done::Quiet => slot.set(None),
        Done::Slow(key) => {
            slot.set(None);
            report(key, source());
        }
    }
}

static PAUSES: Mutex<Reporter> = Mutex::new(Reporter { last: None, suppressed: 0 });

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
