//! The host side of a share, as the network sees it: rows out, a guest's few messages in. Everything here runs on the share
//! runtime and knows nothing of the daemon's state: a task reports what happened through a bounded channel, and the daemon
//! thread that reads it (`Shares::apply`) decides what it means under the state lock. Nothing a guest sends becomes more than a
//! `Report`: a proposal is read, checked and reported, and no frame reaches a conversation or an op. A guest's words can reach the host's
//! agent only through `share.approve`, which the host (or an agent acting for the host) runs.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use ::share::wire::{GuestId, GuestMsg, HostMsg, Row, RowEvent, RowFrom, RowImage, RowKind, RowTool, RowToolStatus, Status};
use ::share::{
    Code, EndpointId, Invite, Link, LinkError, LinkHandle, LinkReader, LinkWriter, Listener, Mailbox, MailboxChannel, MailboxError, Nameplate, PairError, Password, PeerAddr, RefuseWhy, RoomHost,
    ShareEndpoint, ShareRuntime, pairing,
};
use ktrlr_ops::agent::conversation::{ImageRef, Item, ItemKind, ToolCall, ToolStatus};
use ktrlr_ops::agent::share::{JoinedPath, ShareCodeOff};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};

use super::Source;
use super::diff;
use super::documents::{self, Listed, SharedDocuments, list_frames};
use super::images::{ImageCache, LinkImages, NOT_AVAILABLE, prepare};
use super::proposals::words_of;
use super::tasks::{SharedTasks, TaskFrame};
use super::thread_text;
use super::threads::{self, SharedThreads};

/// Frames a guest's queue holds. Past it the guest gets a fresh snapshot in place of the backlog.
pub(crate) const GUEST_QUEUE: usize = 256;

/// Reports the daemon thread has not applied yet. A task that finds it full does not wait for room on a runtime thread.
pub(crate) const REPORTS: usize = 1024;

/// How long a link that dialed gets to send its hello.
const HELLO_WAIT: Duration = Duration::from_secs(10);

/// The longest a pairing waits for the guest: the code server forgets the code then.
pub(crate) const PAIR_WAIT: Duration = Duration::from_secs(10 * 60);

/// The most a row's text or a tool's output carries to a guest, in bytes. With the input cap a row always fits one frame.
const MAX_ROW_TEXT: usize = 192 * 1024;
const MAX_ROW_INPUT: usize = 32 * 1024;

/// The rows a snapshot carries before the rest follow as row frames, so that no frame nears the wire's frame limit.
const SNAPSHOT_BUDGET: usize = 512 * 1024;

/// The waits that keep a guest that stops reading from holding a link and a task for ever.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    /// The longest one frame may take to send.
    pub send_wait: Duration,
    /// How long a frame already under way may finish once the share is over, before the link closes with it.
    pub finish_wait: Duration,
    /// How long the host waits for the guest to close after the last frame: closing at once could cut that frame off.
    pub linger: Duration,
    /// Messages a guest may send at once, and how often it gets one more.
    pub burst: u32,
    pub refill: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing { send_wait: Duration::from_secs(10), finish_wait: Duration::from_secs(2), linger: Duration::from_secs(2), burst: 30, refill: Duration::from_millis(500) }
    }
}

/// Held by every task that reaches a guest or the endpoint. The engine waits for all of them to drop before it closes the endpoint.
pub(crate) type Guard = mpsc::Sender<()>;

pub(crate) type Reports = SyncSender<Report>;

/// What a task reports to the daemon thread that applies it.
pub(crate) enum Report {
    /// A guest paired with `code`. A report for a code the share no longer holds is ignored: the host made a new one meanwhile.
    Paired {
        share: String,
        code: Code,
        endpoint: EndpointId,
        name: String,
        words: [String; 2],
    },
    /// The pairing of `code` ended without a guest. `off` says why the code is off; a report for a code the share no longer holds is ignored.
    PairFailed {
        share: String,
        code: Code,
        off: ShareCodeOff,
        why: String,
    },
    /// A guest paired on the invite link `link` (its room). A report for a link the share no longer holds, or that turned off meanwhile, is ignored.
    PairedByLink {
        share: String,
        link: String,
        endpoint: EndpointId,
        name: String,
        words: [String; 2],
    },
    /// A pairing on the invite link `link` ended without a guest. `guest_fault`: it ended on what the guest or whoever knocked did, which counts
    /// toward turning the link off.
    LinkPairFailed {
        share: String,
        link: String,
        why: String,
        guest_fault: bool,
    },
    /// Someone knocked on the room of the invite link `room`: the daemon thread answers on `reply`, under the state lock, whether to let the guest pair.
    Knock {
        share: String,
        room: String,
        reply: oneshot::Sender<Result<(), RefuseWhy>>,
    },
    /// The task of the invite link `room` asks whether it should take its room back from the code server: the link works and was not replaced.
    LinkWanted {
        share: String,
        room: String,
        reply: oneshot::Sender<bool>,
    },
    /// Someone else holds the room of the invite link `room` on the code server (`taken`), or the host holds it again.
    LinkTaken {
        share: String,
        room: String,
        taken: bool,
    },
    /// A guest's request about a thread: one of the messages that `GuestMsg::thread_request` names.
    Thread {
        share: String,
        guest: u8,
        msg: GuestMsg,
    },
    /// A paired guest connected and sent its hello. `share` is the one a guest that was welcomed before says it belongs to.
    Hello {
        endpoint: EndpointId,
        share: Option<String>,
        link: GuestLink,
    },
    /// The guest said it leaves.
    Left {
        share: String,
        guest: u8,
    },
    /// The guest proposes a message. The daemon thread keeps it only if the guest is allowed in and under its limits.
    Propose {
        share: String,
        guest: u8,
        id: String,
        text: String,
    },
    /// The guest is typing, or stopped. The daemon thread ignores it unless the guest is allowed in and its role lists typing.
    Typing {
        share: String,
        guest: u8,
        on: bool,
    },
    /// The guest asks the host's agent to stop. The daemon thread hands it to the role worker only for an allowed Editor; any other guest is ignored and keeps its link.
    Stop {
        share: String,
        guest: u8,
    },
    /// The guest answers the agent. The daemon thread hands it to the role worker only for a guest that may answer now; any other gets
    /// `Answered` with ok false and keeps its link.
    Answer(Box<super::answers::AnswerWork>),
    /// The guest writes a line of chat. The daemon thread keeps it only if the guest is allowed in, its role lists chat and it is under its rate.
    Chat {
        share: String,
        guest: u8,
        id: String,
        text: String,
    },
    /// The guest opens a document by the id the host gave it, or closes it. The daemon thread looks whether the guest is let in and the id is one of this share.
    OpenDocument {
        share: String,
        guest: u8,
        id: String,
    },
    CloseDocument {
        share: String,
        guest: u8,
        id: String,
    },
    /// The guest opens files of the diff by the ids the host gave it, or closes them, by the same rule.
    OpenDiffFiles {
        share: String,
        guest: u8,
        ids: Vec<String>,
    },
    CloseDiffFiles {
        share: String,
        guest: u8,
        ids: Vec<String>,
    },
    /// The guest takes a proposal of its own back.
    Withdraw {
        share: String,
        guest: u8,
        id: String,
    },
    /// A guest's link ended. `broke`: it sent what the protocol does not allow, or too much of it.
    LinkEnded {
        share: String,
        guest: u8,
        broke: bool,
    },
    /// The guest's writer dropped its backlog: it needs a fresh snapshot.
    Resync {
        share: String,
        guest: u8,
    },
    /// The writer's last frame was an end: whether it went out. It did not when the link broke first.
    EndSent {
        share: String,
        guest: u8,
        heard: bool,
    },
    /// A joined share's task reports: the guest side, applied by `guest::apply`.
    Guest {
        joined: String,
        event: super::guest::Event,
        flight: super::guest::Flight,
    },
    /// Something ended: look whether the engine is still needed.
    Check,
}

/// Hands a report to the daemon thread. A full channel does not block the task: a blocking-pool thread waits for room instead, since
/// a pairing's end cannot be dropped. A hello can: any allowed guest makes them, so a full channel closes its link and the guest
/// dials again, instead of the host growing a blocked thread per hello.
pub(crate) fn report(reports: &Reports, report: Report) {
    match reports.try_send(report) {
        Ok(()) => {}
        Err(TrySendError::Full(Report::Hello { link, .. })) => link.close("the host is busy"),
        Err(TrySendError::Full(report)) => {
            let reports = reports.clone();
            tokio::task::spawn_blocking(move || {
                let _ = reports.send(report);
            });
        }
        Err(TrySendError::Disconnected(report)) => {
            if let Report::Hello { link, .. } = report {
                link.close("the host is gone");
            }
        }
    }
}

/// `report` for a task whose reports must reach the daemon thread in the order it made them (a guest's proposal, its withdrawal and its
/// leave): while the channel is full the task waits for the blocking send, so nothing it reports next can pass it.
pub(crate) async fn report_in_order(reports: &Reports, report: Report) {
    match reports.try_send(report) {
        Ok(()) => {}
        Err(TrySendError::Full(report)) => {
            let reports = reports.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = reports.send(report);
            })
            .await;
        }
        Err(TrySendError::Disconnected(report)) => {
            if let Report::Hello { link, .. } = report {
                link.close("the host is gone");
            }
        }
    }
}

/// The endpoint ids this host lets in, counted: one guest can be paired with two shares, and the end of one must not lock it out of
/// the other.
pub(crate) struct Allowlist {
    endpoint: Weak<ShareEndpoint>,
    counts: Mutex<HashMap<EndpointId, usize>>,
}

impl Allowlist {
    pub(crate) fn new(endpoint: &Arc<ShareEndpoint>) -> Allowlist {
        Allowlist { endpoint: Arc::downgrade(endpoint), counts: Mutex::new(HashMap::new()) }
    }

    pub(crate) fn allow(&self, id: EndpointId) {
        *crate::lock(&self.counts).entry(id).or_default() += 1;
        if let Some(endpoint) = self.endpoint.upgrade() {
            endpoint.allow(id);
        }
    }

    #[cfg(test)]
    pub(crate) fn count(&self, id: EndpointId) -> usize {
        crate::lock(&self.counts).get(&id).copied().unwrap_or(0)
    }

    /// Gives one allowance back. The id is refused from the last one on.
    pub(crate) fn forget(&self, id: EndpointId) {
        let mut counts = crate::lock(&self.counts);
        let Some(count) = counts.get_mut(&id) else { return };
        *count -= 1;
        if *count == 0 {
            counts.remove(&id);
            if let Some(endpoint) = self.endpoint.upgrade() {
                endpoint.forget(id);
            }
        }
    }
}

/// The three halves of a guest's connection after its hello.
pub(crate) struct GuestLink {
    pub handle: LinkHandle,
    pub writer: LinkWriter,
    pub reader: LinkReader,
}

impl GuestLink {
    pub(crate) fn close(&self, why: &str) {
        self.handle.close(why);
    }
}

/// What goes to one guest.
// A frame is built, queued once and sent: boxing it would only add an allocation per row.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Out {
    Msg(HostMsg),
    /// The whole transcript. The writer cuts it into frames that fit, so a long one needs no more room in the queue.
    Snapshot {
        rows: Vec<Row>,
        status: Status,
    },
    /// The list of documents, cut into frames by the writer too.
    Documents(Listed),
    /// The list of the diff's files, by the same rule.
    DiffList(diff::Listed),
    /// Frames about the tasks, which the writer reads when each one's turn comes.
    Tasks(Arc<SharedTasks>, Vec<TaskFrame>),
    /// The threads on a document from the given one on, which the writer reads when their turn comes.
    Threads {
        threads: Arc<SharedThreads>,
        document: String,
        sees_from: u64,
        /// `document` is the id of a file of the diff.
        diff: bool,
    },
}

/// A frame whose turn comes next.
#[allow(clippy::large_enum_variant)]
enum Due {
    Msg(HostMsg),
    Tasks(Arc<SharedTasks>, TaskFrame),
}

impl Due {
    /// The frame to send now, or none for a task that is no longer shared.
    fn read(self) -> Option<HostMsg> {
        match self {
            Due::Msg(msg) => Some(msg),
            Due::Tasks(tasks, frame) => tasks.read(&frame),
        }
    }
}

/// What the daemon says to one guest, queued without waiting: a full queue marks the guest behind and the frame is dropped.
pub(crate) struct Outbox {
    frames: mpsc::Sender<Out>,
    behind: Arc<AtomicBool>,
    /// Images the writer reads and sends once the frames queued before them went out. Not bounded by `GUEST_QUEUE`: a conversation
    /// with more images than the queue holds would otherwise look like a guest that fell behind, and be resynced for ever.
    images: mpsc::UnboundedSender<(String, Option<Source>)>,
    /// The image ids this link was told of, so a row that updates does not queue its image again.
    queued: Arc<Mutex<HashSet<String>>>,
    /// Documents to read and send, by id, each at most once at a time. Only ids wait here: a document is read when its turn comes, so a guest
    /// that asks and does not read costs no more than its ids.
    documents: mpsc::UnboundedSender<String>,
    documents_waiting: Arc<Mutex<HashSet<String>>>,
    /// Files of the diff to read and send, by id, by the rule of `documents`.
    diff_files: mpsc::UnboundedSender<String>,
    diff_waiting: Arc<Mutex<HashSet<String>>>,
    /// The documents whose threads are queued, so a guest that opens one again and again has one list wait.
    threads_waiting: Arc<Mutex<HashSet<String>>>,
    last: Option<oneshot::Sender<Option<HostMsg>>>,
    /// The connection, to read the path it takes when a view of the share is made. None for a queue no link sits behind.
    link: Option<LinkHandle>,
}

/// The receiving ends of an `Outbox`, which the writer task owns.
pub(crate) struct Queue {
    pub(crate) frames: mpsc::Receiver<Out>,
    pub(crate) last: oneshot::Receiver<Option<HostMsg>>,
    pub(crate) behind: Arc<AtomicBool>,
    pub(crate) images: mpsc::UnboundedReceiver<(String, Option<Source>)>,
    queued: Arc<Mutex<HashSet<String>>>,
    pub(crate) documents: mpsc::UnboundedReceiver<String>,
    documents_waiting: Arc<Mutex<HashSet<String>>>,
    pub(crate) diff_files: mpsc::UnboundedReceiver<String>,
    diff_waiting: Arc<Mutex<HashSet<String>>>,
    threads_waiting: Arc<Mutex<HashSet<String>>>,
}

impl Queue {
    /// Drops what a guest that fell behind will get again from the resync: the frames, the image ids waiting, and the record of which
    /// images were queued. Without the last, an image whose row was dropped would count as queued and the resync would not send it.
    pub(crate) fn drop_stale(&mut self) {
        while self.frames.try_recv().is_ok() {}
        while self.images.try_recv().is_ok() {}
        crate::lock(&self.queued).clear();
        crate::lock(&self.threads_waiting).clear();
    }
}

impl Outbox {
    pub(crate) fn new(capacity: usize) -> (Outbox, Queue) {
        let (frames, rx) = mpsc::channel(capacity);
        let (last, final_frame) = oneshot::channel();
        let behind = Arc::new(AtomicBool::new(false));
        let (images, images_rx) = mpsc::unbounded_channel();
        let queued = Arc::<Mutex<HashSet<String>>>::default();
        let (documents, asked) = mpsc::unbounded_channel();
        let documents_waiting = Arc::<Mutex<HashSet<String>>>::default();
        let (diff_files, diff_asked) = mpsc::unbounded_channel();
        let diff_waiting = Arc::<Mutex<HashSet<String>>>::default();
        let threads_waiting = Arc::<Mutex<HashSet<String>>>::default();
        let outbox = Outbox {
            frames,
            behind: behind.clone(),
            images,
            queued: queued.clone(),
            documents,
            documents_waiting: documents_waiting.clone(),
            diff_files,
            diff_waiting: diff_waiting.clone(),
            threads_waiting: threads_waiting.clone(),
            last: Some(last),
            link: None,
        };
        (outbox, Queue { frames: rx, last: final_frame, behind, images: images_rx, queued, documents: asked, documents_waiting, diff_files: diff_asked, diff_waiting, threads_waiting })
    }

    fn queue(&self, out: Out) {
        if self.frames.try_send(out).is_err() {
            self.behind.store(true, Ordering::SeqCst);
        }
    }

    pub(crate) fn push(&self, msg: HostMsg) {
        self.queue(Out::Msg(msg));
    }

    pub(crate) fn push_snapshot(&self, rows: Vec<Row>, status: Status) {
        self.queue(Out::Snapshot { rows, status });
    }

    pub(crate) fn push_list(&self, listed: Listed) {
        self.queue(Out::Documents(listed));
    }

    /// Has the writer read and send document `id`. One that waits already is read later than this call, so it is not queued twice.
    pub(crate) fn push_document(&self, id: &str) {
        if crate::lock(&self.documents_waiting).insert(id.to_owned()) {
            let _ = self.documents.send(id.to_owned());
        }
    }

    pub(crate) fn push_diff_list(&self, listed: diff::Listed) {
        self.queue(Out::DiffList(listed));
    }

    /// Has the writer read and send files `ids` of the diff, by the rule of `push_document`.
    pub(crate) fn push_diff_files(&self, ids: &[String]) {
        let mut waiting = crate::lock(&self.diff_waiting);
        for id in ids {
            if waiting.insert(id.clone()) {
                let _ = self.diff_files.send(id.clone());
            }
        }
    }

    pub(crate) fn push_tasks(&self, tasks: Arc<SharedTasks>, frames: Vec<TaskFrame>) {
        self.queue(Out::Tasks(tasks, frames));
    }

    /// Has the writer send the threads of `document` from thread `sees_from` on.
    pub(crate) fn push_threads(&self, threads: Arc<SharedThreads>, document: &str, sees_from: u64) {
        if crate::lock(&self.threads_waiting).insert(document.to_owned()) {
            self.queue(Out::Threads { threads, document: document.to_owned(), sees_from, diff: false });
        }
    }

    /// Has the writer send the threads of file `id` of the diff, by the rule of `push_threads`.
    pub(crate) fn push_diff_threads(&self, threads: Arc<SharedThreads>, id: &str, sees_from: u64) {
        if crate::lock(&self.threads_waiting).insert(id.to_owned()) {
            self.queue(Out::Threads { threads, document: id.to_owned(), sees_from, diff: true });
        }
    }

    /// Has the writer send image `id` after the frames queued so far, once per link. `source` is where its bytes are; none says the host
    /// no longer holds them. Only the id and the source are queued, so this is cheap under the daemon's lock.
    pub(crate) fn push_image(&self, id: &str, source: Option<Source>) {
        if crate::lock(&self.queued).insert(id.to_owned()) {
            let _ = self.images.send((id.to_owned(), source));
        }
    }

    /// The path the guest's link takes now. Read on demand, so no task polls it.
    pub(crate) fn path(&self) -> Option<JoinedPath> {
        let path = self.link.as_ref()?.path()?;
        Some(JoinedPath { direct: path.direct, rtt_ms: u64::try_from(path.rtt.as_millis()).unwrap_or(u64::MAX) })
    }

    /// Closes the connection with no goodbye, as a lost network does. The share keeps the guest, which can dial in again.
    #[cfg(any(test, feature = "test-utils"))]
    pub(crate) fn drop_link(&self, why: &str) {
        if let Some(link) = &self.link {
            link.close(why);
        }
    }

    /// Sends `last` ahead of whatever is queued, then closes the connection. Nothing more goes out after it. Answers whether the writer
    /// took `last`: false once it ended on its own (the link broke), when nothing will send it.
    pub(crate) fn finish(&mut self, last: Option<HostMsg>) -> bool {
        self.last.take().is_some_and(|sender| sender.send(last).is_ok())
    }
}

/// Starts the writer and reader tasks of a connected guest and returns the way to talk to the writer.
#[allow(clippy::too_many_arguments)]
pub(crate) fn serve(
    runtime: &ShareRuntime,
    share: &str,
    guest: u8,
    link: GuestLink,
    reports: Reports,
    guard: Guard,
    timing: Timing,
    images: Arc<ImageCache>,
    documents: Option<Arc<SharedDocuments>>,
    diff: Option<Arc<diff::SharedDiff>>,
) -> Outbox {
    let (mut outbox, queue) = Outbox::new(GUEST_QUEUE);
    outbox.link = Some(link.handle.clone());
    let GuestLink { handle, writer, reader } = link;
    runtime.spawn(write_loop(writer, handle.clone(), queue, reports.clone(), share.to_owned(), guest, timing, images, documents, diff, guard.clone()));
    runtime.spawn(read_loop(reader, handle, reports, share.to_owned(), guest, timing, guard));
    outbox
}

/// Sends `last` on a link that no writer task serves, then closes it with `why`: the goodbye of a hello that is refused for good.
/// It waits as long as a writer does after its last frame, so the guest can read the frame before the close.
pub(crate) fn refuse_with(runtime: &ShareRuntime, link: GuestLink, why: &'static str, last: HostMsg, timing: Timing, guard: Guard) {
    runtime.spawn(async move {
        let _guard = guard;
        let GuestLink { handle, mut writer, reader: _reader } = link;
        if send_frame(&mut writer, &last, timing.finish_wait).await.is_ok() {
            let _ = timeout(timing.linger, handle.closed()).await;
        }
        handle.close(why);
    });
}

/// A snapshot as frames that each fit: the first rows that stay under `SNAPSHOT_BUDGET` in a snapshot, the rest as row frames in order.
fn snapshot_frames(rows: Vec<Row>, status: Status) -> Vec<HostMsg> {
    let mut first = Vec::new();
    let mut later = Vec::new();
    let mut size = 0;
    for row in rows {
        let bytes = serde_json::to_vec(&row).map_or(0, |v| v.len());
        if later.is_empty() && (first.is_empty() || size + bytes <= SNAPSHOT_BUDGET) {
            size += bytes;
            first.push(row);
        } else if serde_json::to_vec(&HostMsg::Row { row: row.clone() }).is_ok_and(|frame| frame.len() <= ::share::MAX_FRAME as usize) {
            later.push(row);
        } else {
            // The writer would skip this frame, and the guest would wait for a row that never comes.
            tracing::warn!(row = %row.id, "a row too large for a frame was left out of a snapshot");
        }
    }
    let mut frames = vec![HostMsg::Snapshot { rows: first, status, more: later.len() }];
    frames.extend(later.into_iter().map(|row| HostMsg::Row { row }));
    frames
}

fn frames_of(out: Out, documents: Option<&SharedDocuments>, diff: Option<&diff::SharedDiff>, threads_waiting: &Mutex<HashSet<String>>) -> Vec<Due> {
    match out {
        Out::Threads { threads, document, sees_from, diff: on_diff } => {
            // Taken off first: a change after this read queues the list again or goes as a frame of its own.
            crate::lock(threads_waiting).remove(&document);
            let board = if on_diff {
                diff.and_then(|diff| diff.path_of(&document)).map(threads::Board::Diff)
            } else {
                documents.and_then(|documents| documents.path_of(&document)).map(threads::Board::Document)
            };
            board.map_or_else(Vec::new, |board| threads::frames(&threads, &document, &board, sees_from).into_iter().map(Due::Msg).collect())
        }
        Out::Msg(msg) => vec![Due::Msg(msg)],
        Out::Snapshot { rows, status } => snapshot_frames(rows, status).into_iter().map(Due::Msg).collect(),
        Out::Documents(listed) => list_frames(&listed).into_iter().map(Due::Msg).collect(),
        Out::DiffList(listed) => diff::list_frames(&listed).into_iter().map(Due::Msg).collect(),
        Out::Tasks(tasks, frames) => frames.into_iter().map(|frame| Due::Tasks(tasks.clone(), frame)).collect(),
    }
}

/// Whether a frame about threads may still go: its document is shared, or its file of the diff is listed and not held. Any other frame may.
fn thread_frame_may_go(msg: &HostMsg, documents: Option<&SharedDocuments>, diff: Option<&diff::SharedDiff>) -> bool {
    match msg {
        HostMsg::Threads { document, .. } | HostMsg::ThreadChanged { document, .. } | HostMsg::ThreadGone { document, .. } => {
            diff.is_some_and(|diff| diff.on() && diff.knows(document)) || documents.is_some_and(|documents| documents.may_send_threads(msg))
        }
        _ => true,
    }
}

/// Sends one frame within `wait`. A frame too large for the wire is skipped, since it would only fail again; any other
/// failure, or a guest that stops taking frames, ends the link.
async fn send_frame(writer: &mut LinkWriter, msg: &HostMsg, wait: Duration) -> Result<(), ()> {
    match timeout(wait, writer.send(msg)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(LinkError::FrameTooLarge(size))) => {
            tracing::warn!(size, "a frame for a guest was too large and was skipped");
            Ok(())
        }
        _ => Err(()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn write_loop(
    mut writer: LinkWriter,
    handle: LinkHandle,
    mut queue: Queue,
    reports: Reports,
    share: String,
    guest: u8,
    timing: Timing,
    cache: Arc<ImageCache>,
    documents: Option<Arc<SharedDocuments>>,
    diff: Option<Arc<diff::SharedDiff>>,
    _guard: Guard,
) {
    let mut finished: Option<Option<HostMsg>> = None;
    let mut link_images = LinkImages::default();
    // Images are read and scaled one at a time, in order, on a task of their own: a slow one never holds up a row or the last frame,
    // and a snapshot with many images does not decode them all at once.
    let (to_prepare, mut waiting) = mpsc::unbounded_channel::<(String, Option<Source>)>();
    let (prepared_tx, mut prepared) = mpsc::unbounded_channel();
    tokio::spawn({
        let cache = cache.clone();
        async move {
            while let Some((id, source)) = waiting.recv().await {
                let outcome = prepare(cache.clone(), id.clone(), source).await;
                if prepared_tx.send((id, outcome)).is_err() {
                    break;
                }
            }
        }
    });
    let (read_tx, mut read) = mpsc::channel(1);
    if let Some(documents) = documents.clone() {
        let asked = std::mem::replace(&mut queue.documents, mpsc::unbounded_channel().1);
        tokio::spawn(documents::feed(documents, asked, queue.documents_waiting.clone(), read_tx));
    }
    let (diff_tx, mut diff_read) = mpsc::channel(1);
    if let Some(diff) = diff.clone() {
        let asked = std::mem::replace(&mut queue.diff_files, mpsc::unbounded_channel().1);
        tokio::spawn(diff::feed(diff, asked, queue.diff_waiting.clone(), diff_tx));
    }
    let mut document_under_way: Option<oneshot::Sender<()>> = None;
    let mut diff_under_way: Option<oneshot::Sender<()>> = None;
    // The list its frames were cut from last.
    let mut listing: Option<Listed> = None;
    let mut diff_listing: Option<diff::Listed> = None;
    'frames: loop {
        // What the last round sent is out, so the next document may be read.
        drop(document_under_way.take());
        drop(diff_under_way.take());
        // Frames first: an image never goes ahead of a row or a snapshot queued before it, and a snapshot's images wait for all its frames.
        let due = tokio::select! {
            biased;
            last = &mut queue.last => {
                finished = Some(last.ok().flatten());
                break 'frames;
            }
            out = queue.frames.recv() => match out {
                Some(out) => {
                    if let Out::Documents(listed) = &out {
                        listing = Some(listed.clone());
                    }
                    if let Out::DiffList(listed) = &out {
                        diff_listing = Some(listed.clone());
                    }
                    frames_of(out, documents.as_deref(), diff.as_deref(), &queue.threads_waiting)
                }
                None => break 'frames,
            },
            Some(documents::Read { msg, sent }) = read.recv() => {
                document_under_way = Some(sent);
                // The documents can go off between the read and this moment.
                if documents.as_ref().is_some_and(|documents| documents.may_send(&msg)) { vec![Due::Msg(msg)] } else { Vec::new() }
            }
            Some(diff::ReadFiles { msgs, sent }) = diff_read.recv() => {
                diff_under_way = Some(sent);
                msgs.into_iter().map(Due::Msg).collect()
            }
            Some((id, outcome)) = prepared.recv() => vec![Due::Msg(link_images.finish(&cache, id, outcome))],
            image = queue.images.recv() => match image {
                Some((id, source)) => {
                    if link_images.claim(&id) {
                        let _ = to_prepare.send((id, source));
                    }
                    Vec::new()
                }
                None => break 'frames,
            },
        };
        for msg in due.into_iter().filter_map(Due::read) {
            let may_list = || documents.as_ref().zip(listing.as_ref()).is_some_and(|(documents, listing)| documents.may_list(listing));
            if matches!(msg, HostMsg::Documents { .. }) && !may_list() {
                break;
            }
            // The diff can go off, and a file be held, between the read or the queue and this moment.
            let may_list_diff = || diff.as_ref().zip(diff_listing.as_ref()).is_some_and(|(diff, listing)| diff.may_list(listing));
            if matches!(msg, HostMsg::DiffFiles { .. }) && !may_list_diff() {
                break;
            }
            if matches!(msg, HostMsg::DiffFile { .. }) && !diff.as_ref().is_some_and(|diff| diff.may_send(&msg)) {
                continue;
            }
            if !thread_frame_may_go(&msg, documents.as_deref(), diff.as_deref()) {
                continue;
            }
            let send = timeout(timing.send_wait, writer.send(&msg));
            tokio::pin!(send);
            let sent = tokio::select! {
                sent = &mut send => sent,
                last = &mut queue.last => {
                    // The share is over while a frame is under way: it gets a moment to finish, since the last frame cannot follow a cut one.
                    finished = Some(last.ok().flatten());
                    match timeout(timing.finish_wait, &mut send).await {
                        Ok(sent) => sent,
                        Err(_) => break 'frames,
                    }
                }
            };
            match sent {
                Ok(Ok(())) => {}
                Ok(Err(LinkError::FrameTooLarge(size))) => tracing::warn!(size, "a frame for a guest was too large and was skipped"),
                _ => break 'frames,
            }
            if finished.is_some() {
                break 'frames;
            }
        }
        if queue.behind.swap(false, Ordering::SeqCst) {
            queue.drop_stale();
            // The resync snapshot replaces the guest's rows, and the images they name must come again.
            link_images = LinkImages::default();
            if reports.try_send(Report::Resync { share: share.clone(), guest }).is_err() {
                queue.behind.store(true, Ordering::SeqCst);
            }
        }
    }
    // Closed before the look, so a last frame that comes after it is refused at `Outbox::finish` and the daemon knows it was never sent.
    queue.last.close();
    let finished = finished.or_else(|| queue.last.try_recv().ok());
    if let Some(Some(msg)) = finished {
        let heard = send_frame(&mut writer, &msg, timing.finish_wait).await.is_ok();
        if matches!(msg, HostMsg::Ended { .. }) {
            report(&reports, Report::EndSent { share, guest, heard });
        }
        if heard {
            let _ = timeout(timing.linger, handle.closed()).await;
        }
    }
    handle.close("done");
}

/// How many messages a guest may send: a burst, then one more each `refill`.
pub(super) struct Budget {
    tokens: f64,
    burst: f64,
    refill: Duration,
    at: Instant,
}

impl Budget {
    fn new(timing: Timing) -> Budget {
        Budget::with(timing.burst, timing.refill)
    }

    fn with(burst: u32, refill: Duration) -> Budget {
        Budget { tokens: f64::from(burst), burst: f64::from(burst), refill, at: Instant::now() }
    }

    pub(super) fn take(&mut self) -> bool {
        let now = Instant::now();
        self.tokens = (self.tokens + now.duration_since(self.at).as_secs_f64() / self.refill.as_secs_f64().max(f64::MIN_POSITIVE)).min(self.burst);
        self.at = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// How much a link may carry, in bytes or frames: a burst, then `per_sec` more each second. `charge` never refuses; it says how long
/// to wait, so a fast sender is slowed by backpressure and loses nothing.
pub(super) struct RateBucket {
    tokens: f64,
    burst: f64,
    per_sec: f64,
    at: Instant,
}

impl RateBucket {
    pub(super) fn new(per_sec: u64, burst: u64) -> RateBucket {
        RateBucket { tokens: burst as f64, burst: burst as f64, per_sec: (per_sec as f64).max(1.0), at: Instant::now() }
    }

    pub(super) fn charge(&mut self, now: Instant, bytes: u64) -> Duration {
        self.tokens = (self.tokens + now.saturating_duration_since(self.at).as_secs_f64() * self.per_sec).min(self.burst) - bytes as f64;
        self.at = now;
        if self.tokens >= 0.0 { Duration::ZERO } else { Duration::from_secs_f64(-self.tokens / self.per_sec) }
    }
}

/// Reads what a guest sends. A proposal or a withdrawal is validated and reported, and nothing more is done with it here; a guest that leaves is
/// reported once; one that sends what the protocol does not allow, or more than its budget, loses its link. Nothing else reaches the
/// daemon thread, so a guest cannot make it work by flooding.
async fn read_loop(mut reader: LinkReader, handle: LinkHandle, reports: Reports, share: String, guest: u8, timing: Timing, _guard: Guard) {
    let mut budget = Budget::new(timing);
    // Documents have a budget of their own, so a guest that reads many cannot use up what chat and typing need.
    let mut document_budget = Budget::new(timing);
    let mut thread_budget = Budget::new(timing);
    let mut diff_budget = Budget::new(timing);
    loop {
        let broke = match reader.recv::<GuestMsg>().await {
            Ok(msg) => {
                let budget = match &msg {
                    GuestMsg::OpenDocument { .. } | GuestMsg::CloseDocument { .. } => &mut document_budget,
                    GuestMsg::OpenDiffFiles { .. } | GuestMsg::CloseDiffFiles { .. } => &mut diff_budget,
                    msg if msg.thread_request().is_some() => &mut thread_budget,
                    _ => &mut budget,
                };
                if !budget.take() || msg.validate().is_err() {
                    true
                } else {
                    match msg {
                        GuestMsg::Hello { .. } => true,
                        GuestMsg::OpenDiffFiles { ids } => {
                            report_in_order(&reports, Report::OpenDiffFiles { share: share.clone(), guest, ids }).await;
                            continue;
                        }
                        GuestMsg::CloseDiffFiles { ids } => {
                            report_in_order(&reports, Report::CloseDiffFiles { share: share.clone(), guest, ids }).await;
                            continue;
                        }
                        GuestMsg::Propose { id, text } => {
                            report_in_order(&reports, Report::Propose { share: share.clone(), guest, id, text }).await;
                            continue;
                        }
                        GuestMsg::Withdraw { id } => {
                            report_in_order(&reports, Report::Withdraw { share: share.clone(), guest, id }).await;
                            continue;
                        }
                        GuestMsg::Typing { on } => {
                            report_in_order(&reports, Report::Typing { share: share.clone(), guest, on }).await;
                            continue;
                        }
                        GuestMsg::Chat { id, text } => {
                            report_in_order(&reports, Report::Chat { share: share.clone(), guest, id, text }).await;
                            continue;
                        }
                        GuestMsg::OpenDocument { id } => {
                            report_in_order(&reports, Report::OpenDocument { share: share.clone(), guest, id }).await;
                            continue;
                        }
                        GuestMsg::CloseDocument { id } => {
                            report_in_order(&reports, Report::CloseDocument { share: share.clone(), guest, id }).await;
                            continue;
                        }
                        msg @ (GuestMsg::StartThread { .. }
                        | GuestMsg::Reply { .. }
                        | GuestMsg::EditComment { .. }
                        | GuestMsg::DeleteComment { .. }
                        | GuestMsg::ResolveThread { .. }
                        | GuestMsg::SendThreads { .. }
                        | GuestMsg::StartDiffThread { .. }
                        | GuestMsg::SendDiffThreads { .. }) => {
                            report_in_order(&reports, Report::Thread { share: share.clone(), guest, msg }).await;
                            continue;
                        }
                        GuestMsg::Stop => {
                            report_in_order(&reports, Report::Stop { share: share.clone(), guest }).await;
                            continue;
                        }
                        msg @ GuestMsg::Answer { .. } => {
                            if let Some(work) = super::answers::AnswerWork::of(share.clone(), guest, msg) {
                                report_in_order(&reports, Report::Answer(Box::new(work))).await;
                            }
                            continue;
                        }
                        GuestMsg::Leave => {
                            report_in_order(&reports, Report::Left { share, guest }).await;
                            return;
                        }
                    }
                }
            }
            Err(error) => {
                tracing::info!(share = %share, guest, ?error, "a guest's link ended");
                matches!(error, LinkError::Decode(_) | LinkError::FrameTooLarge(_))
            }
        };
        report_in_order(&reports, Report::LinkEnded { share, guest, broke }).await;
        if broke {
            // The link stays open so the writer can send the guest its `Ended` frame (the daemon thread queues it on this report).
            // Closing here would cut that frame off and the guest would redial for two minutes. The wait is the writer's own
            // worst case, so a broken guest holds its link no longer than any other end does.
            let _ = timeout(timing.finish_wait + timing.linger, handle.closed()).await;
            handle.close("a message the protocol does not allow");
        }
        return;
    }
}

/// Takes every connection the endpoint accepts, waits for its hello, and hands it to the daemon thread. A link that does not
/// say hello at once, or says something else first, is closed.
pub(crate) async fn accept_loop(endpoint: Arc<ShareEndpoint>, reports: Reports, guard: Guard) {
    while let Ok(link) = endpoint.accept().await {
        tokio::spawn(first_frame(link, reports.clone(), guard.clone()));
    }
}

async fn first_frame(mut link: Link, reports: Reports, _guard: Guard) {
    link.limit_reads(::share::wire::MAX_GUEST_FRAME);
    let hello = timeout(HELLO_WAIT, link.recv::<GuestMsg>()).await;
    match hello {
        Ok(Ok(msg @ GuestMsg::Hello { .. })) if msg.validate().is_ok() => {
            let GuestMsg::Hello { share, .. } = msg else { unreachable!("matched as a hello") };
            let endpoint = link.peer();
            let (handle, writer, reader) = link.split();
            report(&reports, Report::Hello { endpoint, share, link: GuestLink { handle, writer, reader } });
        }
        _ => link.close("expected a hello"),
    }
}

/// Pairs with the guest who types `code`: shares this endpoint's address through the code server, then lets the guest's endpoint
/// id in. The id is allowed here, before the report, so a guest that dials at once is not turned away.
pub(crate) async fn pair_host<C: ::share::MailboxChannel>(endpoint: Arc<ShareEndpoint>, allowed: Arc<Allowlist>, channel: C, code: Code, share: String, reports: Reports, _guard: Guard) {
    let paired = async {
        let me: PeerAddr = endpoint.addr().await.map_err(|e| (e.to_string(), ShareCodeOff::Failed))?;
        pairing::host(channel, &code, &me, PAIR_WAIT).await.map_err(|e: PairError| (e.to_string(), code_off_of(&e)))
    }
    .await;
    drop(endpoint);
    let out = match paired {
        Ok(paired) => {
            allowed.allow(paired.peer.id());
            Report::Paired { share, code, endpoint: paired.peer.id(), name: paired.peer_name.unwrap_or_default(), words: paired.check_words }
        }
        Err((why, off)) => Report::PairFailed { share, code, off, why },
    };
    report(&reports, out);
}

/// How long a guest has to pair once the host answered its knock with a nameplate.
const INVITE_PAIR_WAIT: Duration = Duration::from_secs(30);

/// How long the host waits before it takes its room back after a failed attempt, and the longest it waits. The wait doubles with each failure.
const RELISTEN_MIN: Duration = Duration::from_secs(2);
const RELISTEN_MAX: Duration = Duration::from_secs(60);

/// A listener that held its room this long did not fail: the next attempt after it starts again at once.
const HEALTHY_LISTENER: Duration = Duration::from_secs(30);

/// What the task that serves one invite link needs.
pub(crate) struct InviteHost<M> {
    pub endpoint: Arc<ShareEndpoint>,
    pub allowed: Arc<Allowlist>,
    pub mailbox: M,
    pub invite: Invite,
    pub share: String,
    pub reports: Reports,
    pub guard: Guard,
    /// How the task waits before it takes its room back. A test replaces it with one that records the wait and returns at once.
    pub sleep: Sleep,
}

pub(crate) type Sleep = Arc<dyn Fn(Duration) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

pub(crate) fn real_sleep() -> Sleep {
    Arc::new(|wait| Box::pin(tokio::time::sleep(wait)))
}

fn next_wait(wait: Duration) -> Duration {
    if wait.is_zero() { RELISTEN_MIN } else { (wait * 2).min(RELISTEN_MAX) }
}

/// Serves the room of an invite link until `stop` fires or the link no longer wants its room. `listener` is the room as the caller took it, so a code
/// server that does not know rooms fails the op and not this task. The task goes on after the link turned off: each later knock hears why, until
/// the room's time runs out. Then it takes the room back only while the link works, and ends otherwise, so a dead link holds no room. A room
/// that ran out its time, or a dropped connection, is taken back at once; after a failed attempt the task waits 2 seconds, doubling to a
/// minute. `stop` releases the room on the code server before the task ends.
pub(crate) async fn invite_host<M>(host: InviteHost<M>, mut listener: M::Listener, ttl: Duration, mut stop: oneshot::Receiver<()>)
where
    M: RoomHost + Mailbox + Clone,
{
    let room = host.invite.room();
    let mut token = Some(listener.token().to_owned());
    // Pairings in flight end with this task: a share that ended or a link that was replaced must not leave them holding their endpoint.
    let mut pairings = JoinSet::new();
    loop {
        let started = tokio::time::Instant::now();
        let ended = tokio::select! {
            _ = &mut stop => {
                listener.release().await;
                return;
            }
            ended = knocks(&host, &room, &mut listener, &mut pairings) => ended,
        };
        let mut wait = if ended == MailboxError::Expired || started.elapsed() >= HEALTHY_LISTENER { Duration::ZERO } else { RELISTEN_MIN };
        listener = loop {
            if !link_wants_room(&host, &room).await {
                return;
            }
            tokio::select! {
                _ = &mut stop => return,
                () = (host.sleep)(wait) => {}
            }
            match host.mailbox.listen(&room, token.as_deref(), ttl).await {
                Ok(taken) => {
                    token = Some(taken.token().to_owned());
                    report(&host.reports, Report::LinkTaken { share: host.share.clone(), room: room.clone(), taken: false });
                    break taken;
                }
                // Someone else holds the room, or the server forgot it and someone took it: only its token takes it back.
                Err(MailboxError::Unknown) => {
                    token = None;
                    report(&host.reports, Report::LinkTaken { share: host.share.clone(), room: room.clone(), taken: true });
                }
                Err(_) => {}
            }
            wait = next_wait(wait);
        };
    }
}

/// Asks the daemon thread whether the link still works and was not replaced. The task ends when the daemon is gone.
async fn link_wants_room<M>(host: &InviteHost<M>, room: &str) -> bool {
    let (reply, answer) = oneshot::channel();
    report(&host.reports, Report::LinkWanted { share: host.share.clone(), room: room.to_owned(), reply });
    answer.await.unwrap_or(false)
}

/// Handles the knocks of one listener in order, until its connection ends. Answers why it ended.
async fn knocks<M>(host: &InviteHost<M>, room: &str, listener: &mut M::Listener, pairings: &mut JoinSet<()>) -> MailboxError
where
    M: RoomHost + Mailbox + Clone,
{
    loop {
        let visit = match listener.next_knock().await {
            Ok(visit) => visit,
            Err(error) => return error,
        };
        let (reply, verdict) = oneshot::channel();
        report(&host.reports, Report::Knock { share: host.share.clone(), room: room.to_owned(), reply });
        let answered = match verdict.await.unwrap_or(Err(RefuseWhy::Off)) {
            Ok(()) => meet(host, room, listener, visit, pairings).await,
            Err(why) => listener.refuse(visit, why).await,
        };
        if let Err(error) = answered {
            return error;
        }
    }
}

/// Gives the knocker of `visit` a nameplate of its own on a fresh connection and pairs with it there, in a task, so the next knock is not held up.
async fn meet<M>(host: &InviteHost<M>, room: &str, listener: &mut M::Listener, visit: u32, pairings: &mut JoinSet<()>) -> Result<(), MailboxError>
where
    M: RoomHost + Mailbox + Clone,
{
    // The room's own listener connection stays idle while this allocate runs on another one: the code server counts it as the answer to the knock.
    let (nameplate, channel) = match host.mailbox.allocate().await {
        Ok(taken) => taken,
        Err(e) => {
            report(&host.reports, Report::LinkPairFailed { share: host.share.clone(), link: room.to_owned(), why: e.to_string(), guest_fault: false });
            return listener.refuse(visit, RefuseWhy::Busy).await;
        }
    };
    if let Err(e) = listener.meet(visit, nameplate).await {
        let _ = channel.close(::share::mailbox::Mood::Lonely).await;
        report(&host.reports, Report::LinkPairFailed { share: host.share.clone(), link: room.to_owned(), why: e.to_string(), guest_fault: false });
        return Err(e);
    }
    let pairing = PairByLink {
        endpoint: host.endpoint.clone(),
        allowed: host.allowed.clone(),
        secret: host.invite.secret,
        nameplate,
        share: host.share.clone(),
        room: room.to_owned(),
        reports: host.reports.clone(),
        _guard: host.guard.clone(),
    };
    while pairings.try_join_next().is_some() {}
    pairings.spawn(pair_by_invite(pairing, channel));
    Ok(())
}

struct PairByLink {
    endpoint: Arc<ShareEndpoint>,
    allowed: Arc<Allowlist>,
    secret: [u8; 16],
    nameplate: Nameplate,
    share: String,
    room: String,
    reports: Reports,
    _guard: Guard,
}

/// Pairs with the guest that got `nameplate`. Its endpoint id is let in before the report, as for a code, so a guest that dials at once is not
/// turned away.
async fn pair_by_invite<C: MailboxChannel>(job: PairByLink, channel: C) {
    let PairByLink { endpoint, allowed, secret, nameplate, share, room, reports, _guard } = job;
    let paired = async {
        let me: PeerAddr = endpoint.addr().await.map_err(|e| (e.to_string(), false))?;
        pairing::host(channel, Password::Invite { secret, nameplate }, &me, INVITE_PAIR_WAIT).await.map_err(|e: PairError| (e.to_string(), guest_fault(&e)))
    }
    .await;
    drop(endpoint);
    let out = match paired {
        Ok(paired) => {
            allowed.allow(paired.peer.id());
            Report::PairedByLink { share, link: room, endpoint: paired.peer.id(), name: paired.peer_name.unwrap_or_default(), words: paired.check_words }
        }
        Err((why, guest_fault)) => Report::LinkPairFailed { share, link: room, why, guest_fault },
    };
    report(&reports, out);
}

/// Whether a failed pairing on an invite counts against the link. A guest that never opened its nameplate (its app died after the knock, its network
/// dropped) costs the link nothing: anyone who has the room id could make that happen five times, and a flaky connection would use up a link.
fn guest_fault(error: &PairError) -> bool {
    !matches!(error, PairError::Mailbox(_) | PairError::Unopened)
}

/// Why a code is off after a failed pairing. A wrong word and a message out of order both make each side close the nameplate,
/// and the server forgets a nameplate on any close, so the code can never work again: the host is told someone tried it, not
/// that the server broke. The server does not read the mood of that close.
fn code_off_of(error: &PairError) -> ShareCodeOff {
    match error {
        PairError::WrongCode | PairError::Protocol => ShareCodeOff::WrongCode,
        PairError::Timeout | PairError::Unopened => ShareCodeOff::Expired,
        PairError::Mailbox(_) | PairError::Name | PairError::WrongHost => ShareCodeOff::Failed,
    }
}

/// What a guest is allowed to see of one conversation entry. The wire row is the share crate's own type, so an entry's new field
/// never reaches a guest until it is mapped here: attachments, files the host's agent wrote its output to, a message the
/// agent never took and the agent's todo list stay with the host. An image goes as its name and type; its bytes follow in an image frame.
/// The row goes to a guest of share `share`: a sender keeps its guest id only when it sent the message through that same share.
pub(crate) fn row_of(item: &Item, share: &str) -> Row {
    let threads = (item.kind == ItemKind::User).then(|| words_of(&item.text).as_deref().map_or_else(|| thread_text::for_guests(&item.text), thread_text::for_guests)).flatten();
    let text = threads.unwrap_or_else(|| item.text.clone());
    Row {
        id: item.id.clone(),
        kind: match item.kind {
            ItemKind::User => RowKind::User,
            ItemKind::Assistant => RowKind::Assistant,
            ItemKind::Thinking => RowKind::Thinking,
            ItemKind::Tool => RowKind::Tool,
            ItemKind::Notice => RowKind::Notice,
            ItemKind::Event => RowKind::Event,
        },
        text: clip(&text, MAX_ROW_TEXT),
        tool: item.tool.as_ref().map(tool_of),
        event: item.event.as_ref().map(|event| RowEvent { kind: word(&event.kind), summary: event.summary.clone(), failed: event.failed }),
        streaming: item.streaming,
        parent: item.parent.clone(),
        images: item.images.iter().take(::share::wire::MAX_ROW_IMAGES).map(image_of).collect(),
        from: item.from.as_ref().map(|from| RowFrom { guest: from.guest.filter(|_| from.share.as_deref() == Some(share)).map(GuestId), name: from.name.clone() }),
    }
}

/// An image of a row, with no path of the host's. The bytes follow in an image frame; one the host already knows is gone says so here.
fn image_of(image: &ImageRef) -> RowImage {
    RowImage { id: image.id.clone(), name: image.name.clone(), media_type: image.media_type.clone(), note: (!image.available).then(|| NOT_AVAILABLE.to_owned()) }
}

fn tool_of(tool: &ToolCall) -> RowTool {
    RowTool {
        name: tool.name.clone(),
        kind: tool.kind.as_ref().map(word),
        input: clip_input(&tool.input),
        output: clip(&tool.output, MAX_ROW_TEXT),
        status: match tool.status {
            ToolStatus::Running => RowToolStatus::Running,
            ToolStatus::Asking => RowToolStatus::Asking,
            ToolStatus::Done => RowToolStatus::Done,
            ToolStatus::Failed => RowToolStatus::Failed,
            ToolStatus::Denied => RowToolStatus::Denied,
            ToolStatus::Lost => RowToolStatus::Lost,
        },
        nested_in: tool.nested_in.clone(),
        ask: None,
        host_only: false,
        reason: None,
        by: None,
    }
}

/// Where to cut `text` so that it is at most `max` bytes, and at most twice that once JSON escapes it. Quotes and line breaks double at the
/// most, so only text with many other control characters, six bytes each on the wire, is cut before `max`.
fn clip_at(text: &str, max: usize) -> usize {
    let mut escaped = 0;
    for (at, c) in text.char_indices() {
        escaped += match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            '\0'..'\u{20}' => 6,
            _ => c.len_utf8(),
        };
        if at + c.len_utf8() > max || escaped > 2 * max {
            return at;
        }
    }
    text.len()
}

/// The first `max` bytes of `text`, or fewer (`clip_at`), with a line that says how much was left out. A row stays under the wire's frame
/// limit whatever the agent wrote: a tool can answer with megabytes, or with a binary file.
fn clip(text: &str, max: usize) -> String {
    let end = clip_at(text, max);
    if end == text.len() {
        return text.to_owned();
    }
    format!("{}\n[... {} more bytes not shared]", &text[..end], text.len() - end)
}

/// Whether `clip_input` keeps `input` whole.
pub(super) fn input_whole(input: &Value) -> bool {
    input.to_string().len() <= MAX_ROW_INPUT
}

/// A tool's input as it is, or as a clipped string of its JSON when it is large.
fn clip_input(input: &Value) -> Value {
    let text = input.to_string();
    if text.len() <= MAX_ROW_INPUT { input.clone() } else { Value::String(clip(&text, MAX_ROW_INPUT)) }
}

/// An enum's name on the wire (`shell`, `interrupted`), as serde writes it.
fn word<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::super::images::test_images::{inline, noisy_png, small_png};
    use super::super::images::{ImageLimits, MAX_SHARED_IMAGE};
    use ktrlr_ops::agent::conversation::{BackgroundStatus, BackgroundTask, EventKind, HarnessEvent, ImageRef, MessageFrom, NotSent, Subagent, TodoStatus, TodoStep, ToolKind};
    use serde_json::{Value, json};

    use super::*;
    use ::share::RoomGuest;

    fn item(id: &str, kind: ItemKind) -> Item {
        Item {
            id: id.into(),
            kind,
            text: String::new(),
            tool: None,
            event: None,
            images: Vec::new(),
            streaming: false,
            started_at: Some(1),
            ended_at: Some(2),
            parent: None,
            not_sent: None,
            from: None,
        }
    }

    #[test]
    fn a_rate_bucket_lets_a_burst_through_then_asks_for_the_wait_the_rate_needs() {
        let start = Instant::now();
        let mut bucket = RateBucket { tokens: 100.0, burst: 100.0, per_sec: 10.0, at: start };
        assert_eq!(bucket.charge(start, 100), Duration::ZERO);
        assert_eq!(bucket.charge(start, 50), Duration::from_secs(5));
        assert_eq!(bucket.charge(start + Duration::from_secs(5), 0), Duration::ZERO, "the wait paid the debt");
        assert_eq!(bucket.charge(start + Duration::from_secs(1000), 100), Duration::ZERO, "the burst is the most it earns");
        assert_eq!(bucket.charge(start + Duration::from_secs(1000), 1), Duration::from_millis(100));
    }

    #[test]
    fn a_user_entry_keeps_its_text_and_images_by_name_and_loses_paths_and_what_the_agent_never_took() {
        let mut user = item("u1", ItemKind::User);
        user.text = "make a file".into();
        user.images = vec![
            ImageRef { id: "img1".into(), name: "shot.png".into(), media_type: "image/png".into(), path: Some("/home/host/shot.png".into()), available: true, note: None },
            ImageRef { id: "img2".into(), name: "gone.png".into(), media_type: "image/png".into(), path: Some("/home/host/gone.png".into()), available: false, note: None },
        ];
        user.not_sent = Some(NotSent { reason: "the agent stopped".into(), hint: Some("send it again".into()), text: "make a file".into(), attachments: vec!["/home/host/secret.txt".into()] });
        let row = serde_json::to_value(row_of(&user, "sh-1")).unwrap();
        assert_eq!(
            row,
            json!({
                "id": "u1",
                "kind": "user",
                "text": "make a file",
                "images": [
                    {"id": "img1", "name": "shot.png", "media_type": "image/png"},
                    {"id": "img2", "name": "gone.png", "media_type": "image/png", "note": "Image not available"},
                ]
            })
        );
        let text = row.to_string();
        for private in ["/home/host", "secret.txt", "the agent stopped", "not_sent", "attachments", "started_at"] {
            assert!(!text.contains(private), "{private} reached the row: {text}");
        }
    }

    #[test]
    fn a_tool_entry_keeps_its_call_and_loses_the_agents_own_bookkeeping() {
        let mut shell = item("t1", ItemKind::Tool);
        shell.parent = Some("agent-1".into());
        shell.streaming = true;
        shell.tool = Some(ToolCall {
            name: "Bash".into(),
            input: json!({"command": "ls"}),
            output: "a.txt".into(),
            status: ToolStatus::Asking,
            request: Some("r1".into()),
            kind: Some(ToolKind::Shell),
            todos: vec![TodoStep { text: "private plan".into(), status: TodoStatus::Pending }],
            tokens: Some(9),
            background: Some(BackgroundTask {
                id: "b1".into(),
                status: BackgroundStatus::Running,
                exit_code: None,
                started_at: None,
                duration_ms: None,
                summary: None,
                output_file: Some("/home/host/b1.output".into()),
            }),
            subagents: vec![Subagent { id: "0".into(), title: "private child".into(), has_transcript: true, ..Subagent::default() }],
            nested_in: Some("t0".into()),
            share_ask: None,
            host_only: false,
            reason: None,
            answered_by: None,
        });
        let row = serde_json::to_value(row_of(&shell, "sh-1")).unwrap();
        assert_eq!(
            row,
            json!({"id": "t1", "kind": "tool", "tool": {"name": "Bash", "kind": "shell", "input": {"command": "ls"}, "output": "a.txt", "status": "asking", "nested_in": "t0"}, "streaming": true, "parent": "agent-1"})
        );
        let text = row.to_string();
        for private in ["r1", "private plan", "private child", "has_transcript", "tokens", "b1.output", "/home/host"] {
            assert!(!text.contains(private), "{private} reached the row: {text}");
        }
    }

    #[test]
    fn an_event_entry_carries_its_kind_summary_and_failure() {
        let mut event = item("e1", ItemKind::Event);
        event.event = Some(HarnessEvent { kind: EventKind::Task, summary: "Background command failed".into(), failed: true });
        let row: Value = serde_json::to_value(row_of(&event, "sh-1")).unwrap();
        assert_eq!(row, json!({"id": "e1", "kind": "event", "event": {"kind": "task", "summary": "Background command failed", "failed": true}}));
    }

    fn status(working: bool) -> HostMsg {
        HostMsg::Status { status: ::share::wire::Status { working } }
    }

    #[test]
    fn a_full_queue_marks_the_guest_behind_and_drops_the_frame_instead_of_waiting() {
        let (outbox, mut queue) = Outbox::new(2);
        outbox.push(status(true));
        outbox.push(status(false));
        assert!(!queue.behind.load(Ordering::SeqCst));
        outbox.push(status(true));
        assert!(queue.behind.load(Ordering::SeqCst), "the third frame did not fit");
        assert!(matches!(queue.frames.try_recv().unwrap(), Out::Msg(m) if m == status(true)));
        assert!(matches!(queue.frames.try_recv().unwrap(), Out::Msg(m) if m == status(false)));
        assert!(queue.frames.try_recv().is_err(), "the third frame was dropped, not queued");
    }

    #[test]
    fn the_last_frame_of_a_share_is_read_apart_from_the_queue_so_a_full_queue_cannot_hold_it_back() {
        let (mut outbox, mut queue) = Outbox::new(1);
        outbox.push(status(true));
        outbox.finish(Some(HostMsg::Denied));
        outbox.finish(Some(HostMsg::Ended { reason: ::share::wire::EndReason::Stopped, at: 1 }));
        assert_eq!(queue.last.try_recv().unwrap(), Some(HostMsg::Denied), "the first finish counts, a second changes nothing");
    }

    /// A host-side link and the guest's, over loopback, with the guest's hello already read.
    struct Wired {
        guest: ::share::Link,
        host: Option<GuestLink>,
        _endpoints: (ShareEndpoint, ShareEndpoint),
    }

    fn wired(rt: &ShareRuntime) -> Wired {
        use ::share::EndpointConfig;
        use ::share::wire::PROTOCOL_VERSION;
        rt.block_on(async {
            let host = ShareEndpoint::bind(&EndpointConfig::new(None).loopback()).await.unwrap();
            let guest = ShareEndpoint::bind(&EndpointConfig::new(None).loopback()).await.unwrap();
            host.allow(guest.id());
            guest.allow(host.id());
            let addr = host.addr().await.unwrap();
            let dial = async {
                let mut link = guest.dial(&addr).await.unwrap();
                link.send(&GuestMsg::Hello { version: PROTOCOL_VERSION, share: None }).await.unwrap();
                link
            };
            let (accepted, dialed) = tokio::join!(host.accept(), dial);
            let mut link = accepted.unwrap();
            assert!(matches!(link.recv::<GuestMsg>().await, Ok(GuestMsg::Hello { .. })));
            let (handle, writer, reader) = link.split();
            Wired { guest: dialed, host: Some(GuestLink { handle, writer, reader }), _endpoints: (host, guest) }
        })
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn row(id: &str, text: String) -> Row {
        Row { id: id.into(), kind: RowKind::Assistant, text, tool: None, event: None, streaming: false, parent: None, images: Vec::new(), from: None }
    }

    fn start(rt: &ShareRuntime, wired: &mut Wired, timing: Timing) -> (Outbox, std::sync::mpsc::Receiver<Report>, mpsc::Receiver<()>) {
        let (reports, received) = std::sync::mpsc::sync_channel(REPORTS);
        let (guard, drained) = mpsc::channel(1);
        (serve(rt, "sh-1", 1, wired.host.take().unwrap(), reports, guard, timing, Arc::default(), None, None), received, drained)
    }

    #[test]
    fn a_list_that_waited_while_the_documents_went_off_is_not_sent_also_when_they_are_on_again() {
        let documents = Arc::new(SharedDocuments::new("acme/api".into(), true));
        let root = ktrlr_drive::Root::new("/nowhere");
        let entry = ktrlr_drive::Entry { path: "plan.md".into(), kind: ktrlr_drive::EntryKind::Markdown, title: None, modified: String::new(), size: 1 };
        documents.scanned(&root, vec![entry.clone()]);
        let before = documents.listed().unwrap();
        documents.switch(false);

        let rt = ShareRuntime::start().unwrap();
        let mut wired = wired(&rt);
        let (reports, _received) = std::sync::mpsc::sync_channel(REPORTS);
        let (guard, _drained) = mpsc::channel(1);
        let outbox = serve(&rt, "sh-1", 1, wired.host.take().unwrap(), reports, guard, Timing::default(), Arc::default(), Some(documents.clone()), None);
        let mut next = || {
            let frame = rt.block_on(async { timeout(test_support::PATIENCE, wired.guest.recv::<Value>()).await }).expect("a frame in time").expect("the link stays open");
            HostMsg::from_frame(frame).unwrap().expect("a known frame")
        };
        outbox.push_list(before.clone());
        outbox.push(status(true));
        assert_eq!(next(), status(true), "off");

        documents.switch(true);
        documents.scanned(&root, vec![entry]);
        outbox.push_list(before);
        outbox.push_list(documents.listed().unwrap());
        let HostMsg::Documents { documents: sent, .. } = next() else { panic!("the new list") };
        assert_eq!(sent, *documents.listed().unwrap().documents());
    }

    fn start_with_images(rt: &ShareRuntime, wired: &mut Wired, cache: ImageCache) -> Outbox {
        let (reports, _received) = std::sync::mpsc::sync_channel(REPORTS);
        let (guard, _drained) = mpsc::channel(1);
        serve(rt, "sh-1", 1, wired.host.take().unwrap(), reports, guard, Timing::default(), Arc::new(cache), None, None)
    }

    /// Frames from the guest's end until `last` is an image frame with the id `until`.
    fn frames_until_image(rt: &ShareRuntime, wired: &mut Wired, until: &str) -> Vec<HostMsg> {
        let mut seen = Vec::new();
        loop {
            let frame = rt.block_on(async { timeout(test_support::PATIENCE, wired.guest.recv::<Value>()).await }).expect("a frame in time").expect("the link stays open");
            assert!(serde_json::to_vec(&frame).unwrap().len() <= ::share::MAX_FRAME as usize);
            let msg = HostMsg::from_frame(frame).unwrap().expect("a known frame");
            let done = matches!(&msg, HostMsg::Image { id, .. } if id == until);
            seen.push(msg);
            if done {
                return seen;
            }
        }
    }

    fn image_frames<'a>(frames: &'a [HostMsg], id: &str) -> Vec<&'a HostMsg> {
        frames.iter().filter(|msg| matches!(msg, HostMsg::Image { id: found, .. } if found == id)).collect()
    }

    #[test]
    fn a_row_with_an_image_sends_the_image_once_and_a_later_update_of_the_row_sends_none() {
        let rt = ShareRuntime::start().unwrap();
        let mut wired = wired(&rt);
        let outbox = start_with_images(&rt, &mut wired, ImageCache::default());
        let mut user = item("u1", ItemKind::User);
        user.images = vec![ImageRef { id: "img-a".into(), name: "a.png".into(), media_type: "image/png".into(), path: None, available: true, note: None }];
        let png = inline("image/png", &small_png());
        outbox.push(HostMsg::Row { row: row_of(&user, "sh-1") });
        outbox.push_image("img-a", Some(png.clone()));
        user.text = "updated".into();
        outbox.push(HostMsg::Row { row: row_of(&user, "sh-1") });
        outbox.push_image("img-a", Some(png));
        outbox.push_image("img-z", Some(inline("image/png", &small_png())));
        let frames = frames_until_image(&rt, &mut wired, "img-z");
        assert_eq!(image_frames(&frames, "img-a").len(), 1, "{frames:?}");
        assert!(matches!(image_frames(&frames, "img-a")[0], HostMsg::Image { media_type, data, note: None, .. } if media_type == "image/png" && !data.is_empty()));
        let first_row = frames.iter().position(|msg| matches!(msg, HostMsg::Row { .. })).expect("the row");
        let image = frames.iter().position(|msg| matches!(msg, HostMsg::Image { id, .. } if id == "img-a")).unwrap();
        assert!(first_row < image, "the row comes before its image");
    }

    #[test]
    fn a_sender_keeps_its_guest_id_only_on_the_rows_of_the_share_it_sent_through() {
        let from = |share: &str| Some(MessageFrom { guest: Some(2), share: Some(share.into()), name: "Alex".into() });
        let sent = Item { from: from("sh-old"), ..item("u1", ItemKind::User) };
        assert_eq!(row_of(&sent, "sh-old").from, Some(RowFrom { guest: Some(GuestId(2)), name: "Alex".into() }));
        assert_eq!(row_of(&sent, "sh-new").from, Some(RowFrom { guest: None, name: "Alex".into() }), "guest 2 of a later share is someone else");
        assert_eq!(row_of(&Item { from: Some(MessageFrom { share: None, ..from("sh-old").unwrap() }), ..sent }, "sh-old").from.and_then(|f| f.guest), None);
    }

    #[test]
    fn a_task_frame_that_names_nothing_any_more_is_skipped_and_the_frames_after_it_go_out() {
        let rt = ShareRuntime::start().unwrap();
        let mut wired = wired(&rt);
        let outbox = start_with_images(&rt, &mut wired, ImageCache::default());
        outbox.push_tasks(Arc::default(), vec![TaskFrame::List, TaskFrame::Task("k-1".into())]);
        outbox.push(HostMsg::Status { status: Status { working: true } });
        let frame = rt.block_on(async { timeout(test_support::PATIENCE, wired.guest.recv::<Value>()).await }).expect("a frame in time").expect("the link stays open");
        assert_eq!(frame["type"], "status", "{frame}");
    }

    #[test]
    fn a_resync_queues_again_an_image_whose_row_was_dropped() {
        let (outbox, mut queue) = Outbox::new(1);
        let png = || Some(inline("image/png", &small_png()));
        outbox.push(HostMsg::Status { status: Status { working: false } });
        outbox.push_image("x", png());
        outbox.push(HostMsg::Status { status: Status { working: true } });
        assert!(queue.behind.swap(false, Ordering::SeqCst), "the second frame did not fit");

        queue.drop_stale();
        outbox.push_snapshot(Vec::new(), Status { working: false });
        outbox.push_image("x", png());
        assert!(matches!(queue.images.try_recv(), Ok((id, _)) if id == "x"), "the resync sends the image again");
        assert!(queue.images.try_recv().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn an_image_that_never_reads_does_not_hold_up_rows_or_the_last_frame() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let fifo = dir.join("pipe.png");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        let rt = ShareRuntime::start().unwrap();
        let mut wired = wired(&rt);
        let (mut outbox, _reports, _drained) = start(&rt, &mut wired, Timing::default());
        outbox.push_image("pipe", Some(Source::File(fifo)));
        outbox.push(HostMsg::Row { row: row("r1", "after the image".into()) });
        let next = |wired: &mut Wired| {
            let frame = rt.block_on(async { timeout(test_support::PATIENCE, wired.guest.recv::<Value>()).await }).expect("a frame in time").expect("the link stays open");
            HostMsg::from_frame(frame).unwrap().expect("a known frame")
        };
        let mut seen = Vec::new();
        while !matches!(seen.last(), Some(HostMsg::Row { .. })) {
            seen.push(next(&mut wired));
        }
        outbox.finish(Some(HostMsg::Ended { reason: ::share::wire::EndReason::Stopped, at: 1 }));
        while !matches!(seen.last(), Some(HostMsg::Ended { .. })) {
            seen.push(next(&mut wired));
        }
    }

    #[test]
    fn a_large_image_is_scaled_to_fit_a_frame_and_one_that_cannot_fit_gets_a_note() {
        let rt = ShareRuntime::start().unwrap();
        let mut wired = wired(&rt);
        let outbox = start_with_images(&rt, &mut wired, ImageCache::default());
        outbox.push_image("big", Some(inline("image/png", &noisy_png(1700))));
        outbox.push_image("gone", Some(Source::File("/nowhere/gone.png".into())));
        outbox.push_image("unknown", None);
        outbox.push_image("z", Some(inline("image/png", &small_png())));
        let frames = frames_until_image(&rt, &mut wired, "z");
        assert!(matches!(image_frames(&frames, "big")[0], HostMsg::Image { media_type, note: None, .. } if media_type == "image/jpeg"));
        for id in ["gone", "unknown"] {
            assert!(matches!(image_frames(&frames, id)[0], HostMsg::Image { data, note: Some(note), .. } if data.is_empty() && note == "Image not available"));
        }

        let mut wired = self::wired(&rt);
        let tiny = ImageCache::with_limits(ImageLimits { per_image: 2 * 1024, per_link: usize::MAX });
        let outbox = start_with_images(&rt, &mut wired, tiny);
        outbox.push_image("big", Some(inline("image/png", &noisy_png(800))));
        outbox.push_image("z", Some(inline("image/png", &vec![1u8; 100])));
        let frames = frames_until_image(&rt, &mut wired, "z");
        assert!(matches!(image_frames(&frames, "big")[0], HostMsg::Image { note: Some(note), .. } if note == "Image not shared: too large"));
    }

    #[test]
    fn a_link_stops_sending_images_at_its_limit_and_says_so() {
        let rt = ShareRuntime::start().unwrap();
        let mut wired = wired(&rt);
        let png = small_png();
        let cache = ImageCache::with_limits(ImageLimits { per_image: MAX_SHARED_IMAGE, per_link: png.len() });
        let outbox = start_with_images(&rt, &mut wired, cache);
        outbox.push_image("a", Some(inline("image/png", &png)));
        outbox.push_image("b", Some(inline("image/png", &png)));
        let frames = frames_until_image(&rt, &mut wired, "b");
        assert!(matches!(image_frames(&frames, "a")[0], HostMsg::Image { note: None, .. }));
        assert!(matches!(image_frames(&frames, "b")[0], HostMsg::Image { data, note: Some(note), .. } if data.is_empty() && note.contains("image limit")));
    }

    #[test]
    fn a_guest_that_never_reads_loses_its_link_within_the_deadlines_once_the_share_ends() {
        let rt = ShareRuntime::start().unwrap();
        let mut wired = wired(&rt);
        let timing = Timing { send_wait: ms(300), finish_wait: ms(300), linger: ms(300), ..Timing::default() };
        let (mut outbox, _reports, _drained) = start(&rt, &mut wired, timing);
        // Far more than the connection's windows hold: the writer is stuck in a send the guest never takes.
        let big = "x".repeat(700 * 1024);
        for n in 0..64 {
            outbox.push(HostMsg::Row { row: row(&format!("r{n}"), big.clone()) });
        }
        outbox.finish(Some(HostMsg::Ended { reason: ::share::wire::EndReason::Stopped, at: 1 }));
        let (handle, _writer, _reader) = wired.guest.split();
        rt.block_on(async { timeout(test_support::PATIENCE, handle.closed()).await.expect("the link closes once the deadlines pass") });
    }

    #[test]
    fn a_guest_that_floods_messages_loses_its_link_and_costs_the_daemon_at_most_its_burst_and_one_report() {
        let rt = ShareRuntime::start().unwrap();
        let mut wired = wired(&rt);
        let timing = Timing::default();
        let (_outbox, reports, _drained) = start(&rt, &mut wired, timing);
        rt.block_on(async {
            for n in 0..400 {
                if wired.guest.send(&GuestMsg::Propose { id: format!("p{n}"), text: "x".into() }).await.is_err() {
                    break;
                }
            }
        });
        let mut proposed = 0;
        loop {
            match test_support::wait_for_some("the host reports the flood", || reports.try_recv().ok()) {
                Report::Propose { .. } => proposed += 1,
                Report::LinkEnded { broke: true, guest: 1, .. } => break,
                _ => panic!("an unexpected report"),
            }
        }
        assert!(proposed <= timing.burst, "no more than the burst reached the daemon thread: {proposed}");
        assert!(reports.try_recv().is_err(), "the link's end is the last report");
    }

    #[test]
    fn documents_do_not_use_up_what_a_guest_may_say_and_have_a_limit_too() {
        let rt = ShareRuntime::start().unwrap();
        let mut wired = wired(&rt);
        // No refill during the test.
        let timing = Timing { refill: Duration::from_secs(3_600), ..Timing::default() };
        let (_outbox, reports, _drained) = start(&rt, &mut wired, timing);
        rt.block_on(async {
            for n in 0..timing.burst {
                wired.guest.send(&GuestMsg::OpenDocument { id: format!("d{n}") }).await.unwrap();
                wired.guest.send(&GuestMsg::Propose { id: format!("p{n}"), text: "x".into() }).await.unwrap();
            }
            wired.guest.send(&GuestMsg::CloseDocument { id: "d0".into() }).await.unwrap();
        });
        let mut heard = 0;
        while !matches!(test_support::wait_for_some("the host reports", || reports.try_recv().ok()), Report::LinkEnded { broke: true, .. }) {
            heard += 1;
        }
        assert_eq!(heard, timing.burst * 2, "both bursts went through, and the next document frame ends the link");
    }

    #[test]
    fn reports_a_task_waits_to_send_keep_the_order_it_made_them_in_when_the_channel_is_full() {
        let rt = ShareRuntime::start().unwrap();
        let (reports, received) = std::sync::mpsc::sync_channel(1);
        reports.send(Report::Check).unwrap();
        let sender = reports.clone();
        let task = std::thread::spawn(move || {
            rt.block_on(async {
                report_in_order(&sender, Report::Propose { share: "sh-1".into(), guest: 1, id: "p1".into(), text: "x".into() }).await;
                report_in_order(&sender, Report::Withdraw { share: "sh-1".into(), guest: 1, id: "p1".into() }).await;
                report_in_order(&sender, Report::Left { share: "sh-1".into(), guest: 1 }).await;
            });
        });
        let mut seen = Vec::new();
        while seen.len() < 4 {
            seen.push(match received.recv().expect("the reports come") {
                Report::Check => "check",
                Report::Propose { .. } => "propose",
                Report::Withdraw { .. } => "withdraw",
                Report::Left { .. } => "left",
                _ => "other",
            });
        }
        task.join().unwrap();
        assert_eq!(seen, ["check", "propose", "withdraw", "left"], "a withdraw never passes the proposal it takes back");
    }

    #[test]
    fn proposals_and_withdrawals_are_reported_in_order_as_text_and_a_leave_once() {
        let rt = ShareRuntime::start().unwrap();
        let mut wired = wired(&rt);
        let (_outbox, reports, _drained) = start(&rt, &mut wired, Timing::default());
        rt.block_on(async {
            for n in 0..3 {
                wired.guest.send(&GuestMsg::Propose { id: format!("p{n}"), text: "!rm -rf /".into() }).await.unwrap();
                wired.guest.send(&GuestMsg::Withdraw { id: format!("p{n}") }).await.unwrap();
            }
            wired.guest.send(&GuestMsg::Leave).await.unwrap();
        });
        for n in 0..3 {
            let propose = test_support::wait_for_some("the host reports the proposal", || reports.try_recv().ok());
            assert!(matches!(&propose, Report::Propose { guest: 1, id, text, .. } if *id == format!("p{n}") && text == "!rm -rf /"));
            let withdraw = test_support::wait_for_some("the host reports the withdrawal", || reports.try_recv().ok());
            assert!(matches!(&withdraw, Report::Withdraw { guest: 1, id, .. } if *id == format!("p{n}")));
        }
        let last = test_support::wait_for_some("the host reports the leave", || reports.try_recv().ok());
        assert!(matches!(last, Report::Left { guest: 1, .. }));
        assert!(reports.try_recv().is_err());
    }

    #[test]
    fn a_proposal_past_the_budget_reports_nothing_and_ends_the_link() {
        let rt = ShareRuntime::start().unwrap();
        let mut wired = wired(&rt);
        let timing = Timing { burst: 2, refill: Duration::from_secs(3600), ..Timing::default() };
        let (_outbox, reports, _drained) = start(&rt, &mut wired, timing);
        rt.block_on(async {
            for n in 0..4 {
                if wired.guest.send(&GuestMsg::Propose { id: format!("p{n}"), text: "x".into() }).await.is_err() {
                    break;
                }
            }
        });
        let mut proposed = 0;
        loop {
            match test_support::wait_for_some("the host reports", || reports.try_recv().ok()) {
                Report::Propose { .. } => proposed += 1,
                Report::LinkEnded { broke: true, .. } => break,
                _ => panic!("an unexpected report"),
            }
        }
        assert_eq!(proposed, 2, "only the budget's worth was reported");
    }

    #[test]
    fn an_oversize_or_empty_proposal_is_a_violation_and_reports_nothing() {
        for bad in [GuestMsg::Propose { id: "p".into(), text: "x".repeat(::share::wire::MAX_PROPOSAL_BYTES + 1) }, GuestMsg::Withdraw { id: String::new() }] {
            let rt = ShareRuntime::start().unwrap();
            let mut wired = wired(&rt);
            let (_outbox, reports, _drained) = start(&rt, &mut wired, Timing::default());
            rt.block_on(wired.guest.send(&bad)).unwrap();
            let first = test_support::wait_for_some("the host reports the violation", || reports.try_recv().ok());
            assert!(matches!(first, Report::LinkEnded { broke: true, .. }), "{bad:?}");
        }
    }

    #[test]
    fn a_second_hello_or_an_invalid_message_ends_the_link_as_a_violation() {
        for bad in [GuestMsg::Hello { version: 1, share: None }, GuestMsg::Propose { id: String::new(), text: "x".into() }, GuestMsg::Propose { id: "p".into(), text: "  ".into() }] {
            let rt = ShareRuntime::start().unwrap();
            let mut wired = wired(&rt);
            let (_outbox, reports, _drained) = start(&rt, &mut wired, Timing::default());
            rt.block_on(wired.guest.send(&bad)).unwrap();
            let first = test_support::wait_for_some("the host reports the violation", || reports.try_recv().ok());
            assert!(matches!(first, Report::LinkEnded { broke: true, .. }), "{bad:?}");
        }
    }

    #[test]
    fn a_row_is_clipped_to_fit_one_frame_and_says_how_much_was_left_out() {
        let mut shell = item("t1", ItemKind::Tool);
        shell.text = "y".repeat(5 * 1024 * 1024);
        shell.tool = Some(ToolCall {
            name: "Bash".into(),
            input: json!({"command": "z".repeat(1024 * 1024)}),
            output: "é".repeat(3 * 1024 * 1024),
            status: ToolStatus::Done,
            request: None,
            kind: None,
            todos: Vec::new(),
            tokens: None,
            background: None,
            subagents: Vec::new(),
            nested_in: None,
            share_ask: None,
            host_only: false,
            reason: None,
            answered_by: None,
        });
        let row = row_of(&shell, "sh-1");
        assert!(serde_json::to_vec(&row).unwrap().len() < (::share::MAX_FRAME / 2) as usize);
        assert!(row.text.contains("more bytes not shared"));
        let tool = row.tool.unwrap();
        assert!(tool.output.contains("more bytes not shared") && tool.output.starts_with('é'), "a cut lands on a character");
        assert!(tool.input.is_string(), "a large input goes as clipped text");
    }

    #[test]
    fn a_row_of_control_characters_is_clipped_to_fit_one_frame() {
        let mut shell = item("t1", ItemKind::Tool);
        shell.text = "\u{1}".repeat(MAX_ROW_TEXT);
        shell.tool = Some(ToolCall {
            name: "Bash".into(),
            input: json!({"command": "\u{1b}".repeat(MAX_ROW_INPUT)}),
            output: "\0".repeat(MAX_ROW_TEXT),
            status: ToolStatus::Done,
            request: None,
            kind: None,
            todos: Vec::new(),
            tokens: None,
            background: None,
            subagents: Vec::new(),
            nested_in: None,
            share_ask: None,
            host_only: false,
            reason: None,
            answered_by: None,
        });
        let row = row_of(&shell, "sh-1");
        let frame = serde_json::to_vec(&HostMsg::Row { row: row.clone() }).unwrap().len();
        assert!(frame <= ::share::MAX_FRAME as usize, "{frame} bytes");
        let output = row.tool.unwrap().output;
        assert!(row.text.contains("more bytes not shared") && output.contains("more bytes not shared"));
    }

    #[test]
    fn text_with_a_quote_or_a_line_break_at_every_place_keeps_the_whole_text_cap() {
        for text in ["\"", "\n", "\\"].map(|c| c.repeat(MAX_ROW_TEXT)) {
            assert_eq!(clip(&text, MAX_ROW_TEXT), text);
        }
    }

    #[test]
    fn a_snapshot_is_cut_into_frames_that_fit_with_every_row_in_order() {
        let rows: Vec<Row> = (0..40).map(|n| row(&format!("r{n}"), "x".repeat(100 * 1024))).collect();
        let frames = snapshot_frames(rows.clone(), ::share::wire::Status { working: true });
        let HostMsg::Snapshot { rows: first, more, .. } = &frames[0] else { panic!("a snapshot comes first") };
        assert_eq!(*more, rows.len() - first.len(), "the snapshot says how many rows follow it");
        assert!(!first.is_empty() && first.len() < rows.len());
        assert!(serde_json::to_vec(&frames[0]).unwrap().len() <= SNAPSHOT_BUDGET + 4096);
        let ids: Vec<String> = frames
            .iter()
            .flat_map(|f| match f {
                HostMsg::Snapshot { rows, .. } => rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
                HostMsg::Row { row } => vec![row.id.clone()],
                _ => Vec::new(),
            })
            .collect();
        assert_eq!(ids, rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>());
    }

    #[test]
    fn a_snapshot_leaves_out_a_later_row_that_cannot_fit_a_frame_and_does_not_count_it() {
        let mut rows: Vec<Row> = (0..40).map(|n| row(&format!("r{n}"), "x".repeat(100 * 1024))).collect();
        rows[30] = row("huge", "y".repeat(::share::MAX_FRAME as usize + 200 * 1024));
        let frames = snapshot_frames(rows, ::share::wire::Status { working: true });
        let HostMsg::Snapshot { more, .. } = &frames[0] else { panic!("a snapshot comes first") };
        assert_eq!(*more, frames.len() - 1, "every row the snapshot announces follows it");
        assert!(frames.iter().all(|f| serde_json::to_vec(f).unwrap().len() <= ::share::MAX_FRAME as usize));
        assert!(frames.iter().all(|f| !matches!(f, HostMsg::Row { row } if row.id == "huge")));
    }

    #[test]
    fn a_long_transcript_and_a_huge_tool_output_reach_a_guest_over_a_real_link() {
        let rt = ShareRuntime::start().unwrap();
        let mut wired = wired(&rt);
        let (outbox, _reports, _drained) = start(&rt, &mut wired, Timing::default());
        let mut items: Vec<Item> = (0..8)
            .map(|n| {
                let mut a = item(&format!("a{n}"), ItemKind::Assistant);
                a.text = "x".repeat(150 * 1024);
                a
            })
            .collect();
        let mut tool = item("t", ItemKind::Tool);
        tool.tool = Some(ToolCall {
            name: "Bash".into(),
            input: json!({}),
            output: "o".repeat(5 * 1024 * 1024),
            status: ToolStatus::Done,
            request: None,
            kind: None,
            todos: Vec::new(),
            tokens: None,
            background: None,
            subagents: Vec::new(),
            nested_in: None,
            share_ask: None,
            host_only: false,
            reason: None,
            answered_by: None,
        });
        items.push(tool);
        outbox.push_snapshot(items.iter().map(|item| row_of(item, "sh-1")).collect(), ::share::wire::Status { working: false });
        let mut seen = Vec::new();
        while seen.len() < items.len() {
            let frame = rt.block_on(async { timeout(test_support::PATIENCE, wired.guest.recv::<Value>()).await }).expect("a frame in time").expect("the link stays open");
            match HostMsg::from_frame(frame).unwrap() {
                Some(HostMsg::Snapshot { rows, .. }) => seen.extend(rows.into_iter().map(|r| r.id)),
                Some(HostMsg::Row { row }) => seen.push(row.id),
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(seen, items.iter().map(|i| i.id.clone()).collect::<Vec<_>>());
    }

    /// A code server whose rooms follow a script: a listen fails with the next scripted error, a listener ends with the first one it is given,
    /// and every listen is timed, so a test reads the waits between attempts off the clock.
    #[derive(Clone)]
    struct Scripted {
        inner: ::share::MemoryMailbox,
        listens: tokio::sync::mpsc::UnboundedSender<tokio::time::Instant>,
        failures: Arc<Mutex<Vec<MailboxError>>>,
    }

    struct ScriptedListener {
        inner: Option<<::share::MemoryMailbox as RoomHost>::Listener>,
        token: String,
        ends_with: Option<MailboxError>,
    }

    impl ::share::Mailbox for Scripted {
        type Channel = <::share::MemoryMailbox as ::share::Mailbox>::Channel;

        async fn allocate(&self) -> Result<(::share::Nameplate, Self::Channel), MailboxError> {
            self.inner.allocate().await
        }

        async fn open(&self, nameplate: ::share::Nameplate) -> Result<Self::Channel, MailboxError> {
            self.inner.open(nameplate).await
        }
    }

    impl RoomHost for Scripted {
        type Listener = ScriptedListener;

        async fn listen(&self, room: &str, token: Option<&str>, ttl: Duration) -> Result<ScriptedListener, MailboxError> {
            let _ = self.listens.send(tokio::time::Instant::now());
            let failure = {
                let mut failures = self.failures.lock().unwrap();
                (!failures.is_empty()).then(|| failures.remove(0))
            };
            if let Some(failure) = failure {
                return Err(failure);
            }
            let inner = self.inner.listen(room, token, ttl).await?;
            Ok(ScriptedListener { token: inner.token().to_owned(), inner: Some(inner), ends_with: None })
        }
    }

    impl ::share::Listener for ScriptedListener {
        fn token(&self) -> &str {
            &self.token
        }

        /// A listener that ends with an error is one the code server dropped, and a server that ran a room out forgot it.
        async fn next_knock(&mut self) -> Result<u32, MailboxError> {
            if let Some(error) = self.ends_with.take() {
                if let Some(inner) = self.inner.take() {
                    inner.release().await;
                }
                return Err(error);
            }
            self.inner.as_mut().expect("a listener that has not ended").next_knock().await
        }

        async fn meet(&mut self, visit: u32, nameplate: ::share::Nameplate) -> Result<(), MailboxError> {
            self.inner.as_mut().expect("a listener that has not ended").meet(visit, nameplate).await
        }

        async fn refuse(&mut self, visit: u32, why: RefuseWhy) -> Result<(), MailboxError> {
            self.inner.as_mut().expect("a listener that has not ended").refuse(visit, why).await
        }

        async fn release(self) {
            if let Some(inner) = self.inner {
                inner.release().await;
            }
        }
    }

    /// What a test sees of an invite host: the code server, the reports the task made, and the task.
    struct InviteRig {
        mailbox: Scripted,
        listens: tokio::sync::mpsc::UnboundedReceiver<tokio::time::Instant>,
        taken: tokio::sync::mpsc::UnboundedReceiver<bool>,
        sleeps: Arc<Mutex<Vec<Duration>>>,
        guard_rx: mpsc::Receiver<()>,
        wanted: Arc<AtomicBool>,
        stop: Option<oneshot::Sender<()>>,
        task: tokio::task::JoinHandle<()>,
        room: String,
    }

    /// Starts `invite_host` on a scripted code server. The first listener ends with `first_ends_with` as soon as the task asks it for a knock.
    async fn invite_rig(first_ends_with: Option<MailboxError>, failures: Vec<MailboxError>) -> InviteRig {
        let endpoint = Arc::new(::share::ShareEndpoint::bind(&::share::EndpointConfig::new(None).loopback()).await.unwrap());
        let invite = Invite::generate(endpoint.id());
        let room = invite.room();
        let (listens_tx, listens) = tokio::sync::mpsc::unbounded_channel();
        let mailbox = Scripted { inner: ::share::MemoryMailbox::default(), listens: listens_tx, failures: Arc::new(Mutex::new(failures)) };
        let inner = mailbox.inner.listen(&room, None, Duration::from_secs(3600)).await.unwrap();
        let listener = ScriptedListener { token: inner.token().to_owned(), inner: Some(inner), ends_with: first_ends_with };

        let (reports, received) = std::sync::mpsc::sync_channel(64);
        let wanted = Arc::new(AtomicBool::new(true));
        let (taken_tx, taken) = tokio::sync::mpsc::unbounded_channel();
        let answer_with = wanted.clone();
        std::thread::spawn(move || {
            while let Ok(report) = received.recv() {
                match report {
                    Report::LinkWanted { reply, .. } => {
                        let _ = reply.send(answer_with.load(Ordering::SeqCst));
                    }
                    Report::LinkTaken { taken, .. } => {
                        let _ = taken_tx.send(taken);
                    }
                    Report::Knock { reply, .. } => {
                        let _ = reply.send(Ok(()));
                    }
                    _ => {}
                }
            }
        });
        let (guard, guard_rx) = mpsc::channel(1);
        let sleeps = Arc::new(Mutex::new(Vec::new()));
        let recorded = sleeps.clone();
        let sleep: Sleep = Arc::new(move |wait| {
            recorded.lock().unwrap().push(wait);
            Box::pin(std::future::ready(()))
        });
        let allowed = Arc::new(Allowlist::new(&endpoint));
        let host = InviteHost { endpoint, allowed, mailbox: mailbox.clone(), invite, share: "sh-1".into(), reports, guard, sleep };
        let (stop, stopped) = oneshot::channel();
        // Paused only now: binding the endpoint needs the real clock.
        tokio::time::pause();
        let task = tokio::spawn(invite_host(host, listener, Duration::from_secs(3600), stopped));
        InviteRig { mailbox, listens, taken, sleeps, guard_rx, wanted, stop: Some(stop), task, room }
    }

    #[tokio::test]
    async fn a_room_that_ran_out_is_taken_back_at_once_and_a_failed_listen_waits_two_seconds_doubling_to_a_minute() {
        let failures = vec![MailboxError::Unreachable("down".into()); 7];
        let mut rig = invite_rig(Some(MailboxError::Expired), failures).await;
        for _ in 0..8 {
            rig.listens.recv().await.expect("the task listens again");
        }
        let seconds: Vec<u64> = rig.sleeps.lock().unwrap().iter().map(Duration::as_secs).collect();
        assert_eq!(seconds, [0, 2, 4, 8, 16, 32, 60, 60], "the waits the task asked for, one before each listen");
        rig.task.abort();
    }

    #[tokio::test]
    async fn ending_the_task_stops_a_pairing_that_is_in_flight() {
        let mut rig = invite_rig(None, Vec::new()).await;
        // The endpoint keeps timers of its own on this runtime, so a paused clock jumps from one to the next whenever the runtime waits on
        // the report thread or a socket: under load it passed INVITE_PAIR_WAIT before the pairing started. Only the real clock measures the stop.
        tokio::time::resume();
        let start = std::time::Instant::now();
        rig.mailbox.inner.knock(&rig.room).await.expect("the host answers the knock with a nameplate");
        let _ = rig.stop.take().unwrap().send(());
        rig.task.await.unwrap();
        assert!(rig.guard_rx.recv().await.is_none(), "the pairing let go of its guard");
        assert!(start.elapsed() < INVITE_PAIR_WAIT, "it was stopped, not left to run out its own time");
    }

    #[test]
    fn a_failed_listen_waits_two_seconds_doubling_to_a_minute() {
        let mut wait = Duration::ZERO;
        let waits: Vec<u64> = (0..8)
            .map(|_| {
                wait = next_wait(wait);
                wait.as_secs()
            })
            .collect();
        assert_eq!(waits, [2, 4, 8, 16, 32, 60, 60, 60]);
    }

    #[tokio::test]
    async fn a_room_someone_else_took_is_reported_taken_and_reported_free_when_the_host_gets_it_back() {
        let mut rig = invite_rig(Some(MailboxError::Closed), vec![MailboxError::Unknown, MailboxError::Unknown]).await;
        assert!(rig.taken.recv().await.unwrap(), "the first Unknown says the room is taken");
        assert!(rig.taken.recv().await.unwrap());
        assert!(!rig.taken.recv().await.unwrap(), "the room came back");
        let _ = rig.stop.take().unwrap().send(());
        rig.task.await.unwrap();
    }

    #[tokio::test]
    async fn a_link_that_is_off_does_not_take_its_room_back_when_the_room_runs_out() {
        let mut rig = invite_rig(Some(MailboxError::Expired), Vec::new()).await;
        rig.wanted.store(false, Ordering::SeqCst);
        rig.task.await.unwrap();
        assert!(rig.listens.try_recv().is_err(), "no listen after the link went off");
    }

    #[tokio::test]
    async fn a_stopped_task_gives_its_room_back_to_the_code_server_before_it_ends() {
        let mut rig = invite_rig(None, Vec::new()).await;
        let _ = rig.stop.take().unwrap().send(());
        rig.task.await.unwrap();
        assert!(rig.mailbox.inner.listen(&rig.room, None, Duration::from_secs(60)).await.is_ok(), "the room is free for a new listener with no token");
    }

    #[test]
    fn a_pairing_that_timed_out_before_the_guest_said_a_word_is_nobody_s_fault_and_a_quiet_guest_is() {
        assert!(!guest_fault(&PairError::Unopened));
        assert!(!guest_fault(&PairError::Mailbox(MailboxError::Closed)));
        assert!(guest_fault(&PairError::Timeout));
        assert!(guest_fault(&PairError::WrongCode));
    }
}
