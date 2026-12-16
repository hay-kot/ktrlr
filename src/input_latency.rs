//! Times the path from a key press (or a composer edit) to the first frame that shows it.
//! Only instants are kept. A hop that was not observed stays unknown, because an app-side trace
//! sees a round trip, not the core, pty and program separately.

use std::cell::Cell;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SLOW: Duration = Duration::from_millis(250);
/// Input that no output or render followed within this time is dropped, so a late frame is not
/// blamed on an old key.
const EXPIRY: Duration = Duration::from_secs(5);
const REPORT_INTERVAL: Duration = Duration::from_secs(10);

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
        let Some(applied) = self.stamps[Phase::Applied as usize] else {
            return if total > EXPIRY { Done::Quiet } else { Done::Pending };
        };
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

static REPORTER: Mutex<Reporter> = Mutex::new(Reporter { last: None, suppressed: 0 });

/// Records `phase` on the input waiting in `slot`, if any.
pub(crate) fn mark(slot: &Cell<Option<Trace>>, phase: Phase) {
    if let Some(mut trace) = slot.get() {
        trace.mark(phase, Instant::now());
        slot.set(Some(trace));
    }
}

/// Settles the waiting input at a render. A pending input stays in `slot` until a later render.
pub(crate) fn finish(slot: &Cell<Option<Trace>>, at: Instant) {
    let Some(mut trace) = slot.get() else { return };
    match trace.rendered(at) {
        Done::Pending => slot.set(Some(trace)),
        Done::Quiet => slot.set(None),
        Done::Slow(key) => {
            slot.set(None);
            report(&key);
        }
    }
}

static PAUSES: Mutex<Reporter> = Mutex::new(Reporter { last: None, suppressed: 0 });

/// Logs a UI thread pause that ended. Called from the watch thread.
pub(crate) fn pause(blocked: Duration) {
    let Ok(mut reporter) = PAUSES.lock() else { return };
    let Some(suppressed) = reporter.admit(Instant::now()) else { return };
    tracing::warn!(blocked_ms = blocked.as_millis() as u64, load_1m = load_1m(), suppressed, "the UI thread paused");
}

/// Logs one slow key. Only the UI thread calls this, so the lock is never contended.
pub(crate) fn report(key: &SlowKey) {
    let Ok(mut reporter) = REPORTER.lock() else { return };
    let Some(suppressed) = reporter.admit(Instant::now()) else { return };
    let ms = |phase: Phase| key.elapsed[phase as usize].map(|d| d.as_millis() as u64);
    tracing::warn!(
        surface = ?key.surface,
        total_ms = key.total.as_millis() as u64,
        write_queued_ms = ms(Phase::WriteQueued),
        applied_ms = ms(Phase::Applied),
        rendered_ms = ms(Phase::Rendered),
        load_1m = load_1m(),
        suppressed,
        "slow key to drawn text"
    );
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
    fn reports_are_rate_limited_and_count_what_was_left_out() {
        let start = Instant::now();
        let mut reporter = Reporter::default();
        assert_eq!(reporter.admit(start), Some(0));
        assert_eq!(reporter.admit(after(start, 1_000)), None);
        assert_eq!(reporter.admit(after(start, 2_000)), None);
        assert_eq!(reporter.admit(after(start, REPORT_INTERVAL.as_millis() as u64)), Some(2));
    }
}
