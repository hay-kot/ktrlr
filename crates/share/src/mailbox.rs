//! The code server (mailbox) seen from a daemon: a nameplate number with two sides, host and guest, that pass each
//! other a few small messages. It sees the nameplate, two SPAKE2 messages and sealed blobs, never the code's words.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

/// The mailbox's message types live in `ktrlr-share-mailbox`, which the code server in Ktrlr Cloud links without iroh.
pub use share_mailbox::proto;
pub use share_mailbox::{MailboxError, Mood, Nameplate, Phase, RefuseWhy, Side};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    pub side: Side,
    pub phase: Phase,
    pub body: Vec<u8>,
}

pub trait Mailbox: Send + Sync + 'static {
    type Channel: MailboxChannel;
    /// A free nameplate, claimed for the host side.
    fn allocate(&self) -> impl Future<Output = Result<(Nameplate, Self::Channel), MailboxError>> + Send;
    /// Opens a nameplate for the guest side. A nameplate nobody holds and one a guest already claimed both answer `Unknown`, so a guesser learns nothing about which nameplates are live.
    fn open(&self, nameplate: Nameplate) -> impl Future<Output = Result<Self::Channel, MailboxError>> + Send;
}

pub trait MailboxChannel: Send + 'static {
    fn send(&mut self, phase: Phase, body: Vec<u8>) -> impl Future<Output = Result<(), MailboxError>> + Send;
    /// The other side's next message, in the order it sent them.
    fn recv(&mut self) -> impl Future<Output = Result<Envelope, MailboxError>> + Send;
    /// Frees the nameplate.
    fn close(self, mood: Mood) -> impl Future<Output = Result<(), MailboxError>> + Send;
}

/// A knock that got no nameplate. The texts are what a guest reads.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KnockError {
    #[error("{}", refusal_text(*.0))]
    Refused(RefuseWhy),
    #[error("The host is not accepting guests on this invite right now")]
    NoListener,
    #[error(transparent)]
    Mailbox(#[from] MailboxError),
}

fn refusal_text(why: RefuseWhy) -> &'static str {
    match why {
        RefuseWhy::Expired => "This invite has expired",
        RefuseWhy::UsedUp => "This invite is used up",
        RefuseWhy::Off => "This invite is off",
        RefuseWhy::Busy => "The host is letting another guest in, try again in a moment",
    }
}

/// The host's side of invite links: one listener per room, which hears a knock from each guest in turn.
pub trait RoomHost: Send + Sync + 'static {
    type Listener: Listener;
    /// Holds `room` for `ttl`. `token` is the one an earlier listener of the room was given: a room that exists
    /// answers only to its token. A server that does not know rooms answers `MailboxError::NoRooms`.
    fn listen(&self, room: &str, token: Option<&str>, ttl: Duration) -> impl Future<Output = Result<Self::Listener, MailboxError>> + Send;
}

/// A room held by this host. Dropping it lets go of the room, which then waits for the holder of its token.
pub trait Listener: Send + 'static {
    /// What a returning host gives `RoomHost::listen` to take its room back.
    fn token(&self) -> &str;
    /// The visit number of the next knock. A knock waits for an answer, so answer before asking for the next.
    fn next_knock(&mut self) -> impl Future<Output = Result<u32, MailboxError>> + Send;
    /// Gives the knocker of `visit` a nameplate the host allocated and holds. The knocker then pairs on it.
    fn meet(&mut self, visit: u32, nameplate: Nameplate) -> impl Future<Output = Result<(), MailboxError>> + Send;
    fn refuse(&mut self, visit: u32, why: RefuseWhy) -> impl Future<Output = Result<(), MailboxError>> + Send;
    /// Gives the room up for good, so it stops counting against the host's rooms at once. A dropped listener leaves the room standing for
    /// its token for two minutes. The host that replaces its link releases the old room first.
    fn release(self) -> impl Future<Output = ()> + Send;
}

/// The guest's side of invite links.
pub trait RoomGuest: Send + Sync + 'static {
    /// Waits for the host to hand out a nameplate.
    fn knock(&self, room: &str) -> impl Future<Output = Result<Nameplate, KnockError>> + Send;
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
    rooms: HashMap<String, MemoryRoom>,
    next_attach: u64,
}

/// A room with the code server's rules for listeners and knocks, without its clocks and limits.
struct MemoryRoom {
    token: String,
    listener: Option<(u64, mpsc::UnboundedSender<u32>)>,
    knock: Option<(u32, oneshot::Sender<Result<Nameplate, RefuseWhy>>)>,
    visits: u32,
}

pub struct MemoryListener {
    room: String,
    token: String,
    attach: u64,
    knocks: mpsc::UnboundedReceiver<u32>,
    shared: Arc<Mutex<Shared>>,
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

impl RoomHost for MemoryMailbox {
    type Listener = MemoryListener;

    async fn listen(&self, room: &str, token: Option<&str>, _ttl: Duration) -> Result<MemoryListener, MailboxError> {
        let mut shared = self.shared.lock().unwrap();
        shared.next_attach += 1;
        let attach = shared.next_attach;
        let (tx, knocks) = mpsc::unbounded_channel();
        let token = match shared.rooms.get_mut(room) {
            Some(existing) if token == Some(existing.token.as_str()) => {
                existing.listener = Some((attach, tx));
                existing.token.clone()
            }
            Some(_) => return Err(MailboxError::Unknown),
            None => {
                let token = crate::invite::hex(&{
                    let mut bytes = [0u8; 16];
                    getrandom::fill(&mut bytes).expect("the OS random source works");
                    bytes
                });
                shared.rooms.insert(room.to_owned(), MemoryRoom { token: token.clone(), listener: Some((attach, tx)), knock: None, visits: 0 });
                token
            }
        };
        Ok(MemoryListener { room: room.to_owned(), token, attach, knocks, shared: self.shared.clone() })
    }
}

impl Listener for MemoryListener {
    fn token(&self) -> &str {
        &self.token
    }

    async fn next_knock(&mut self) -> Result<u32, MailboxError> {
        self.knocks.recv().await.ok_or(MailboxError::Closed)
    }

    async fn meet(&mut self, visit: u32, nameplate: Nameplate) -> Result<(), MailboxError> {
        self.answer(visit, Ok(nameplate));
        Ok(())
    }

    async fn refuse(&mut self, visit: u32, why: RefuseWhy) -> Result<(), MailboxError> {
        self.answer(visit, Err(why));
        Ok(())
    }

    async fn release(self) {
        self.release_room();
    }
}

impl MemoryListener {
    fn release_room(&self) {
        let mut shared = self.shared.lock().unwrap();
        if shared.rooms.get(&self.room).is_some_and(|room| room.listener.as_ref().is_some_and(|(attach, _)| *attach == self.attach)) {
            shared.rooms.remove(&self.room);
        }
    }

    fn answer(&self, visit: u32, answer: Result<Nameplate, RefuseWhy>) {
        let mut shared = self.shared.lock().unwrap();
        let Some(room) = shared.rooms.get_mut(&self.room) else { return };
        if room.knock.as_ref().is_some_and(|(in_flight, _)| *in_flight == visit) {
            let (_, reply) = room.knock.take().expect("checked");
            let _ = reply.send(answer);
        }
    }
}

impl Drop for MemoryListener {
    fn drop(&mut self) {
        let mut shared = self.shared.lock().unwrap();
        if let Some(room) = shared.rooms.get_mut(&self.room).filter(|room| room.listener.as_ref().is_some_and(|(attach, _)| *attach == self.attach)) {
            room.listener = None;
            room.knock = None;
        }
    }
}

impl RoomGuest for MemoryMailbox {
    async fn knock(&self, room: &str) -> Result<Nameplate, KnockError> {
        let answer = {
            let mut shared = self.shared.lock().unwrap();
            let room = shared.rooms.get_mut(room).ok_or(KnockError::NoListener)?;
            let (_, listener) = room.listener.as_ref().ok_or(KnockError::NoListener)?;
            if room.knock.as_ref().is_some_and(|(_, reply)| !reply.is_closed()) {
                return Err(KnockError::Refused(RefuseWhy::Busy));
            }
            room.visits += 1;
            let visit = room.visits;
            let (reply, answer) = oneshot::channel();
            listener.send(visit).map_err(|_| KnockError::NoListener)?;
            room.knock = Some((visit, reply));
            answer
        };
        match answer.await {
            Ok(Ok(nameplate)) => Ok(nameplate),
            Ok(Err(why)) => Err(KnockError::Refused(why)),
            Err(_) => Err(KnockError::NoListener),
        }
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
        let (rx, tx) = plate.guest.take().ok_or(MailboxError::Unknown)?;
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
