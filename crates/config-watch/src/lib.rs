//! Watches one config file (`daemon.json`, `actions.yml`, `cloud.json`) and calls a reload once per burst of edits.
//! The file's own parsing, last-good value and error file stay with its owner; this crate owns the watch, the debounce
//! and the stat check that applies an edit when no file event comes. [`LookPace`] says how often the owner of another watch looks.

use std::io;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use notify::{RecursiveMode, Watcher};

mod look;
mod turn;

pub use look::{LOOK_EVERY, LOOK_WHEN_PROVEN, LookPace};
pub use turn::{Running, start_in_turn};

/// Editors save in several steps (truncate, write, rename); one load after the burst is enough.
const DEBOUNCE: Duration = Duration::from_millis(100);

/// How often the thread looks at the file's modified time and size. A file event can come seconds late on a loaded macOS
/// (6.4 s measured with many daemons running, t-0cvzvf00), or not at all when the watch could not start; this check applies
/// the edit anyway.
const STAT_EVERY: Duration = Duration::from_secs(1);

enum Signal {
    /// Read the file again: a file event came, or the file's modified time or size changed.
    Read,
    /// The file watch is live, so read the file again: an edit before this point produced no event. The thread keeps the watcher.
    Watching(notify::RecommendedWatcher),
    Stop,
}

/// Keeps a file's watch and its reload thread alive. Dropping it stops both without waiting; [`Watch::stop`] waits.
pub struct Watch {
    signals: mpsc::Sender<Signal>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watch {
    /// Stops the watch and waits, until `until` at the latest, for its thread to end, so that no reload runs after this returns. A
    /// reload can wait on a lock that a stuck caller holds for good, so the wait has an end. Answers whether the thread ended. Called on
    /// the watch's own thread (from `reload`), it waits for nothing, as that wait could never end.
    pub fn stop(mut self, until: Instant) -> bool {
        let _ = self.signals.send(Signal::Stop);
        self.thread.take().is_none_or(|thread| ended_by(&thread, until))
    }
}

/// Waits until `thread` ended or `until` passed. Answers whether it ended; the thread that asks about itself never has.
pub fn ended_by<T>(thread: &std::thread::JoinHandle<T>, until: Instant) -> bool {
    if thread.thread().id() == std::thread::current().id() {
        return false;
    }
    while !thread.is_finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    thread.is_finished()
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.signals.send(Signal::Stop);
    }
}

/// Starts a thread that watches `folder` and calls `reload` once per burst of edits to `file`. One edit can reach it twice, through
/// the stat check and through a file event that comes later, so `reload` must treat a read that finds nothing new as no change.
/// An empty `file` is a save in progress once: it is read at the next look, about `STAT_EVERY` later or at its next change.
/// It returns false to end the thread.
///
/// Returns at once, and the file watch is set up on a thread of its own: on macOS notify's `watch` starts a new FSEvents
/// stream and waits for fseventsd's answer, which takes seconds when fseventsd is busy. Meanwhile, and after, the thread checks the
/// file's modified time and size every `STAT_EVERY`, so an edit applies within about a second even when no file event comes.
/// When the watch goes live the thread reads the file again, so an edit made before it still applies.
pub fn watch(thread_name: &str, folder: &Path, file: &'static str, reload: impl FnMut() -> bool + Send + 'static) -> io::Result<Watch> {
    start(thread_name, folder, file, true, reload)
}

/// [`watch`], with the file watch left out when `file_events` is false, so a test sees what the stat check alone applies.
pub fn start(thread_name: &str, folder: &Path, file: &'static str, file_events: bool, mut reload: impl FnMut() -> bool + Send + 'static) -> io::Result<Watch> {
    let (tx, rx) = mpsc::channel::<Signal>();
    let folder = folder.to_path_buf();
    let events = tx.clone();
    let setup_name = format!("{thread_name}-setup");
    let running = Running::default();
    let thread = std::thread::Builder::new().name(thread_name.into()).spawn(move || {
        let path = folder.join(file);
        // Set up apart: it can take longer than a test waits for an edit to apply, and the stat check must run meanwhile.
        if file_events {
            let wanted = running.wanted();
            let spawned = std::thread::Builder::new().name(setup_name).spawn(move || {
                if let Some(watcher) = start_in_turn(wanted, || watch_folder(&folder, file, events.clone())) {
                    let _ = events.send(Signal::Watching(watcher));
                }
            });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, file, "cannot start the config file watcher");
            }
        }
        let mut _watcher = None;
        let mut looks = Looks::default();
        let mut signal = Signal::Read;
        loop {
            if !take(signal, &mut _watcher) {
                return;
            }
            while let Ok(next) = rx.recv_timeout(DEBOUNCE) {
                if !take(next, &mut _watcher) {
                    return;
                }
            }
            let seen = stamp(&path);
            let waiting = looks.next(&seen) == Look::Wait;
            if !waiting && !reload() {
                return;
            }
            signal = match next_look(&rx, &path, &seen, waiting, &mut _watcher) {
                Some(signal) => signal,
                None => return,
            };
        }
    })?;
    Ok(Watch { signals: tx, thread: Some(thread) })
}

/// Waits for the next look at `path`, last seen as `seen`: a signal, or the stat check. None when the watch stops.
///
/// While `waiting` on an empty file, only a change or the end of `STAT_EVERY` ends the wait. A signal that finds the file as it
/// was, such as the truncate's own event that FSEvents brought late or the watch that just went live, would read the save in
/// progress after all.
fn next_look(rx: &mpsc::Receiver<Signal>, path: &Path, seen: &Stamp, waiting: bool, watcher: &mut Option<notify::RecommendedWatcher>) -> Option<Signal> {
    let wait_ends = Instant::now() + STAT_EVERY;
    loop {
        let timeout = if waiting { wait_ends.saturating_duration_since(Instant::now()) } else { STAT_EVERY };
        match rx.recv_timeout(timeout) {
            Ok(next) if waiting && stamp(path) == *seen => {
                if !take(next, watcher) {
                    return None;
                }
            }
            Ok(next) => return Some(next),
            Err(mpsc::RecvTimeoutError::Timeout) if waiting || stamp(path) != *seen => return Some(Signal::Read),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// What one look at the file does.
#[derive(Debug, PartialEq)]
enum Look {
    Read,
    Wait,
}

/// An editor that saves in place truncates the file and then writes it. A read between the two finds the file empty, and its
/// parse error showed as a sticky toast for a save that was still in progress (t-g0l32555). So a look that finds the file
/// empty waits for the next one, which reads it whatever it finds: a file emptied on purpose still gives its error.
#[derive(Default)]
struct Looks {
    waited_on_empty: bool,
}

impl Looks {
    fn next(&mut self, seen: &Stamp) -> Look {
        let empty = matches!(seen, Some((_, 0)));
        if empty && !self.waited_on_empty {
            self.waited_on_empty = true;
            return Look::Wait;
        }
        self.waited_on_empty = false;
        Look::Read
    }
}

/// Folds one signal into the burst: false on stop. A live watcher is kept.
fn take(signal: Signal, watcher: &mut Option<notify::RecommendedWatcher>) -> bool {
    match signal {
        Signal::Stop => false,
        Signal::Read => true,
        Signal::Watching(live) => {
            *watcher = Some(live);
            true
        }
    }
}

/// A file's modified time and size, or None when it is missing: a change in either is an edit. The daemon's other looks
/// (`file.watch`, Drive, workflows, agent workspaces) compare the same pair, so a look and a watch never disagree on what
/// counts as a change.
pub type Stamp = Option<(Option<SystemTime>, u64)>;

/// The [`Stamp`] of the file at `path`, following links.
pub fn stamp(path: &Path) -> Stamp {
    std::fs::metadata(path).ok().map(|meta| stamp_of(&meta))
}

/// The modified time and size of metadata already read, such as a directory entry's.
pub fn stamp_of(meta: &std::fs::Metadata) -> (Option<SystemTime>, u64) {
    (meta.modified().ok(), meta.len())
}

/// Watches the folder, because an editor that saves by renaming a new file over `file` ends the watch of the old file.
/// Only `file` counts: a reload writes `<name>.error` into the same folder, and reacting to it would loop.
fn watch_folder(folder: &Path, file: &'static str, signals: mpsc::Sender<Signal>) -> Option<notify::RecommendedWatcher> {
    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && event.paths.iter().any(|p| p.file_name().is_some_and(|n| n == file))
        {
            let _ = signals.send(Signal::Read);
        }
    });
    let mut watcher = match watcher {
        Ok(watcher) => watcher,
        Err(e) => {
            tracing::warn!(error = %e, file, "cannot start the config file watcher");
            return None;
        }
    };
    if let Err(e) = watcher.watch(folder, RecursiveMode::NonRecursive) {
        tracing::warn!(error = %e, file, folder = %folder.display(), "cannot watch the config file");
        return None;
    }
    Some(watcher)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn emptied(file: &Path) {
        std::fs::File::create(file).unwrap();
    }

    #[test]
    fn a_file_found_empty_waits_for_the_rest_of_its_save() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("daemon.json");
        std::fs::write(&file, "{}").unwrap();
        let mut looks = Looks::default();
        assert_eq!(looks.next(&stamp(&file)), Look::Read);
        emptied(&file);
        assert_eq!(looks.next(&stamp(&file)), Look::Wait, "an editor that saves in place truncates the file before it writes");
        std::fs::write(&file, r#"{"log": "debug"}"#).unwrap();
        assert_eq!(looks.next(&stamp(&file)), Look::Read);
        emptied(&file);
        assert_eq!(looks.next(&stamp(&file)), Look::Wait, "each save gets its wait");
    }

    #[test]
    fn a_file_that_stays_empty_is_read_at_the_next_look() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("daemon.json");
        emptied(&file);
        let mut looks = Looks::default();
        assert_eq!(looks.next(&stamp(&file)), Look::Wait);
        assert_eq!(looks.next(&stamp(&file)), Look::Read, "a file emptied on purpose still gets its error");
        assert_eq!(looks.next(&None), Look::Read, "a missing file is no save in progress");
    }

    /// A queued signal and a dropped sender: `next_look` either answers the signal, or waits on past it and ends with the channel.
    fn look_after(signal: Signal, file: &Path, seen: &Stamp, waiting: bool) -> Option<Signal> {
        let (tx, rx) = mpsc::channel();
        tx.send(signal).unwrap();
        drop(tx);
        next_look(&rx, file, seen, waiting, &mut None)
    }

    #[test]
    fn a_late_event_does_not_end_the_wait_on_a_file_that_is_still_empty() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("daemon.json");
        emptied(&file);
        let seen = stamp(&file);
        assert!(look_after(Signal::Read, &file, &seen, true).is_none(), "FSEvents can bring the truncate's event seconds late");
        std::fs::write(&file, "{}").unwrap();
        assert!(matches!(look_after(Signal::Read, &file, &seen, true), Some(Signal::Read)), "the rest of the save ends the wait");
        emptied(&file);
        assert!(matches!(look_after(Signal::Read, &file, &stamp(&file), false), Some(Signal::Read)), "no wait: every signal is a look");
    }

    #[test]
    fn a_wait_keeps_a_watch_that_goes_live_and_ends_at_a_stop() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("daemon.json");
        emptied(&file);
        let seen = stamp(&file);
        let (tx, rx) = mpsc::channel();
        tx.send(Signal::Watching(notify::recommended_watcher(|_: notify::Result<notify::Event>| {}).unwrap())).unwrap();
        tx.send(Signal::Stop).unwrap();
        let mut watcher = None;
        assert!(next_look(&rx, &file, &seen, true, &mut watcher).is_none(), "a stop during the wait ends the thread");
        assert!(watcher.is_some(), "the watch that went live during the wait is kept");
        drop(tx);
    }

    #[test]
    fn a_file_emptied_on_purpose_is_read_with_no_further_edit() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("daemon.json");
        std::fs::write(&file, "{}").unwrap();
        let (tx, rx) = mpsc::channel();
        let read = file.clone();
        let _watch = start("config-empty-test", dir.path(), "daemon.json", false, move || tx.send(std::fs::read_to_string(&read).unwrap_or_default()).is_ok()).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(60)).unwrap(), "{}");
        emptied(&file);
        assert_eq!(rx.recv_timeout(Duration::from_secs(60)).expect("the look after the wait reads the empty file"), "");
    }

    #[test]
    fn an_edit_applies_without_a_file_event() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("daemon.json");
        std::fs::write(&file, "{}").unwrap();
        let (tx, rx) = mpsc::channel();
        let read = file.clone();
        let _watch = start("config-file-test", dir.path(), "daemon.json", false, move || tx.send(std::fs::read_to_string(&read).unwrap_or_default()).is_ok()).unwrap();
        let first = rx.recv_timeout(Duration::from_secs(60)).unwrap();
        assert_eq!(first, "{}", "the thread reads the file once it starts");

        std::fs::write(&file, r#"{"log": "debug"}"#).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let text = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("the stat check saw the edit");
            if text.contains("debug") {
                break;
            }
        }
    }

    #[test]
    fn a_file_watch_goes_live_and_applies_an_edit_the_stat_check_cannot_see() {
        let dir = tempfile::tempdir().unwrap();
        let (file, next) = (dir.path().join("daemon.json"), dir.path().join("next.json"));
        std::fs::write(&file, "old").unwrap();
        std::fs::write(&next, "new").unwrap();
        let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
        std::fs::File::options().write(true).open(&next).unwrap().set_modified(modified).unwrap();
        assert_eq!(stamp(&file), stamp(&next));
        let (tx, rx) = mpsc::channel();
        let read = file.clone();
        let _watch = watch("config-live-test", dir.path(), "daemon.json", move || tx.send(std::fs::read_to_string(&read).unwrap_or_default()).is_ok()).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(60)).unwrap(), "old");

        std::fs::rename(&next, &file).unwrap();
        test_support::wait_for("the file watch to apply the edit", || rx.try_iter().any(|text| text == "new"));
    }

    /// The thread owns `reload`, so the closure's sender drops, and the receiver disconnects, only when the thread ends.
    fn wait_for_the_thread_to_end(rx: &mpsc::Receiver<()>) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(()) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => panic!("the reload thread still runs"),
            }
        }
    }

    #[test]
    fn dropping_the_watch_ends_its_thread() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let watch = start("config-drop-test", dir.path(), "daemon.json", false, move || tx.send(()).is_ok()).unwrap();
        rx.recv_timeout(Duration::from_secs(60)).expect("the first read");
        drop(watch);
        wait_for_the_thread_to_end(&rx);
    }

    #[test]
    fn a_stopped_watch_runs_no_reload_after_the_stop() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let watch = start("config-stop-wait-test", dir.path(), "daemon.json", false, move || tx.send(()).is_ok()).unwrap();
        rx.recv_timeout(Duration::from_secs(60)).expect("the first read");
        assert!(watch.stop(Instant::now() + Duration::from_secs(60)), "the thread did not end");
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)), "the thread still ran when stop returned");
    }

    #[test]
    fn a_reload_that_returns_false_ends_the_thread() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let _watch = start("config-stop-test", dir.path(), "daemon.json", false, move || {
            let _ = tx.send(());
            false
        })
        .unwrap();
        wait_for_the_thread_to_end(&rx);
    }
}
