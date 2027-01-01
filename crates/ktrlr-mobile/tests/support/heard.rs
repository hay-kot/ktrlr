//! What a hub tells its listener, as a test reads it: one after the other, skipping what it does not wait for.

use ktrlr_mobile::hub::{HubListener, LinkState};
use ktrlr_mobile::model::Snapshot;
use std::panic::Location;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// How long a test waits for what it wants to hear. Only a test that fails gets there, so load alone must not.
const PATIENCE: Duration = Duration::from_secs(90);

#[derive(Debug, Clone)]
enum Heard {
    Link(LinkState),
    Snapshot(Snapshot),
    Unread,
}

struct Listener(Mutex<mpsc::UnboundedSender<Heard>>);

impl HubListener for Listener {
    fn on_link(&self, link: LinkState) {
        let _ = self.0.lock().unwrap().send(Heard::Link(link));
    }

    fn on_snapshot(&self, snapshot: Snapshot) {
        let _ = self.0.lock().unwrap().send(Heard::Snapshot(snapshot));
    }

    fn on_unread(&self) {
        let _ = self.0.lock().unwrap().send(Heard::Unread);
    }
}

pub struct Listened(mpsc::UnboundedReceiver<Heard>);

/// A listener for a hub, and what it hears.
pub fn listener() -> (Arc<dyn HubListener>, Listened) {
    let (tx, rx) = mpsc::unbounded_channel();
    (Arc::new(Listener(Mutex::new(tx))), Listened(rx))
}

/// One wait of a test, which fails after `PATIENCE` with the line that waits.
///
/// The limit runs on a thread and not on tokio's clock. In a test with a paused clock, tokio jumps to its next timer when every task
/// waits, so a tokio timeout would end a wait for a hub that is still at work on a thread. `spawn_blocking` would stop those jumps.
struct Wait {
    what: &'static str,
    from: &'static Location<'static>,
    over: oneshot::Receiver<()>,
    last: Option<Heard>,
    _ends_the_thread: Sender<()>,
}

impl Wait {
    #[track_caller]
    fn new(what: &'static str) -> Wait {
        let (done, waits) = channel::<()>();
        let (ring, over) = oneshot::channel();
        std::thread::spawn(move || {
            if waits.recv_timeout(PATIENCE) == Err(RecvTimeoutError::Timeout) {
                let _ = ring.send(());
            }
        });
        Wait { what, from: Location::caller(), over, last: None, _ends_the_thread: done }
    }

    async fn next(&mut self, heard: &mut mpsc::UnboundedReceiver<Heard>) -> Heard {
        let next = tokio::select! {
            biased;
            next = heard.recv() => next.unwrap_or_else(|| panic!("the hub is gone, and {} still waits for {}", self.from, self.what)),
            _ = &mut self.over => panic!("{} waited {PATIENCE:?} for {}; the last it heard: {:?}", self.from, self.what, self.last),
        };
        self.last = Some(next.clone());
        next
    }
}

impl Listened {
    #[track_caller]
    pub fn link(&mut self, wanted: impl Fn(&LinkState) -> bool) -> impl Future<Output = LinkState> {
        let mut wait = Wait::new("a link state");
        async move {
            loop {
                if let Heard::Link(link) = wait.next(&mut self.0).await
                    && wanted(&link)
                {
                    return link;
                }
            }
        }
    }

    #[track_caller]
    pub fn connected(&mut self) -> impl Future<Output = ()> {
        let link = self.link(|l| matches!(l, LinkState::Connected { .. }));
        async move { drop(link.await) }
    }

    #[track_caller]
    pub fn snapshot(&mut self, wanted: impl Fn(&Snapshot) -> bool) -> impl Future<Output = Snapshot> {
        let snapshots = self.snapshots(wanted);
        async move { snapshots.await.pop().unwrap() }
    }

    /// Every snapshot up to the wanted one, which is the last.
    #[track_caller]
    pub fn snapshots(&mut self, wanted: impl Fn(&Snapshot) -> bool) -> impl Future<Output = Vec<Snapshot>> {
        let mut wait = Wait::new("a snapshot");
        async move {
            let mut heard = Vec::new();
            loop {
                if let Heard::Snapshot(snapshot) = wait.next(&mut self.0).await {
                    heard.push(snapshot);
                    if wanted(heard.last().unwrap()) {
                        return heard;
                    }
                }
            }
        }
    }

    /// Waits for the word that what is unread may have changed, and answers how many snapshots came before it.
    #[track_caller]
    pub fn unread(&mut self) -> impl Future<Output = usize> {
        let mut wait = Wait::new("the word that what is unread may have changed");
        async move {
            let mut snapshots = 0;
            loop {
                match wait.next(&mut self.0).await {
                    Heard::Unread => return snapshots,
                    Heard::Snapshot(_) => snapshots += 1,
                    Heard::Link(_) => {}
                }
            }
        }
    }

    /// What was heard so far and not read yet, forgotten. Answers how many there were.
    pub fn drain(&mut self) -> usize {
        std::iter::from_fn(|| self.0.try_recv().ok()).count()
    }
}
