//! The host side of a share, as the network sees it: rows out, a guest's few messages in. Everything here runs on the share
//! runtime and knows nothing of the daemon's state: a task reports what happened through a channel, and the daemon thread
//! that reads it (`Shares::apply`) decides what it means under the state lock. The only thing a guest's frame can become
//! is a `Report`, which the thread matches on; no frame reaches a conversation or an op.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use ::share::wire::{GuestMsg, HostMsg, Row, RowEvent, RowKind, RowTool, RowToolStatus};
use ::share::{Code, EndpointId, Link, LinkError, LinkHandle, LinkReader, LinkWriter, PairError, PeerAddr, ShareEndpoint, ShareRuntime, pairing};
use ktrlr_ops::agent::conversation::{Item, ItemKind, ToolCall, ToolStatus};
use serde::Serialize;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

/// Frames a guest's queue holds. Past it the guest gets a fresh snapshot in place of the backlog.
pub(crate) const GUEST_QUEUE: usize = 256;

/// How long a link that dialed gets to send its hello.
const HELLO_WAIT: Duration = Duration::from_secs(10);

/// How long a host waits for a guest to close after the last frame: closing at once could cut that frame off.
const LINGER: Duration = Duration::from_secs(2);

/// The longest a pairing waits for the guest: the code server forgets the code then.
pub(crate) const PAIR_WAIT: Duration = Duration::from_secs(10 * 60);

/// Held by every task that reaches a guest. The engine waits for all of them to drop before it closes the endpoint.
pub(crate) type Guard = mpsc::Sender<()>;

/// What a task reports to the daemon thread that applies it.
pub(crate) enum Report {
    /// A guest paired with the share's code.
    Paired { share: String, endpoint: EndpointId, name: String, words: [String; 2] },
    /// The pairing ended without a guest: a wrong code, a code server that closed, or no address to share.
    PairFailed { share: String, why: String },
    /// A paired guest connected and sent its hello.
    Hello { endpoint: EndpointId, link: GuestLink },
    /// A guest's message, decoded and not yet checked.
    Guest { share: String, guest: u8, msg: GuestMsg },
    /// A guest's link ended. `broke`: it sent a frame that did not decode or was too large.
    LinkEnded { share: String, guest: u8, broke: bool },
    /// The guest's writer dropped its backlog: it needs a fresh snapshot.
    Resync { share: String, guest: u8 },
    /// Something ended: look whether the engine is still needed.
    Check,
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

/// What the daemon says to one guest, queued without waiting: a full queue marks the guest behind and the frame is dropped.
pub(crate) struct Outbox {
    frames: mpsc::Sender<HostMsg>,
    behind: Arc<AtomicBool>,
    last: Option<oneshot::Sender<Option<HostMsg>>>,
}

/// The receiving ends of an `Outbox`, which the writer task owns.
struct Queue {
    frames: mpsc::Receiver<HostMsg>,
    last: oneshot::Receiver<Option<HostMsg>>,
    behind: Arc<AtomicBool>,
}

impl Outbox {
    fn new(capacity: usize) -> (Outbox, Queue) {
        let (frames, rx) = mpsc::channel(capacity);
        let (last, final_frame) = oneshot::channel();
        let behind = Arc::new(AtomicBool::new(false));
        (Outbox { frames, behind: behind.clone(), last: Some(last) }, Queue { frames: rx, last: final_frame, behind })
    }

    pub(crate) fn push(&self, msg: HostMsg) {
        if self.frames.try_send(msg).is_err() {
            self.behind.store(true, Ordering::SeqCst);
        }
    }

    /// Sends `last` ahead of whatever is queued, then closes the connection. Nothing more goes out after it.
    pub(crate) fn finish(&mut self, last: Option<HostMsg>) {
        if let Some(sender) = self.last.take() {
            let _ = sender.send(last);
        }
    }
}

/// Starts the writer and reader tasks of a connected guest and returns the way to talk to the writer.
pub(crate) fn serve(runtime: &ShareRuntime, share: &str, guest: u8, link: GuestLink, reports: Sender<Report>, guard: Guard) -> Outbox {
    let (outbox, queue) = Outbox::new(GUEST_QUEUE);
    let GuestLink { handle, writer, reader } = link;
    runtime.spawn(write_loop(writer, handle, queue, reports.clone(), share.to_owned(), guest, guard.clone()));
    runtime.spawn(read_loop(reader, reports, share.to_owned(), guest, guard));
    outbox
}

async fn write_loop(mut writer: LinkWriter, handle: LinkHandle, mut queue: Queue, reports: Sender<Report>, share: String, guest: u8, _guard: Guard) {
    loop {
        tokio::select! {
            biased;
            last = &mut queue.last => {
                if let Ok(Some(msg)) = last
                    && writer.send(&msg).await.is_ok()
                {
                    let _ = timeout(LINGER, handle.closed()).await;
                }
                break;
            }
            frame = queue.frames.recv() => {
                let Some(frame) = frame else { break };
                if writer.send(&frame).await.is_err() {
                    break;
                }
                if queue.behind.swap(false, Ordering::SeqCst) {
                    while queue.frames.try_recv().is_ok() {}
                    let _ = reports.send(Report::Resync { share: share.clone(), guest });
                }
            }
        }
    }
    handle.close("done");
}

async fn read_loop(mut reader: LinkReader, reports: Sender<Report>, share: String, guest: u8, _guard: Guard) {
    loop {
        match reader.recv::<GuestMsg>().await {
            Ok(msg) => {
                if reports.send(Report::Guest { share: share.clone(), guest, msg }).is_err() {
                    return;
                }
            }
            Err(error) => {
                let broke = matches!(error, LinkError::Decode(_) | LinkError::FrameTooLarge(_));
                let _ = reports.send(Report::LinkEnded { share, guest, broke });
                return;
            }
        }
    }
}

/// Takes every connection the endpoint accepts, waits for its hello, and hands it to the daemon thread. A link that does not
/// say hello at once, or says something else first, is closed.
pub(crate) async fn accept_loop(endpoint: Arc<ShareEndpoint>, reports: Sender<Report>, guard: Guard) {
    while let Ok(link) = endpoint.accept().await {
        tokio::spawn(first_frame(link, reports.clone(), guard.clone()));
    }
}

async fn first_frame(mut link: Link, reports: Sender<Report>, _guard: Guard) {
    let hello = timeout(HELLO_WAIT, link.recv::<GuestMsg>()).await;
    match hello {
        Ok(Ok(msg @ GuestMsg::Hello { .. })) if msg.validate().is_ok() => {
            let endpoint = link.peer();
            let (handle, writer, reader) = link.split();
            let link = GuestLink { handle, writer, reader };
            if let Err(lost) = reports.send(Report::Hello { endpoint, link }) {
                let Report::Hello { link, .. } = lost.0 else { return };
                link.close("the host is gone");
            }
        }
        _ => link.close("expected a hello"),
    }
}

/// Pairs with the guest who types `code`: shares this endpoint's address through the code server, then lets the guest's endpoint
/// id in. The id is allowed here, before the report, so a guest that dials at once is not turned away.
pub(crate) async fn pair_host<C: ::share::MailboxChannel>(endpoint: Arc<ShareEndpoint>, channel: C, code: Code, share: String, reports: Sender<Report>) {
    let paired = async {
        let me: PeerAddr = endpoint.addr().await.map_err(|e| e.to_string())?;
        pairing::host(channel, &code, &me, PAIR_WAIT).await.map_err(|e: PairError| e.to_string())
    }
    .await;
    let report = match paired {
        Ok(paired) => {
            endpoint.allow(paired.peer.id());
            Report::Paired { share, endpoint: paired.peer.id(), name: paired.peer_name.unwrap_or_default(), words: paired.check_words }
        }
        Err(why) => Report::PairFailed { share, why },
    };
    let _ = reports.send(report);
}

/// What a guest is allowed to see of one conversation entry. The wire row is the share crate's own type, so an entry's new field
/// never reaches a guest until it is mapped here: images, attachments, files the host's agent wrote its output to, a message the
/// agent never took and the agent's todo list stay with the host.
pub(crate) fn row_of(item: &Item) -> Row {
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
        text: item.text.clone(),
        tool: item.tool.as_ref().map(tool_of),
        event: item.event.as_ref().map(|event| RowEvent { kind: word(&event.kind), summary: event.summary.clone(), failed: event.failed }),
        streaming: item.streaming,
        parent: item.parent.clone(),
    }
}

fn tool_of(tool: &ToolCall) -> RowTool {
    RowTool {
        name: tool.name.clone(),
        kind: tool.kind.as_ref().map(word),
        input: tool.input.clone(),
        output: tool.output.clone(),
        status: match tool.status {
            ToolStatus::Running => RowToolStatus::Running,
            ToolStatus::Asking => RowToolStatus::Asking,
            ToolStatus::Done => RowToolStatus::Done,
            ToolStatus::Failed => RowToolStatus::Failed,
            ToolStatus::Denied => RowToolStatus::Denied,
            ToolStatus::Lost => RowToolStatus::Lost,
        },
    }
}

/// An enum's name on the wire (`shell`, `interrupted`), as serde writes it.
fn word<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use ktrlr_ops::agent::conversation::{BackgroundStatus, BackgroundTask, EventKind, HarnessEvent, ImageRef, NotSent, TodoStatus, TodoStep, ToolKind};
    use serde_json::{Value, json};

    use super::*;

    fn item(id: &str, kind: ItemKind) -> Item {
        Item { id: id.into(), kind, text: String::new(), tool: None, event: None, images: Vec::new(), streaming: false, started_at: Some(1), ended_at: Some(2), parent: None, not_sent: None }
    }

    #[test]
    fn a_user_entry_keeps_its_text_and_loses_its_images_and_what_the_agent_never_took() {
        let mut user = item("u1", ItemKind::User);
        user.text = "make a file".into();
        user.images = vec![ImageRef { id: "img1".into(), name: "shot.png".into(), media_type: "image/png".into(), path: Some("/home/host/shot.png".into()), available: true }];
        user.not_sent = Some(NotSent { reason: "the agent stopped".into(), hint: Some("send it again".into()), text: "make a file".into(), attachments: vec!["/home/host/secret.txt".into()] });
        let row = serde_json::to_value(row_of(&user)).unwrap();
        assert_eq!(row, json!({"id": "u1", "kind": "user", "text": "make a file"}));
        let text = row.to_string();
        for private in ["img1", "shot.png", "/home/host", "secret.txt", "the agent stopped", "images", "not_sent", "attachments", "started_at"] {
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
        });
        let row = serde_json::to_value(row_of(&shell)).unwrap();
        assert_eq!(
            row,
            json!({"id": "t1", "kind": "tool", "tool": {"name": "Bash", "kind": "shell", "input": {"command": "ls"}, "output": "a.txt", "status": "asking"}, "streaming": true, "parent": "agent-1"})
        );
        let text = row.to_string();
        for private in ["r1", "private plan", "tokens", "b1.output", "/home/host"] {
            assert!(!text.contains(private), "{private} reached the row: {text}");
        }
    }

    #[test]
    fn an_event_entry_carries_its_kind_summary_and_failure() {
        let mut event = item("e1", ItemKind::Event);
        event.event = Some(HarnessEvent { kind: EventKind::Task, summary: "Background command failed".into(), failed: true });
        let row: Value = serde_json::to_value(row_of(&event)).unwrap();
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
        assert_eq!(queue.frames.try_recv().unwrap(), status(true));
        assert_eq!(queue.frames.try_recv().unwrap(), status(false));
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
}
