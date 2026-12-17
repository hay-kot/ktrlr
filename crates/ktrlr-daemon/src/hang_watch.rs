use std::sync::Arc;
use std::sync::TryLockError;
use std::time::{Duration, Instant};

use crate::Inner;

const PROBE_INTERVAL: Duration = Duration::from_secs(1);
const STALL_AFTER: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Detector {
    blocked_since: Option<Instant>,
    captured: bool,
}

impl Detector {
    fn observe(&mut self, now: Instant, available: bool, threshold: Duration) -> Option<Duration> {
        if available {
            self.blocked_since = None;
            self.captured = false;
            return None;
        }
        let since = *self.blocked_since.get_or_insert(now);
        let blocked = now.duration_since(since);
        if blocked < threshold || self.captured {
            return None;
        }
        self.captured = true;
        Some(blocked)
    }
}

pub(crate) fn start(inner: &Arc<Inner>) {
    let reach = Arc::downgrade(inner);
    let started = std::thread::Builder::new().name("daemon-hang-watch".into()).spawn(move || {
        let mut detector = Detector::default();
        while let Some(inner) = reach.upgrade() {
            inner.nap(PROBE_INTERVAL);
            if inner.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            inner.running_ops.report(Instant::now());
            let available = match inner.state.try_lock() {
                Ok(_) | Err(TryLockError::Poisoned(_)) => true,
                Err(TryLockError::WouldBlock) => false,
            };
            let Some(blocked) = detector.observe(Instant::now(), available, STALL_AFTER) else { continue };
            tracing::warn!(blocked_ms = blocked.as_millis() as u64, "daemon state lock has not been available");
            match crate::debug_profile::capture_hang(&inner) {
                Ok(Some(file)) => tracing::warn!(blocked_ms = blocked.as_millis() as u64, file = %file.display(), "captured daemon hang profile"),
                Ok(None) => {}
                Err(error) => tracing::warn!(blocked_ms = blocked.as_millis() as u64, %error, "cannot capture daemon hang profile"),
            }
        }
    });
    if let Err(error) = started {
        tracing::warn!(%error, "cannot start daemon hang watchdog");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_capture_is_requested_per_continuous_stall() {
        let start = Instant::now();
        let threshold = Duration::from_secs(30);
        let mut detector = Detector::default();

        assert_eq!(detector.observe(start, false, threshold), None);
        assert_eq!(detector.observe(start + threshold - Duration::from_millis(1), false, threshold), None);
        assert_eq!(detector.observe(start + threshold, false, threshold), Some(threshold));
        assert_eq!(detector.observe(start + threshold * 2, false, threshold), None);
    }

    #[test]
    fn an_available_probe_rearms_the_detector() {
        let start = Instant::now();
        let threshold = Duration::from_secs(30);
        let mut detector = Detector::default();

        assert_eq!(detector.observe(start, false, threshold), None);
        assert_eq!(detector.observe(start + threshold, false, threshold), Some(threshold));
        assert_eq!(detector.observe(start + threshold + Duration::from_secs(1), true, threshold), None);
        assert_eq!(detector.observe(start + threshold + Duration::from_secs(2), false, threshold), None);
        assert_eq!(detector.observe(start + threshold * 2 + Duration::from_secs(2), false, threshold), Some(threshold));
    }
}
