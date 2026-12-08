//! Live signals for readers of a document, after Hive's drive-server `live/hub.go`. A stream carries only the names
//! of what changed (`threads`, `document`) and `closed` when it ends; the reader reads the change again over REST,
//! where every access rule already holds. So a signal carries nothing a reader could not fetch anyway.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{broadcast, watch};

/// Streams one key (an account, or the client address of an anonymous reader) may hold open at once.
pub const STREAMS_PER_KEY: usize = 16;
/// Streams the whole server holds open at once.
pub const STREAMS_TOTAL: usize = 2000;

/// What changed on a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Threads,
    Document,
    /// The link went: streams that came through it close. The owner's streams go on.
    Unshared,
    /// The document went: every stream on it closes, the owner's too.
    Deleted,
}

#[derive(Debug, Clone)]
struct Signal {
    document_id: String,
    change: Change,
}

#[derive(Clone)]
pub struct Hub {
    signals: broadcast::Sender<Signal>,
    open: Arc<Mutex<HashMap<String, usize>>>,
    stop: watch::Sender<bool>,
}

impl Default for Hub {
    fn default() -> Self {
        // A reader that falls this far behind gets every signal at once instead (see `Feed::next`).
        let (signals, _) = broadcast::channel(16);
        Hub {
            signals,
            open: Arc::default(),
            stop: watch::channel(false).0,
        }
    }
}

impl Hub {
    pub fn send(&self, document_id: &str, change: Change) {
        let _ = self.signals.send(Signal {
            document_id: document_id.to_owned(),
            change,
        });
    }

    /// Ends every stream, so a stopping server does not wait on readers that never hang up.
    pub fn close(&self) {
        self.stop.send_replace(true);
    }

    /// A feed of one document's changes for `key`, or `None` when the key or the server holds too many.
    pub fn subscribe(&self, key: &str, document_id: &str) -> Option<Feed> {
        let mut open = self.open.lock().unwrap_or_else(|p| p.into_inner());
        let total: usize = open.values().sum();
        let mine = open.get(key).copied().unwrap_or(0);
        if total >= STREAMS_TOTAL || mine >= STREAMS_PER_KEY {
            return None;
        }
        open.insert(key.to_owned(), mine + 1);
        Some(Feed {
            signals: self.signals.subscribe(),
            stop: self.stop.subscribe(),
            document_id: document_id.to_owned(),
            _slot: Slot {
                open: self.open.clone(),
                key: key.to_owned(),
            },
        })
    }
}

/// Gives the stream's place back when the stream ends.
struct Slot {
    open: Arc<Mutex<HashMap<String, usize>>>,
    key: String,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = self.open.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = open.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.key);
            }
        }
    }
}

pub struct Feed {
    signals: broadcast::Receiver<Signal>,
    stop: watch::Receiver<bool>,
    document_id: String,
    _slot: Slot,
}

impl Feed {
    /// The next changes to this document; `None` once the server stops. A reader that fell behind lost some
    /// signals, so it gets both kinds and reads everything again.
    pub async fn next(&mut self) -> Option<Vec<Change>> {
        loop {
            if *self.stop.borrow() {
                return None;
            }
            tokio::select! {
                _ = self.stop.changed() => {}
                signal = self.signals.recv() => match signal {
                    Ok(s) if s.document_id == self.document_id => return Some(vec![s.change]),
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        return Some(vec![Change::Threads, Change::Document]);
                    }
                    Err(broadcast::error::RecvError::Closed) => return None,
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_feed_hears_only_its_document_and_catches_up_after_falling_behind() {
        let hub = Hub::default();
        let mut feed = hub.subscribe("ada", "d1").unwrap();
        hub.send("d2", Change::Threads);
        hub.send("d1", Change::Document);
        assert_eq!(feed.next().await, Some(vec![Change::Document]));
        for _ in 0..40 {
            hub.send("d2", Change::Threads);
        }
        assert_eq!(
            feed.next().await,
            Some(vec![Change::Threads, Change::Document])
        );
        hub.close();
        assert_eq!(feed.next().await, None);
    }

    #[tokio::test]
    async fn a_key_holds_a_bounded_number_of_streams() {
        let hub = Hub::default();
        let feeds: Vec<Feed> = (0..STREAMS_PER_KEY)
            .map(|_| hub.subscribe("ada", "d").unwrap())
            .collect();
        assert!(hub.subscribe("ada", "d").is_none());
        assert!(hub.subscribe("bo", "d").is_some());
        drop(feeds);
        assert!(
            hub.subscribe("ada", "d").is_some(),
            "a closed stream gives its place back"
        );
    }
}
