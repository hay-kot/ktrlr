//! Session sharing, guest side: this machine joins a conversation another machine hosts. A joined share pairs through the code
//! server, dials the host's endpoint and reads the conversation the host sends. It lives in memory only, so a restart forgets it.
//!
//! The network work runs on the share runtime and reports through the same channel as the host side; the daemon thread that reads
//! it (`apply`) changes the joined share under the state lock and publishes events. A guest reads, and proposes messages that only the host
//! can approve: it sends the hello, a leave, and proposals and withdrawals of its own, and none of them reaches the host's agent unless the
//! host runs `share.approve`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ::share::wire::{
    Can, ChatLine, DocumentRef, EndReason, GuestMsg, HostMsg, MAX_ROW_IMAGES, NoDocument, PROTOCOL_VERSION, Proposal, ProposalState as WireState, Row, RowKind, RowToolStatus, SharePart, TaskRef,
    ThreadComment, ThreadHead, ThreadRefused, Typist,
};
use ::share::{EndpointConfig, KnockError, Link, LinkError, MailboxError, PairError, Password, PeerAddr, RoomGuest, ShareEndpoint, Task, Ticket, WsMailbox, pairing};
use ktrlr_ops::agent::conversation::{EventKind, HarnessEvent, ImageRef, Item, ItemKind, MessageFrom, ToolCall, ToolKind, ToolStatus};
use ktrlr_ops::agent::share::{
    ChatLineView, CommandLevel, JoinedChatIn, JoinedEndReason, JoinedEnded, JoinedImage, JoinedImageIn, JoinedPath, JoinedProposal, JoinedProposalRef, JoinedRef, JoinedState, JoinedTypingIn,
    JoinedTypist, JoinedView, MAX_PROPOSAL_BYTES, MAX_WAITING_PER_GUEST, ProposalState, ShareJoinIn, ShareProposeIn, ShareRole, ShareTypingOut,
};
use ktrlr_ops::agent::share_tasks::JoinedTask;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::gateway::{Allowlist, Guard, RateBucket, Report, Reports};
use super::joined_documents::Asks;
use super::joined_threads::HeldThread;
use super::ops::{endpoint_config, own_id};
use super::{Engine, ShareClock, Shares, about, chat, joined_diff, joined_documents, joined_tasks, joined_threads, roles};
use crate::{Inner, State, lock};

/// Rows a joined share holds. A host that sends more makes the oldest go, so a hostile host cannot grow this daemon's memory
/// without bound. A busy conversation of several hours stays well under it.
pub(super) const MAX_ROWS: usize = 5_000;

/// What the held rows may weigh together (text, tool input and output, ids), in bytes. Also the most one `share.joined` answer carries.
pub(super) const MAX_BYTES: usize = 32 * 1024 * 1024;

/// Joined shares that are not over, per machine. Each holds a link to a host.
pub(super) const MAX_ACTIVE: usize = 8;

/// Ended and failed joined shares that stay until the person closes them; the oldest go first.
const KEPT_OVER: usize = 20;

/// How long `share.leave` waits for the task to say goodbye and for the host to close: the frame, then the link's close.
const LEAVE_WAIT: Duration = Duration::from_secs(10);

/// How long binding the endpoint may take.
const BIND_WAIT: Duration = Duration::from_secs(30);

/// The longest a name the host sent (its user, its agent) is shown.
const MAX_SHOWN_CHARS: usize = 128;

/// What decoded rows may weigh together while they wait for the daemon thread, per joined share. One frame can go over it, since a
/// frame is at most 1 MiB; the task waits for the daemon to catch up before it reports more.
const MAX_IN_FLIGHT: usize = 4 * 1024 * 1024;

/// Frames read but not yet handled, per link. They wait as the bytes that came, so they take at most this many times `MAX_FRAME`.
const READ_AHEAD: usize = 4;

/// The longest JSON of a tool input that stays structured. A real host sends a longer one as clipped text (`MAX_ROW_INPUT` in
/// `gateway.rs`), so only a host that does not keep to that has it clipped here.
const MAX_INPUT_JSON: usize = 32 * 1024;

/// The furthest ahead a host's `ends_at` may lie: a host that sends more means nothing by it. The host's clock is not this one, so
/// the check is loose.
const MAX_ENDS_AHEAD_MS: u64 = 366 * 24 * 60 * 60 * 1000;

const WRONG_CODE: &str = "That code didn't work, and it is now off. Ask for a new one.";

/// The waits and the redial schedule of a guest. Tests shorten them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GuestTiming {
    /// How long pairing with the host may take once the code server is open.
    pub pair_wait: Duration,
    pub dial_wait: Duration,
    /// How long one frame to the host may take to send.
    pub send_wait: Duration,
    /// How long, after pairing, a guest the host turns away at the door keeps dialing (the host lets the guest's endpoint in a moment
    /// after pairing, and can be a moment behind), on the share clock.
    pub connect_window_ms: u64,
    pub redial_first: Duration,
    pub redial_cap: Duration,
    /// How long a lost link is tried again before the share ends as unreachable, on the share clock.
    pub offline_grace_ms: u64,
    /// How long the guest waits for the host to close after it said it leaves.
    pub leave_linger: Duration,
    pub path_every: Duration,
    /// How long a link that got a welcome must stay up before the grace for a lost link starts over, on the share clock. A host
    /// that accepts, sends a frame and closes again must not keep the share alive.
    pub stable_ms: u64,
    /// Frames the host may send in a burst, then per second. Past it the reader waits, which slows the host's sends: a fast stream
    /// from a real host goes over this rate, so it must slow the host, not end the link.
    pub frame_burst: u32,
    pub frames_per_sec: u64,
    /// Snapshots the host may send in a burst, then per second. The app reads and draws the whole conversation again for each. A real host
    /// sends one when it lets the guest in, when the guest fell behind, and each time its history is replaced: also for every unsent
    /// message its person dismisses, so the burst is more than a person does in a row.
    pub snapshot_burst: u32,
    pub snapshots_per_sec: u64,
    /// Bytes the host may send per second, after a burst. Past it the reader waits, which slows the host's sends.
    pub read_bytes_per_sec: u64,
    pub read_burst_bytes: u64,
}

impl Default for GuestTiming {
    fn default() -> Self {
        GuestTiming {
            pair_wait: Duration::from_secs(60),
            dial_wait: Duration::from_secs(15),
            send_wait: Duration::from_secs(5),
            connect_window_ms: 30_000,
            redial_first: Duration::from_millis(250),
            redial_cap: Duration::from_secs(5),
            offline_grace_ms: 2 * 60 * 1000,
            leave_linger: Duration::from_secs(3),
            path_every: Duration::from_secs(5),
            stable_ms: 30_000,
            frame_burst: 400,
            frames_per_sec: 500,
            snapshot_burst: 16,
            snapshots_per_sec: 1,
            read_bytes_per_sec: 8 << 20,
            read_burst_bytes: 16 << 20,
        }
    }
}

/// The proposals a joined share keeps: the newest, and decided ones go first.
pub(super) const MAX_PROPOSALS: usize = 64;

/// How long views carry the host's last role change: as long as the app shows it (`ROLE_NOTE_SHOWN` in `src/sharing/joined.rs`). An app
/// that opens the share later must not show an old change as news, and it cannot age the note itself: this daemon's clock may be on
/// another machine.
const ROLE_NOTE_KEPT_MS: u64 = 5_000;

/// The least time between two `typing on` frames this guest sends. Any local caller can reach `share.joined_typing`, and the host's budget for
/// this link must stay for proposals.
const MIN_TYPING_GAP_MS: u64 = 2_000;

/// The most typing names a joined share keeps from one frame.
const MAX_TYPING_SHOWN: usize = 8;

/// The longest image id and media type a guest takes from a host; a frame past either is skipped.
const MAX_IMAGE_ID_BYTES: usize = 128;
const MAX_MEDIA_TYPE_BYTES: usize = 64;

/// The longest base64 an image frame may carry: the host's per-image cap, encoded. A frame past it is skipped.
const MAX_IMAGE_DATA_BYTES: usize = super::images::MAX_SHARED_IMAGE.div_ceil(3) * 4;

const TOO_MUCH_IMAGE_DATA: &str = "Image not shown: too much image data";

/// The longest row id a guest takes from a host's proposal; a longer one is read as none.
const MAX_ROW_ID_CHARS: usize = 256;
/// The most characters of the host's reason that a guest keeps for a message that did not reach the agent.
const MAX_REASON_CHARS: usize = 300;

/// What the daemon says to the task of a joined share.
pub(super) enum Command {
    /// Say goodbye to the host and end. Signals once the link is closed.
    Leave(SyncSender<()>),
    /// Send a proposal or a withdrawal on the link. It is never queued past a lost link: the guest is told it did not go.
    Send(GuestMsg),
}

/// What a task reports about its joined share.
#[derive(Debug)]
pub(crate) enum Event {
    Paired {
        words: [String; 2],
    },
    Welcomed {
        host: String,
        agent: String,
        ends_at: Option<u64>,
        you: u8,
        role: Option<ShareRole>,
        can: Vec<Can>,
    },
    /// Who the host says is typing now, the host and the guests, this guest included.
    Typing(Vec<Typist>),
    /// A line of chat, the guest's own included.
    Chat(ChatLine),
    /// The chat so far, in place of the lines held.
    ChatHistory(Vec<ChatLine>),
    /// What the session is called and which parts the share has.
    About {
        session: Option<String>,
        parts: Vec<SharePart>,
    },
    /// The whole list of documents the host shares.
    Documents {
        documents: Vec<DocumentRef>,
        left_out: usize,
    },
    /// A document this guest opened, or why it has no text.
    Document {
        id: String,
        text: String,
        why: Option<NoDocument>,
    },
    /// The tasks the host shares now, in place of the ones held.
    Tasks {
        tasks: Vec<TaskRef>,
        left_out: usize,
    },
    Task(Box<JoinedTask>),
    /// Who answers the host's agent now. None from a host that does not say, or with a level this ktrlr does not know.
    Level(Option<CommandLevel>),
    /// How the host took this guest's answer: `why` is the host's word when it did not reach the agent.
    Answered {
        ok: bool,
        why: Option<String>,
    },
    /// The whole list of the diff's changed files.
    DiffFiles {
        files: Vec<::share::wire::DiffFileRef>,
        left_out: usize,
    },
    /// A file of the diff this guest opened.
    DiffFile {
        id: String,
        revision: u64,
        version: String,
        state: ::share::wire::DiffFileState,
        hunks: Vec<::share::wire::DiffHunk>,
    },
    /// The threads of an open document, in place of the ones held.
    Threads {
        document: String,
        revision: u64,
        threads: Vec<HeldThread>,
    },
    ThreadChanged {
        document: String,
        head: Box<ThreadHead>,
        comment: Option<Box<ThreadComment>>,
    },
    ThreadGone {
        document: String,
        thread: String,
    },
    ThreadAnswer {
        req: String,
        waiting: bool,
        why: Option<ThreadRefused>,
    },
    /// A request about a thread did not go out, since the link was down.
    ThreadUnsent(String),
    /// The host changed this guest's role. `note` is the line the guest reads about it.
    Role {
        role: Option<ShareRole>,
        can: Vec<Can>,
        note: String,
    },
    Snapshot {
        rows: Vec<Held>,
        working: bool,
    },
    Row(Box<Held>),
    /// The bytes of an image a row names, or the host's note on why it sends none.
    Image {
        id: String,
        media_type: String,
        data: String,
        note: Option<String>,
    },
    Working(bool),
    Path(JoinedPath),
    /// The host moved the end of the share.
    Ends(u64),
    /// The link dropped and is tried again.
    Offline {
        error: String,
    },
    /// A frame came again after `Offline`.
    Back,
    Ended(JoinedEndReason),
    Failed(String),
    /// A proposal or a withdrawal the host told of: the share's own, or another guest's.
    Proposal(Box<JoinedProposal>),
    /// A proposal this guest made did not go out, since the link was down or the send failed: it was never sent.
    Undelivered(String),
}

fn ended_reason(reason: EndReason) -> JoinedEndReason {
    match reason {
        EndReason::Stopped => JoinedEndReason::Stopped,
        EndReason::Expired => JoinedEndReason::Expired,
        EndReason::ConversationClosed => JoinedEndReason::ConversationClosed,
        EndReason::SharingOff => JoinedEndReason::SharingOff,
        EndReason::HostShutdown => JoinedEndReason::HostShutdown,
        EndReason::HostUnreachable => JoinedEndReason::HostUnreachable,
        EndReason::Removed => JoinedEndReason::Removed,
        EndReason::Other => JoinedEndReason::Other,
    }
}

/// A word of an enum as serde names it (`shell`, `task`), or none for one this build does not know.
fn word<T: DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_value(Value::String(text.to_owned())).ok()
}

/// A tool input as the host sent it, or as clipped text when it is structured and long: small JSON values take many times their text.
fn bounded_input(input: Value) -> Value {
    if input.is_string() {
        return input;
    }
    let text = input.to_string();
    if text.len() <= MAX_INPUT_JSON {
        return input;
    }
    let end = text.floor_char_boundary(MAX_INPUT_JSON);
    let mut clipped = format!("{}\n[... {} more bytes not shown]", &text[..end], text.len() - end);
    // A formatted string grows by doubling, and `weight` counts its length only.
    clipped.shrink_to_fit();
    Value::String(clipped)
}

/// A wire row as the conversation item the app already draws. Only what the wire carries: no times, paths, requests or todo
/// lists. An image is not available until its bytes arrive; one the host gave a note for carries the note and keeps its own name. A kind or status this build does not know shows as a notice or a lost call, whose text still reads.
pub(super) fn item_of(row: Row) -> Item {
    let kind = match row.kind {
        RowKind::User => ItemKind::User,
        RowKind::Assistant => ItemKind::Assistant,
        RowKind::Thinking => ItemKind::Thinking,
        RowKind::Tool => ItemKind::Tool,
        RowKind::Notice | RowKind::Other => ItemKind::Notice,
        RowKind::Event => ItemKind::Event,
    };
    let tool = row.tool.map(|tool| ToolCall {
        name: tool.name,
        input: bounded_input(tool.input),
        output: tool.output,
        status: match tool.status {
            RowToolStatus::Running => ToolStatus::Running,
            RowToolStatus::Asking => ToolStatus::Asking,
            RowToolStatus::Done => ToolStatus::Done,
            RowToolStatus::Failed => ToolStatus::Failed,
            RowToolStatus::Denied => ToolStatus::Denied,
            RowToolStatus::Lost | RowToolStatus::Other => ToolStatus::Lost,
        },
        request: None,
        kind: tool.kind.as_deref().and_then(word::<ToolKind>),
        todos: Vec::new(),
        tokens: None,
        background: None,
        subagents: Vec::new(),
        nested_in: tool.nested_in,
        share_ask: tool.ask.filter(|ask| ::share::wire::valid_proposal_id(ask)),
        host_only: tool.host_only,
        reason: tool.reason.as_deref().and_then(::share::wire::clean_ask_reason),
        answered_by: tool.by.map(|by| MessageFrom { guest: by.guest.map(|guest| guest.0), share: None, name: ::share::wire::clean_name(&by.name).unwrap_or_else(|| "someone".to_owned()) }),
    });
    let event = row.event.map(|event| HarnessEvent { kind: word::<EventKind>(&event.kind).unwrap_or(EventKind::Message), summary: event.summary, failed: event.failed });
    // A host names only the sender of a user row, with a name it cleaned; a guest cleans it again, as it does a proposal's author.
    let from = row.from.filter(|_| kind == ItemKind::User).map(|from| MessageFrom {
        guest: from.guest.map(|guest| guest.0),
        share: None,
        name: ::share::wire::clean_name(&from.name).unwrap_or_else(|| "a guest".to_owned()),
    });
    let images =
        row.images.into_iter().take(MAX_ROW_IMAGES).map(|image| ImageRef { id: image.id, name: image.name, media_type: image.media_type, path: None, available: false, note: image.note }).collect();
    Item { id: row.id, kind, text: row.text, tool, event, images, streaming: row.streaming, started_at: None, ended_at: None, parent: row.parent, not_sent: None, from }
}

/// Words from the host that a guest shows: no control characters, at most `MAX_REASON_CHARS`.
fn clean_reason(why: &str) -> String {
    why.chars().filter(|c| !c.is_control()).take(MAX_REASON_CHARS).collect::<String>().trim().to_owned()
}

/// A proposal the host told of, as this guest keeps it, or none for one that is not well formed. A host cannot make a guest hold more than
/// the limits allow: the text is cut at the limit and the name is cleaned. `mine` is set where the guest's own place is known.
fn proposal_of(proposal: Proposal) -> Option<JoinedProposal> {
    let state = match proposal.state {
        WireState::Waiting => ProposalState::Waiting,
        WireState::Approved => ProposalState::Approved,
        WireState::Rejected => ProposalState::Rejected,
        WireState::Withdrawn => ProposalState::Withdrawn,
        WireState::Dropped => ProposalState::Dropped,
        WireState::Other => return None,
    };
    let valid_id = ::share::wire::valid_proposal_id(&proposal.id);
    if !valid_id || proposal.author.0 < 1 {
        return None;
    }
    let mut end = proposal.text.len().min(MAX_PROPOSAL_BYTES);
    while !proposal.text.is_char_boundary(end) {
        end -= 1;
    }
    let item = proposal.row.filter(|row| !row.is_empty() && row.chars().count() <= MAX_ROW_ID_CHARS);
    let author_name = ::share::wire::clean_name(&proposal.author_name).unwrap_or_else(|| "a guest".to_owned());
    Some(JoinedProposal {
        id: proposal.id,
        author: proposal.author.0,
        author_name,
        text: proposal.text[..end].to_owned(),
        at: proposal.at,
        state,
        mine: false,
        item,
        not_sent: proposal.not_sent.map(|why| clean_reason(&why)).filter(|why| !why.is_empty()),
    })
}

/// What a JSON value holds on the heap, rounded up. Small values take many times their text: an object of one entry is a few bytes of JSON
/// and over 600 of memory.
fn heap_of(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => 0,
        Value::String(text) => text.len(),
        Value::Array(items) if items.is_empty() => 0,
        // A list that was read grew by doubling.
        Value::Array(items) => items.len().next_power_of_two().max(4) * size_of::<Value>() + items.iter().map(heap_of).sum::<usize>(),
        // A map node has room for eleven entries and holds five at least, but for a map of fewer.
        Value::Object(entries) => {
            let nodes = entries.len().div_ceil(5) * 11 * (size_of::<String>() + size_of::<Value>());
            nodes + entries.iter().map(|(key, value)| key.len() + heap_of(value)).sum::<usize>()
        }
    }
}

fn weight(item: &Item) -> usize {
    let tool = item.tool.as_ref().map_or(0, |tool| tool.name.len() + tool.output.len() + tool.nested_in.as_ref().map_or(0, String::len) + heap_of(&tool.input));
    let event = item.event.as_ref().map_or(0, |event| event.summary.len());
    let images: usize = item.images.iter().map(|image| size_of::<ImageRef>() + image.id.len() + image.name.len() + image.media_type.len() + image.note.as_ref().map_or(0, String::len)).sum();
    size_of::<Item>() + item.id.len() + item.text.len() + item.parent.as_ref().map_or(0, String::len) + tool + event + images
}

/// How the id of an image file starts. It names the file's path, so other bytes can come under the same id.
const FILE_IMAGE: &str = "file-";

/// The id the host sent for the image a row shows as `id`.
fn wire_image_id(id: &str) -> &str {
    match id.split_once('~') {
        Some((wire, _)) if id.starts_with(FILE_IMAGE) => wire,
        _ => id,
    }
}

/// What a joined share holds of an image: its bytes, or the note the host gave in their place.
#[derive(Debug)]
enum StoredImage {
    Bytes {
        media_type: String,
        data: Arc<str>,
        /// The id rows show it under. A view keeps a picture it loaded by its id, so an image file's id names its bytes too.
        shown_id: String,
        /// A snapshot came after these bytes, so the host may send others once.
        renewable: bool,
    },
    Missing(String),
}

impl StoredImage {
    fn bytes(id: &str, media_type: String, data: String) -> StoredImage {
        let shown_id = if id.starts_with(FILE_IMAGE) {
            let mut hasher = DefaultHasher::new();
            data.hash(&mut hasher);
            format!("{id}~{:016x}", hasher.finish())
        } else {
            id.to_owned()
        };
        StoredImage::Bytes { media_type, data: Arc::from(data), shown_id, renewable: false }
    }

    fn weight(&self, id: &str) -> usize {
        id.len()
            + match self {
                StoredImage::Bytes { media_type, data, shown_id, .. } => media_type.len() + data.len() + shown_id.len(),
                StoredImage::Missing(note) => note.len(),
            }
    }
}

/// Makes the images of `held` read as the store has them, and weighs the row again: a note counts in every row that shows it. Answers
/// whether the row changed.
fn settle(images: &HashMap<String, StoredImage>, held: &mut Held) -> bool {
    let differs = |image: &ImageRef| match images.get(wire_image_id(&image.id)) {
        Some(StoredImage::Bytes { shown_id, .. }) => !image.available || image.id != *shown_id,
        Some(StoredImage::Missing(note)) => image.available || image.note.as_ref() != Some(note),
        None => false,
    };
    if !held.item.images.iter().any(differs) {
        return false;
    }
    for image in &mut Arc::make_mut(&mut held.item).images {
        match images.get(wire_image_id(&image.id)) {
            Some(StoredImage::Bytes { shown_id, .. }) => {
                image.available = true;
                // Not `clone_from`: it keeps the room of the old id, which the host may have made long and the weight does not see.
                image.id = shown_id.clone();
            }
            Some(StoredImage::Missing(note)) => {
                image.available = false;
                image.note = Some(note.clone());
            }
            None => {}
        }
    }
    held.weight = weight(&held.item);
    true
}

/// A row as the app draws it, with what it weighs. Made on the task, so the daemon thread under the state lock only inserts it.
#[derive(Debug)]
pub(crate) struct Held {
    item: Arc<Item>,
    weight: usize,
}

impl Held {
    pub(super) fn of(row: Row) -> Held {
        let item = item_of(row);
        Held { weight: weight(&item), item: Arc::new(item) }
    }
}

/// The rows of one joined share, oldest first, capped by count and by weight. The images they name weigh with them, and an image
/// that no held row names goes.
#[derive(Default)]
pub(super) struct Transcript {
    rows: VecDeque<Held>,
    bytes: usize,
    images: HashMap<String, StoredImage>,
    image_bytes: usize,
}

impl Transcript {
    /// The new rows replace the old; images they still name stay, until the host sends other bytes for one.
    fn replace(&mut self, rows: Vec<Held>) {
        let named: HashSet<&str> = rows.iter().flat_map(|held| held.item.images.iter().map(|image| wire_image_id(&image.id))).collect();
        self.images.retain(|id, _| named.contains(id.as_str()));
        for image in self.images.values_mut() {
            if let StoredImage::Bytes { renewable, .. } = image {
                *renewable = true;
            }
        }
        self.image_bytes = self.images.iter().map(|(id, image)| image.weight(id)).sum();
        self.rows.clear();
        self.bytes = 0;
        for held in rows {
            self.push(held);
        }
    }

    fn push(&mut self, mut held: Held) {
        settle(&self.images, &mut held);
        self.bytes += held.weight;
        self.rows.push_back(held);
        self.evict();
    }

    /// A row with a known id replaces that row where it stands; a new one goes last. Answers the item as it is held, or none when
    /// the caps dropped it at once: a row that is not held must not be published.
    fn upsert(&mut self, mut held: Held) -> Option<Arc<Item>> {
        settle(&self.images, &mut held);
        let item = held.item.clone();
        match self.rows.iter().rposition(|old| old.item.id == item.id) {
            Some(at) => {
                self.bytes = self.bytes - self.rows[at].weight + held.weight;
                let old = std::mem::replace(&mut self.rows[at], held);
                self.release_images(&old);
                (self.evict() <= at).then_some(item)
            }
            None => {
                self.push(held);
                Some(item)
            }
        }
    }

    /// Keeps the bytes of image `id`, if a held row names it, and answers the rows that now show it as available (or with the host's
    /// note). An image no row names is dropped: its row is gone or never came. One that is settled changes only when bytes come for an
    /// image that had a note, or once per snapshot when other bytes come, as after a redial: every row that names it is published again, so
    /// a host must not cause that at will.
    fn image(&mut self, id: String, stored: StoredImage) -> Vec<Arc<Item>> {
        match (self.images.get(&id), &stored) {
            (None, _) | (Some(StoredImage::Missing(_)), StoredImage::Bytes { .. }) => {}
            (Some(StoredImage::Bytes { data: old, renewable: true, .. }), StoredImage::Bytes { data, .. }) if old != data => {}
            _ => return Vec::new(),
        }
        if !self.rows.iter().any(|held| held.item.images.iter().any(|image| wire_image_id(&image.id) == id)) {
            return Vec::new();
        }
        self.store_image(&id, stored);
        self.evict();
        // Eviction only drops whole rows, and one row may name many images: the bytes are refused when the rows that must stay are over the cap.
        if self.bytes + self.image_bytes > MAX_BYTES && matches!(self.images.get(&id), Some(StoredImage::Bytes { .. })) {
            self.store_image(&id, StoredImage::Missing(TOO_MUCH_IMAGE_DATA.to_owned()));
        }
        let mut changed = Vec::new();
        for (at, held) in self.rows.iter_mut().enumerate() {
            let before = held.weight;
            if held.item.images.iter().any(|image| wire_image_id(&image.id) == id) && settle(&self.images, held) {
                self.bytes = self.bytes - before + held.weight;
                changed.push((at, held.item.clone()));
            }
        }
        let gone = self.evict();
        changed.into_iter().filter(|(at, _)| *at >= gone).map(|(_, item)| item).collect()
    }

    fn store_image(&mut self, id: &str, stored: StoredImage) {
        self.image_bytes += stored.weight(id);
        if let Some(old) = self.images.insert(id.to_owned(), stored) {
            self.image_bytes -= old.weight(id);
        }
    }

    /// The bytes of the image a row shows as `id` and their type, to answer a view of the joined share.
    pub(super) fn image_data(&self, id: &str) -> Option<(String, Arc<str>)> {
        match self.images.get(wire_image_id(id))? {
            StoredImage::Bytes { media_type, data, .. } => Some((media_type.clone(), data.clone())),
            StoredImage::Missing(_) => None,
        }
    }

    /// Drops the images `old` named that no held row names any more.
    fn release_images(&mut self, old: &Held) {
        if self.images.is_empty() {
            return;
        }
        for image in &old.item.images {
            let id = wire_image_id(&image.id);
            let still_named = self.rows.iter().any(|held| held.item.images.iter().any(|other| wire_image_id(&other.id) == id));
            if !still_named && let Some(gone) = self.images.remove(id) {
                self.image_bytes -= gone.weight(id);
            }
        }
    }

    /// The oldest rows go until the rest fit. The newest row always stays, whatever it weighs. Answers how many went.
    fn evict(&mut self) -> usize {
        let mut gone = 0;
        while self.rows.len() > MAX_ROWS || (self.bytes + self.image_bytes > MAX_BYTES && self.rows.len() > 1) {
            if let Some(old) = self.rows.pop_front() {
                self.bytes -= old.weight;
                gone += 1;
                self.release_images(&old);
            }
        }
        gone
    }

    /// The rows by reference, so a reader can leave the state lock before it copies them.
    pub(super) fn items(&self) -> Vec<Arc<Item>> {
        self.rows.iter().map(|held| held.item.clone()).collect()
    }
}

pub(super) struct Joined {
    pub(super) id: String,
    name: String,
    state: JoinedState,
    words: Option<[String; 2]>,
    host: Option<String>,
    agent: Option<String>,
    you: Option<u8>,
    ends_at: Option<u64>,
    working: bool,
    path: Option<JoinedPath>,
    revision: u64,
    error: Option<String>,
    ended: Option<JoinedEnded>,
    created_at: u64,
    welcomed: bool,
    transcript: Transcript,
    /// Oldest first, at most `MAX_PROPOSALS`.
    proposals: Vec<JoinedProposal>,
    role: Option<ShareRole>,
    can: Vec<Can>,
    /// The others who type, from the host's last typing frame.
    typing: Vec<JoinedTypist>,
    /// Whether the last typing frame this guest sent said `on`, and when the last `on` went out on the share clock.
    typing_on: bool,
    typing_sent_at: Option<u64>,
    /// The session's name on the host and the parts of the share. None and empty from a host that does not send them.
    session_name: Option<String>,
    pub(super) parts: Vec<SharePart>,
    pub(super) documents: joined_documents::Held,
    pub(super) diff: joined_diff::Held,
    pub(super) tasks: joined_tasks::Held,
    pub(super) requests: joined_threads::Requests,
    /// The chat lines the host let this guest read, oldest first, at most `chat::KEPT_LINES`.
    chat: Vec<ChatLineView>,
    /// When this guest's own lines went out, so that a local caller cannot spend the link's frame budget on chat.
    chat_rate: chat::Rate,
    /// The host's last role change as a line, with the time it arrived on the share clock. Views carry it for `ROLE_NOTE_KEPT_MS`.
    role_note: Option<(String, u64)>,
    /// Who answers the host's agent, as the host last said.
    level: Option<CommandLevel>,
    /// Why the host turned down this guest's last answer, kept until the next answer goes.
    answer_note: Option<String>,
    task: Option<Task>,
    pub(super) commands: mpsc::UnboundedSender<Command>,
    /// How the task ended, if it did: a leave that races the end of the task keeps the real reason.
    finale: Finale,
}

/// The longest refusal of an answer a guest shows: the host's words are a line, never a page.
const MAX_ANSWER_NOTE_CHARS: usize = 200;

fn level_of_wire(level: ::share::wire::CommandLevel) -> Option<CommandLevel> {
    match level {
        ::share::wire::CommandLevel::OnlyMe => Some(CommandLevel::OnlyMe),
        ::share::wire::CommandLevel::Editors => Some(CommandLevel::Editors),
        ::share::wire::CommandLevel::Skip => Some(CommandLevel::Skip),
        ::share::wire::CommandLevel::Other => None,
    }
}

/// The last event of a task, kept where the daemon side can read it before the report has been applied.
pub(super) type Finale = Arc<Mutex<Option<Event>>>;

/// What an event did to a joined share.
#[derive(Debug, PartialEq)]
pub(super) enum Applied {
    Ignored,
    Changed,
    Row(Arc<Item>),
    /// Rows whose image arrived.
    Rows(Vec<Arc<Item>>),
    /// The document of this id came.
    Document(String),
    /// The threads of the document of this id changed, or this guest's send of them.
    Threads(String),
    /// The list of the diff or a file of it changed.
    Diff,
    /// The threads of the diff changed, or this guest's send of them.
    DiffThreads,
}

/// A chat line as this guest shows it: the host's frame read with the limits a guest holds it to. A line with a blank or oversize text or an id a
/// guest could not have made is skipped, and a name the host did not clean shows as `Someone`.
fn clean_chat_line(line: ChatLine) -> Option<ChatLine> {
    if !chat::valid_text(&line.text) || !::share::wire::valid_proposal_id(&line.id) {
        return None;
    }
    let name = ::share::wire::clean_name(&line.name).unwrap_or_else(|| "Someone".to_owned());
    let text = ::share::wire::clean_chat_text(&line.text);
    if ::share::wire::is_blank(&text) {
        return None;
    }
    Some(ChatLine { name: shown(name), text, ..line })
}

/// The newest `chat::KEPT_LINES` of a chat history, each held to the same limits as a live line and each id of a writer once.
fn clean_history(lines: Vec<ChatLine>) -> Vec<ChatLine> {
    let too_many = lines.len().saturating_sub(chat::KEPT_LINES);
    // Not `collect`: it reuses the room of the host's list, which can be a whole frame long.
    let mut kept: Vec<ChatLine> = Vec::new();
    for line in lines.into_iter().skip(too_many).filter_map(clean_chat_line) {
        if !kept.iter().any(|held| held.from == line.from && held.id == line.id) {
            kept.push(line);
        }
    }
    kept
}

fn shown(text: String) -> String {
    text.chars().take(MAX_SHOWN_CHARS).collect()
}

impl Joined {
    pub(super) fn new(id: String, name: String, created_at: u64, task: Option<Task>, commands: mpsc::UnboundedSender<Command>, finale: Finale) -> Joined {
        Joined {
            id,
            name,
            state: JoinedState::Pairing,
            words: None,
            host: None,
            agent: None,
            you: None,
            ends_at: None,
            working: false,
            path: None,
            revision: 0,
            error: None,
            ended: None,
            created_at,
            welcomed: false,
            transcript: Transcript::default(),
            proposals: Vec::new(),
            role: None,
            can: Vec::new(),
            typing: Vec::new(),
            typing_on: false,
            typing_sent_at: None,
            session_name: None,
            parts: Vec::new(),
            documents: joined_documents::Held::default(),
            diff: joined_diff::Held::default(),
            tasks: joined_tasks::Held::default(),
            requests: joined_threads::Requests::default(),
            chat: Vec::new(),
            chat_rate: chat::Rate::default(),
            role_note: None,
            level: None,
            answer_note: None,
            task,
            commands,
            finale,
        }
    }

    pub(super) fn state(&self) -> JoinedState {
        self.state
    }

    pub(super) fn can(&self, can: Can) -> bool {
        self.can.contains(&can)
    }

    pub(super) fn is_over(&self) -> bool {
        matches!(self.state, JoinedState::Ended | JoinedState::Failed)
    }

    pub(super) fn view(&self, now: u64) -> JoinedView {
        let role_note = self.role_note.as_ref().filter(|(_, at)| now.saturating_sub(*at) < ROLE_NOTE_KEPT_MS);
        JoinedView {
            id: self.id.clone(),
            machine: sessions::LOCAL_MACHINE.to_owned(),
            state: self.state,
            name: self.name.clone(),
            words: self.words.clone(),
            host: self.host.clone(),
            agent: self.agent.clone(),
            you: self.you,
            ends_at: self.ends_at,
            working: self.working,
            path: self.path,
            revision: self.revision,
            error: self.error.clone(),
            ended: self.ended.clone(),
            created_at: self.created_at,
            proposals: self.proposals.clone(),
            role: self.role,
            can: self.can.iter().map(|can| roles::can_word(*can).to_owned()).collect(),
            typing: self.typing.iter().map(|t| t.name.clone()).collect(),
            typists: self.typing.clone(),
            session_name: self.session_name.clone(),
            parts: self.parts.iter().filter_map(|part| about::part_word(*part)).map(str::to_owned).collect(),
            tasks_revision: self.tasks.revision,
            chat: self.chat.clone(),
            documents_revision: self.documents.revision,
            diff_revision: self.diff.revision,
            role_note: role_note.map(|(note, _)| note.clone()),
            role_note_at: role_note.map(|(_, at)| *at),
            rows: Vec::new(),
            level: self.level,
            answer_note: self.answer_note.clone(),
        }
    }

    /// Whether the host's last `can` lets this guest answer the agent.
    pub(super) fn can_answer(&self) -> bool {
        self.can.contains(&Can::Answer)
    }

    /// An answer went to the host: what the host said of the last one no longer applies.
    pub(super) fn answer_sent(&mut self) {
        self.answer_note = None;
    }

    /// What ends this share when the person leaves: how the task ended, if it already did, else the leave.
    fn leave_event(&self) -> Event {
        self.finale.lock().ok().and_then(|mut finale| finale.take()).unwrap_or(Event::Ended(JoinedEndReason::Left))
    }

    /// Applies what the task reported. A joined share that is over takes nothing more; rows, status and a snapshot count only once the
    /// host has welcomed this guest, so a host that sends them first changes nothing.
    pub(super) fn apply(&mut self, event: Event, now: u64) -> Applied {
        if self.is_over() {
            return Applied::Ignored;
        }
        match event {
            Event::Paired { words } => {
                self.words = Some(words);
                self.state = JoinedState::Waiting;
            }
            Event::Welcomed { host, agent, ends_at, you, role, can } => {
                self.role = role;
                self.can = can;
                self.typing.clear();
                self.typing_on = false;
                self.host = Some(shown(host));
                self.agent = Some(shown(agent));
                self.ends_at = ends_at;
                self.you = Some(you);
                self.welcomed = true;
                self.documents_welcomed();
                self.diff_welcomed();
                self.threads_welcomed();
                self.state = JoinedState::Live;
                self.error = None;
            }
            Event::Snapshot { rows, working } => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                self.transcript.replace(rows);
                self.working = working;
                self.revision += 1;
            }
            Event::Row(row) => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                return self.transcript.upsert(*row).map_or(Applied::Ignored, Applied::Row);
            }
            Event::Image { id, media_type, data, note } => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                let stored = match note {
                    Some(note) => StoredImage::Missing(shown(note)),
                    None => StoredImage::bytes(&id, media_type, data),
                };
                let rows = self.transcript.image(id, stored);
                return if rows.is_empty() { Applied::Ignored } else { Applied::Rows(rows) };
            }
            Event::Working(working) => {
                if !self.welcomed || self.working == working {
                    return Applied::Ignored;
                }
                self.working = working;
            }
            Event::Ends(ends_at) => {
                if !self.welcomed || self.ends_at == Some(ends_at) {
                    return Applied::Ignored;
                }
                self.ends_at = Some(ends_at);
            }
            Event::Path(path) => {
                if self.path == Some(path) {
                    return Applied::Ignored;
                }
                self.path = Some(path);
            }
            Event::Typing(who) => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                let you = self.you;
                let typists: Vec<JoinedTypist> = who.into_iter().filter(|t| Some(t.id) != you).map(|t| JoinedTypist { id: t.id, name: shown(t.name) }).collect();
                if typists == self.typing {
                    return Applied::Ignored;
                }
                self.typing = typists;
            }
            Event::Chat(line) => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                self.chat.push(chat::view_of(&line));
                if self.chat.len() > chat::KEPT_LINES {
                    self.chat.remove(0);
                }
            }
            Event::ChatHistory(lines) => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                self.chat = lines.iter().map(chat::view_of).collect();
            }
            Event::About { session, parts } => {
                if !self.welcomed || (self.session_name == session && self.parts == parts) {
                    return Applied::Ignored;
                }
                self.session_name = session;
                self.documents_named(&parts);
                self.diff_named(&parts);
                self.tasks_named(&parts);
                self.parts = parts;
            }
            Event::Documents { documents, left_out } => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                return self.documents_listed(documents, left_out);
            }
            Event::Document { id, text, why } => return self.document_came(id, text, why),
            Event::DiffFiles { files, left_out, .. } => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                return self.diff_listed(files, left_out);
            }
            Event::DiffFile { id, revision, version, state, hunks } => return self.diff_file_came(id, revision, version, state, hunks),
            Event::Tasks { tasks, left_out } => return self.tasks_listed(tasks, left_out),
            Event::Task(task) => return self.task_came(*task),
            Event::Threads { document, revision, threads } => return self.threads_listed(document, revision, threads),
            Event::ThreadChanged { document, head, comment } => return self.thread_changed(document, *head, comment.map(|comment| *comment)),
            Event::ThreadGone { document, thread } => return self.thread_gone(document, &thread),
            Event::ThreadAnswer { req, waiting, why } => return self.thread_answered(&req, waiting, why),
            Event::ThreadUnsent(req) => return self.thread_unsent(&req),
            Event::Offline { error } => {
                self.state = JoinedState::Offline;
                self.typing.clear();
                self.forget_requests();
                self.error = Some(error);
            }
            Event::Back => {
                self.state = if self.welcomed { JoinedState::Live } else { JoinedState::Waiting };
                self.error = None;
            }
            Event::Ended(reason) => {
                self.state = JoinedState::Ended;
                self.ended = Some(JoinedEnded { reason, at: now });
                if reason != JoinedEndReason::HostUnreachable {
                    self.error = None;
                }
                self.finish();
            }
            Event::Failed(error) => {
                self.state = JoinedState::Failed;
                self.error = Some(error);
                self.finish();
            }
            Event::Proposal(proposal) => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                return if self.told_proposal(*proposal) { Applied::Changed } else { Applied::Ignored };
            }
            Event::Level(level) => {
                if !self.welcomed || self.level == level {
                    return Applied::Ignored;
                }
                self.level = level;
            }
            Event::Answered { ok, why } => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                self.answer_note = if ok { None } else { Some(why.unwrap_or_else(|| "The host did not take your answer".to_owned())) };
            }
            Event::Role { role, can, note } => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                let note = if role.is_some() && role == self.role { roles::send_note(&can) } else { note };
                self.role = role;
                self.can = can;
                self.role_note = Some((shown(note), now));
            }
            Event::Undelivered(id) => {
                let Some(mine) = self.proposals.iter_mut().find(|p| p.mine && p.id == id && p.state == ProposalState::Waiting) else { return Applied::Ignored };
                mine.state = ProposalState::Dropped;
            }
        }
        Applied::Changed
    }

    /// Keeps a proposal the host told of. The host says whose it is, and this guest's own waiting ones are never evicted, so one that would
    /// wait as this guest's must be in the list already and within the limit `share.propose` holds.
    fn told_proposal(&mut self, proposal: JoinedProposal) -> bool {
        if self.you == Some(proposal.author) && proposal.state == ProposalState::Waiting {
            let is_it = |p: &JoinedProposal| p.author == proposal.author && p.id == proposal.id;
            let others = self.proposals.iter().filter(|p| p.mine && p.state == ProposalState::Waiting && !is_it(p)).count();
            if others >= MAX_WAITING_PER_GUEST || !self.proposals.iter().any(is_it) {
                return false;
            }
        }
        self.keep_proposal(proposal)
    }

    /// Puts a proposal where it belongs: it replaces the one of the same author and id, else goes last. Answers whether
    /// the list changed.
    fn keep_proposal(&mut self, mut proposal: JoinedProposal) -> bool {
        proposal.mine = self.you == Some(proposal.author);
        match self.proposals.iter().position(|p| p.author == proposal.author && p.id == proposal.id) {
            Some(at) if self.proposals[at] == proposal => return false,
            Some(at) => self.proposals[at] = proposal,
            None => self.proposals.push(proposal),
        }
        self.bound_proposals();
        true
    }

    /// The oldest decided proposals go first, then the oldest waiting one of another guest, until at most `MAX_PROPOSALS` are left. This
    /// guest's own waiting proposals stay: there are at most `MAX_WAITING_PER_GUEST`, and the host has not answered them.
    fn bound_proposals(&mut self) {
        while self.proposals.len() > MAX_PROPOSALS {
            let Some(at) = self.proposals.iter().position(|p| p.state != ProposalState::Waiting).or_else(|| self.proposals.iter().position(|p| !p.mine)) else { return };
            self.proposals.remove(at);
        }
    }

    fn waiting_of_mine(&self) -> usize {
        self.proposals.iter().filter(|p| p.mine && p.state == ProposalState::Waiting).count()
    }

    /// The typing frame to send for `on`, or none: the host has not listed typing for this guest, the share is not live, an `on` came less than
    /// `MIN_TYPING_GAP_MS` after the last one sent, or an `off` came when the host was not told `on`. Each dropped call costs the link nothing.
    fn typing_frame(&mut self, on: bool, now: u64) -> Option<GuestMsg> {
        if self.state != JoinedState::Live || !self.can.contains(&Can::Typing) {
            return None;
        }
        if on {
            if self.typing_sent_at.is_some_and(|at| now.saturating_sub(at) < MIN_TYPING_GAP_MS) {
                return None;
            }
            self.typing_sent_at = Some(now);
        } else if !self.typing_on {
            return None;
        }
        self.typing_on = on;
        Some(GuestMsg::Typing { on })
    }

    /// The chat frame for `text`, or why there is none: the text is blank or too long, the share is not live, the host has not listed chat for this
    /// guest (a Viewer, or a host older than chat), or the guest is over its rate. Nothing is sent for a refusal, and no line shows before the host's copy.
    fn chat_frame(&mut self, text: String, now: u64) -> Result<GuestMsg, RpcError> {
        if !chat::valid_text(&text) {
            return Err(invalid(format!("the line is empty or over {} bytes", ::share::wire::MAX_CHAT_BYTES)));
        }
        if self.state != JoinedState::Live {
            return Err(conflict("the share is not live, so a line cannot be sent now").hint("wait until the host lets you in, or until the link is back"));
        }
        if !self.can.contains(&Can::Chat) {
            return Err(conflict("you cannot chat in this share").hint("the host sets what a guest may do: share.role; an older host has no chat"));
        }
        if !self.chat_rate.allow(now, chat::MAX_LINES_IN_WINDOW) {
            return Err(conflict("you send chat lines too fast").hint("wait a few seconds"));
        }
        Ok(GuestMsg::Chat { id: ktrlr_kernel::random_id("ch-"), text })
    }

    /// The stop frame, or none: the host has not listed stop for this guest, or the share is not live.
    pub(super) fn send(&self, msg: GuestMsg) {
        let _ = self.commands.send(Command::Send(msg));
    }

    fn stop_frame(&self) -> Option<GuestMsg> {
        (self.state == JoinedState::Live && self.can.contains(&Can::Stop)).then_some(GuestMsg::Stop)
    }

    /// A share that is over sends nothing more: what still waited was never sent.
    fn drop_waiting_proposals(&mut self) {
        for proposal in self.proposals.iter_mut().filter(|p| p.state == ProposalState::Waiting) {
            proposal.state = ProposalState::Dropped;
        }
    }

    fn finish(&mut self) {
        self.drop_waiting_proposals();
        self.requests = joined_threads::Requests::default();
        self.typing.clear();
        self.path = None;
        self.working = false;
        self.task = None;
    }

    /// Stops the task, if one runs. Only for a joined share the daemon ends by itself.
    pub(super) fn abort(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Shares {
    /// Every joined share, newest first, with no rows.
    pub(super) fn joined_views(&self) -> Vec<JoinedView> {
        let mut all: Vec<&Joined> = self.joined.values().collect();
        all.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
        let now = self.now();
        all.into_iter().map(|joined| joined.view(now)).collect()
    }

    pub(super) fn joined_view(&self, id: &str) -> Option<JoinedView> {
        self.joined.get(id).map(|joined| joined.view(self.now()))
    }

    /// The media type and base64 bytes of image `image` in joined share `joined`, or none while they have not come or the host sent a note.
    pub(crate) fn joined_image(&self, joined: &str, image: &str) -> Option<(String, Arc<str>)> {
        self.joined.get(own_id(joined))?.transcript.image_data(image)
    }

    /// Joined shares that are not over: the ones that need the engine.
    pub(super) fn active_joined(&self) -> usize {
        self.joined.values().filter(|joined| !joined.is_over()).count()
    }

    fn prune_joined(&mut self) {
        let mut over: Vec<(u64, String)> = self.joined.values().filter(|j| j.is_over()).map(|j| (j.ended.as_ref().map_or(j.created_at, |e| e.at), j.id.clone())).collect();
        if over.len() <= KEPT_OVER {
            return;
        }
        over.sort();
        for (_, id) in over.drain(..over.len() - KEPT_OVER) {
            self.joined.remove(&id);
        }
    }

    /// The daemon stops: the tasks end and the joined shares stay as they were.
    pub(super) fn abort_joined(&mut self) {
        self.joined.values_mut().for_each(Joined::abort);
    }
}

fn publish_changed(state: &mut State, id: &str) {
    if let Some(view) = state.shares.joined_view(id) {
        state.hub.publish(Topic::Shares, "share.joined.changed", json!({ "machine": sessions::LOCAL_MACHINE, "joined": view }));
    }
}

/// Applies a task's report under the state lock and tells the viewers of a row at once. Answers whether the joined share changed: the
/// caller publishes it, once for a batch of reports.
pub(super) fn apply(state: &mut State, id: &str, event: Event) -> bool {
    let now = state.shares.now();
    let Some(joined) = state.shares.joined.get_mut(id) else { return false };
    let was_over = joined.is_over();
    let mut changed = false;
    match joined.apply(event, now) {
        Applied::Ignored => {}
        Applied::Changed => changed = true,
        Applied::Row(row) => state.hub.publish(Topic::Shares, "share.row", json!({ "machine": sessions::LOCAL_MACHINE, "joined": id, "row": row })),
        Applied::Document(document) => state.hub.publish(Topic::Shares, "share.joined.document", json!({ "machine": sessions::LOCAL_MACHINE, "joined": id, "document": document })),
        Applied::Threads(document) => state.hub.publish(Topic::Shares, "share.joined.thread", json!({ "machine": sessions::LOCAL_MACHINE, "joined": id, "document": document })),
        Applied::Diff => state.hub.publish(Topic::Shares, "share.joined.diff", json!({ "machine": sessions::LOCAL_MACHINE, "joined": id })),
        Applied::DiffThreads => state.hub.publish(Topic::Shares, "share.joined.thread", json!({ "machine": sessions::LOCAL_MACHINE, "joined": id, "diff": true })),
        Applied::Rows(rows) => {
            for row in rows {
                state.hub.publish(Topic::Shares, "share.row", json!({ "machine": sessions::LOCAL_MACHINE, "joined": id, "row": row }));
            }
        }
    }
    let over = state.shares.joined.get(id).is_some_and(Joined::is_over);
    if over && !was_over {
        state.shares.prune_joined();
        if let Some(reports) = &state.shares.reports {
            let _ = reports.try_send(Report::Check);
        }
    }
    changed
}

/// Tells the viewers of each joined share in `ids` once.
pub(super) fn publish_joined(state: &mut State, ids: impl IntoIterator<Item = String>) {
    let mut seen = HashSet::new();
    for id in ids.into_iter().filter(|id| seen.insert(id.clone())) {
        publish_changed(state, &id);
    }
}

pub(super) fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

pub(super) fn not_found(id: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no joined share {id}")).hint("ktrl share list shows them; a daemon restart forgets every joined share")
}

/// `share.join`: answers at once with the share in state pairing. The pairing and the link run on the share runtime.
pub(super) fn join(inner: &Arc<Inner>, input: ShareJoinIn) -> Result<JoinedView, RpcError> {
    let settings = lock(&inner.config).share.clone();
    let ticket = Ticket::parse(&input.code).map_err(|e| invalid(format!("{e}")).hint("copy the code or invite link the host gave you, or its ktrlr://join link"))?;
    let name = input.name.unwrap_or_else(|| settings.name.clone());
    let name =
        ::share::wire::clean_name(&name).ok_or_else(|| invalid("give the name the host will see: ktrl share join <code> --name <name>").hint("or set a default: ktrl share settings --name <name>"))?;
    let config = endpoint_config(inner, &settings)?;

    let mut state = inner.state();
    if state.shares.active_joined() >= MAX_ACTIVE {
        return Err(RpcError::new(ErrorKind::Conflict, format!("{MAX_ACTIVE} joined shares are already open")).hint("leave one with 'ktrl share leave <joined>', then try again"));
    }
    let (engine, _creating) = state.shares.engine_for_create()?;
    let guard = engine.guard_for_task().ok_or_else(|| RpcError::new(ErrorKind::Unavailable, "sharing is closing"))?;
    let id = ktrlr_kernel::random_id("sj-");
    let (commands_tx, commands) = mpsc::unbounded_channel();
    let session = Session::new(id.clone(), engine.reports.clone(), state.shares.clock(), engine.guest_timing, commands, guard);
    let finale = session.finale.clone();
    let task = engine.runtime.spawn(run(Run { session, engine: engine.clone(), ticket, name: name.clone(), code_server: settings.code_server, config }));
    let created_at = state.shares.now();
    state.shares.joined.insert(id.clone(), Joined::new(id.clone(), name, created_at, Some(task), commands_tx, finale));
    publish_changed(&mut state, &id);
    state.shares.joined_view(&id).ok_or_else(|| not_found(&id))
}

/// `share.joined`: the share with its rows. The state lock is held for the references only; the rows are copied and serialized after.
pub(super) fn joined_with_rows(inner: &Arc<Inner>, joined: &str) -> Result<JoinedView, RpcError> {
    let id = own_id(joined);
    let (mut view, rows) = {
        let state = inner.state();
        let held = state.shares.joined.get(id).ok_or_else(|| not_found(id))?;
        (held.view(state.shares.now()), held.transcript.items())
    };
    view.rows = rows.iter().map(|item| Item::clone(item)).collect();
    Ok(view)
}

/// `share.joined_image`: the bytes of an image the host sent, from this daemon's memory.
pub(super) fn joined_image(state: &State, input: &JoinedImageIn) -> Result<JoinedImage, RpcError> {
    let id = own_id(&input.joined);
    if state.shares.joined_view(id).is_none() {
        return Err(not_found(id));
    }
    let (media_type, data) = state.shares.joined_image(id, &input.image).ok_or_else(|| {
        RpcError::new(ErrorKind::NotFound, format!("joined share {id} holds no image {}", input.image)).hint("the host sends an image after its row; a row's images say which are available")
    })?;
    Ok(JoinedImage { joined: id.to_owned(), machine: sessions::LOCAL_MACHINE.to_owned(), image: input.image.clone(), media_type, data: data.to_string() })
}

/// `share.leave`: a joined share that is over is forgotten; one that is not says goodbye to the host first.
pub(super) fn leave(inner: &Arc<Inner>, input: JoinedRef) -> Result<JoinedView, RpcError> {
    let id = own_id(&input.joined).to_owned();
    let done = {
        let mut state = inner.state();
        let now = state.shares.now();
        let Some(joined) = state.shares.joined.get_mut(&id) else { return Err(not_found(&id)) };
        if joined.is_over() {
            let view = joined.view(now);
            state.shares.joined.remove(&id);
            return Ok(view);
        }
        let (done, waiting) = sync_channel(1);
        let has_link = joined.state != JoinedState::Pairing && joined.commands.send(Command::Leave(done)).is_ok();
        if !has_link {
            end_here(&mut state, &id);
            return state.shares.joined_view(&id).ok_or_else(|| not_found(&id));
        }
        waiting
    };
    // The task answers once the host closed the link; a host that does not is not waited on for ever.
    let _ = done.recv_timeout(LEAVE_WAIT);
    let mut state = inner.state();
    end_here(&mut state, &id);
    state.shares.joined_view(&id).ok_or_else(|| not_found(&id))
}

fn conflict(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Conflict, message)
}

/// The host drops a guest that sends a blank or oversize message, so the guest refuses it first, by the host's own rule.
pub(super) fn check_text(text: &str) -> Result<(), RpcError> {
    if ::share::wire::is_blank(text) || text.len() > MAX_PROPOSAL_BYTES {
        return Err(invalid(format!("the message is empty or over {MAX_PROPOSAL_BYTES} bytes")));
    }
    Ok(())
}

/// A proposal id the host would treat as a protocol break is no id of this guest's.
pub(super) fn check_proposal_id(id: &str) -> Result<(), RpcError> {
    if !::share::wire::valid_proposal_id(id) {
        return Err(invalid("a proposal id has 1 to 64 characters of A-Z, a-z, 0-9, _ and -"));
    }
    Ok(())
}

/// `share.propose`: sends one message to the host, who alone can approve it. The proposal shows in the share as waiting at once, which
/// is also how the limit of three counts it. It is sent under the state lock, so the host's answer cannot be applied before it is there.
pub(super) fn propose(inner: &Arc<Inner>, input: ShareProposeIn) -> Result<JoinedView, RpcError> {
    let id = own_id(&input.joined).to_owned();
    check_text(&input.text)?;
    let mut state = inner.state();
    let now = state.shares.now();
    let joined = state.shares.joined.get_mut(&id).ok_or_else(|| not_found(&id))?;
    if joined.state != JoinedState::Live {
        return Err(conflict("the share is not live, so a message cannot be proposed now").hint("wait until the host lets you in, or until the link is back"));
    }
    let Some(you) = joined.you else { return Err(conflict("the host has not welcomed this guest yet")) };
    if !joined.can.contains(&Can::Propose) {
        return Err(conflict("you can only read this share").hint("the host sets what a guest may do: share.role"));
    }
    if joined.waiting_of_mine() >= MAX_WAITING_PER_GUEST {
        return Err(conflict(format!("{MAX_WAITING_PER_GUEST} of your messages already wait for the host")).hint("withdraw one with 'ktrl share withdraw', or wait for the host's answer"));
    }
    let proposal = ktrlr_kernel::random_id("pr-");
    joined.commands.send(Command::Send(GuestMsg::Propose { id: proposal.clone(), text: input.text.clone() })).map_err(|_| conflict("the link to the host is closed"))?;
    let author_name = joined.name.clone();
    joined.keep_proposal(JoinedProposal { id: proposal, author: you, author_name, text: input.text, at: now, state: ProposalState::Waiting, mine: true, item: None, not_sent: None });
    publish_changed(&mut state, &id);
    state.shares.joined_view(&id).ok_or_else(|| not_found(&id))
}

/// `share.joined_typing`: tells the host this guest types. It is best effort: a call the guest may not make, or that comes too soon, answers
/// nothing and sends nothing.
pub(super) fn joined_typing(inner: &Arc<Inner>, input: &JoinedTypingIn) -> Result<ShareTypingOut, RpcError> {
    let id = own_id(&input.joined).to_owned();
    let mut state = inner.state();
    let now = state.shares.now();
    let joined = state.shares.joined.get_mut(&id).ok_or_else(|| not_found(&id))?;
    if let Some(frame) = joined.typing_frame(input.on, now) {
        let _ = joined.commands.send(Command::Send(frame));
    }
    Ok(ShareTypingOut {})
}

/// `share.joined_chat`: sends one line of chat to the host. The line shows in the share when the host's copy comes back, the guest's own
/// included, so a line the host dropped never shows. A guest that may not chat, or sends faster than `chat::MAX_LINES_IN_WINDOW` lines in
/// `chat::RATE_WINDOW_MS`, is refused here: the host would drop the line, and the link's frame budget stays for what the guest needs.
pub(super) fn joined_chat(inner: &Arc<Inner>, input: JoinedChatIn) -> Result<JoinedView, RpcError> {
    let id = own_id(&input.joined).to_owned();
    let mut state = inner.state();
    let now = state.shares.now();
    let joined = state.shares.joined.get_mut(&id).ok_or_else(|| not_found(&id))?;
    let frame = joined.chat_frame(input.text, now)?;
    joined.commands.send(Command::Send(frame)).map_err(|_| conflict("the link to the host is closed"))?;
    state.shares.joined_view(&id).ok_or_else(|| not_found(&id))
}

/// `share.joined_stop`: asks the host's agent to stop. Best effort like typing: a call the guest may not make answers nothing and sends nothing.
pub(super) fn joined_stop(inner: &Arc<Inner>, input: &JoinedRef) -> Result<ShareTypingOut, RpcError> {
    let id = own_id(&input.joined).to_owned();
    let state = inner.state();
    let joined = state.shares.joined.get(&id).ok_or_else(|| not_found(&id))?;
    if let Some(frame) = joined.stop_frame() {
        let _ = joined.commands.send(Command::Send(frame));
    }
    Ok(ShareTypingOut {})
}

/// `share.withdraw`: tells the host that one of this guest's own waiting proposals is taken back. It shows withdrawn when the host says so.
pub(super) fn withdraw(inner: &Arc<Inner>, input: JoinedProposalRef) -> Result<JoinedView, RpcError> {
    let id = own_id(&input.joined).to_owned();
    check_proposal_id(&input.proposal)?;
    let state = inner.state();
    let joined = state.shares.joined.get(&id).ok_or_else(|| not_found(&id))?;
    let Some(mine) = joined.proposals.iter().find(|p| p.mine && p.id == input.proposal) else {
        return Err(RpcError::new(ErrorKind::NotFound, format!("no proposal {} of yours in {id}", input.proposal)).hint("share.joined lists the proposals; only your own can be withdrawn"));
    };
    if mine.state != ProposalState::Waiting {
        return Err(conflict(format!("proposal {} is not waiting any more", input.proposal)));
    }
    if joined.state != JoinedState::Live {
        return Err(conflict("the share is not live, so a message cannot be withdrawn now"));
    }
    joined.commands.send(Command::Send(GuestMsg::Withdraw { id: input.proposal })).map_err(|_| conflict("the link to the host is closed"))?;
    Ok(joined.view(state.shares.now()))
}

/// Ends a joined share from the daemon's side, if it is not over already: as left, unless the task had already ended it another way.
fn end_here(state: &mut State, id: &str) {
    if let Some(joined) = state.shares.joined.get_mut(id)
        && !joined.is_over()
    {
        joined.abort();
        let event = joined.leave_event();
        apply(state, id, event);
    }
}

/// What a joined share's task holds apart from the engine.
struct Session {
    joined: String,
    reports: Reports,
    clock: ShareClock,
    timing: GuestTiming,
    commands: mpsc::UnboundedReceiver<Command>,
    _guard: Guard,
    in_flight: Arc<AtomicUsize>,
    finale: Finale,
}

/// What a reported event weighs on its way to the daemon thread. It gives the weight back when the report is applied or dropped.
#[derive(Debug)]
pub(crate) struct Flight {
    counter: Arc<AtomicUsize>,
    bytes: usize,
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.counter.fetch_sub(self.bytes, Ordering::SeqCst);
    }
}

impl Event {
    fn weight(&self) -> usize {
        match self {
            Event::Snapshot { rows, .. } => rows.iter().map(|held| held.weight).sum(),
            Event::Row(held) => held.weight,
            Event::Image { data, .. } => data.len(),
            Event::Documents { documents, .. } => joined_documents::list_weight(documents),
            Event::Document { text, .. } => text.len(),
            Event::DiffFiles { files, .. } => joined_diff::list_weight(files),
            Event::DiffFile { hunks, .. } => joined_diff::hunks_weight(hunks),
            Event::ChatHistory(lines) => lines.iter().map(|line| std::mem::size_of::<ChatLine>() + line.id.len() + line.name.len() + line.text.len()).sum(),
            Event::Tasks { tasks, .. } => joined_tasks::list_weight(tasks),
            Event::Task(task) => joined_tasks::weight(task),
            Event::Threads { threads, .. } => joined_threads::weight(threads),
            Event::ThreadChanged { head, comment, .. } => head.quote.len() + comment.as_ref().map_or(0, |comment| comment.text.len()),
            _ => 0,
        }
    }
}

impl Session {
    fn new(joined: String, reports: Reports, clock: ShareClock, timing: GuestTiming, commands: mpsc::UnboundedReceiver<Command>, guard: Guard) -> Session {
        Session { joined, reports, clock, timing, commands, _guard: guard, in_flight: Arc::default(), finale: Finale::default() }
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    /// Reports the event that ends the task. It is also kept where `share.leave` can read it: a leave that arrives while the report
    /// waits in the queue must not turn the real reason into "left".
    async fn conclude(&self, event: Event) {
        let kept = match &event {
            Event::Ended(reason) => Some(Event::Ended(*reason)),
            Event::Failed(error) => Some(Event::Failed(error.clone())),
            _ => None,
        };
        if let (Some(kept), Ok(mut finale)) = (kept, self.finale.lock()) {
            *finale = Some(kept);
        }
        self.emit(event).await;
    }

    /// Hands an event to the daemon thread, in order. A full channel makes the task wait, which slows the host's frames down to what
    /// the daemon applies; nothing queues without bound and no runtime thread blocks.
    async fn emit(&self, event: Event) {
        let bytes = event.weight();
        if bytes > 0 {
            room_in_flight(&self.in_flight).await;
        }
        self.in_flight.fetch_add(bytes, Ordering::SeqCst);
        let flight = Flight { counter: self.in_flight.clone(), bytes };
        let mut report = Report::Guest { joined: self.joined.clone(), event, flight };
        loop {
            match self.reports.try_send(report) {
                Ok(()) | Err(TrySendError::Disconnected(_)) => return,
                Err(TrySendError::Full(back)) => {
                    report = back;
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
    }
}

/// Waits until what was reported and not yet applied weighs less than `MAX_IN_FLIGHT`.
async fn room_in_flight(in_flight: &AtomicUsize) {
    while in_flight.load(Ordering::SeqCst) >= MAX_IN_FLIGHT {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

struct Run {
    session: Session,
    engine: Arc<Engine>,
    ticket: Ticket,
    name: String,
    code_server: String,
    config: EndpointConfig,
}

/// Counts one place on the endpoint's allow list for the host, and gives it back when the task ends or is stopped.
struct Allowance {
    allowlist: Arc<Allowlist>,
    id: ::share::EndpointId,
}

impl Allowance {
    fn new(allowlist: Arc<Allowlist>, id: ::share::EndpointId) -> Allowance {
        allowlist.allow(id);
        Allowance { allowlist, id }
    }
}

impl Drop for Allowance {
    fn drop(&mut self) {
        self.allowlist.forget(self.id);
    }
}

async fn run(run: Run) {
    let Run { mut session, engine, ticket, name, code_server, config } = run;
    let paired = match pair(&session, &engine, &config, &ticket, &name, &code_server).await {
        Ok(paired) => paired,
        Err(failed) => {
            session.conclude(failed).await;
            return;
        }
    };
    // The host lets this guest's endpoint in as soon as it paired, and the guest lets the host's in the same way: an endpoint takes
    // connections from the ids it was told of, in both directions.
    let _allowance = Allowance::new(paired.allowlist, paired.host.id());
    session.emit(Event::Paired { words: paired.words }).await;
    let end = serve(&mut session, &paired.endpoint, &paired.host).await;
    session.conclude(end).await;
}

struct Paired {
    endpoint: Arc<ShareEndpoint>,
    allowlist: Arc<Allowlist>,
    host: PeerAddr,
    words: [String; 2],
}

fn mailbox_failure(error: &MailboxError) -> String {
    match error {
        MailboxError::Unknown | MailboxError::Expired => "That code is not valid, has run out or was already used. Ask for a new one.".to_owned(),
        MailboxError::Closed => WRONG_CODE.to_owned(),
        MailboxError::RateLimited => "The code server is busy with too many tries. Wait a minute and try again.".to_owned(),
        MailboxError::Unreachable(why) => format!("Couldn't reach the code server ({why}). Check your connection and share.code_server."),
        MailboxError::NoListener | MailboxError::NoRooms => error.to_string(),
    }
}

fn pair_failure(error: &PairError) -> String {
    match error {
        PairError::WrongCode => WRONG_CODE.to_owned(),
        PairError::Mailbox(error) => mailbox_failure(error),
        PairError::Protocol => "The pairing broke off. Ask for a new code.".to_owned(),
        PairError::Name => "That name can't be used. Pick another one.".to_owned(),
        PairError::Timeout | PairError::Unopened => "The host did not answer in time. Ask for a new code.".to_owned(),
        PairError::WrongHost => WRONG_HOST.to_owned(),
    }
}

/// What a guest reads when a knock got no nameplate.
fn knock_failure(error: &KnockError) -> String {
    match error {
        KnockError::Mailbox(error) => mailbox_failure(error),
        other => other.to_string(),
    }
}

/// What a guest reads when the endpoint it paired with is not the one the link was made for: someone else answered on the link's room.
const WRONG_HOST: &str = "This link does not match the host";

async fn pair(session: &Session, engine: &Engine, config: &EndpointConfig, ticket: &Ticket, name: &str, code_server: &str) -> Result<Paired, Event> {
    let failed = |text: String| Event::Failed(text);
    let (endpoint, allowlist) = match timeout(BIND_WAIT, engine.endpoint(config)).await {
        Ok(Ok(open)) => open,
        Ok(Err(e)) => return Err(failed(format!("Couldn't open the sharing endpoint: {e}"))),
        Err(_) => return Err(failed("Couldn't open the sharing endpoint in time.".to_owned())),
    };
    use ::share::Mailbox;
    let mailbox = WsMailbox::new(code_server);
    let me = endpoint.addr().await.map_err(|e| failed(format!("Couldn't find an address to share: {e}")))?;
    let wait = session.timing.pair_wait;
    let paired = match ticket {
        Ticket::Code(code) => {
            let channel = mailbox.open(code.nameplate).await.map_err(|e| failed(mailbox_failure(&e)))?;
            pairing::guest(channel, Password::Code(code), &me, name, wait).await.map_err(|e| failed(pair_failure(&e)))?
        }
        Ticket::Invite(invite) => {
            let nameplate = mailbox.knock(&invite.room()).await.map_err(|e| failed(knock_failure(&e)))?;
            let channel = mailbox.open(nameplate).await.map_err(|e| failed(mailbox_failure(&e)))?;
            pairing::guest_of_invite(channel, invite, nameplate, &me, name, wait).await.map_err(|e| failed(pair_failure(&e)))?
        }
    };
    Ok(Paired { endpoint, allowlist, host: paired.peer, words: paired.check_words })
}

/// What the link's last stretch came to.
enum Over {
    /// The share is over, or can go no further.
    Event(Event),
    /// The link dropped, or was closed at the door.
    Lost,
}

/// Where a guest stands while it keeps a link to the host.
struct Progress {
    paired_at: u64,
    /// Whether the host ever answered on a link: a link it turns away at the door never does.
    heard: bool,
    lost_at: Option<u64>,
    offline_shown: bool,
    backoff: Duration,
    path: Option<JoinedPath>,
    welcomed: bool,
    /// The host's id for this share, from its welcome. A redial says it so the host returns the guest to the right share.
    share: Option<String>,
    /// When the link that runs now got its welcome, on the share clock.
    link_welcomed_at: Option<u64>,
    /// The list of documents the host is sending on the link that runs now.
    listing: Option<joined_documents::Listing>,
    /// The same of the diff's files.
    diff_listing: Option<joined_diff::Listing>,
    /// The same of the threads of one document.
    threads: Option<joined_threads::Listing>,
}

impl Progress {
    /// A link that got a welcome and stayed up for `stable_ms` was the host coming back: the grace for a lost link starts over. Any
    /// other frame proves little, since a host can accept, send one and close, again and again.
    fn settle(&mut self, now: u64, timing: &GuestTiming) {
        if self.link_welcomed_at.is_some_and(|at| now >= at.saturating_add(timing.stable_ms)) {
            self.lost_at = None;
            self.backoff = timing.redial_first;
        }
    }
}

fn leaving(command: Option<Command>) -> Event {
    if let Some(Command::Leave(done)) = command {
        let _ = done.try_send(());
    }
    Event::Ended(JoinedEndReason::Left)
}

/// A proposal that has no link to go on is told apart from one that was sent: the share shows it dropped, never waiting for an answer
/// that cannot come. A withdrawal with no link changes nothing, since the proposal still waits at the host.
async fn undelivered(session: &Session, message: GuestMsg) {
    if let Some(req) = message.thread_request() {
        session.emit(Event::ThreadUnsent(req.to_owned())).await;
    } else if let GuestMsg::Propose { id, .. } = message {
        session.emit(Event::Undelivered(id)).await;
    }
}

async fn dial(endpoint: &ShareEndpoint, host: &PeerAddr, wait: Duration) -> Option<Link> {
    timeout(wait, endpoint.dial(host)).await.ok()?.ok()
}

/// Keeps a link to the host until the share is over. A link that drops is dialed again with a growing wait; the host may refuse the
/// first dials, for the allow list of its endpoint can be a moment behind its pairing.
async fn serve(session: &mut Session, endpoint: &ShareEndpoint, host: &PeerAddr) -> Event {
    let timing = session.timing;
    let mut progress = Progress {
        paired_at: session.now(),
        heard: false,
        lost_at: None,
        offline_shown: false,
        backoff: timing.redial_first,
        path: None,
        welcomed: false,
        share: None,
        link_welcomed_at: None,
        listing: None,
        diff_listing: None,
        threads: None,
    };
    loop {
        let dialed = tokio::select! {
            biased;
            command = session.commands.recv() => match command {
                Some(Command::Send(message)) => {
                    undelivered(session, message).await;
                    continue;
                }
                command => return leaving(command),
            },
            link = dial(endpoint, host, timing.dial_wait) => link,
        };
        if let Some(link) = dialed {
            match over(session, link, &mut progress).await {
                Over::Event(event) => return event,
                Over::Lost => {}
            }
        }
        let now = session.now();
        if progress.heard {
            let since = *progress.lost_at.get_or_insert(now);
            if now >= since + timing.offline_grace_ms {
                return Event::Ended(JoinedEndReason::HostUnreachable);
            }
            if !progress.offline_shown {
                progress.offline_shown = true;
                session.emit(Event::Offline { error: "Lost the connection to the host. Trying again.".to_owned() }).await;
            }
        } else if now >= progress.paired_at + timing.connect_window_ms {
            return Event::Failed("Couldn't connect to the host. The share may have ended. Ask for a new code.".to_owned());
        }
        tokio::select! {
            biased;
            command = session.commands.recv() => match command {
                Some(Command::Send(message)) => undelivered(session, message).await,
                command => return leaving(command),
            },
            () = tokio::time::sleep(progress.backoff) => {}
        }
        progress.backoff = (progress.backoff * 2).min(timing.redial_cap);
    }
}

/// Ends the reader task with the link, whichever way `over` returns.
struct Reader(JoinHandle<()>);

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn path_differs(old: Option<JoinedPath>, new: Option<JoinedPath>) -> bool {
    match (old, new) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(old), Some(new)) => old.direct != new.direct || old.rtt_ms.abs_diff(new.rtt_ms) > (old.rtt_ms / 4).max(25),
    }
}

fn unreadable() -> Event {
    Event::Failed("The host sent something this version of ktrlr can't read.".to_owned())
}

/// Reads one frame. A message type a newer host sends is skipped before the rest of the frame is decoded. This does not limit a hostile
/// host: a frame that hides its type, such as one that names it twice, is decoded in full, and so is any frame of a known type.
fn read_frame(bytes: &[u8]) -> Result<Option<HostMsg>, serde_json::Error> {
    #[derive(serde::Deserialize)]
    struct Named {
        #[serde(rename = "type")]
        name: Option<String>,
    }
    if let Ok(Named { name }) = serde_json::from_slice(bytes) {
        // A frame that is only a type reads as none when the type is unknown, and as a message or an error when it is known.
        let known = name.is_some_and(|name| !matches!(HostMsg::from_frame(json!({ "type": name })), Ok(None)));
        if !known {
            return Ok(None);
        }
    }
    HostMsg::from_frame(serde_json::from_slice(bytes)?)
}

/// Logs why a frame did not go out: the link is dropped then, and its reader, which would have named the reason, with it.
fn went_out(sent: Result<Result<(), LinkError>, tokio::time::error::Elapsed>) -> bool {
    match sent {
        Ok(Ok(())) => return true,
        Ok(Err(error)) => tracing::info!(?error, "a send to the host failed"),
        Err(_) => tracing::info!("a send to the host took too long"),
    }
    false
}

/// One link: the hello, then the host's frames until it closes or the share ends. The frames are read on a task of their own, since
/// a read cut off by another branch would lose the bytes it had taken.
async fn over(session: &mut Session, link: Link, progress: &mut Progress) -> Over {
    let timing = session.timing;
    let (handle, mut writer, mut reader) = link.split();
    if !went_out(timeout(timing.send_wait, writer.send(&GuestMsg::Hello { version: PROTOCOL_VERSION, share: progress.share.clone() })).await) {
        handle.close("no hello");
        return Over::Lost;
    }
    progress.link_welcomed_at = None;
    progress.listing = None;
    progress.threads = None;
    let (tx, mut frames) = mpsc::channel(READ_AHEAD);
    let mut bytes = RateBucket::new(timing.read_bytes_per_sec, timing.read_burst_bytes);
    let mut frame_rate = RateBucket::new(timing.frames_per_sec, u64::from(timing.frame_burst));
    let mut snapshot_rate = RateBucket::new(timing.snapshots_per_sec, u64::from(timing.snapshot_burst));
    let _reader = Reader(tokio::spawn(async move {
        loop {
            let frame = reader.recv_bytes().await;
            if let Ok(body) = &frame {
                let now = tokio::time::Instant::now();
                tokio::time::sleep(bytes.charge(now, 4 + body.len() as u64).max(frame_rate.charge(now, 1))).await;
            }
            let last = frame.is_err();
            if tx.send(frame).await.is_err() || last {
                return;
            }
        }
    }));
    let started = session.now();
    let mut pending: Option<Backlog> = None;
    // Past the snapshot limit the frames after a snapshot wait, and the person's own messages still go out.
    let mut resume_at = tokio::time::Instant::now();
    let in_flight = session.in_flight.clone();
    let mut asks = Asks::new();
    let mut path_tick = tokio::time::interval(timing.path_every);
    path_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let end = loop {
        tokio::select! {
            frame = async {
                tokio::time::sleep_until(resume_at).await;
                // One decoded frame at a time: the next is decoded once the daemon thread took the last heavy one.
                room_in_flight(&in_flight).await;
                frames.recv().await
            } => {
                let body = match frame {
                    None => break Over::Lost,
                    Some(Err(LinkError::Closed(why))) => {
                        tracing::info!(?why, "the link to the host closed");
                        break Over::Lost;
                    }
                    Some(Err(_)) => break Over::Event(unreadable()),
                    Some(Ok(body)) => body,
                };
                match read_frame(&body) {
                    Err(_) => break Over::Event(unreadable()),
                    Ok(None) => {}
                    Ok(Some(message)) => {
                        progress.heard = true;
                        if matches!(message, HostMsg::Snapshot { .. }) {
                            let now = tokio::time::Instant::now();
                            resume_at = now + snapshot_rate.charge(now, 1);
                        }
                        if matches!(&message, HostMsg::About { parts, .. } if !parts.contains(&SharePart::Documents)) {
                            asks.forget();
                        }
                        if matches!(&message, HostMsg::About { parts, .. } if !parts.contains(&SharePart::Diff)) {
                            asks.forget_diff();
                        }
                        if let Some(event) = on_message(session, progress, &mut pending, message).await {
                            break Over::Event(event);
                        }
                    }
                }
            }
            command = session.commands.recv() => {
                if let Some(Command::Send(message)) = command {
                    let Some(message) = asks.take(message) else { continue };
                    if !went_out(timeout(timing.send_wait, writer.send(&message)).await) {
                        undelivered(session, message).await;
                        break Over::Lost;
                    }
                    continue;
                }
                // The host closes the link once it read the leave, so the frame is never cut off.
                let _ = timeout(timing.send_wait, writer.send(&GuestMsg::Leave)).await;
                let _ = timeout(timing.leave_linger, handle.closed()).await;
                break Over::Event(leaving(command));
            }
            ask = asks.next() => {
                // What is open is asked for again on the next link.
                if !went_out(timeout(timing.send_wait, writer.send(&ask)).await) {
                    break Over::Lost;
                }
            }
            _ = path_tick.tick() => {
                progress.settle(session.now(), &timing);
                let now = handle.path().map(|path| JoinedPath { direct: path.direct, rtt_ms: u64::try_from(path.rtt.as_millis()).unwrap_or(u64::MAX) });
                if path_differs(progress.path, now) {
                    progress.path = now;
                    if let Some(now) = now {
                        session.emit(Event::Path(now)).await;
                    }
                }
            }
        }
    };
    handle.close("done");
    progress.settle(session.now(), &timing);
    // A link that stayed up as long as the door's window was not turned away, whatever the host sent on it.
    if matches!(end, Over::Lost) && session.now() >= started + timing.connect_window_ms {
        progress.heard = true;
    }
    end
}

/// A snapshot that continues in row frames, held until the last of them came. The app draws the conversation from the first
/// snapshot it gets, so a backlog shown in pieces would scroll the guest through the history as the rest arrives. It holds the newest
/// `MAX_ROWS` rows, which are the ones the transcript keeps.
struct Backlog {
    rows: Vec<Held>,
    working: bool,
    missing: usize,
}

impl Backlog {
    fn new(rows: Vec<Row>, working: bool, missing: usize) -> Backlog {
        let too_many = rows.len().saturating_sub(MAX_ROWS);
        // Not `collect`: it reuses the memory of the rows that came, which may be many times what is kept.
        let mut newest = Vec::with_capacity(rows.len().min(MAX_ROWS));
        newest.extend(rows.into_iter().skip(too_many).map(Held::of));
        Backlog { rows: newest, working, missing }
    }

    fn weight(&self) -> usize {
        self.rows.iter().map(|held| held.weight).sum()
    }

    fn add(&mut self, held: Held) {
        match self.rows.iter().position(|old| old.item.id == held.item.id) {
            Some(at) => self.rows[at] = held,
            None => {
                if self.rows.len() >= MAX_ROWS {
                    self.rows.remove(0);
                }
                self.rows.push(held);
            }
        }
    }

    fn into_event(self) -> Event {
        Event::Snapshot { rows: self.rows, working: self.working }
    }
}

/// The end time is the host's clock; one that is past or years away says nothing a guest could show.
fn plausible_end(ends_at: Option<u64>, now: u64) -> Option<u64> {
    ends_at.filter(|&at| at > now && at <= now.saturating_add(MAX_ENDS_AHEAD_MS))
}

/// Each entry once, in a list of its own: the capabilities or the parts. A host can repeat one until the frame is full, and the guest keeps the list and names every
/// entry in each view of the share.
fn each_once<T: PartialEq>(listed: Vec<T>) -> Vec<T> {
    let mut once = Vec::new();
    for one in listed {
        if !once.contains(&one) {
            once.push(one);
        }
    }
    once
}

/// Answers the event that ends the share, if the message is one.
async fn on_message(session: &Session, progress: &mut Progress, pending: &mut Option<Backlog>, message: HostMsg) -> Option<Event> {
    if !matches!(message, HostMsg::Row { .. })
        && let Some(backlog) = pending.take()
    {
        session.emit(backlog.into_event()).await;
    }
    match message {
        HostMsg::Welcome { version, host, agent, ends_at, you, share, role, can, level } => {
            if version > PROTOCOL_VERSION {
                return Some(Event::Failed("The host uses a newer version of sharing than this ktrlr. Update ktrlr and join again.".to_owned()));
            }
            if you.0 < 1 {
                return Some(unreadable());
            }
            let now = session.now();
            progress.welcomed = true;
            progress.share = Some(share).filter(|share| !share.trim().is_empty() && share.chars().count() <= ::share::wire::MAX_SHARE_ID_CHARS);
            progress.link_welcomed_at = Some(now);
            if progress.offline_shown {
                progress.offline_shown = false;
                session.emit(Event::Back).await;
            }
            let host = ::share::wire::clean_name(&host).unwrap_or_else(|| "the host".to_owned());
            let agent = ::share::wire::clean_name(&agent).unwrap_or_else(|| "the agent".to_owned());
            let ends_at = plausible_end(ends_at, now);
            let (role, can) = match (role, can.is_empty()) {
                (None, true) => (Some(ShareRole::Participant), vec![Can::Propose]),
                (role, _) => (role.and_then(roles::role_of_wire), each_once(can)),
            };
            session.emit(Event::Welcomed { host, agent, ends_at, you: you.0, role, can }).await;
            if let Some(level) = level {
                session.emit(Event::Level(level_of_wire(level))).await;
            }
        }
        HostMsg::Level { level } if progress.welcomed => session.emit(Event::Level(level.and_then(level_of_wire))).await,
        HostMsg::Answered { ask, ok, why } if progress.welcomed => {
            if ::share::wire::valid_proposal_id(&ask) {
                let why = why.map(|why| ::share::wire::clean_chat_text(&why).chars().take(MAX_ANSWER_NOTE_CHARS).collect::<String>()).filter(|why| !why.trim().is_empty());
                session.emit(Event::Answered { ok, why }).await;
            }
        }
        HostMsg::Role { role: wire_role, can, by } if progress.welcomed => {
            let by = ::share::wire::clean_name(&by).unwrap_or_default();
            session.emit(Event::Role { role: roles::role_of_wire(wire_role), can: each_once(can), note: roles::role_note(&by, wire_role) }).await;
        }
        HostMsg::Typing { who } if progress.welcomed => {
            // Not `collect`: it reuses the room of the host's list, which can be a whole frame long.
            let mut shown = Vec::new();
            shown.extend(who.into_iter().take(MAX_TYPING_SHOWN).filter_map(|t| Some(Typist { id: t.id, name: ::share::wire::clean_name(&t.name)? })));
            let who = shown;
            session.emit(Event::Typing(who)).await;
        }
        HostMsg::Chat { line } if progress.welcomed => {
            if let Some(line) = clean_chat_line(line) {
                session.emit(Event::Chat(line)).await;
            }
        }
        HostMsg::ChatHistory { lines } if progress.welcomed => session.emit(Event::ChatHistory(clean_history(lines))).await,
        HostMsg::About { session: name, parts } if progress.welcomed => {
            session.emit(Event::About { session: ::share::wire::clean_session(&name), parts: each_once(parts) }).await;
        }
        HostMsg::Documents { from, total, documents, left_out } if progress.welcomed => {
            if let Some(event) = joined_documents::take_frame(&mut progress.listing, from, total, documents, left_out) {
                session.emit(event).await;
            }
        }
        HostMsg::Document { id, text, why } if progress.welcomed => session.emit(Event::Document { id, text, why }).await,
        HostMsg::DiffFiles { revision, from, total, files, left_out } if progress.welcomed => {
            if let Some(event) = joined_diff::take_frame(&mut progress.diff_listing, revision, from, total, files, left_out) {
                session.emit(event).await;
            }
        }
        HostMsg::DiffFile { id, revision, version, state, hunks } if progress.welcomed => {
            if let Some(event) = joined_diff::file_event(id, revision, version, state, hunks) {
                session.emit(event).await;
            }
        }
        HostMsg::Tasks { tasks, left_out } if progress.welcomed => session.emit(joined_tasks::list_event(tasks, left_out)).await,
        HostMsg::Task { id, text, comments, earlier, cut } if progress.welcomed => {
            let now = session.now();
            session.emit(joined_tasks::task_event(id, &text, comments, earlier, cut, now)).await;
        }
        HostMsg::Threads { document, revision, from, total, threads } if progress.welcomed => {
            if let Some(event) = joined_threads::take_frame(&mut progress.threads, document, revision, from, total, threads) {
                session.emit(event).await;
            }
        }
        HostMsg::ThreadChanged { document, head, comment } if progress.welcomed => {
            if let Some(event) = joined_threads::changed_event(document, head, comment) {
                session.emit(event).await;
            }
        }
        HostMsg::ThreadGone { document, thread } if progress.welcomed => session.emit(Event::ThreadGone { document, thread }).await,
        HostMsg::ThreadAnswer { req, waiting, why } if progress.welcomed => session.emit(Event::ThreadAnswer { req, waiting, why }).await,
        HostMsg::Ends { ends_at } if progress.welcomed => {
            if let Some(ends_at) = plausible_end(Some(ends_at), session.now()) {
                session.emit(Event::Ends(ends_at)).await;
            }
        }
        HostMsg::Denied => return Some(Event::Ended(JoinedEndReason::Denied)),
        HostMsg::Ended { reason, .. } => return Some(Event::Ended(ended_reason(reason))),
        HostMsg::Snapshot { rows, status, more } if progress.welcomed => {
            let backlog = Backlog::new(rows, status.working, more);
            // The rest may never come, so a first frame that is over the cap already does not wait for it.
            if more == 0 || backlog.weight() > MAX_BYTES {
                session.emit(backlog.into_event()).await;
            } else {
                *pending = Some(backlog);
            }
        }
        HostMsg::Row { row } if progress.welcomed => match pending {
            Some(backlog) => {
                backlog.add(Held::of(row));
                backlog.missing -= 1;
                if backlog.missing == 0 || backlog.weight() > MAX_BYTES {
                    let event = pending.take().map(Backlog::into_event);
                    session.emit(event.expect("a backlog is pending")).await;
                }
            }
            None => session.emit(Event::Row(Box::new(Held::of(row)))).await,
        },
        HostMsg::Image { id, media_type, data, note } if progress.welcomed => {
            let usable = !id.is_empty()
                && id.len() <= MAX_IMAGE_ID_BYTES
                && (note.is_some() || (media_type.starts_with("image/") && media_type.len() <= MAX_MEDIA_TYPE_BYTES && !data.is_empty() && data.len() <= MAX_IMAGE_DATA_BYTES));
            if usable {
                session.emit(Event::Image { id, media_type, data, note }).await;
            }
        }
        HostMsg::Status { status } if progress.welcomed => session.emit(Event::Working(status.working)).await,
        HostMsg::Proposal { proposal } if progress.welcomed => {
            if let Some(proposal) = proposal_of(proposal) {
                session.emit(Event::Proposal(Box::new(proposal))).await;
            }
        }
        HostMsg::Snapshot { .. }
        | HostMsg::Row { .. }
        | HostMsg::Image { .. }
        | HostMsg::Status { .. }
        | HostMsg::Guests { .. }
        | HostMsg::Proposal { .. }
        | HostMsg::Ends { .. }
        | HostMsg::Typing { .. }
        | HostMsg::Chat { .. }
        | HostMsg::ChatHistory { .. }
        | HostMsg::About { .. }
        | HostMsg::Documents { .. }
        | HostMsg::Document { .. }
        | HostMsg::Tasks { .. }
        | HostMsg::Task { .. }
        | HostMsg::Role { .. }
        | HostMsg::Level { .. }
        | HostMsg::Answered { .. }
        | HostMsg::Threads { .. }
        | HostMsg::ThreadChanged { .. }
        | HostMsg::ThreadGone { .. }
        | HostMsg::ThreadAnswer { .. }
        | HostMsg::DiffFiles { .. }
        | HostMsg::DiffFile { .. } => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::Receiver;

    use ::share::wire::{GuestId, RowEvent, RowImage, RowTool, Status};
    use ::share::{EndpointConfig, ShareRuntime};

    use super::*;

    fn row(id: &str, text: &str) -> Row {
        Row { id: id.into(), kind: RowKind::Assistant, text: text.into(), tool: None, event: None, streaming: false, parent: None, images: Vec::new(), from: None }
    }

    fn joined() -> Joined {
        let (commands, _unused) = mpsc::unbounded_channel();
        Joined::new("sj-1".into(), "Alex".into(), 1, None, commands, Finale::default())
    }

    fn welcomed() -> Joined {
        let mut joined = joined();
        joined.apply(Event::Paired { words: ["amber".into(), "kelp".into()] }, 2);
        joined.apply(Event::Welcomed { host: "hayden".into(), agent: "claude".into(), ends_at: Some(9), you: 1, role: Some(ShareRole::Participant), can: vec![Can::Propose] }, 3);
        joined
    }

    fn rowev(id: &str, text: &str) -> Event {
        Event::Row(Box::new(Held::of(row(id, text))))
    }

    fn snap(rows: Vec<Row>, working: bool) -> Event {
        Event::Snapshot { rows: rows.into_iter().map(Held::of).collect(), working }
    }

    fn ids(joined: &Joined) -> Vec<String> {
        joined.transcript.items().into_iter().map(|item| item.id.clone()).collect()
    }

    #[test]
    fn a_wire_row_maps_back_to_the_item_the_app_draws_with_only_what_the_wire_carried() {
        let tool = Row {
            id: "t1".into(),
            kind: RowKind::Tool,
            text: String::new(),
            tool: Some(RowTool {
                name: "Bash".into(),
                kind: Some("shell".into()),
                input: json!({"command": "ls"}),
                output: "a.txt".into(),
                status: RowToolStatus::Asking,
                nested_in: Some("t0".into()),
                ask: None,
                host_only: false,
                reason: None,
                by: None,
            }),
            event: None,
            streaming: true,
            parent: Some("agent-1".into()),
            images: Vec::new(),
            from: None,
        };
        let item = item_of(tool);
        assert_eq!((item.id.as_str(), item.kind, item.streaming, item.parent.as_deref()), ("t1", ItemKind::Tool, true, Some("agent-1")));
        let call = item.tool.expect("the tool call");
        assert_eq!((call.name.as_str(), call.kind, call.status, call.output.as_str()), ("Bash", Some(ToolKind::Shell), ToolStatus::Asking, "a.txt"));
        assert_eq!((call.input, call.nested_in.as_deref()), (json!({"command": "ls"}), Some("t0")));
        assert!(call.request.is_none() && call.todos.is_empty() && call.tokens.is_none() && call.background.is_none());
        assert!(item.images.is_empty() && item.not_sent.is_none() && item.started_at.is_none() && item.ended_at.is_none());

        let event = Row {
            id: "e1".into(),
            kind: RowKind::Event,
            text: String::new(),
            tool: None,
            event: Some(RowEvent { kind: "task".into(), summary: "Background command failed".into(), failed: true }),
            streaming: false,
            parent: None,
            images: Vec::new(),
            from: None,
        };
        let event = item_of(event).event.expect("the event");
        assert_eq!((event.kind, event.summary.as_str(), event.failed), (EventKind::Task, "Background command failed", true));
    }

    fn tool_row(input: Value) -> Row {
        Row {
            kind: RowKind::Tool,
            tool: Some(RowTool { name: "Bash".into(), kind: None, input, output: String::new(), status: RowToolStatus::Done, nested_in: None, ask: None, host_only: false, reason: None, by: None }),
            ..row("t", "")
        }
    }

    #[test]
    fn a_structured_tool_input_weighs_what_it_takes_in_memory_and_not_its_text() {
        const COUNT: usize = 100_000;
        let node = std::mem::size_of::<Value>();
        for (input, least) in [
            (Value::Array(vec![json!({"": 0}); COUNT]), COUNT * node * 2),
            (Value::Array(vec![json!([0]); COUNT]), COUNT * node * 2),
            (Value::Array(vec![json!(0); COUNT]), COUNT * node),
            (Value::Object((0..COUNT).map(|n| (n.to_string(), json!(0))).collect()), COUNT * (node + std::mem::size_of::<String>())),
        ] {
            let text = input.to_string().len();
            let weight = heap_of(&input);
            assert!(weight >= least, "{text} bytes of JSON weigh {weight} and take at least {least}");
        }
    }

    #[test]
    fn a_hosts_reason_for_an_ask_is_cleaned_and_clipped_again_on_the_guest() {
        let mut row = tool_row(json!({"command": "ls"}));
        row.tool.as_mut().unwrap().reason = Some(format!("List\n\u{202E}it {}", "z".repeat(5_000)));
        let reason = item_of(row).tool.unwrap().reason.unwrap();
        assert!(reason.starts_with("List it z") && reason.chars().count() == ::share::wire::MAX_ASK_REASON_CHARS, "{reason}");
        let mut blank = tool_row(json!({"command": "ls"}));
        blank.tool.as_mut().unwrap().reason = Some("\u{200B}\n".into());
        assert_eq!(item_of(blank).tool.unwrap().reason, None);
    }

    #[test]
    fn a_tool_input_larger_than_a_host_shares_as_it_is_becomes_text() {
        let item = item_of(tool_row(Value::Array(vec![json!({"": 0}); 100_000])));
        let input = &item.tool.as_ref().unwrap().input;
        assert!(input.as_str().is_some_and(|text| text.starts_with(r#"[{"":0},"#) && text.contains("more bytes")), "{:.80}", input.to_string());
        assert!(weight(&item) < 40_000, "{}", weight(&item));
    }

    #[test]
    fn a_tool_input_a_real_host_shares_reaches_the_guest_as_the_host_sent_it() {
        for size in [10, 32 * 1024 - 4, 32 * 1024 - 3, 500_000] {
            let on_the_host = Item { tool: Some(ToolCall { input: json!(["\"".repeat(size / 2)]), ..item_of(tool_row(Value::Null)).tool.unwrap() }), ..item_of(row("t", "")) };
            let sent = super::super::gateway::row_of(&on_the_host, "sh-1");
            let input = sent.tool.as_ref().unwrap().input.clone();
            assert_eq!(item_of(sent).tool.unwrap().input, input, "{size}");
        }
    }

    #[test]
    fn colored_and_crlf_output_reaches_the_guest_uncut() {
        for line in ["\u{1b}[32m   Compiling\u{1b}[0m ktrlr v0.1.0\r\n", "\u{1b}[38;5;196m#", "a\r\n", "\r\n"] {
            let text = line.repeat(192 * 1024 / line.len());
            assert_eq!(super::super::gateway::row_of(&item_of(row("a", &text)), "sh-1").text, text, "{line:?}");
        }
    }

    #[test]
    fn a_tool_input_of_plain_text_weighs_about_its_text() {
        let weight = Held::of(tool_row(json!({"command": "x".repeat(20_000)}))).weight;
        assert!((20_000..24_000).contains(&weight), "{weight}");
    }

    #[test]
    fn a_row_weighs_at_least_the_item_it_is_kept_as() {
        let weight = Held::of(row("", "")).weight;
        assert!(weight >= size_of::<Item>(), "{weight}");
        let images = Held::of(image_row("", "")).weight - weight;
        assert!(images >= size_of::<ImageRef>(), "{images}");
    }

    #[test]
    fn a_backlog_holds_no_more_rows_than_the_transcript_may_and_keeps_the_newest() {
        let rt = ShareRuntime::start().unwrap();
        let (reports_tx, reports) = std::sync::mpsc::sync_channel(1024);
        let (guard, _drained) = mpsc::channel(1);
        let (_commands, commands_rx) = mpsc::unbounded_channel();
        let session = Session::new("sj-1".into(), reports_tx, Arc::new(|| T0), fast(), commands_rx, guard);
        let mut progress = Progress {
            paired_at: 0,
            heard: true,
            lost_at: None,
            offline_shown: false,
            backoff: ms(5),
            threads: None,
            path: None,
            welcomed: true,
            share: None,
            link_welcomed_at: None,
            listing: None,
            diff_listing: None,
        };
        let mut pending = None;
        let rows = (0..2 * MAX_ROWS).map(|n| row(&format!("first{n}"), "")).collect();
        rt.block_on(async {
            on_message(&session, &mut progress, &mut pending, HostMsg::Snapshot { rows, status: Status { working: false }, more: MAX_ROWS + 10 }).await;
            assert_eq!(pending.as_ref().map(|backlog| backlog.rows.len()), Some(MAX_ROWS));
            for n in 0..MAX_ROWS + 9 {
                on_message(&session, &mut progress, &mut pending, HostMsg::Row { row: row(&format!("r{n}"), "") }).await;
            }
            assert_eq!(pending.as_ref().map(|backlog| backlog.rows.len()), Some(MAX_ROWS));
            on_message(&session, &mut progress, &mut pending, HostMsg::Row { row: row("last", "") }).await;
        });
        let Ok(Report::Guest { event: Event::Snapshot { rows, .. }, .. }) = reports.try_recv() else { panic!("the whole conversation in one piece") };
        assert_eq!((rows.len(), rows[0].item.id.as_str(), rows.last().unwrap().item.id.as_str()), (MAX_ROWS, "r10", "last"));
    }

    #[test]
    fn a_first_frame_with_too_many_rows_keeps_its_newest() {
        let backlog = Backlog::new((0..MAX_ROWS + 3).map(|n| row(&format!("r{n}"), "")).collect(), false, 1);
        assert_eq!((backlog.rows.len(), backlog.rows[0].item.id.as_str()), (MAX_ROWS, "r3"));
    }

    #[test]
    fn a_long_tool_input_is_cut_between_characters() {
        // The JSON is ["aéé..."]: the odd "a" puts the cut inside a character.
        let item = item_of(tool_row(json!([format!("a{}", "é".repeat(MAX_INPUT_JSON))])));
        assert!(item.tool.unwrap().input.as_str().expect("kept as text").contains("more bytes not shown"));
    }

    #[test]
    fn a_first_frame_over_the_weight_cap_is_reported_and_not_held_for_the_rows_that_follow() {
        let rt = ShareRuntime::start().unwrap();
        let (reports_tx, reports) = std::sync::mpsc::sync_channel(1024);
        let (guard, _drained) = mpsc::channel(1);
        let (_commands, commands_rx) = mpsc::unbounded_channel();
        let session = Session::new("sj-1".into(), reports_tx, Arc::new(|| T0), fast(), commands_rx, guard);
        let mut progress = Progress {
            paired_at: 0,
            heard: true,
            lost_at: None,
            offline_shown: false,
            backoff: ms(5),
            threads: None,
            path: None,
            welcomed: true,
            share: None,
            link_welcomed_at: None,
            listing: None,
            diff_listing: None,
        };
        // One-entry objects take about a hundred times their JSON, so 30 inputs small enough to be kept as they came weigh over 100 MiB.
        let chain = (0..100).fold(json!(0), |inner, _| json!({ "": inner }));
        let input = Value::Array(vec![chain; 64]);
        assert!(input.to_string().len() <= MAX_INPUT_JSON);
        let rows = (0..30).map(|n| Row { id: format!("t{n}"), ..tool_row(input.clone()) }).collect();
        let message = HostMsg::Snapshot { rows, status: Status { working: false }, more: 1 };
        assert!(serde_json::to_vec(&message).unwrap().len() <= ::share::MAX_FRAME as usize, "one frame the link lets through");
        let mut pending = None;
        rt.block_on(on_message(&session, &mut progress, &mut pending, message));
        assert_eq!(pending.as_ref().map(|backlog| backlog.weight() >> 20), None, "MiB held until the host sends a row");
        assert!(matches!(reports.try_recv(), Ok(Report::Guest { event: Event::Snapshot { .. }, .. })));
    }

    fn image_row(id: &str, image: &str) -> Row {
        Row { images: vec![RowImage { id: image.into(), name: "shot.png".into(), media_type: "image/png".into(), note: None }], ..row(id, "look") }
    }

    fn image_event(id: &str, data: &str) -> Event {
        Event::Image { id: id.into(), media_type: "image/png".into(), data: data.into(), note: None }
    }

    fn availability(joined: &Joined) -> Vec<(String, bool, String, Option<String>)> {
        joined.transcript.items().iter().flat_map(|item| item.images.iter().map(|i| (i.id.clone(), i.available, i.name.clone(), i.note.clone()))).collect()
    }

    #[test]
    fn an_image_row_is_unavailable_until_its_frame_comes_and_then_the_row_is_published_again() {
        let mut joined = welcomed();
        joined.apply(snap(vec![image_row("u1", "img-1")], false), 4);
        assert_eq!(availability(&joined), [("img-1".to_owned(), false, "shot.png".to_owned(), None)]);
        assert_eq!(joined.transcript.image_data("img-1"), None);

        let Applied::Rows(rows) = joined.apply(image_event("img-1", "AAAA"), 5) else { panic!("the row that names the image") };
        assert_eq!((rows.len(), rows[0].id.as_str(), rows[0].images[0].available), (1, "u1", true));
        assert_eq!(availability(&joined), [("img-1".to_owned(), true, "shot.png".to_owned(), None)]);
        assert_eq!(joined.transcript.image_data("img-1").map(|(media_type, data)| (media_type, data.to_string())), Some(("image/png".to_owned(), "AAAA".to_owned())));
        assert_eq!(joined.apply(image_event("img-1", "AAAA"), 6), Applied::Ignored, "the same image again changes nothing");

        let Applied::Row(updated) = joined.apply(rowev_with("u1", image_row("u1", "img-1")), 7) else { panic!("the update") };
        assert!(updated.images[0].available, "a row that updates keeps the image it already has");
    }

    fn rowev_with(_id: &str, row: Row) -> Event {
        Event::Row(Box::new(Held::of(row)))
    }

    #[test]
    fn an_image_no_held_row_names_is_dropped_and_a_note_keeps_the_name() {
        let mut joined = welcomed();
        joined.apply(snap(vec![image_row("u1", "img-1")], false), 4);
        assert_eq!(joined.apply(image_event("other", "AAAA"), 5), Applied::Ignored);
        assert_eq!(joined.transcript.image_bytes, 0);
        let note = Event::Image { id: "img-1".into(), media_type: String::new(), data: String::new(), note: Some("Image not shared: too large".into()) };
        assert!(matches!(joined.apply(note, 6), Applied::Rows(_)));
        assert_eq!(availability(&joined), [("img-1".to_owned(), false, "shot.png".to_owned(), Some("Image not shared: too large".to_owned()))]);
        assert_eq!(joined.transcript.image_data("img-1"), None);
    }

    fn note_event(id: &str, note: &str) -> Event {
        Event::Image { id: id.into(), media_type: String::new(), data: String::new(), note: Some(note.into()) }
    }

    #[test]
    fn a_repeated_image_frame_does_not_publish_every_row_again() {
        let mut joined = welcomed();
        joined.apply(snap((0..MAX_ROWS).map(|n| image_row(&format!("r{n}"), "x")).collect(), false), 4);
        let Applied::Rows(rows) = joined.apply(note_event("x", "first"), 5) else { panic!("the first note shows") };
        assert_eq!(rows.len(), MAX_ROWS);
        for n in 0..20 {
            assert_eq!(joined.apply(note_event("x", &format!("note {n}")), 6), Applied::Ignored);
        }
    }

    #[test]
    fn a_note_weighs_in_every_row_that_shows_it_and_a_row_it_pushes_out_is_not_published() {
        let ids: Vec<String> = (0..MAX_ROW_IMAGES).map(|n| format!("i{n}")).collect();
        let images = |ids: &[String]| ids.iter().map(|id| RowImage { id: id.clone(), name: String::new(), media_type: String::new(), note: None }).collect();
        let mut joined = welcomed();
        joined.apply(snap((0..MAX_ROWS).map(|n| Row { images: images(&ids), ..row(&format!("r{n}"), "") }).collect(), false), 4);
        for id in &ids {
            let published = joined.apply(note_event(id, &"\u{1F5BC}".repeat(MAX_SHOWN_CHARS)), 5);
            let transcript = &joined.transcript;
            let real: usize = transcript.rows.iter().map(|held| weight(&held.item)).sum();
            assert_eq!(transcript.bytes, real, "the count is what the rows take");
            assert!(real + transcript.image_bytes <= MAX_BYTES, "{} over {MAX_BYTES}", real + transcript.image_bytes);
            let Applied::Rows(published) = published else { panic!("the note shows") };
            assert_eq!(published.iter().map(|item| &item.id).collect::<Vec<_>>(), transcript.rows.iter().map(|held| &held.item.id).collect::<Vec<_>>());
        }
        assert!(joined.transcript.rows.len() < MAX_ROWS, "the oldest rows made room");
        joined.apply(snap(vec![row("a", "")], false), 6);
        assert_eq!(joined.transcript.bytes, weight(&joined.transcript.rows[0].item));
    }

    #[test]
    fn the_bytes_of_an_image_that_had_only_a_note_show_and_a_later_note_does_not_take_them_away() {
        let mut joined = welcomed();
        joined.apply(snap(vec![image_row("u1", "img-1")], false), 4);
        joined.apply(note_event("img-1", "Image not available"), 5);
        let Applied::Rows(rows) = joined.apply(image_event("img-1", "AAAA"), 6) else { panic!("the bytes show") };
        assert!(rows[0].images[0].available);
        assert_eq!(joined.apply(note_event("img-1", "Image not available"), 7), Applied::Ignored);
        assert!(joined.transcript.image_data("img-1").is_some());
    }

    #[test]
    fn a_picture_whose_file_changed_shows_after_a_redial_under_an_id_no_view_has_loaded() {
        let shown = |joined: &Joined| joined.transcript.items()[0].images[0].clone();
        let mut joined = welcomed();
        joined.apply(snap(vec![image_row("u1", "file-1")], false), 4);
        joined.apply(image_event("file-1", "AAAA"), 5);
        let old = shown(&joined);

        joined.apply(snap(vec![image_row("u1", "file-1")], false), 6);
        assert_eq!(shown(&joined), old, "the old picture stays until the host sends it again");
        assert_eq!(joined.apply(image_event("file-1", "AAAA"), 7), Applied::Ignored, "the same picture is no news");

        joined.apply(snap(vec![image_row("u1", "file-1")], false), 8);
        let Applied::Rows(rows) = joined.apply(image_event("file-1", "BBBB"), 9) else { panic!("the new picture shows") };
        let new = rows[0].images[0].clone();
        assert!(new.available && new.id != old.id, "{new:?} after {old:?}");
        assert_eq!(joined.transcript.image_data(&new.id).map(|(_, data)| data.to_string()).as_deref(), Some("BBBB"));

        joined.apply(rowev_with("u1", image_row("u1", "file-1")), 10);
        assert_eq!(shown(&joined), new, "a row that updates keeps the new picture");
        joined.apply(snap(vec![row("u2", "")], false), 11);
        assert_eq!(joined.transcript.image_bytes, 0, "it goes with the last row that names it");
    }

    #[test]
    fn a_long_image_id_leaves_no_memory_behind_when_the_row_gets_its_shown_id() {
        let mut joined = welcomed();
        joined.apply(snap(vec![image_row("u1", "file-1")], false), 4);
        joined.apply(image_event("file-1", "AAAA"), 5);
        let long = format!("file-1~{}", "x".repeat(900 << 10));
        joined.apply(rowev_with("u2", image_row("u2", &long)), 6);
        let held = joined.transcript.rows.back().unwrap();
        let id = &held.item.images[0].id;
        assert!(id.capacity() <= held.weight, "{} bytes kept for an id of {} in a row that weighs {}", id.capacity(), id.len(), held.weight);
    }

    #[test]
    fn a_host_changes_a_picture_once_per_snapshot() {
        let mut joined = welcomed();
        for _ in 0..2 {
            joined.apply(snap(vec![image_row("u1", "file-1")], false), 4);
        }
        joined.apply(image_event("file-1", "AAAA"), 5);
        let published = |joined: &mut Joined| (0..20).filter(|n| joined.apply(image_event("file-1", &format!("BB{n:02}")), 6) != Applied::Ignored).count();
        assert_eq!(published(&mut joined), 0, "before the next snapshot");
        joined.apply(snap(vec![image_row("u1", "file-1")], false), 7);
        assert_eq!(published(&mut joined), 1);
    }

    #[test]
    fn a_row_the_host_gave_a_note_carries_it_and_keeps_the_name() {
        let mut row = image_row("u1", "img-1");
        row.images[0].note = Some("Image not available".into());
        let item = item_of(row);
        assert_eq!((item.images[0].available, item.images[0].name.as_str(), item.images[0].note.as_deref()), (false, "shot.png", Some("Image not available")));
    }

    #[test]
    fn image_bytes_count_in_the_cap_and_go_with_the_row_that_named_them() {
        let mut joined = welcomed();
        let big = "A".repeat(MAX_BYTES / 2);
        joined.apply(snap(vec![image_row("u1", "img-1"), image_row("u2", "img-2"), row("u3", "last")], false), 4);
        joined.apply(image_event("img-1", &big), 5);
        assert!(joined.transcript.image_bytes >= big.len());
        joined.apply(image_event("img-2", &big), 6);
        joined.apply(image_event("img-1", &big), 7);
        assert!(joined.transcript.bytes + joined.transcript.image_bytes <= MAX_BYTES, "{} + {}", joined.transcript.bytes, joined.transcript.image_bytes);
        assert_eq!(ids(&joined), ["u2", "u3"], "the oldest row went to make room");
        assert!(joined.transcript.image_data("img-1").is_none(), "its image went with it");
        assert!(joined.transcript.image_data("img-2").is_some());

        joined.apply(snap(vec![row("fresh", "x")], false), 8);
        assert_eq!(joined.transcript.image_bytes, 0, "a snapshot that names no image drops them");
    }

    #[test]
    fn one_row_naming_many_images_cannot_make_the_guest_hold_more_than_the_cap() {
        let mut joined = welcomed();
        let mut row = row("u1", "look");
        row.images = (0..100).map(|n| RowImage { id: format!("img-{n}"), name: "shot.png".into(), media_type: "image/png".into(), note: None }).collect();
        joined.apply(snap(vec![row], false), 4);
        let big = "A".repeat(MAX_BYTES / 4);
        for n in 0..100 {
            joined.apply(image_event(&format!("img-{n}"), &big), 5 + n);
            assert!(joined.transcript.bytes + joined.transcript.image_bytes <= MAX_BYTES, "{} + {}", joined.transcript.bytes, joined.transcript.image_bytes);
        }
        let refused = joined.transcript.items()[0].images.iter().filter(|image| !image.available && image.note.as_deref() == Some(TOO_MUCH_IMAGE_DATA)).count();
        assert!(refused > 0, "the images past the cap say so");
    }

    #[test]
    fn a_row_keeps_at_most_the_images_a_host_may_list() {
        let mut row = row("u1", "look");
        row.images = (0..MAX_ROW_IMAGES + 10).map(|n| RowImage { id: format!("img-{n}"), name: "shot.png".into(), media_type: "image/png".into(), note: None }).collect();
        assert_eq!(item_of(row).images.len(), MAX_ROW_IMAGES);
    }

    #[test]
    fn a_snapshot_keeps_the_images_its_rows_still_name() {
        let mut joined = welcomed();
        joined.apply(snap(vec![image_row("u1", "img-1")], false), 4);
        joined.apply(image_event("img-1", "AAAA"), 5);
        joined.apply(snap(vec![image_row("u1", "img-1"), row("u2", "more")], false), 6);
        assert_eq!(availability(&joined), [("img-1".to_owned(), true, "shot.png".to_owned(), None)]);
        assert!(joined.transcript.image_data("img-1").is_some());
    }

    #[test]
    fn the_shares_accessor_answers_the_bytes_of_a_joined_image() {
        let mut shares = Shares::new(None);
        shares.joined.insert("sj-1".into(), welcomed());
        let joined = shares.joined.get_mut("sj-1").unwrap();
        joined.apply(snap(vec![image_row("u1", "img-1")], false), 4);
        joined.apply(image_event("img-1", "AAAA"), 5);
        assert_eq!(shares.joined_image("sj-1", "img-1").map(|(media_type, data)| (media_type, data.to_string())), Some(("image/png".to_owned(), "AAAA".to_owned())));
        assert!(shares.joined_image("sj-1", "nope").is_none() && shares.joined_image("sj-9", "img-1").is_none());
    }

    #[test]
    fn a_user_row_keeps_the_guest_the_host_named_with_the_name_cleaned_again() {
        let said = |kind, name: &str| Row { kind, text: "hi".into(), from: Some(::share::wire::RowFrom { guest: Some(::share::wire::GuestId(2)), name: name.into() }), ..row("u1", "hi") };
        assert_eq!(item_of(said(RowKind::User, "Alex")).from, Some(MessageFrom { guest: Some(2), share: None, name: "Alex".into() }));
        let earlier = Row { from: Some(::share::wire::RowFrom { guest: None, name: "Sam".into() }), ..said(RowKind::User, "Sam") };
        assert_eq!(item_of(earlier).from, Some(MessageFrom { guest: None, share: None, name: "Sam".into() }), "a guest of an earlier share keeps its name and no place");
        assert_eq!(item_of(said(RowKind::User, "Al\u{202e}ex")).from.map(|f| f.name).as_deref(), Some("a guest"), "a name the host should not have sent");
        assert_eq!(item_of(said(RowKind::Assistant, "Alex")).from, None, "only a person's message has a sender");
    }

    #[test]
    fn a_kind_or_status_a_newer_host_sends_still_shows_as_something_readable() {
        let odd = Row {
            id: "x".into(),
            kind: RowKind::Other,
            text: "hello".into(),
            tool: Some(RowTool {
                name: "Mystery".into(),
                kind: Some("teleport".into()),
                input: Value::Null,
                output: String::new(),
                status: RowToolStatus::Other,
                nested_in: None,
                ask: None,
                host_only: false,
                reason: None,
                by: None,
            }),
            event: Some(RowEvent { kind: "hologram".into(), summary: "s".into(), failed: false }),
            streaming: false,
            parent: None,
            images: Vec::new(),
            from: None,
        };
        let item = item_of(odd);
        assert_eq!((item.kind, item.text.as_str()), (ItemKind::Notice, "hello"));
        let call = item.tool.unwrap();
        assert_eq!((call.kind, call.status), (None, ToolStatus::Lost));
        assert_eq!(item.event.unwrap().kind, EventKind::Message);
    }

    fn chat_joined() -> Joined {
        let mut joined = joined();
        joined.apply(Event::Paired { words: ["amber".into(), "kelp".into()] }, 2);
        joined.apply(Event::Welcomed { host: "hayden".into(), agent: "claude".into(), ends_at: Some(9), you: 2, role: Some(ShareRole::Participant), can: vec![Can::Propose, Can::Chat] }, 3);
        joined
    }

    fn line(id: &str, from: u8, text: &str) -> ChatLine {
        ChatLine { id: id.into(), from, name: "Priya".into(), text: text.into(), at: 5 }
    }

    #[test]
    fn a_chat_frame_goes_only_when_can_lists_chat_and_a_refusal_sends_and_shows_nothing() {
        let mut old_host = welcomed();
        let refused = old_host.chat_frame("hello".into(), 10_000).unwrap_err();
        assert_eq!(refused.data.kind, ErrorKind::Conflict, "a host that does not list chat is never sent it: {refused}");
        assert!(old_host.view(10_000).chat.is_empty(), "and no line shows");

        let mut joined = chat_joined();
        let Ok(GuestMsg::Chat { id, text }) = joined.chat_frame("hello".into(), 10_000) else { panic!("a chat frame") };
        assert!(::share::wire::valid_proposal_id(&id) && text == "hello");
        assert!(joined.view(10_000).chat.is_empty(), "no line shows until the host's copy arrives");
        assert_eq!(joined.chat_frame("  ".into(), 10_000).unwrap_err().data.kind, ErrorKind::Invalid);
        assert_eq!(joined.chat_frame("x".repeat(::share::wire::MAX_CHAT_BYTES + 1), 10_000).unwrap_err().data.kind, ErrorKind::Invalid);

        joined.apply(Event::Role { role: Some(ShareRole::Viewer), can: Vec::new(), note: "x".into() }, 11_000);
        assert_eq!(joined.chat_frame("hello".into(), 12_000).unwrap_err().data.kind, ErrorKind::Conflict, "a role that took chat away stops it");
    }

    #[test]
    fn a_guest_sends_at_most_ten_chat_lines_in_ten_seconds() {
        let mut joined = chat_joined();
        for n in 0..chat::MAX_LINES_IN_WINDOW as u64 {
            assert!(joined.chat_frame("x".into(), 10_000 + n).is_ok());
        }
        assert_eq!(joined.chat_frame("x".into(), 10_100).unwrap_err().data.kind, ErrorKind::Conflict);
        assert!(joined.chat_frame("x".into(), 20_000).is_ok(), "the window moves on");
    }

    #[test]
    fn chat_lines_show_in_order_after_the_welcome_are_capped_and_survive_the_end() {
        let mut early = joined();
        assert_eq!(early.apply(Event::Chat(line("a", 0, "too early")), 1), Applied::Ignored, "a line before the welcome changes nothing");

        let mut joined = chat_joined();
        for n in 0..205 {
            assert_eq!(joined.apply(Event::Chat(line(&format!("c{n}"), 0, &format!("line {n}"))), 4), Applied::Changed);
        }
        let shown = joined.view(5).chat;
        assert_eq!((shown.len(), shown[0].text.as_str(), shown[199].text.as_str()), (200, "line 5", "line 204"));
        assert_eq!((shown[0].from, shown[0].name.as_str()), (0, "Priya"));
        joined.apply(Event::Ended(JoinedEndReason::Stopped), 6);
        assert_eq!(joined.view(7).chat.len(), 200, "what was said stays readable after the end");
    }

    #[test]
    fn a_chat_history_takes_the_place_of_the_lines_held_and_a_live_line_follows_it() {
        let history = |lines: &[(&str, &str)]| Event::ChatHistory(lines.iter().map(|(id, text)| line(id, 0, text)).collect());
        let mut early = joined();
        assert_eq!(early.apply(history(&[("a", "too early")]), 1), Applied::Ignored);
        assert_eq!(early.apply(Event::About { session: Some("x".into()), parts: Vec::new() }, 1), Applied::Ignored);

        let mut joined = chat_joined();
        joined.apply(Event::Chat(line("c2", 0, "two")), 4);
        joined.apply(history(&[("c1", "one"), ("c2", "two"), ("c3", "missed")]), 5);
        joined.apply(Event::Chat(line("c4", 0, "four")), 6);
        assert_eq!(joined.view(7).chat.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["one", "two", "missed", "four"]);
    }

    #[test]
    fn a_hostile_chat_history_or_name_is_cut_cleaned_and_kept_in_little_room() {
        let mut lines: Vec<ChatLine> = (0..5_000).map(|n| line(&format!("c{n}"), 0, "x")).collect();
        lines.extend([line("bad id", 0, "x"), line("c4999", 0, "again"), line("long", 0, &"x".repeat(::share::wire::MAX_CHAT_BYTES + 1))]);
        let Event::ChatHistory(kept) = first_event_after_welcome(HostMsg::ChatHistory { lines }) else { panic!("a history") };
        assert_eq!((kept.len(), kept.last().unwrap().text.as_str()), (chat::KEPT_LINES - 3, "x"));
        assert!(kept.capacity() < 1_000, "{} lines kept in room for {}", kept.len(), kept.capacity());

        let parts = [SharePart::Chat, SharePart::Other].repeat(10_000);
        let about = HostMsg::About { session: format!("a\u{202e}\n{}", "b".repeat(5_000)), parts };
        let Event::About { session, parts } = first_event_after_welcome(about) else { panic!("an about") };
        assert_eq!(session.unwrap().chars().count(), ::share::wire::MAX_SESSION_CHARS);
        assert!(parts == [SharePart::Chat, SharePart::Other] && parts.capacity() < 100);
    }

    #[test]
    fn a_hosts_task_frames_reach_the_daemon_cleaned() {
        use ::share::wire::{TaskComment, TaskState};
        let entry = |title: &str| TaskRef { id: "k-1".into(), parent: Some("k-none".into()), title: title.into(), state: TaskState::Open, epic: None };
        let Event::Tasks { tasks, left_out: 2 } = first_event_after_welcome(HostMsg::Tasks { tasks: vec![entry("a\u{202e}\nb")], left_out: 2 }) else { panic!("a list") };
        assert_eq!(tasks, [TaskRef { parent: None, ..entry("a b") }]);
        let frame = HostMsg::Task { id: "k-1".into(), text: "one\u{202e}\ntwo".into(), comments: vec![TaskComment { text: "\u{1b}hi".into(), at: u64::MAX }], earlier: 1, cut: false };
        let Event::Task(task) = first_event_after_welcome(frame) else { panic!("a task") };
        assert_eq!((task.text.as_str(), task.comments[0].text.as_str(), task.earlier, task.cut), ("one\ntwo", "hi", 1, false));
        assert!(task.comments[0].at < u64::MAX, "a time after now is cut to now");
    }

    #[test]
    fn a_host_older_than_the_name_and_the_history_leaves_both_out_of_the_view() {
        let mut joined = chat_joined();
        joined.apply(Event::Chat(line("c1", 0, "live")), 4);
        let view = joined.view(5);
        assert!(view.session_name.is_none() && view.parts.is_empty() && view.chat.len() == 1);
        assert!(serde_json::to_value(&view).unwrap().get("parts").is_none());
    }

    #[test]
    fn a_chat_frame_with_a_text_or_id_a_guest_would_not_hold_or_a_bad_name_is_cleaned_or_skipped() {
        assert!(clean_chat_line(line("c1", 0, "ok")).is_some());
        assert_eq!(clean_chat_line(line("c1", 0, "o\u{202e}k\u{1b}\nnext")).map(|l| l.text).as_deref(), Some("ok\nnext"), "an older host's line is cleaned here too");
        assert!(clean_chat_line(line("c1", 0, " ")).is_none());
        assert!(clean_chat_line(line("c1", 0, &"x".repeat(::share::wire::MAX_CHAT_BYTES + 1))).is_none());
        assert!(clean_chat_line(line("bad id", 0, "ok")).is_none());
        let mut odd = line("c1", 0, "ok");
        odd.name = "bad\u{202e}name".into();
        assert_eq!(clean_chat_line(odd).unwrap().name, "Someone");
    }

    fn typing_joined() -> Joined {
        let mut joined = joined();
        joined.apply(Event::Paired { words: ["amber".into(), "kelp".into()] }, 2);
        joined.apply(Event::Welcomed { host: "hayden".into(), agent: "claude".into(), ends_at: Some(9), you: 2, role: Some(ShareRole::Participant), can: vec![Can::Propose, Can::Typing] }, 3);
        joined
    }

    #[test]
    fn a_typing_frame_goes_only_when_can_lists_it_and_an_on_at_most_every_two_seconds() {
        let mut plain = welcomed();
        assert_eq!(plain.typing_frame(true, 10_000), None, "a host that does not list typing is never sent it");

        let mut joined = typing_joined();
        assert_eq!(joined.typing_frame(false, 9_000), None, "an off with no on before it says nothing");
        assert_eq!(joined.typing_frame(true, 10_000), Some(GuestMsg::Typing { on: true }));
        assert_eq!(joined.typing_frame(true, 11_999), None, "an on under two seconds after the last one is dropped");
        assert_eq!(joined.typing_frame(true, 12_000), Some(GuestMsg::Typing { on: true }));
        assert_eq!(joined.typing_frame(false, 12_100), Some(GuestMsg::Typing { on: false }));
        assert_eq!(joined.typing_frame(false, 12_200), None, "a second off is dropped");
        assert_eq!(joined.typing_frame(true, 12_300), None, "an off does not reopen the two seconds");
        joined.apply(Event::Role { role: Some(ShareRole::Viewer), can: Vec::new(), note: "x".into() }, 20_000);
        assert_eq!(joined.typing_frame(true, 30_000), None, "a role that took typing away stops it");
    }

    #[test]
    fn a_stop_frame_goes_only_while_can_lists_stop_and_the_share_is_live() {
        let mut editor = typing_joined();
        assert_eq!(editor.stop_frame(), None, "a participant is never sent to stop");
        editor.apply(Event::Role { role: Some(ShareRole::Editor), can: vec![Can::Propose, Can::Stop], note: "x".into() }, 4);
        assert_eq!(editor.stop_frame(), Some(GuestMsg::Stop));
        editor.apply(Event::Role { role: Some(ShareRole::Participant), can: vec![Can::Propose], note: "x".into() }, 5);
        assert_eq!(editor.stop_frame(), None, "a role that took stop away stops it");
        let mut early = joined();
        assert_eq!(early.stop_frame(), None, "a share that is not live sends nothing");
    }

    #[test]
    fn the_names_of_others_who_type_show_never_this_guests_own_and_go_with_the_link_and_the_share() {
        let mut joined = typing_joined();
        let typist = |id: u8, name: &str| Typist { id, name: name.into() };
        assert_eq!(joined.apply(Event::Typing(vec![typist(0, "Priya"), typist(2, "Alex"), typist(3, "Dana")]), 4), Applied::Changed);
        assert_eq!(joined.view(5).typing, ["Priya", "Dana"], "this guest is guest 2");
        assert_eq!(joined.view(5).typists, [JoinedTypist { id: 0, name: "Priya".into() }, JoinedTypist { id: 3, name: "Dana".into() }], "each with its place, the host 0");
        assert_eq!(joined.apply(Event::Typing(vec![typist(0, "Priya"), typist(3, "Dana")]), 5), Applied::Ignored, "the same names change nothing");
        assert_eq!(joined.apply(Event::Typing(vec![typist(2, "Alex")]), 6), Applied::Changed);
        assert!(joined.view(6).typing.is_empty());

        joined.apply(Event::Typing(vec![typist(0, "Priya")]), 7);
        joined.apply(Event::Offline { error: "lost".into() }, 8);
        assert!(joined.view(8).typing.is_empty(), "a lost link clears it");
        joined.apply(Event::Back, 9);
        joined.apply(Event::Typing(vec![typist(0, "Priya")]), 10);
        joined.apply(Event::Ended(JoinedEndReason::Stopped), 11);
        assert!(joined.view(11).typing.is_empty(), "so does the end of the share");

        let mut early = self::joined();
        assert_eq!(early.apply(Event::Typing(vec![typist(0, "Priya")]), 1), Applied::Ignored, "typing before the welcome changes nothing");
    }

    #[test]
    fn a_role_frame_that_keeps_the_role_reads_as_a_change_of_where_messages_go() {
        let mut joined = welcomed();
        joined.apply(Event::Role { role: Some(ShareRole::Editor), can: vec![Can::Propose, Can::Send], note: "Priya made you an Editor".into() }, T0);
        assert_eq!(joined.view(T0).role_note.as_deref(), Some("Priya made you an Editor"));
        joined.apply(Event::Role { role: Some(ShareRole::Editor), can: vec![Can::Propose], note: "Priya made you an Editor".into() }, T0 + 1);
        assert_eq!(joined.view(T0 + 1).role_note.as_deref(), Some("Your messages wait for the host's approval"));
        joined.apply(Event::Role { role: Some(ShareRole::Editor), can: vec![Can::Propose, Can::Send], note: "Priya made you an Editor".into() }, T0 + 2);
        assert_eq!(joined.view(T0 + 2).role_note.as_deref(), Some("Your messages now go straight to the agent"));
    }

    #[test]
    fn a_role_change_note_rides_in_views_for_five_seconds_after_it_arrives_and_then_goes() {
        let mut joined = welcomed();
        joined.apply(Event::Role { role: Some(ShareRole::Viewer), can: Vec::new(), note: "Priya made you a Viewer".into() }, T0);
        let note = |joined: &Joined, now: u64| {
            let view = joined.view(now);
            (view.role_note, view.role_note_at)
        };
        assert_eq!(note(&joined, T0 + ROLE_NOTE_KEPT_MS - 1), (Some("Priya made you a Viewer".to_owned()), Some(T0)));
        assert_eq!(note(&joined, T0 + ROLE_NOTE_KEPT_MS), (None, None), "an app that opens the share later sees no old change");
        assert_eq!(joined.view(T0 + ROLE_NOTE_KEPT_MS).role, Some(ShareRole::Viewer), "the role itself stays");
    }

    #[test]
    fn a_row_with_a_known_id_replaces_that_row_in_place_and_a_new_one_goes_last() {
        let mut joined = welcomed();
        joined.apply(snap(vec![row("a", "1"), row("b", "2"), row("c", "3")], false), 4);
        let Applied::Row(updated) = joined.apply(rowev("b", "2 more"), 5) else { panic!("a row") };
        assert_eq!((updated.id.as_str(), updated.text.as_str()), ("b", "2 more"));
        assert_eq!(ids(&joined), ["a", "b", "c"], "the row kept its place");
        joined.apply(rowev("d", "4"), 6);
        assert_eq!(ids(&joined), ["a", "b", "c", "d"]);
        assert_eq!(joined.transcript.items()[1].text, "2 more");
    }

    #[test]
    fn a_snapshot_replaces_every_row_and_bumps_the_revision_and_the_rows_after_it_continue_it() {
        let mut joined = welcomed();
        assert_eq!(joined.view(T0).revision, 0);
        joined.apply(snap(vec![row("a", "1"), row("b", "2")], true), 4);
        assert_eq!((joined.view(T0).revision, joined.view(T0).working), (1, true));
        joined.apply(rowev("c", "3"), 5);
        // The host sends the rest of a long transcript as row frames after the snapshot that carries the first part.
        joined.apply(snap(vec![row("x", "new")], false), 6);
        assert_eq!(ids(&joined), ["x"], "the old rows are gone");
        assert_eq!((joined.view(T0).revision, joined.view(T0).working), (2, false));
        joined.apply(rowev("y", "rest"), 7);
        assert_eq!(ids(&joined), ["x", "y"]);
        assert_eq!(joined.transcript.items().len(), 2);
        assert!(joined.view(T0).rows.is_empty(), "a list carries no rows");
    }

    #[test]
    fn rows_and_status_before_the_welcome_change_nothing() {
        let mut joined = joined();
        joined.apply(Event::Paired { words: ["a".into(), "b".into()] }, 2);
        assert_eq!(joined.apply(snap(vec![row("a", "1")], true), 3), Applied::Ignored);
        assert_eq!(joined.apply(rowev("b", "2"), 3), Applied::Ignored);
        assert_eq!(joined.apply(Event::Working(true), 3), Applied::Ignored);
        let view = joined.view(T0);
        assert_eq!((view.state, view.revision, joined.transcript.items().len(), view.working), (JoinedState::Waiting, 0, 0, false));
    }

    #[test]
    fn a_joined_share_walks_pairing_waiting_live_offline_and_ended_and_takes_nothing_after_the_end() {
        let mut joined = joined();
        assert_eq!(joined.view(T0).state, JoinedState::Pairing);
        joined.apply(Event::Paired { words: ["amber".into(), "kelp".into()] }, 2);
        let view = joined.view(T0);
        assert_eq!((view.state, view.words), (JoinedState::Waiting, Some(["amber".to_owned(), "kelp".to_owned()])));
        joined.apply(Event::Welcomed { host: "hayden".into(), agent: "claude".into(), ends_at: Some(9), you: 2, role: Some(ShareRole::Participant), can: vec![Can::Propose] }, 3);
        let view = joined.view(T0);
        assert_eq!((view.state, view.host.as_deref(), view.agent.as_deref(), view.you, view.ends_at), (JoinedState::Live, Some("hayden"), Some("claude"), Some(2), Some(9)));
        joined.apply(Event::Offline { error: "gone".into() }, 4);
        assert_eq!((joined.view(T0).state, joined.view(T0).error.as_deref()), (JoinedState::Offline, Some("gone")));
        joined.apply(Event::Back, 5);
        assert_eq!((joined.view(T0).state, joined.view(T0).error), (JoinedState::Live, None));
        assert_eq!(joined.apply(Event::Ended(JoinedEndReason::Stopped), 6), Applied::Changed);
        let view = joined.view(T0);
        assert_eq!((view.state, view.ended), (JoinedState::Ended, Some(JoinedEnded { reason: JoinedEndReason::Stopped, at: 6 })));
        assert_eq!(joined.apply(Event::Offline { error: "late".into() }, 7), Applied::Ignored);
        assert_eq!(joined.apply(rowev("a", "late"), 7), Applied::Ignored);
        assert_eq!(joined.view(T0).state, JoinedState::Ended);
    }

    #[test]
    fn a_failed_share_says_why_and_a_host_cannot_make_the_names_it_sends_long() {
        let mut joined = joined();
        joined.apply(Event::Failed(WRONG_CODE.into()), 2);
        let view = joined.view(T0);
        assert_eq!((view.state, view.error.as_deref(), view.ended), (JoinedState::Failed, Some(WRONG_CODE), None));
        let mut long = self::joined();
        long.apply(Event::Welcomed { host: "h".repeat(100_000), agent: "a".repeat(100_000), ends_at: None, you: 1, role: Some(ShareRole::Participant), can: vec![Can::Propose] }, 2);
        let view = long.view(T0);
        assert_eq!((view.host.unwrap().len(), view.agent.unwrap().len()), (MAX_SHOWN_CHARS, MAX_SHOWN_CHARS));
    }

    #[test]
    fn a_host_that_sends_too_many_rows_or_too_much_text_loses_its_oldest_rows_and_not_the_guests_memory() {
        let mut joined = welcomed();
        let many = MAX_ROWS + 10;
        joined.apply(snap((0..many).map(|n| row(&format!("r{n}"), "x")).collect(), false), 4);
        let held = ids(&joined);
        assert_eq!((held.len(), held[0].as_str(), held.last().map(String::as_str)), (MAX_ROWS, "r10", Some(format!("r{}", many - 1).as_str())));

        let mut heavy = welcomed();
        let big = "x".repeat(1024 * 1024 - 1024);
        for n in 0..(MAX_BYTES / big.len() + 8) {
            heavy.apply(rowev(&format!("big{n}"), &big), 4);
        }
        assert!(heavy.transcript.bytes <= MAX_BYTES, "{}", heavy.transcript.bytes);
        let held = ids(&heavy);
        assert!(held.len() < MAX_BYTES / big.len() + 8 && held.last().unwrap().starts_with("big"), "the newest rows stay: {}", held.len());
        // An update that makes a row heavier counts too.
        let mut update = welcomed();
        update.apply(rowev("a", "small"), 4);
        update.apply(rowev("a", &big), 5);
        assert!(update.transcript.bytes > big.len() && update.transcript.items().len() == 1);
    }

    #[test]
    fn the_ops_crates_name_rule_agrees_with_the_one_pairing_applies() {
        for name in ["Alex Kim", "Zoë Ångström", " padded ", "", "  ", "Alex\nWords: lemon-orbit", "Alex\u{1b}[31m", "\u{202E}xelA", "Alex\u{2066}", "Alex\u{200F}", &"a".repeat(64), &"a".repeat(65)]
        {
            assert_eq!(ktrlr_ops::agent::share::is_clean_name(name), ::share::wire::clean_name(name).is_some(), "{name:?}");
        }
        for c in '\0'..=char::MAX {
            let name = c.to_string();
            assert_eq!(ktrlr_ops::agent::share::is_clean_name(&name), ::share::wire::clean_name(&name).is_some(), "{c:?}");
        }
    }

    #[test]
    fn a_path_change_is_reported_when_it_matters() {
        let path = |direct, rtt_ms| Some(JoinedPath { direct, rtt_ms });
        assert!(!path_differs(None, None) && path_differs(None, path(true, 5)));
        assert!(!path_differs(path(true, 5), None), "a path that vanishes for a moment is kept");
        assert!(!path_differs(path(true, 5), path(true, 20)), "a few milliseconds are noise");
        assert!(path_differs(path(true, 5), path(true, 120)));
        assert!(path_differs(path(true, 5), path(false, 5)));
        assert!(!path_differs(path(false, 200), path(false, 230)));
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    const T0: u64 = 1_800_000_000_000;

    /// Two loopback endpoints, the guest's task on the share runtime, and the reports it makes.
    struct Rig {
        rt: ShareRuntime,
        host: Arc<ShareEndpoint>,
        guest: Arc<ShareEndpoint>,
        addr: PeerAddr,
        clock: Arc<AtomicU64>,
        reports: Receiver<Report>,
        commands: mpsc::UnboundedSender<Command>,
        finale: Finale,
    }

    impl Rig {
        /// The guest lets the host's endpoint in, as pairing does; \`host_lets_guest_in\` says whether the host does the same.
        fn start<F, Fut>(host_lets_guest_in: bool, timing: GuestTiming, script: F) -> Rig
        where
            F: FnOnce(Arc<ShareEndpoint>, Arc<ShareEndpoint>) -> Fut + Send + 'static,
            Fut: std::future::Future<Output = ()> + Send + 'static,
        {
            let rt = ShareRuntime::start().unwrap();
            let (host, guest, addr) = rt.block_on(async {
                let host = Arc::new(ShareEndpoint::bind(&EndpointConfig::new(None).loopback()).await.unwrap());
                let guest = Arc::new(ShareEndpoint::bind(&EndpointConfig::new(None).loopback()).await.unwrap());
                guest.allow(host.id());
                if host_lets_guest_in {
                    host.allow(guest.id());
                }
                let addr = host.addr().await.unwrap();
                (host, guest, addr)
            });
            let clock = Arc::new(AtomicU64::new(T0));
            let (reports_tx, reports) = std::sync::mpsc::sync_channel(1024);
            let (guard, _drained) = mpsc::channel(1);
            let (commands, commands_rx) = mpsc::unbounded_channel();
            let ticking = clock.clone();
            // The first reading is the moment of pairing: a test that moves the clock after it cannot move it before.
            let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let session_clock: ShareClock = Arc::new(move || if first.swap(false, Ordering::SeqCst) { T0 } else { ticking.load(Ordering::SeqCst) });
            let mut session = Session::new("sj-1".into(), reports_tx, session_clock, timing, commands_rx, guard);
            let finale = session.finale.clone();
            let (scripted_host, scripted_guest) = (host.clone(), guest.clone());
            rt.spawn(async move { script(scripted_host, scripted_guest).await });
            let (dialer, target) = (guest.clone(), addr.clone());
            rt.spawn(async move {
                let end = serve(&mut session, &dialer, &target).await;
                session.conclude(end).await;
            });
            Rig { rt, host, guest, addr, clock, reports, commands, finale }
        }

        /// The next event the guest reports, but for the path it measures at its own pace.
        fn event(&self) -> Event {
            test_support::wait_for_some("an event of the guest", || {
                loop {
                    match self.reports.try_recv() {
                        Ok(Report::Guest { event: Event::Path(_), .. }) => continue,
                        Ok(Report::Guest { event, .. }) => return Some(event),
                        _ => return None,
                    }
                }
            })
        }
    }

    fn fast() -> GuestTiming {
        GuestTiming { redial_first: ms(5), redial_cap: ms(20), path_every: Duration::from_secs(3600), ..GuestTiming::default() }
    }

    fn welcome() -> HostMsg {
        HostMsg::Welcome { version: PROTOCOL_VERSION, host: "hayden".into(), agent: "claude".into(), ends_at: None, you: GuestId(1), share: "sh-1".into(), role: None, can: Vec::new(), level: None }
    }

    /// Keeps the host's side of a link open until the guest closes it: closing it first could cut the last frames off.
    async fn until_the_guest_closes(link: Link) {
        let (handle, _writer, _reader) = link.split();
        let _ = timeout(test_support::PATIENCE, handle.closed()).await;
    }

    /// The host's side of a link: the guest's hello, read.
    async fn accepted(host: &ShareEndpoint) -> Link {
        let mut link = host.accept().await.unwrap();
        assert!(matches!(link.recv::<GuestMsg>().await, Ok(GuestMsg::Hello { version: PROTOCOL_VERSION, .. })));
        link
    }

    #[test]
    fn a_guest_reads_the_welcome_the_snapshot_and_each_row_skips_what_it_does_not_know_and_hears_the_end() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            // What a host may send before the welcome counts for nothing.
            link.send(&HostMsg::Snapshot { rows: vec![row("early", "x")], status: Status { working: true }, more: 0 }).await.unwrap();
            link.send(&welcome()).await.unwrap();
            link.send(&json!({"type": "hologram", "who": 1})).await.unwrap();
            link.send(&HostMsg::Typing { who: vec![Typist { id: 0, name: "hayden".into() }, Typist { id: 2, name: "bad\u{202e}name".into() }] }).await.unwrap();
            link.send(&HostMsg::Snapshot { rows: vec![row("a", "1")], status: Status { working: false }, more: 0 }).await.unwrap();
            link.send(&HostMsg::Row { row: row("b", "2") }).await.unwrap();
            link.send(&HostMsg::Status { status: Status { working: true } }).await.unwrap();
            link.send(&HostMsg::Ended { reason: EndReason::Stopped, at: 5 }).await.unwrap();
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Welcomed { ref host, ref agent, you: 1, .. } if host == "hayden" && agent == "claude"));
        assert!(matches!(rig.event(), Event::Typing(ref who) if *who == [Typist { id: 0, name: "hayden".into() }]), "typing names the host cleans out do not reach the guest's view");
        assert!(matches!(rig.event(), Event::Snapshot { ref rows, working: false } if rows.len() == 1 && rows[0].item.id == "a"));
        assert!(matches!(rig.event(), Event::Row(ref r) if r.item.id == "b"));
        assert!(matches!(rig.event(), Event::Working(true)));
        assert!(matches!(rig.event(), Event::Ended(JoinedEndReason::Stopped)));
        assert!(matches!(*rig.finale.lock().unwrap(), Some(Event::Ended(JoinedEndReason::Stopped))), "the end is kept where a leave can read it");
    }

    #[test]
    fn an_image_frame_reaches_the_daemon_as_an_event_and_a_malformed_one_is_skipped() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            link.send(&HostMsg::Snapshot { rows: vec![image_row("u1", "img-1")], status: Status { working: false }, more: 0 }).await.unwrap();
            link.send(&HostMsg::Image { id: "img-1".into(), media_type: "text/html".into(), data: "AAAA".into(), note: None }).await.unwrap();
            link.send(&HostMsg::Image { id: "img-1".into(), media_type: "image/png".into(), data: String::new(), note: None }).await.unwrap();
            link.send(&HostMsg::Image { id: "img-1".into(), media_type: "image/png".into(), data: "AAAA".into(), note: None }).await.unwrap();
            link.send(&HostMsg::Ended { reason: EndReason::Stopped, at: 5 }).await.unwrap();
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        assert!(matches!(rig.event(), Event::Snapshot { .. }));
        assert!(matches!(rig.event(), Event::Image { ref id, ref data, note: None, .. } if id == "img-1" && data == "AAAA"));
        assert!(matches!(rig.event(), Event::Ended(JoinedEndReason::Stopped)));
    }

    #[test]
    fn a_snapshot_that_continues_in_row_frames_reaches_the_app_as_one_whole_transcript() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            link.send(&HostMsg::Snapshot { rows: vec![row("a", "1")], status: Status { working: true }, more: 2 }).await.unwrap();
            link.send(&HostMsg::Row { row: row("b", "2") }).await.unwrap();
            link.send(&HostMsg::Row { row: row("c", "3") }).await.unwrap();
            link.send(&HostMsg::Row { row: row("d", "4") }).await.unwrap();
            link.send(&HostMsg::Snapshot { rows: vec![row("e", "5")], status: Status { working: false }, more: 1 }).await.unwrap();
            link.send(&HostMsg::Status { status: Status { working: true } }).await.unwrap();
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        assert!(
            matches!(rig.event(), Event::Snapshot { ref rows, working: true } if rows.iter().map(|r| r.item.id.as_str()).collect::<Vec<_>>() == ["a", "b", "c"]),
            "nothing shows until the backlog is whole"
        );
        assert!(matches!(rig.event(), Event::Row(ref r) if r.item.id == "d"), "a row after the backlog is live");
        assert!(matches!(rig.event(), Event::Snapshot { ref rows, working: false } if rows.len() == 1 && rows[0].item.id == "e"), "a backlog cut short by another frame shows what came");
        assert!(matches!(rig.event(), Event::Working(true)));
    }

    #[test]
    fn a_row_that_repeats_an_id_in_a_backlog_replaces_it() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            link.send(&HostMsg::Snapshot { rows: vec![row("a", "1")], status: Status { working: true }, more: 2 }).await.unwrap();
            link.send(&HostMsg::Row { row: row("b", "2") }).await.unwrap();
            link.send(&HostMsg::Row { row: row("b", "new") }).await.unwrap();
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        assert!(matches!(rig.event(), Event::Snapshot { ref rows, .. } if rows.iter().map(|r| r.item.id.as_str()).collect::<Vec<_>>() == ["a", "b"] && rows[1].item.text == "new"), "one row per id");
    }

    #[test]
    fn a_host_that_sends_an_other_end_and_closes_ends_the_share_for_good() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            link.send(&HostMsg::Ended { reason: EndReason::Other, at: 5 }).await.unwrap();
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        assert!(matches!(rig.event(), Event::Ended(JoinedEndReason::Other)));
        assert!(matches!(*rig.finale.lock().unwrap(), Some(Event::Ended(JoinedEndReason::Other))));
    }

    #[test]
    fn a_denied_guest_ends_as_denied() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&HostMsg::Denied).await.unwrap();
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Ended(JoinedEndReason::Denied)));
    }

    #[test]
    fn a_frame_the_guest_cannot_read_or_a_newer_welcome_fails_the_share_with_a_plain_error() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&json!({"type": "row"})).await.unwrap();
            until_the_guest_closes(link).await;
        });
        let Event::Failed(text) = rig.event() else { panic!("a failure") };
        assert!(text.contains("can't read"), "{text}");

        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&HostMsg::Welcome {
                version: PROTOCOL_VERSION + 1,
                host: "h".into(),
                agent: "claude".into(),
                ends_at: None,
                you: GuestId(1),
                share: "sh-1".into(),
                role: None,
                can: Vec::new(),
                level: None,
            })
            .await
            .unwrap();
            until_the_guest_closes(link).await;
        });
        let Event::Failed(text) = rig.event() else { panic!("a failure") };
        assert!(text.contains("newer version"), "{text}");
    }

    #[test]
    fn a_lost_link_shows_offline_and_is_dialed_again_until_the_grace_runs_out_and_the_host_is_unreachable() {
        let go = Arc::new(tokio::sync::Notify::new());
        let waiting = go.clone();
        let rig = Rig::start(true, fast(), |host, guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            // The host goes away once the guest has read the welcome: the link drops and its endpoint no longer lets the guest in.
            waiting.notified().await;
            host.forget(guest.id());
            link.close("gone");
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        go.notify_one();
        let Event::Offline { error } = rig.event() else { panic!("offline") };
        assert!(error.contains("Trying again"), "{error}");
        rig.clock.store(T0 + fast().offline_grace_ms + 1, Ordering::SeqCst);
        assert!(matches!(rig.event(), Event::Ended(JoinedEndReason::HostUnreachable)));
    }

    #[test]
    fn a_redial_names_the_share_the_host_welcomed_the_guest_to() {
        let (said, heard) = std::sync::mpsc::channel();
        let go = Arc::new(tokio::sync::Notify::new());
        let waiting = go.clone();
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = host.accept().await.unwrap();
            let first = link.recv::<GuestMsg>().await;
            let _ = said.send(first);
            link.send(&welcome()).await.unwrap();
            // Closing before the guest read the welcome could cut it off.
            waiting.notified().await;
            link.close("gone");
            let mut again = host.accept().await.unwrap();
            let _ = said.send(again.recv::<GuestMsg>().await);
            until_the_guest_closes(again).await;
        });
        let first = heard.recv_timeout(test_support::PATIENCE).expect("the guest says hello");
        assert!(matches!(first, Ok(GuestMsg::Hello { share: None, .. })), "nothing to name before a welcome: {first:?}");
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        go.notify_one();
        let again = heard.recv_timeout(test_support::PATIENCE).expect("the guest dials again");
        assert!(matches!(again, Ok(GuestMsg::Hello { share: Some(ref share), .. }) if share == "sh-1"), "{again:?}");
    }

    #[test]
    fn a_host_that_turns_the_guest_away_at_the_door_fails_the_share_when_the_window_closes() {
        let rig = Rig::start(false, fast(), |_, _| async move {});
        rig.clock.store(T0 + fast().connect_window_ms + 1, Ordering::SeqCst);
        let Event::Failed(text) = rig.event() else { panic!("a failure") };
        assert!(text.contains("Couldn't connect to the host"), "{text}");
    }

    #[test]
    fn leaving_sends_the_goodbye_waits_for_the_host_to_close_and_signals() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            assert!(matches!(link.recv::<GuestMsg>().await, Ok(GuestMsg::Leave)), "the leave is the next thing the guest says");
            link.close("host closes after the leave");
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        let (done, signalled) = sync_channel(1);
        rig.commands.send(Command::Leave(done)).unwrap();
        assert!(matches!(rig.event(), Event::Ended(JoinedEndReason::Left)));
        signalled.recv_timeout(test_support::PATIENCE).expect("the guest signals once the link is closed");
        let _ = (&rig.rt, &rig.host, &rig.guest, &rig.addr);
    }

    #[test]
    fn an_update_the_caps_drop_at_once_is_not_published() {
        let half = "x".repeat(MAX_BYTES / 2 + 1);
        let mut joined = welcomed();
        assert!(matches!(joined.apply(rowev("a", "small"), 4), Applied::Row(_)));
        assert!(matches!(joined.apply(rowev("b", &half), 5), Applied::Row(_)));
        assert_eq!(joined.apply(rowev("a", &half), 6), Applied::Ignored, "the update pushed its own row out");
        assert_eq!(ids(&joined), ["b"]);
    }

    #[test]
    fn the_rows_are_handed_out_by_reference_so_a_reader_copies_them_after_the_lock() {
        let mut joined = welcomed();
        joined.apply(rowev("a", "1"), 4);
        let items = joined.transcript.items();
        assert!(Arc::ptr_eq(&items[0], &joined.transcript.rows[0].item));
    }

    #[test]
    fn a_leave_that_races_the_end_of_the_task_keeps_the_real_reason() {
        let mut joined = welcomed();
        *joined.finale.lock().unwrap() = Some(Event::Ended(JoinedEndReason::HostShutdown));
        let event = joined.leave_event();
        joined.apply(event, 9);
        assert_eq!(joined.view(T0).ended.map(|ended| ended.reason), Some(JoinedEndReason::HostShutdown));

        let mut plain = welcomed();
        let event = plain.leave_event();
        plain.apply(event, 9);
        assert_eq!(plain.view(T0).ended.map(|ended| ended.reason), Some(JoinedEndReason::Left));
    }

    /// The first thing the guest reports after the host sent `message` as its first frame.
    fn first_event(message: HostMsg) -> Event {
        let rig = Rig::start(true, fast(), move |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&message).await.unwrap();
            until_the_guest_closes(link).await;
        });
        rig.event()
    }

    fn welcome_with(host: &str, agent: &str, ends_at: Option<u64>, you: u8) -> HostMsg {
        HostMsg::Welcome { version: PROTOCOL_VERSION, host: host.into(), agent: agent.into(), ends_at, you: GuestId(you), share: "sh-1".into(), role: None, can: Vec::new(), level: None }
    }

    #[test]
    fn the_names_and_the_end_time_a_host_sends_are_cleaned_before_they_are_shown() {
        let hour = T0 + 3_600_000;
        let Event::Welcomed { host, agent, ends_at, you, .. } = first_event(welcome_with("evil\u{202E}name", &"x".repeat(65), Some(hour), 2)) else { panic!("a welcome") };
        assert_eq!((host.as_str(), agent.as_str(), ends_at, you), ("the host", "the agent", Some(hour), 2));

        let Event::Welcomed { host, agent, .. } = first_event(welcome_with("  Hayden  ", "claude\u{1b}[31m", None, 1)) else { panic!("a welcome") };
        assert_eq!((host.as_str(), agent.as_str()), ("Hayden", "the agent"));

        for odd in [T0 - 1, T0, T0 + MAX_ENDS_AHEAD_MS + 1, u64::MAX] {
            let Event::Welcomed { ends_at, .. } = first_event(welcome_with("h", "claude", Some(odd), 1)) else { panic!("a welcome") };
            assert_eq!(ends_at, None, "{odd}");
        }
    }

    #[test]
    fn a_welcome_with_guest_number_zero_fails_the_share_and_any_other_number_is_a_guest() {
        let Event::Failed(text) = first_event(welcome_with("h", "claude", None, 0)) else { panic!("a failure for 0") };
        assert!(text.contains("can't read"), "{text}");
        for you in [5, 255] {
            assert!(matches!(first_event(welcome_with("h", "claude", None, you)), Event::Welcomed { you: seen, .. } if seen == you), "{you}");
        }
    }

    #[test]
    fn a_new_end_of_the_share_moves_the_end_a_welcomed_guest_shows_and_one_that_makes_no_sense_changes_nothing() {
        let mut joined = joined();
        assert_eq!(joined.apply(Event::Ends(T0 + 5), 2), Applied::Ignored, "before the welcome there is nothing to move");
        joined.apply(Event::Welcomed { host: "hayden".into(), agent: "claude".into(), ends_at: Some(9), you: 1, role: Some(ShareRole::Participant), can: vec![Can::Propose] }, 3);
        assert_eq!(joined.apply(Event::Ends(T0 + 5), 4), Applied::Changed);
        assert_eq!(joined.view(T0).ends_at, Some(T0 + 5));
        assert_eq!(joined.apply(Event::Ends(T0 + 5), 5), Applied::Ignored, "the same end again");

        let Event::Ends(at) = first_event_after_welcome(HostMsg::Ends { ends_at: T0 + 7 }) else { panic!("an end") };
        assert_eq!(at, T0 + 7);
    }

    /// The event for `message`, sent right after a welcome.
    fn first_event_after_welcome(message: HostMsg) -> Event {
        let rig = Rig::start(true, fast(), move |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            link.send(&message).await.unwrap();
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        rig.event()
    }

    #[test]
    fn a_host_that_sends_frames_past_the_budget_is_slowed_and_keeps_the_link() {
        const SENT: usize = 120;
        let timing = GuestTiming { frame_burst: 20, frames_per_sec: 100, ..fast() };
        let started = std::time::Instant::now();
        let rig = Rig::start(true, timing, |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            for n in 0..SENT {
                link.send(&HostMsg::Row { row: row(&format!("r{n}"), "x") }).await.unwrap();
            }
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        let mut rows = 0;
        while rows < SENT {
            match rig.event() {
                Event::Row(_) => rows += 1,
                other => panic!("every row arrives on a link that stays up: {other:?}"),
            }
        }
        // timing: a lower bound only. Past the burst of 20, 100 more frames at 100 a second take about a second, so the guest
        // handled no more than the rate allows.
        assert!(started.elapsed() >= ms(800), "{SENT} frames took {:?}", started.elapsed());
    }

    #[test]
    fn a_host_that_sends_the_whole_conversation_again_and_again_is_slowed_and_keeps_the_link() {
        const SENT: usize = 12;
        let timing = GuestTiming { snapshot_burst: 2, snapshots_per_sec: 10, ..fast() };
        let started = std::time::Instant::now();
        let rig = Rig::start(true, timing, |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            for _ in 0..SENT {
                link.send(&HostMsg::Snapshot { rows: vec![row("a", "x")], status: Status { working: false }, more: 0 }).await.unwrap();
            }
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        for _ in 0..SENT {
            let event = rig.event();
            assert!(matches!(event, Event::Snapshot { .. }), "every snapshot arrives on a link that stays up: {event:?}");
        }
        // timing: a lower bound only. Past the burst of 2, 10 more snapshots at 10 a second take about a second.
        assert!(started.elapsed() >= ms(800), "{SENT} snapshots took {:?}", started.elapsed());
    }

    #[test]
    fn a_snapshot_written_as_an_array_is_slowed_like_any_other() {
        const SENT: usize = 12;
        let timing = GuestTiming { snapshot_burst: 2, snapshots_per_sec: 10, ..fast() };
        let started = std::time::Instant::now();
        let rig = Rig::start(true, timing, |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            for _ in 0..SENT {
                // serde reads a tagged enum from a list too: the tag, then the fields in order.
                link.send(&json!(["snapshot", [{"id": "a", "kind": "assistant"}], {"working": false}, 0])).await.unwrap();
            }
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        for _ in 0..SENT {
            let event = rig.event();
            assert!(matches!(event, Event::Snapshot { .. }), "{event:?}");
        }
        // timing: a lower bound only. Past the burst of 2, 10 more snapshots at 10 a second take about a second.
        assert!(started.elapsed() >= ms(800), "{SENT} snapshots took {:?}", started.elapsed());
    }

    #[test]
    fn a_snapshot_that_continues_in_rows_is_slowed_like_any_other() {
        const SENT: usize = 12;
        let timing = GuestTiming { snapshot_burst: 2, snapshots_per_sec: 10, ..fast() };
        let started = std::time::Instant::now();
        let rig = Rig::start(true, timing, |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            for n in 0..SENT {
                link.send(&HostMsg::Snapshot { rows: vec![row("a", "x")], status: Status { working: false }, more: 1 }).await.unwrap();
                link.send(&HostMsg::Row { row: row(&format!("b{n}"), "y") }).await.unwrap();
            }
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        for _ in 0..SENT {
            let event = rig.event();
            assert!(matches!(event, Event::Snapshot { .. }), "{event:?}");
        }
        // timing: a lower bound only. Past the burst of 2, 10 more snapshots at 10 a second take about a second.
        assert!(started.elapsed() >= ms(800), "{SENT} snapshots took {:?}", started.elapsed());
    }

    /// Sends `sent` snapshots and a row at the default limits. Answers how long the guest took to report them all.
    fn time_of_snapshots_and_a_row(sent: usize) -> Duration {
        let rig = Rig::start(true, fast(), move |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            for _ in 0..sent {
                link.send(&HostMsg::Snapshot { rows: vec![row("a", "x")], status: Status { working: false }, more: 0 }).await.unwrap();
            }
            link.send(&HostMsg::Row { row: row("live", "the agent answers") }).await.unwrap();
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        let started = std::time::Instant::now();
        for _ in 0..sent {
            assert!(matches!(rig.event(), Event::Snapshot { .. }));
        }
        assert!(matches!(rig.event(), Event::Row(_)));
        started.elapsed()
    }

    #[test]
    fn a_host_that_dismisses_ten_unsent_messages_does_not_delay_the_rows_after() {
        let took = time_of_snapshots_and_a_row(10);
        // timing: the delay a person sees is what is under test
        assert!(took < Duration::from_secs(4), "the live row was held back {took:?}");
    }

    #[test]
    fn the_default_limit_slows_a_host_that_sends_more_snapshots_than_a_person_causes() {
        let took = time_of_snapshots_and_a_row(18);
        // timing: a lower bound only. Two snapshots past the burst wait about a second each.
        assert!(took >= Duration::from_secs(1), "18 snapshots took {took:?}");
    }

    /// The host gives one frame 10 s to go out. A guest that slows it must stay well under that.
    #[test]
    fn a_host_that_sends_a_long_conversation_again_and_again_is_never_held_past_its_own_wait() {
        const ROUNDS: usize = 10;
        let (times, sent) = std::sync::mpsc::channel();
        let rig = Rig::start(true, fast(), move |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            let mut slowest = Duration::ZERO;
            for round in 0..ROUNDS {
                let rows = (0..8).map(|n| row(&format!("big{n}"), &"x".repeat(60 * 1024))).collect();
                let snapshot = HostMsg::Snapshot { rows, status: Status { working: true }, more: 0 };
                let live = (0..300).map(|n| HostMsg::Row { row: row(&format!("r{round}-{n}"), &"y".repeat(8 * 1024)) });
                for message in std::iter::once(snapshot).chain(live) {
                    let began = std::time::Instant::now();
                    link.send(&message).await.unwrap();
                    slowest = slowest.max(began.elapsed());
                }
            }
            times.send(slowest).unwrap();
            link.send(&HostMsg::Status { status: Status { working: false } }).await.unwrap();
            until_the_guest_closes(link).await;
        });
        let mut snapshots = 0;
        loop {
            match rig.event() {
                Event::Snapshot { .. } => snapshots += 1,
                Event::Working(false) => break,
                Event::Offline { error } => panic!("the link was cut: {error}"),
                _ => {}
            }
        }
        assert_eq!(snapshots, ROUNDS);
        let slowest = sent.recv().unwrap();
        assert!(slowest < Duration::from_secs(10), "{slowest:?}"); // timing: the host's own limit is what is under test
    }

    #[test]
    fn an_end_right_after_ten_snapshots_still_says_why() {
        // Past the burst, so the end waits behind the snapshots.
        let timing = GuestTiming { snapshot_burst: 2, snapshots_per_sec: 10, ..fast() };
        let started = std::time::Instant::now();
        let rig = Rig::start(true, timing, |host, guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            for _ in 0..10 {
                link.send(&HostMsg::Snapshot { rows: vec![row("a", "x")], status: Status { working: false }, more: 0 }).await.unwrap();
            }
            link.send(&HostMsg::Ended { reason: EndReason::Stopped, at: 9 }).await.unwrap();
            let (handle, _writer, _reader) = link.split();
            // timing: a real host waits this long for the guest to read the end
            let _ = timeout(Duration::from_secs(2), handle.closed()).await;
            handle.close("ended");
            host.forget(guest.id());
        });
        loop {
            match rig.event() {
                Event::Ended(reason) => {
                    assert_eq!(reason, JoinedEndReason::Stopped);
                    // timing: a lower bound only. Eight snapshots past the burst wait about 100 ms each.
                    assert!(started.elapsed() >= ms(600), "the end did not wait: {:?}", started.elapsed());
                    return;
                }
                Event::Offline { error } => panic!("the guest never heard the end: {error}"),
                _ => {}
            }
        }
    }

    #[test]
    fn a_chat_history_weighs_on_the_budget_of_what_waits_for_the_daemon() {
        assert!(Event::ChatHistory(vec![line("c1", 0, &"x".repeat(1_000)); 200]).weight() >= 200_000);
    }

    #[test]
    fn rows_waiting_for_the_daemon_hold_the_task_back_once_they_weigh_over_the_budget() {
        let rt = ShareRuntime::start().unwrap();
        let (reports_tx, reports) = std::sync::mpsc::sync_channel(1024);
        let (guard, _drained) = mpsc::channel(1);
        let (_commands, commands_rx) = mpsc::unbounded_channel();
        let session = Session::new("sj-1".into(), reports_tx, Arc::new(|| T0), fast(), commands_rx, guard);
        let in_flight = session.in_flight.clone();
        let heavy = Event::Row(Box::new(Held::of(row("a", &"x".repeat(MAX_IN_FLIGHT)))));
        let weight = heavy.weight();
        rt.spawn(async move {
            session.emit(heavy).await;
            session.emit(rowev("b", "x")).await;
        });
        let first = reports.recv().unwrap();
        assert_eq!(in_flight.load(Ordering::SeqCst), weight);
        // timing: the second row must not arrive while the first still weighs on the budget
        assert!(reports.recv_timeout(ms(150)).is_err(), "the task reported over the budget");
        drop(first);
        let Ok(Report::Guest { event: Event::Row(second), .. }) = reports.recv_timeout(test_support::PATIENCE) else { panic!("the second row, once the first was applied") };
        assert_eq!(second.item.id, "b");
    }

    #[test]
    fn a_guest_can_leave_while_the_daemon_thread_is_behind_on_heavy_rows() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            let text = "x".repeat(::share::MAX_FRAME as usize - 1024);
            for n in 0..8 {
                link.send(&HostMsg::Row { row: row(&format!("r{n}"), &text) }).await.unwrap();
            }
            assert!(matches!(link.recv::<GuestMsg>().await, Ok(GuestMsg::Leave)));
            link.close("host closes after the leave");
        });
        // The reports are kept, not applied, until they weigh more than may be in flight.
        let mut kept = Vec::new();
        let mut weight = 0;
        while weight < MAX_IN_FLIGHT {
            let report = rig.reports.recv_timeout(test_support::PATIENCE).expect("the rows up to the budget");
            if let Report::Guest { event, .. } = &report {
                weight += event.weight();
            }
            kept.push(report);
        }
        // timing: the task takes its next step, which is to wait for room
        std::thread::sleep(ms(300));
        let (done, signalled) = sync_channel(1);
        rig.commands.send(Command::Leave(done)).unwrap();
        signalled.recv_timeout(test_support::PATIENCE).expect("the goodbye goes out while the rows wait");
    }

    fn flapping_host(gate: Arc<tokio::sync::Notify>) -> impl FnOnce(Arc<ShareEndpoint>, Arc<ShareEndpoint>) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + 'static {
        move |host, _guest| {
            Box::pin(async move {
                loop {
                    let mut link = accepted(&host).await;
                    link.send(&welcome()).await.unwrap();
                    gate.notified().await;
                    link.close("flap");
                }
            })
        }
    }

    fn next_welcome(rig: &Rig) {
        while !matches!(rig.event(), Event::Welcomed { .. }) {}
    }

    #[test]
    fn a_host_that_welcomes_and_closes_again_and_again_still_ends_the_share_after_the_grace() {
        let timing = GuestTiming { stable_ms: 10 * fast().offline_grace_ms, ..fast() };
        let gate = Arc::new(tokio::sync::Notify::new());
        let rig = Rig::start(true, timing, flapping_host(gate.clone()));
        next_welcome(&rig);
        gate.notify_one();
        assert!(matches!(rig.event(), Event::Offline { .. }));
        // The host answers the second dial with a welcome and closes again; the grace still counts from the first loss.
        next_welcome(&rig);
        rig.clock.store(T0 + timing.offline_grace_ms + 1, Ordering::SeqCst);
        gate.notify_one();
        assert!(matches!(rig.event(), Event::Ended(JoinedEndReason::HostUnreachable)));
    }

    #[test]
    fn a_link_that_got_a_welcome_and_stayed_up_starts_the_grace_over() {
        let timing = GuestTiming { stable_ms: 1_000, ..fast() };
        let gate = Arc::new(tokio::sync::Notify::new());
        let rig = Rig::start(true, timing, flapping_host(gate.clone()));
        next_welcome(&rig);
        gate.notify_one();
        assert!(matches!(rig.event(), Event::Offline { .. }));
        next_welcome(&rig);
        rig.clock.store(T0 + 2 * timing.offline_grace_ms, Ordering::SeqCst);
        gate.notify_one();
        let next = rig.event();
        assert!(matches!(next, Event::Offline { .. }), "a host that was back for longer than the grace is not unreachable: {next:?}");
    }

    #[test]
    fn a_link_that_closed_before_it_was_stable_keeps_the_redial_backoff() {
        let timing = GuestTiming { stable_ms: 1_000, redial_first: ms(5), ..fast() };
        let mut progress = Progress {
            paired_at: 0,
            heard: true,
            lost_at: Some(1),
            offline_shown: true,
            backoff: ms(80),
            listing: None,
            diff_listing: None,
            threads: None,
            path: None,
            welcomed: true,
            share: None,
            link_welcomed_at: Some(100),
        };
        progress.settle(100 + timing.stable_ms - 1, &timing);
        assert_eq!((progress.backoff, progress.lost_at), (ms(80), Some(1)), "an accept-then-close host does not shorten the wait");
        progress.settle(100 + timing.stable_ms, &timing);
        assert_eq!((progress.backoff, progress.lost_at), (timing.redial_first, None));
    }

    fn wire_proposal(id: &str, author: u8, text: &str, state: WireState) -> Proposal {
        Proposal { id: id.into(), author: ::share::wire::GuestId(author), author_name: "Dana".into(), text: text.into(), at: 7, state, row: None, not_sent: None }
    }

    fn told(joined: &mut Joined, proposal: Proposal) -> Applied {
        let proposal = proposal_of(proposal).expect("a well formed proposal");
        joined.apply(Event::Proposal(Box::new(proposal)), 5)
    }

    fn own_waiting(id: &str) -> JoinedProposal {
        JoinedProposal { id: id.into(), author: 1, author_name: "Alex".into(), text: "hi".into(), at: 1, state: ProposalState::Waiting, mine: true, item: None, not_sent: None }
    }

    #[test]
    fn a_proposal_from_the_host_is_kept_by_author_and_id_with_mine_set_for_this_guest() {
        let mut joined = welcomed();
        assert!(joined.keep_proposal(own_waiting("p1")));
        assert_eq!(told(&mut joined, wire_proposal("p1", 1, "mine", WireState::Waiting)), Applied::Changed, "the host's copy replaces the guest's");
        assert_eq!(told(&mut joined, wire_proposal("p1", 2, "theirs", WireState::Waiting)), Applied::Changed, "the same id from another guest is another proposal");
        assert_eq!(told(&mut joined, wire_proposal("p1", 2, "theirs", WireState::Waiting)), Applied::Ignored, "nothing changed");
        assert_eq!(told(&mut joined, wire_proposal("p1", 2, "theirs", WireState::Approved)), Applied::Changed);
        let view = joined.view(T0);
        let shown: Vec<_> = view.proposals.iter().map(|p| (p.author, p.mine, p.state)).collect();
        assert_eq!(shown, [(1, true, ProposalState::Waiting), (2, false, ProposalState::Approved)]);
    }

    #[test]
    fn a_proposal_the_host_says_was_not_sent_shows_not_sent_cleaned_and_a_blank_one_shows_none() {
        let mut joined = welcomed();
        let sent = |why: &str| Proposal { not_sent: Some(why.into()), ..wire_proposal("p1", 1, "x", WireState::Approved) };
        told(&mut joined, sent("The agent\u{7} did not get it "));
        assert_eq!(joined.view(T0).proposals[0].not_sent.as_deref(), Some("The agent did not get it"));
        told(&mut joined, sent("  "));
        assert_eq!(joined.view(T0).proposals[0].not_sent, None);
        let long = proposal_of(sent(&"x".repeat(1000))).unwrap();
        assert_eq!(long.not_sent.map(|why| why.chars().count()), Some(MAX_REASON_CHARS));
    }

    #[test]
    fn a_proposal_before_the_welcome_or_one_that_is_not_well_formed_is_ignored() {
        let mut joined = joined();
        let early = proposal_of(wire_proposal("p1", 1, "x", WireState::Waiting)).unwrap();
        assert_eq!(joined.apply(Event::Proposal(Box::new(early)), 1), Applied::Ignored);
        assert!(proposal_of(wire_proposal("", 1, "x", WireState::Waiting)).is_none());
        assert!(proposal_of(wire_proposal(&"i".repeat(65), 1, "x", WireState::Waiting)).is_none());
        assert!(proposal_of(wire_proposal("p", 0, "x", WireState::Waiting)).is_none());
        assert!(proposal_of(wire_proposal("p", 5, "x", WireState::Waiting)).is_some(), "a share counts guests up past four now");
        assert!(proposal_of(wire_proposal("p", 1, "x", WireState::Other)).is_none(), "a state this build does not know");
    }

    #[test]
    fn what_a_host_sends_of_a_proposal_is_cut_and_cleaned_to_the_limits() {
        let long = format!("{}é", "a".repeat(MAX_PROPOSAL_BYTES - 1));
        let kept = proposal_of(Proposal { author_name: "Dana\nWords: x".into(), text: long, ..wire_proposal("p", 1, "", WireState::Waiting) }).unwrap();
        assert!(kept.text.len() <= MAX_PROPOSAL_BYTES && kept.text.is_char_boundary(kept.text.len()), "the text ends on a character");
        assert_eq!(kept.author_name, "a guest", "a name that could restyle the screen is replaced");
    }

    #[test]
    fn the_newest_sixty_four_proposals_stay_and_decided_ones_go_first() {
        let mut joined = welcomed();
        for n in 0..MAX_PROPOSALS {
            let state = if n % 2 == 0 { WireState::Waiting } else { WireState::Rejected };
            told(&mut joined, wire_proposal(&format!("p{n}"), 2, "x", state));
        }
        told(&mut joined, wire_proposal("new", 2, "x", WireState::Waiting));
        let ids: Vec<String> = joined.view(T0).proposals.iter().map(|p| p.id.clone()).collect();
        assert_eq!(ids.len(), MAX_PROPOSALS);
        assert!(!ids.contains(&"p1".to_owned()) && ids.contains(&"p0".to_owned()), "the oldest decided one went, the older waiting one stayed");
        assert_eq!(ids.last().map(String::as_str), Some("new"));
        for n in 0..MAX_PROPOSALS {
            told(&mut joined, wire_proposal(&format!("w{n}"), 2, "x", WireState::Waiting));
        }
        assert_eq!(joined.view(T0).proposals.len(), MAX_PROPOSALS, "even when every one waits, the oldest go");
    }

    #[test]
    fn a_proposal_that_never_left_is_dropped_and_what_waits_when_the_share_ends_is_dropped() {
        let mut joined = welcomed();
        assert!(joined.keep_proposal(JoinedProposal {
            id: "mine".into(),
            author: 1,
            author_name: "Alex".into(),
            text: "hi".into(),
            at: 1,
            state: ProposalState::Waiting,
            mine: true,
            item: None,
            not_sent: None
        }));
        assert_eq!(joined.waiting_of_mine(), 1);
        assert_eq!(joined.apply(Event::Undelivered("mine".into()), 5), Applied::Changed);
        assert_eq!(joined.waiting_of_mine(), 0);
        assert_eq!(joined.apply(Event::Undelivered("mine".into()), 5), Applied::Ignored, "only a waiting one drops");
        told(&mut joined, wire_proposal("p2", 2, "x", WireState::Waiting));
        told(&mut joined, wire_proposal("p3", 2, "x", WireState::Approved));
        joined.apply(Event::Ended(JoinedEndReason::Stopped), 9);
        let states: Vec<_> = joined.view(T0).proposals.iter().map(|p| (p.id.clone(), p.state)).collect();
        assert_eq!(states, [("mine".to_owned(), ProposalState::Dropped), ("p2".to_owned(), ProposalState::Dropped), ("p3".to_owned(), ProposalState::Approved)]);
    }

    #[test]
    fn a_host_cannot_grow_the_list_with_proposals_it_says_are_the_guests_own() {
        let mut joined = welcomed();
        assert!(joined.keep_proposal(own_waiting("mine")));
        for n in 0..MAX_PROPOSALS * 4 {
            told(&mut joined, wire_proposal(&format!("w{n}"), 1, "x", WireState::Waiting));
        }
        let ids: Vec<String> = joined.view(T0).proposals.iter().map(|p| p.id.clone()).collect();
        assert_eq!(ids, ["mine"], "a waiting proposal this guest never sent is not its own");
    }

    #[test]
    fn a_host_cannot_make_more_of_the_guests_decided_proposals_wait_again_than_a_guest_may_have() {
        let mut joined = welcomed();
        for n in 0..MAX_PROPOSALS * 4 {
            told(&mut joined, wire_proposal(&format!("w{n}"), 1, "x", WireState::Rejected));
            told(&mut joined, wire_proposal(&format!("w{n}"), 1, "x", WireState::Waiting));
        }
        assert_eq!(joined.waiting_of_mine(), MAX_WAITING_PER_GUEST);
        assert!(joined.view(T0).proposals.len() <= MAX_PROPOSALS);
        assert_eq!(told(&mut joined, wire_proposal("w0", 1, "x", WireState::Approved)), Applied::Changed, "an answer still reaches a waiting one");
    }

    #[test]
    fn the_hosts_copy_of_each_of_three_waiting_proposals_replaces_the_guests() {
        let mut joined = welcomed();
        for n in 0..MAX_WAITING_PER_GUEST {
            assert!(joined.keep_proposal(own_waiting(&format!("p{n}"))));
        }
        for n in 0..MAX_WAITING_PER_GUEST {
            assert_eq!(told(&mut joined, wire_proposal(&format!("p{n}"), 1, "as the host has it", WireState::Waiting)), Applied::Changed, "p{n}");
        }
        assert!(joined.view(T0).proposals.iter().all(|p| p.text == "as the host has it"));
    }

    #[test]
    fn a_full_list_never_evicts_the_guests_own_waiting_proposals() {
        let mut joined = welcomed();
        for n in 0..3 {
            assert!(joined.keep_proposal(JoinedProposal {
                id: format!("mine{n}"),
                author: 1,
                author_name: "Alex".into(),
                text: "hi".into(),
                at: 1,
                state: ProposalState::Waiting,
                mine: true,
                item: None,
                not_sent: None
            }));
        }
        for n in 0..MAX_PROPOSALS * 2 {
            told(&mut joined, wire_proposal(&format!("w{n}"), 2, "x", WireState::Waiting));
        }
        let ids: Vec<String> = joined.view(T0).proposals.iter().map(|p| p.id.clone()).collect();
        assert_eq!(ids.len(), MAX_PROPOSALS);
        assert!((0..3).all(|n| ids.contains(&format!("mine{n}"))), "the guest's own waiting ones stay: {ids:?}");
    }

    #[test]
    fn the_row_a_host_names_is_kept_as_the_proposals_item_unless_it_is_empty_or_too_long() {
        let with_row = |row: &str| proposal_of(Proposal { row: Some(row.into()), ..wire_proposal("p", 1, "x", WireState::Approved) }).unwrap().item;
        assert_eq!(with_row("local-1"), Some("local-1".to_owned()));
        assert_eq!(with_row(""), None);
        assert_eq!(with_row(&"r".repeat(MAX_ROW_ID_CHARS + 1)), None);
        assert_eq!(proposal_of(wire_proposal("p", 1, "x", WireState::Approved)).unwrap().item, None);
    }

    #[test]
    fn a_clipped_tool_input_keeps_no_more_than_its_row_weighs() {
        let held = Held::of(tool_row(json!(["x".repeat(2 * MAX_INPUT_JSON)])));
        let Value::String(text) = &held.item.tool.as_ref().expect("the call").input else { panic!("clipped to text") };
        assert!(text.capacity() <= held.weight, "{} bytes kept in a row that weighs {}", text.capacity(), held.weight);
    }

    #[test]
    fn a_waiting_backlog_does_not_keep_the_room_of_the_rows_it_dropped() {
        let rows: Vec<Row> = (0..8 * MAX_ROWS).map(|n| row(&format!("r{n}"), "")).collect();
        let backlog = Backlog::new(rows, false, 1);
        assert!(backlog.rows.capacity() <= 2 * MAX_ROWS, "room for {} rows kept for {}", backlog.rows.capacity(), backlog.rows.len());
    }

    #[test]
    fn a_long_list_of_typing_names_leaves_no_room_kept_for_it() {
        let who = (0..50_000).map(|_| Typist { id: 0, name: "a".into() }).collect();
        let Event::Typing(who) = first_event_after_welcome(HostMsg::Typing { who }) else { panic!("typing names") };
        assert_eq!(who.len(), MAX_TYPING_SHOWN);
        assert!(who.capacity() < 100, "{} names kept in room for {}", who.len(), who.capacity());
    }

    #[test]
    fn a_host_that_repeats_a_capability_makes_a_guest_keep_it_once() {
        let repeated: Vec<Can> = [Can::Typing, Can::Propose, Can::Other].repeat(10_000);
        let once = [Can::Typing, Can::Propose, Can::Other];
        let HostMsg::Welcome { version, host, agent, ends_at, you, share, role, .. } = welcome() else { unreachable!() };
        let Event::Welcomed { can, .. } = first_event(HostMsg::Welcome { version, host, agent, ends_at, you, share, role, can: repeated.clone(), level: None }) else { panic!("a welcome") };
        assert!(can == once && can.capacity() < 100, "{} kept in room for {}", can.len(), can.capacity());

        let Event::Role { can, .. } = first_event_after_welcome(HostMsg::Role { role: ::share::wire::Role::Participant, can: repeated, by: "h".into() }) else { panic!("a role") };
        assert!(can == once && can.capacity() < 100, "{} kept in room for {}", can.len(), can.capacity());
    }
}
