//! Notices when the UI thread stops answering. A timer on the UI thread beats; a thread of its own checks the beat.
//! A pause of `PAUSE` or more is logged when the UI thread answers again, with the stack it was held in. A stall of
//! `STALLED` is logged once, while it lasts. Shorter pauses are counted, and the count is logged once a minute.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use gpui::App;

use crate::{app_log, input_latency};

/// The beat is also the look's resolution: a pause is measured to within one beat.
const BEAT: Duration = Duration::from_millis(100);
const PAUSE: Duration = Duration::from_millis(250);
const STALLED: Duration = Duration::from_secs(5);
/// Once a beat is missed, the watch looks this often, so a pause gets several samples and a closer measure.
const CLOSE_LOOK: Duration = Duration::from_millis(25);
/// Samples start this long after the last beat: the UI thread is then 50 ms late, which a normal beat never is.
const SAMPLE_FROM: Duration = Duration::from_millis(150);
/// The first samples of a pause, about half a second of it. Longer pauses mostly stay where they started.
const MAX_SAMPLES: usize = 20;
/// A beat this late is a short pause: felt while typing, below `PAUSE`.
const SHORT_PAUSE: Duration = Duration::from_millis(100);
const SHORT_PAUSE_REPORT: Duration = Duration::from_secs(60);
/// The sample covers the start of a stall; `sample` writes its report after this long.
const SAMPLE_SECONDS: u32 = 3;
const KEEP_SAMPLES: usize = 5;
/// `sample` ends by itself after SAMPLE_SECONDS; past this it is stuck, and the watch must go on.
const SAMPLE_LIMIT: Duration = Duration::from_secs(20);

static UI_THREAD: OnceLock<ThreadId> = OnceLock::new();
static BEATS: AtomicU64 = AtomicU64::new(0);
static SHORT_PAUSES: AtomicU64 = AtomicU64::new(0);
/// The latest beat since the watch last saw one, in microseconds, as the UI thread measured it. Under load the watch
/// thread itself can look late, which `blocked` counts and this does not.
static MOST_LATE_US: AtomicU64 = AtomicU64::new(0);
static LONG_PAUSES: AtomicU64 = AtomicU64::new(0);
/// The latest the beat's timer fired since the watch last saw a beat, in microseconds. The timer fires off the UI
/// thread and `late` includes this, so `late` less this is the time the woken beat waited for the UI thread. The two
/// maxima pair up when one beat was late, which is what a pause is.
static MOST_FIRE_LATE_US: AtomicU64 = AtomicU64::new(0);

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
    /// How often macOS napped the app: a nap delays the beat without any pause.
    naps: u64,
}

impl Detector {
    fn new(now: Instant) -> Self {
        Detector { beats: 0, last_beat: now, last_look: now, told: false, naps: 0 }
    }

    fn look(&mut self, now: Instant, beats: u64) -> Option<News> {
        // macOS naps a hidden app and slows its timers, this thread's as well: a late look says nothing about the UI.
        let napped = now - self.last_look > BEAT * 3;
        self.naps += u64::from(napped);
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

    /// How long the UI thread has been late for its beat, as of the last look. Zero once a stall was told.
    fn waiting(&self, now: Instant) -> Duration {
        if self.told { Duration::ZERO } else { now - self.last_beat }
    }
}

/// Counts beats that came `SHORT_PAUSE` to `PAUSE` late, and later, for a line once a minute.
struct ShortPauses {
    since: Instant,
    naps: u64,
}

impl ShortPauses {
    /// The counts of the minute that ended, unless the app napped in it: a nap makes beats late on its own.
    fn minute(&mut self, now: Instant, naps: u64) -> Option<(u64, u64)> {
        if now - self.since < SHORT_PAUSE_REPORT {
            return None;
        }
        self.since = now;
        let counts = (SHORT_PAUSES.swap(0, Ordering::Relaxed), LONG_PAUSES.swap(0, Ordering::Relaxed));
        let napped = std::mem::replace(&mut self.naps, naps) != naps;
        (!napped && counts.0 > 0).then_some(counts)
    }
}

fn micros(time: Duration) -> u64 {
    time.as_micros().min(u64::MAX as u128) as u64
}

/// Called on the UI thread for each beat: a few atomic operations.
fn note_late(late: Duration, fire_late: Duration) {
    MOST_LATE_US.fetch_max(micros(late), Ordering::Relaxed);
    MOST_FIRE_LATE_US.fetch_max(micros(fire_late), Ordering::Relaxed);
    if late >= PAUSE {
        LONG_PAUSES.fetch_add(1, Ordering::Relaxed);
    } else if late >= SHORT_PAUSE {
        SHORT_PAUSES.fetch_add(1, Ordering::Relaxed);
    }
}

/// Starts the watch. Call once, on the UI thread.
pub fn start(cx: &mut App) {
    if UI_THREAD.set(std::thread::current().id()).is_err() {
        return;
    }
    crate::ui_stack::remember_ui_thread();
    let folder = crate::mods::daemon_paths().data_home.join("diagnostics");
    cx.spawn(async move |cx| {
        let mut stamp = None;
        loop {
            // Release: the watch that sees this beat also sees the lateness noted before it.
            BEATS.fetch_add(1, Ordering::Release);
            let asked = Instant::now();
            let fired = fired_at(cx.background_executor().timer(BEAT), &mut stamp).await;
            let late = asked.elapsed().saturating_sub(BEAT);
            note_late(late, fired.saturating_duration_since(asked).saturating_sub(BEAT));
            crate::bench::beat_late(late);
        }
    })
    .detach();
    let started = std::thread::Builder::new().name("ui-watch".into()).spawn(move || {
        let mut detector = Detector::new(Instant::now());
        let mut short = ShortPauses { since: Instant::now(), naps: 0 };
        let mut samples: Vec<crate::ui_stack::Stack> = Vec::with_capacity(MAX_SAMPLES);
        let mut next_look = BEAT;
        loop {
            std::thread::sleep(next_look);
            let now = Instant::now();
            let news = detector.look(now, BEATS.load(Ordering::Acquire));
            let (late, fire_late) = if detector.waiting(now).is_zero() {
                let taken = |most: &AtomicU64| Duration::from_micros(most.swap(0, Ordering::Relaxed));
                (taken(&MOST_LATE_US), taken(&MOST_FIRE_LATE_US))
            } else {
                (Duration::ZERO, Duration::ZERO)
            };
            match news {
                Some(News::Paused(blocked)) => input_latency::pause(blocked, late, fire_late, &samples),
                Some(News::Stalled(blocked)) => {
                    let held = input_latency::held_in(&samples);
                    tracing::warn!(
                        blocked_ms = blocked.as_millis() as u64,
                        samples = held.samples as u64,
                        idle = held.idle as u64,
                        same = held.same as u64,
                        stack = ?held.stack,
                        "the UI thread does not answer"
                    );
                    match sample_stall(&folder) {
                        Ok(()) => tracing::warn!("saved a sample of the UI thread"),
                        Err(error) => tracing::warn!(%error, "cannot sample the UI thread"),
                    }
                }
                Some(News::Back(blocked)) => tracing::warn!(blocked_ms = blocked.as_millis() as u64, "the UI thread answers again"),
                None => {}
            }
            let waiting = detector.waiting(now);
            if waiting < SAMPLE_FROM {
                input_latency::look_for_stall();
                samples.clear();
            } else if samples.len() < MAX_SAMPLES
                && let Some(stack) = crate::ui_stack::sample()
            {
                samples.push(stack);
            }
            next_look = if waiting >= BEAT { CLOSE_LOOK } else { BEAT };
            if let Some((short, long)) = short.minute(now, detector.naps) {
                tracing::info!(short_pauses = short, long_pauses = long, "the UI thread paused briefly");
            }
        }
    });
    if let Err(e) = started {
        tracing::warn!("cannot start the UI watch: {e}");
    }
}

/// Waits for `timer` and answers when it fired: when its wake came, on the thread that sent it. A gpui timer fires on
/// a background queue and its wake then waits for the UI thread, so this splits a late beat in two. The beat keeps
/// `stamp` from one beat to the next: while its task's waker stays the same, a beat allocates nothing.
async fn fired_at(timer: impl Future<Output = ()>, stamp: &mut Option<Arc<Stamp>>) -> Instant {
    // No wake can reach the stamp before the first poll below hands it to the timer.
    if let Some(stamp) = stamp {
        stamp.woke_us.store(0, Ordering::Relaxed);
    }
    let mut timer = pin!(timer);
    std::future::poll_fn(|cx| {
        let current = match stamp.take() {
            Some(old) if old.waker.will_wake(cx.waker()) => old,
            old => Arc::new(Stamp::new(cx.waker().clone(), old.as_deref())),
        };
        let current = stamp.insert(current);
        match timer.as_mut().poll(&mut Context::from_waker(&Waker::from(current.clone()))) {
            Poll::Ready(()) => Poll::Ready(current.woke().unwrap_or_else(Instant::now)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

/// A waker that notes when it was first woken, then wakes the task it stands for.
struct Stamp {
    epoch: Instant,
    /// Microseconds from `epoch` to the first wake, at least 1; 0 until then. Relaxed is enough: the task reads it
    /// only after the wake, and the executor orders the wake before that poll.
    woke_us: AtomicU64,
    waker: Waker,
}

impl Stamp {
    /// A stamp for `waker` that keeps a wake the stamp it replaces already saw.
    fn new(waker: Waker, old: Option<&Stamp>) -> Self {
        let (epoch, woke_us) = old.map_or((Instant::now(), 0), |old| (old.epoch, old.woke_us.load(Ordering::Relaxed)));
        Stamp { epoch, woke_us: AtomicU64::new(woke_us), waker }
    }

    fn woke(&self) -> Option<Instant> {
        match self.woke_us.load(Ordering::Relaxed) {
            0 => None,
            us => Some(self.epoch + Duration::from_micros(us)),
        }
    }
}

impl Wake for Stamp {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let us = micros(self.epoch.elapsed()).max(1);
        let _ = self.woke_us.compare_exchange(0, us, Ordering::Relaxed, Ordering::Relaxed);
        self.waker.wake_by_ref();
    }
}

/// Samples the app while a stall lasts, into a private file that only this Mac keeps. The newest `KEEP_SAMPLES` stay.
#[cfg(target_os = "macos")]
fn sample_stall(folder: &Path) -> io::Result<()> {
    app_log::create_private_dir(folder)?;
    let pid = std::process::id();
    let file = folder.join(format!("{}-ui-stall-{pid}.txt", crate::ui::time::now()));
    // Not `crate::spawn::spawn`: a slow start can be what holds the UI thread, and its lock would keep the sample back until the stall is over.
    let mut child = Command::new("sample").arg(pid.to_string()).arg(SAMPLE_SECONDS.to_string()).args(["-mayDie", "-file"]).arg(&file).spawn()?;
    let deadline = Instant::now() + SAMPLE_LIMIT;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(&file);
            return Err(io::Error::other("sample did not end"));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    if !status.success() {
        return Err(io::Error::other(format!("sample exited with {status}")));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    }
    prune(folder, KEEP_SAMPLES);
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn sample_stall(_folder: &Path) -> io::Result<()> {
    Ok(())
}

/// Removes the oldest samples. Names start with the time, so the newest sort last.
fn prune(folder: &Path, keep: usize) {
    let mut files: Vec<PathBuf> = fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "txt")).collect();
    files.sort();
    let extra = files.len().saturating_sub(keep);
    for old in &files[..extra] {
        let _ = fs::remove_file(old);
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
    fn prune_keeps_the_newest_samples() {
        let dir = crate::test_scratch("ui-stall-prune");
        for name in ["100-ui-stall-1.txt", "200-ui-stall-1.txt", "300-ui-stall-1.txt", "notes.md"] {
            fs::write(dir.join(name), "").unwrap();
        }
        prune(&dir, 2);
        let mut left: Vec<String> = fs::read_dir(&*dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["200-ui-stall-1.txt", "300-ui-stall-1.txt", "notes.md"]);
    }

    #[test]
    fn short_pauses_are_counted_for_a_minute_and_a_nap_voids_the_minute() {
        let start = Instant::now();
        let mut short = ShortPauses { since: start, naps: 0 };
        for late in [50, 120, 240, 260] {
            note_late(Duration::from_millis(late), Duration::ZERO);
        }
        assert_eq!(short.minute(at(start, 59_000), 0), None);
        assert_eq!(short.minute(at(start, 60_000), 0), Some((2, 1)));
        note_late(Duration::from_millis(120), Duration::ZERO);
        assert_eq!(short.minute(at(start, 120_000), 1), None, "the app napped in this minute");
        assert_eq!(short.minute(at(start, 180_000), 1), None, "nothing late");
    }

    #[test]
    fn the_wait_is_measured_from_the_last_beat_and_ends_with_a_stall() {
        let start = Instant::now();
        let mut detector = Detector::new(start);
        assert_eq!(detector.look(at(start, 100), 1), None);
        assert_eq!(detector.waiting(at(start, 100)), Duration::ZERO);
        assert_eq!(detector.look(at(start, 200), 1), None);
        assert_eq!(detector.waiting(at(start, 200)), Duration::from_millis(100));
        for i in 3..=60 {
            detector.look(at(start, i * 100), 1);
        }
        assert_eq!(detector.waiting(at(start, 6_000)), Duration::ZERO);
    }

    #[test]
    fn a_timer_answers_when_it_fired_not_when_it_was_polled() {
        use std::sync::Mutex;
        use std::sync::atomic::AtomicBool;
        #[derive(Default)]
        struct Fire {
            fired: AtomicBool,
            waker: Mutex<Option<Waker>>,
        }
        struct Quiet;
        impl Wake for Quiet {
            fn wake(self: Arc<Self>) {}
        }
        let mut stamp = None;
        let first = Waker::from(Arc::new(Quiet));
        for round in 0..2 {
            let fire = Arc::new(Fire::default());
            let timer = std::future::poll_fn({
                let fire = fire.clone();
                move |cx| {
                    *fire.waker.lock().unwrap() = Some(cx.waker().clone());
                    if fire.fired.load(Ordering::Acquire) { Poll::Ready(()) } else { Poll::Pending }
                }
            });
            let mut fired = pin!(fired_at(timer, &mut stamp));
            assert!(fired.as_mut().poll(&mut Context::from_waker(&first)).is_pending());
            let before = Instant::now();
            std::thread::spawn(move || {
                fire.fired.store(true, Ordering::Release);
                fire.waker.lock().unwrap().take().unwrap().wake();
            })
            .join()
            .unwrap();
            let polled = Instant::now();
            // The second round reuses the first round's stamp, then gets a new waker after the wake came.
            let next = if round == 0 { first.clone() } else { Waker::from(Arc::new(Quiet)) };
            let Poll::Ready(at) = fired.as_mut().poll(&mut Context::from_waker(&next)) else { panic!("round {round}: the timer fired") };
            assert!(before <= at && at <= polled, "round {round}: the time of the wake, not of the poll");
        }
        let before = Instant::now();
        let Poll::Ready(at) = pin!(fired_at(std::future::ready(()), &mut stamp)).poll(&mut Context::from_waker(&first)) else { panic!("a ready timer") };
        assert!(before <= at && at <= Instant::now(), "a timer ready at once fired at the poll");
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
