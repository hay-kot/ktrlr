//! The code server (mailbox) seen from a daemon: a nameplate number with two sides, host and guest, that pass each
//! other a few small messages. It sees the nameplate, two SPAKE2 messages and sealed blobs, never the code's words.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Nameplate(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Host,
    Guest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Pake,
    Addr,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Pake => "pake",
            Phase::Addr => "addr",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    pub side: Side,
    pub phase: Phase,
    pub body: Vec<u8>,
}

/// How a side leaves a nameplate. The server forgets the nameplate in every case; `Scary` says a pairing failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mood {
    Happy,
    Scary,
    Lonely,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MailboxError {
    #[error("no such code")]
    Unknown,
    #[error("this code is already in use")]
    Crowded,
    #[error("the code expired")]
    Expired,
    #[error("the code server closed the code")]
    Closed,
    #[error("couldn't reach the code server: {0}")]
    Unreachable(String),
}

pub trait Mailbox: Send + Sync + 'static {
    type Channel: MailboxChannel;
    /// A free nameplate, claimed for the host side.
    fn allocate(&self) -> impl Future<Output = Result<(Nameplate, Self::Channel), MailboxError>> + Send;
    /// Opens a nameplate for the guest side. A second guest gets `Crowded`.
    fn open(&self, nameplate: Nameplate) -> impl Future<Output = Result<Self::Channel, MailboxError>> + Send;
}

pub trait MailboxChannel: Send + 'static {
    fn send(&mut self, phase: Phase, body: Vec<u8>) -> impl Future<Output = Result<(), MailboxError>> + Send;
    /// The other side's next message, in the order it sent them.
    fn recv(&mut self) -> impl Future<Output = Result<Envelope, MailboxError>> + Send;
    /// Frees the nameplate.
    fn close(self, mood: Mood) -> impl Future<Output = Result<(), MailboxError>> + Send;
}

/// A mailbox in this process, for tests: the same rules as the code server, with no network.
#[derive(Clone, Default)]
pub struct MemoryMailbox {
    shared: Arc<Mutex<Shared>>,
}

#[derive(Default)]
struct Shared {
    plates: BTreeMap<u32, Plate>,
    closes: Vec<(Nameplate, Side, Mood)>,
}

struct Plate {
    /// The guest side's half, until a guest opens the nameplate.
    guest: Option<(mpsc::UnboundedReceiver<Envelope>, mpsc::UnboundedSender<Envelope>)>,
}

pub struct MemoryChannel {
    nameplate: u32,
    side: Side,
    rx: mpsc::UnboundedReceiver<Envelope>,
    tx: mpsc::UnboundedSender<Envelope>,
    shared: Arc<Mutex<Shared>>,
}

impl MemoryMailbox {
    /// Whether the nameplate is still claimed: a closed or failed pairing frees it.
    pub fn is_open(&self, nameplate: Nameplate) -> bool {
        self.shared.lock().unwrap().plates.contains_key(&nameplate.0)
    }

    /// Every close so far, in order, with the side that closed and its mood.
    pub fn closes(&self) -> Vec<(Nameplate, Side, Mood)> {
        self.shared.lock().unwrap().closes.clone()
    }
}

impl Mailbox for MemoryMailbox {
    type Channel = MemoryChannel;

    async fn allocate(&self) -> Result<(Nameplate, MemoryChannel), MailboxError> {
        let mut shared = self.shared.lock().unwrap();
        let number = (1..).find(|n| !shared.plates.contains_key(n)).expect("a free nameplate");
        let (to_host, host_rx) = mpsc::unbounded_channel();
        let (to_guest, guest_rx) = mpsc::unbounded_channel();
        shared.plates.insert(number, Plate { guest: Some((guest_rx, to_host)) });
        let channel = MemoryChannel { nameplate: number, side: Side::Host, rx: host_rx, tx: to_guest, shared: self.shared.clone() };
        Ok((Nameplate(number), channel))
    }

    async fn open(&self, nameplate: Nameplate) -> Result<MemoryChannel, MailboxError> {
        let mut shared = self.shared.lock().unwrap();
        let plate = shared.plates.get_mut(&nameplate.0).ok_or(MailboxError::Unknown)?;
        let (rx, tx) = plate.guest.take().ok_or(MailboxError::Crowded)?;
        Ok(MemoryChannel { nameplate: nameplate.0, side: Side::Guest, rx, tx, shared: self.shared.clone() })
    }
}

impl MailboxChannel for MemoryChannel {
    async fn send(&mut self, phase: Phase, body: Vec<u8>) -> Result<(), MailboxError> {
        self.tx.send(Envelope { side: self.side, phase, body }).map_err(|_| MailboxError::Closed)
    }

    async fn recv(&mut self) -> Result<Envelope, MailboxError> {
        self.rx.recv().await.ok_or(MailboxError::Closed)
    }

    async fn close(self, mood: Mood) -> Result<(), MailboxError> {
        let mut shared = self.shared.lock().unwrap();
        shared.plates.remove(&self.nameplate);
        shared.closes.push((Nameplate(self.nameplate), self.side, mood));
        Ok(())
    }
}
