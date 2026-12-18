// HERDR: `CAMetalLayer.nextDrawable` blocks its caller for up to a second when every drawable
// of the layer's pool is still waiting to reach the screen, and gpui calls it on the UI thread.
// While the window server holds them (Mission Control, a busy compositor), typed keys and
// terminal output waited 250 ms to 2 s. The renderer asks this gate first and skips a present
// that would block, so the UI thread keeps working and the frame is presented on a later tick.
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// The renderer sets the layer's `maximumDrawableCount` to this.
pub(crate) const MAXIMUM_DRAWABLE_COUNT: usize = 3;
/// The drawable on screen stays the window server's until the next one replaces it, so the pool
/// has a free drawable only while fewer than the rest wait to be presented.
const UNPRESENTED_LIMIT: usize = MAXIMUM_DRAWABLE_COUNT - 1;
/// A present handler that never runs would keep the gate shut for good. Past this, the gate
/// opens and `nextDrawable` waits as it did before (it gives up by itself after a second).
const GIVE_UP_AFTER: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct DrawableGate {
    unpresented: Arc<AtomicUsize>,
    shut_since: Option<Instant>,
}

impl DrawableGate {
    /// Whether `nextDrawable` can return without waiting for the window server.
    pub(crate) fn may_acquire(&mut self, now: Instant) -> bool {
        if self.unpresented.load(Ordering::Acquire) < UNPRESENTED_LIMIT {
            self.shut_since = None;
            return true;
        }
        let since = *self.shut_since.get_or_insert(now);
        if now.duration_since(since) < GIVE_UP_AFTER {
            return false;
        }
        self.shut_since = None;
        self.unpresented.store(0, Ordering::Release);
        true
    }

    /// Counts a drawable about to be presented. Call the returned function once it is on screen
    /// or dropped (Metal's presented handler runs for both).
    pub(crate) fn presenting(&self) -> impl Fn() + Send + Sync + 'static {
        self.unpresented.fetch_add(1, Ordering::AcqRel);
        let unpresented = self.unpresented.clone();
        move || {
            // Saturates: a give-up reset may already have cleared this drawable.
            let mut count = unpresented.load(Ordering::Acquire);
            while count > 0 {
                match unpresented.compare_exchange_weak(
                    count,
                    count - 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break,
                    Err(now) => count = now,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn the_gate_shuts_only_when_every_free_drawable_waits_for_the_screen() {
        let start = Instant::now();
        let mut gate = DrawableGate::default();
        let first = gate.presenting();
        assert!(
            gate.may_acquire(start),
            "one waiting drawable leaves one free"
        );
        let second = gate.presenting();
        assert!(
            !gate.may_acquire(start),
            "two waiting and one on screen leave none"
        );
        first();
        assert!(
            gate.may_acquire(at(start, 16)),
            "a drawable that reached the screen frees one"
        );
        second();
    }

    #[test]
    fn a_shut_gate_gives_up_after_a_second_and_late_handlers_do_not_underflow() {
        let start = Instant::now();
        let mut gate = DrawableGate::default();
        let presented = [gate.presenting(), gate.presenting()];
        assert!(!gate.may_acquire(start));
        assert!(!gate.may_acquire(at(start, 999)));
        assert!(
            gate.may_acquire(at(start, 1_000)),
            "a lost handler must not hold the window still"
        );
        for done in &presented {
            done();
        }
        assert!(gate.may_acquire(at(start, 1_001)));
        let _third = gate.presenting();
        let _fourth = gate.presenting();
        assert!(
            !gate.may_acquire(at(start, 1_002)),
            "the count still works after a reset"
        );
    }

    #[test]
    fn the_give_up_clock_starts_again_after_the_gate_opens() {
        let start = Instant::now();
        let mut gate = DrawableGate::default();
        let first = gate.presenting();
        let _second = gate.presenting();
        assert!(!gate.may_acquire(start));
        first();
        assert!(gate.may_acquire(at(start, 900)));
        let _third = gate.presenting();
        assert!(
            !gate.may_acquire(at(start, 1_500)),
            "a new wait gets its own second"
        );
    }
}
