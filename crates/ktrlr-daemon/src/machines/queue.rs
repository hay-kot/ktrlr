//! What a link's transports have read and the link has not applied yet. Both streams of a link share one queue.
//! It is bounded: a full queue stops the readers, so a machine that sends faster than this hub applies waits on its
//! own pipe and does not fill the hub's memory.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SendError, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use super::relay::{Input, Line};
use crate::lock;

/// Two of the longest lines the protocol allows.
const MAX_BYTES: usize = 2 * ktrlr_proto::MAX_LINE;
/// A line costs memory beside its bytes, so short ones are counted too.
const MAX_LINES: usize = 4096;

#[derive(Default)]
struct Held {
    bytes: Mutex<usize>,
    freed: Condvar,
    closed: AtomicBool,
}

#[derive(Clone)]
pub(super) struct Sink {
    lines: SyncSender<Input>,
    held: Arc<Held>,
}

pub(super) struct Inbox {
    lines: Receiver<Input>,
    held: Arc<Held>,
}

pub(super) fn queue() -> (Sink, Inbox) {
    let (tx, rx) = sync_channel(MAX_LINES);
    let held = Arc::new(Held::default());
    (Sink { lines: tx, held: Arc::clone(&held) }, Inbox { lines: rx, held })
}

fn size(input: &Input) -> usize {
    match &input.line {
        Line::Text(text) => text.len(),
        Line::Eof => 0,
    }
}

impl Sink {
    /// Waits until the queue has room. Fails once the inbox is gone, also when that happens during the wait.
    pub(super) fn send(&self, input: Input) -> Result<(), SendError<Input>> {
        let size = size(&input);
        let mut bytes = lock(&self.held.bytes);
        // An empty queue takes any line: replacing invalid UTF-8 can make one longer than MAX_BYTES.
        while *bytes > 0 && *bytes + size > MAX_BYTES && !self.held.closed.load(Ordering::SeqCst) {
            bytes = self.held.freed.wait(bytes).unwrap_or_else(|e| e.into_inner());
        }
        *bytes += size;
        drop(bytes);
        self.lines.send(input)
    }
}

impl Inbox {
    pub(super) fn recv_timeout(&self, timeout: Duration) -> Result<Input, RecvTimeoutError> {
        let input = self.lines.recv_timeout(timeout)?;
        *lock(&self.held.bytes) -= size(&input);
        self.held.freed.notify_all();
        Ok(input)
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        // Under the lock, or a sender between its check and its wait would miss the wake.
        let _bytes = lock(&self.held.bytes);
        self.held.closed.store(true, Ordering::SeqCst);
        self.held.freed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};

    use super::*;
    use crate::machines::relay::Stream;

    const PATIENCE: Duration = Duration::from_secs(60);

    fn text(len: usize) -> Input {
        Input { stream: Stream::Events, line: Line::Text("x".repeat(len)) }
    }

    /// Sends `input` on a thread and returns the result when it comes.
    fn send_beside(sink: &Sink, input: Input) -> Receiver<bool> {
        let (done, sent) = channel();
        let sink = sink.clone();
        std::thread::spawn(move || done.send(sink.send(input).is_ok()));
        sent
    }

    fn still_waits(sent: &Receiver<bool>) -> bool {
        sent.recv_timeout(Duration::from_millis(100)).is_err() // timing: a send that waits never answers
    }

    #[test]
    fn a_full_queue_holds_the_sender_until_a_line_is_taken() {
        for (count, len) in [(2, MAX_BYTES / 2), (MAX_LINES, 1)] {
            let (sink, inbox) = queue();
            for _ in 0..count {
                sink.send(text(len)).unwrap();
            }
            let sent = send_beside(&sink, text(len));
            assert!(still_waits(&sent), "{count} lines of {len} bytes fill it");
            assert!(inbox.recv_timeout(PATIENCE).is_ok());
            assert_eq!(sent.recv_timeout(PATIENCE), Ok(true));
        }
    }

    #[test]
    fn an_empty_queue_takes_a_line_over_the_limit() {
        let (sink, inbox) = queue();
        assert_eq!(send_beside(&sink, text(MAX_BYTES + 1)).recv_timeout(PATIENCE), Ok(true));
        assert!(inbox.recv_timeout(PATIENCE).is_ok());
    }

    #[test]
    fn a_sender_that_waits_ends_with_the_inbox() {
        for (count, len) in [(1, MAX_BYTES), (MAX_LINES, 1)] {
            let (sink, inbox) = queue();
            for _ in 0..count {
                sink.send(text(len)).unwrap();
            }
            let sent = send_beside(&sink, text(len));
            assert!(still_waits(&sent));
            drop(inbox);
            assert_eq!(sent.recv_timeout(PATIENCE), Ok(false));
        }
    }
}
