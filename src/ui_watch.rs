//! Notices when the UI thread stops answering. A timer on the UI thread beats; a thread of its own checks the beat.
//! A pause of `PAUSE` or more is logged when the UI thread answers again. A stall of `STALLED` is logged once, while it lasts.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use gpui::App;

use crate::input_latency;

/// The beat is also the look's resolution: a pause is measured to within one beat.
const BEAT: Duration = Duration::from_millis(100);
const PAUSE: Duration = Duration::from_millis(250);
const STALLED: Duration = Duration::from_secs(5);

static UI_THREAD: OnceLock<ThreadId> = OnceLock::new();
static BEATS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, PartialEq)]
enum News {
    Paused(Duration),
    Stalled(Duration),
    Back(Duration),
}

struct Detector {
    beats: u64,
    last_beat: Instant,
    last_look: Instant,
    told: bool,
}

impl Detector {
    fn new(now: Instant) -> Self {
        Detector { beats: 0, last_beat: now, last_look: now, told: false }
    }

    fn look(&mut self, now: Instant, beats: u64) -> Option<News> {
        // macOS naps a hidden app and slows its timers, this thread's as well: a late look says nothing about the UI.
        let napped = now - self.last_look > BEAT * 3;
        self.last_look = now;
        let blocked = now - self.last_beat;
        if beats != self.beats || (napped && !self.told) {
            self.beats = beats;
            self.last_beat = now;
            if std::mem::take(&mut self.told) {
                return Some(News::Back(blocked));
            }
            return (!napped && blocked >= PAUSE).then_some(News::Paused(blocked));
        }
        if self.told || blocked < STALLED {
            return None;
        }
        self.told = true;
        Some(News::Stalled(blocked))
    }
}

/// Starts the watch. Call once, on the UI thread.
pub fn start(cx: &mut App) {
    if UI_THREAD.set(std::thread::current().id()).is_err() {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            BEATS.fetch_add(1, Ordering::Relaxed);
            cx.background_executor().timer(BEAT).await;
        }
    })
    .detach();
    let started = std::thread::Builder::new().name("ui-watch".into()).spawn(|| {
        let mut detector = Detector::new(Instant::now());
        loop {
            std::thread::sleep(BEAT);
            match detector.look(Instant::now(), BEATS.load(Ordering::Relaxed)) {
                Some(News::Paused(blocked)) => input_latency::pause(blocked),
                Some(News::Stalled(blocked)) => tracing::warn!(blocked_ms = blocked.as_millis() as u64, "the UI thread does not answer"),
                Some(News::Back(blocked)) => tracing::warn!(blocked_ms = blocked.as_millis() as u64, "the UI thread answers again"),
                None => {}
            }
        }
    });
    if let Err(e) = started {
        tracing::warn!("cannot start the UI watch: {e}");
    }
}

pub fn on_ui_thread() -> bool {
    UI_THREAD.get() == Some(&std::thread::current().id())
}

/// Logs a daemon call made on the UI thread: the window cannot draw or take a click until it ends.
pub fn off_ui_thread(method: &str) {
    if on_ui_thread() {
        tracing::warn!(method, "a daemon call runs on the UI thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn a_pause_from_the_threshold_on_is_reported_when_the_beat_returns() {
        let start = Instant::now();
        let mut detector = Detector::new(start);
        assert_eq!(detector.look(at(start, 100), 1), None);
        assert_eq!(detector.look(at(start, 200), 1), None);
        assert_eq!(detector.look(at(start, 300), 1), None);
        assert_eq!(detector.look(at(start, 400), 2), Some(News::Paused(Duration::from_millis(300))));
    }

    #[test]
    fn a_shorter_pause_is_not_reported() {
        let start = Instant::now();
        let mut detector = Detector::new(start);
        assert_eq!(detector.look(at(start, 100), 1), None);
        assert_eq!(detector.look(at(start, 300), 2), None);
    }

    #[test]
    fn a_stall_is_told_once_and_again_when_it_ends() {
        let start = Instant::now();
        let mut detector = Detector::new(start);
        assert_eq!(detector.look(at(start, 100), 1), None);
        let news: Vec<_> = (2..=60).filter_map(|i| detector.look(at(start, i * 100), 1)).collect();
        assert_eq!(news, [News::Stalled(STALLED)]);
        assert_eq!(detector.look(at(start, 6_100), 2), Some(News::Back(Duration::from_millis(6_000))));
        assert_eq!(detector.look(at(start, 6_200), 3), None);
    }

    #[test]
    fn a_nap_of_the_whole_app_is_no_pause_and_no_stall() {
        let start = Instant::now();
        let mut detector = Detector::new(start);
        assert_eq!(detector.look(at(start, 100), 1), None);
        assert_eq!(detector.look(at(start, 600_000), 1), None);
        assert_eq!(detector.look(at(start, 600_100), 1), None);
    }
}
