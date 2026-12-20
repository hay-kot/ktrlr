// HERDR: when this process last put a frame on screen, and since when its presents are skipped
// (A5 skips a present that would wait for a drawable). A frame drawn but not presented looks like a
// freeze while the UI thread is free; the app reads this to name that case when typing stalls.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static EPOCH: OnceLock<Instant> = OnceLock::new();
/// Microseconds after EPOCH, plus one so that zero means never.
static LAST_PRESENT_US: AtomicU64 = AtomicU64::new(0);
static MISSED_SINCE_US: AtomicU64 = AtomicU64::new(0);
static MISSED: AtomicU64 = AtomicU64::new(0);

/// What the windows of this process last did with their frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Presents {
    /// The last frame any window presented.
    pub last: Option<Instant>,
    /// The first present skipped since then, while presents are being skipped.
    pub missed_since: Option<Instant>,
    /// Presents skipped since the process started.
    pub missed: u64,
}

fn stamp(at: Instant) -> u64 {
    let epoch = *EPOCH.get_or_init(|| at);
    at.saturating_duration_since(epoch).as_micros() as u64 + 1
}

fn instant(stamp: u64) -> Option<Instant> {
    let epoch = EPOCH.get()?;
    (stamp != 0).then(|| *epoch + Duration::from_micros(stamp - 1))
}

/// Called after each draw of a window: `missed` when its present was skipped.
pub(crate) fn note_draw(missed: bool, at: Instant) {
    let now = stamp(at);
    if missed {
        MISSED.fetch_add(1, Ordering::Relaxed);
        let _ = MISSED_SINCE_US.compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire);
    } else {
        LAST_PRESENT_US.store(now, Ordering::Release);
        MISSED_SINCE_US.store(0, Ordering::Release);
    }
}

/// When this process last presented a frame, and since when its presents are skipped.
pub fn presents() -> Presents {
    Presents {
        last: instant(LAST_PRESENT_US.load(Ordering::Acquire)),
        missed_since: instant(MISSED_SINCE_US.load(Ordering::Acquire)),
        missed: MISSED.load(Ordering::Relaxed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skipped_present_is_missed_until_the_next_present() {
        let start = Instant::now();
        note_draw(false, start);
        note_draw(true, start + Duration::from_millis(10));
        note_draw(true, start + Duration::from_millis(20));
        let p = presents();
        assert_eq!(p.last, Some(start));
        assert_eq!(p.missed_since, Some(start + Duration::from_millis(10)));
        assert_eq!(p.missed, 2);
        note_draw(false, start + Duration::from_millis(30));
        let p = presents();
        assert_eq!(p.last, Some(start + Duration::from_millis(30)));
        assert_eq!(p.missed_since, None);
    }
}
