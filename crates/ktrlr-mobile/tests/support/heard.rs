//! What a hub tells its listener, as a test reads it: one after the other, skipping what it does not wait for.

use ktrlr_mobile::hub::{HubListener, LinkState};
use ktrlr_mobile::model::Snapshot;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
enum Heard {
    Link(LinkState),
    Snapshot(Snapshot),
}

struct Listener(Mutex<mpsc::UnboundedSender<Heard>>);

impl HubListener for Listener {
    fn on_link(&self, link: LinkState) {
        let _ = self.0.lock().unwrap().send(Heard::Link(link));
    }

    fn on_snapshot(&self, snapshot: Snapshot) {
        let _ = self.0.lock().unwrap().send(Heard::Snapshot(snapshot));
    }
}

pub struct Listened(mpsc::UnboundedReceiver<Heard>);

/// A listener for a hub, and what it hears.
pub fn listener() -> (Arc<dyn HubListener>, Listened) {
    let (tx, rx) = mpsc::unbounded_channel();
    (Arc::new(Listener(Mutex::new(tx))), Listened(rx))
}

impl Listened {
    pub async fn link(&mut self, wanted: impl Fn(&LinkState) -> bool) -> LinkState {
        loop {
            if let Heard::Link(link) = self.0.recv().await.expect("the hub is gone") {
                if wanted(&link) {
                    return link;
                }
            }
        }
    }

    pub async fn connected(&mut self) {
        self.link(|l| matches!(l, LinkState::Connected { .. })).await;
    }

    pub async fn snapshot(&mut self, wanted: impl Fn(&Snapshot) -> bool) -> Snapshot {
        loop {
            if let Heard::Snapshot(snapshot) = self.0.recv().await.expect("the hub is gone") {
                if wanted(&snapshot) {
                    return snapshot;
                }
            }
        }
    }
}
