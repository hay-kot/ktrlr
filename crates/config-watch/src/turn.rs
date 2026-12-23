//! Starting and stopping an OS file watch without piling up on macOS's fseventsd.
//!
//! Each start and stop of an FSEvents stream is a call to fseventsd, which answers a few a second on a loaded Mac. A process that
//! ran many daemons (the daemon's own tests) had 1,300 starts waiting there, most of them for daemons that had stopped, and
//! whatever waited behind them stayed open (t-1rxif1kc).

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// How many starts of this process may wait on fseventsd together. Four keep it busy (48 starts took 29 s one at a time, 10 s four
/// at a time and 12 s all at once), and more are needed only to get a fair share of it beside other processes.
const AT_ONCE: usize = 16;

static STARTING: Mutex<usize> = Mutex::new(0);
static ENDED: Condvar = Condvar::new();

fn starting() -> MutexGuard<'static, usize> {
    STARTING.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Turn;

impl Turn {
    fn wait() -> Turn {
        let mut starting = ENDED.wait_while(starting(), |starting| *starting >= AT_ONCE).unwrap_or_else(PoisonError::into_inner);
        *starting += 1;
        Turn
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        *starting() -= 1;
        ENDED.notify_one();
    }
}

/// Runs `start`, which starts an OS file watch, unless `wanted` says that nobody needs the watch any more. On macOS at most
/// `AT_ONCE` starts run together and `wanted` is asked when the turn comes, so a start whose owner went away meanwhile costs nothing.
/// It can block for many seconds: call it off any path a caller waits on, and hold nothing that has to close.
pub fn start_in_turn<T>(wanted: impl FnOnce() -> bool, start: impl FnOnce() -> Option<T>) -> Option<T> {
    let _turn = cfg!(target_os = "macos").then(Turn::wait);
    if wanted() { start() } else { None }
}

/// A live watch that stops on a thread of its own when it is dropped. For a watch kept in state that others drop or lock: on
/// macOS a stop waits for fseventsd too.
pub struct StopsApart<W: Send + 'static>(Option<W>);

impl<W: Send + 'static> StopsApart<W> {
    pub fn new(watch: W) -> Self {
        StopsApart(Some(watch))
    }
}

impl<W: Send + 'static> Drop for StopsApart<W> {
    fn drop(&mut self) {
        let watch = self.0.take();
        // A thread that cannot start drops the closure, and the watch with it, here.
        if let Err(e) = std::thread::Builder::new().name("file-watch-stop".into()).spawn(move || drop(watch)) {
            tracing::warn!(error = %e, "stopped a file watch in place");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, Sender, channel};

    use super::*;

    #[test]
    fn a_start_nobody_wants_does_not_run() {
        assert_eq!(start_in_turn(|| false, || Some(1)), None);
        assert_eq!(start_in_turn(|| true, || Some(1)), Some(1));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_start_is_dropped_when_its_owner_goes_away_while_it_waits_for_its_turn() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let (entered, runs) = channel();
        let start = || {
            let (entered, (release, held)) = (entered.clone(), channel::<()>());
            let start = move || {
                entered.send(()).unwrap();
                held.recv().ok()
            };
            (release, std::thread::spawn(move || start_in_turn(|| true, start)))
        };
        let others: Vec<_> = (0..AT_ONCE).map(|_| start()).collect();
        others.iter().for_each(|_| runs.recv().unwrap());

        let wanted = Arc::new(AtomicBool::new(true));
        let asked = Arc::clone(&wanted);
        let waiting = std::thread::spawn(move || start_in_turn(|| asked.load(Ordering::SeqCst), || Some(())));
        wanted.store(false, Ordering::SeqCst);
        for (release, other) in others {
            release.send(()).unwrap();
            assert_eq!(other.join().unwrap(), Some(()));
        }
        assert_eq!(waiting.join().unwrap(), None);
    }

    #[test]
    fn dropping_a_watch_does_not_wait_for_it_to_stop() {
        struct SlowStop(Receiver<()>, Sender<()>);
        impl Drop for SlowStop {
            fn drop(&mut self) {
                self.0.recv().unwrap();
                self.1.send(()).unwrap();
            }
        }
        let (release, held) = channel();
        let (stopped, stops) = channel();
        drop(StopsApart::new(SlowStop(held, stopped)));
        release.send(()).unwrap();
        stops.recv().unwrap();
    }
}
