//! What a link's transports have read and the link has not applied yet. Both streams of a link share one queue.
//! It is bounded: a full queue stops the readers, so a machine that sends faster than this hub applies waits on its
//! own pipe and does not fill the hub's memory.

use std::sync::mpsc::{Receiver, RecvTimeoutError, SendError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use super::relay::{Input, Line};
use crate::lock;

/// Two of the longest lines the protocol allows.
const MAX_BYTES: usize = 2 * ktrlr_proto::MAX_LINE;
/// A line costs memory beside its bytes, so short ones are counted too.
const MAX_LINES: usize = 4096;

#[derive(Default)]
struct Room {
    bytes: usize,
    lines: usize,
    /// How many sends have started, and how many of them have gone in. They go in in the order they came: a long call
    /// reply would otherwise wait for as long as events that are shorter keep coming.
    came: u64,
    entered: u64,
    closed: bool,
}

impl Room {
    /// An empty queue takes any line: replacing invalid UTF-8 can make one longer than MAX_BYTES.
    fn fits(&self, size: usize) -> bool {
        self.lines == 0 || (self.lines < MAX_LINES && self.bytes + size <= MAX_BYTES)
    }
}

#[derive(Default)]
struct Shared {
    room: Mutex<Room>,
    changed: Condvar,
}

#[derive(Clone)]
pub(super) struct Sink {
    lines: Sender<Input>,
    shared: Arc<Shared>,
}

pub(super) struct Inbox {
    lines: Receiver<Input>,
    shared: Arc<Shared>,
}

pub(super) fn queue() -> (Sink, Inbox) {
    let (tx, rx) = channel();
    let shared = Arc::new(Shared::default());
    (Sink { lines: tx, shared: Arc::clone(&shared) }, Inbox { lines: rx, shared })
}

fn size(input: &Input) -> usize {
    match &input.line {
        Line::Text(text) => text.len(),
        Line::Eof => 0,
    }
}

impl Sink {
    /// Waits until the queue has room and every earlier send is in. Fails once the inbox is gone, also when that happens during the wait.
    pub(super) fn send(&self, input: Input) -> Result<(), SendError<Input>> {
        let size = size(&input);
        let mut room = lock(&self.shared.room);
        let turn = room.came;
        room.came += 1;
        while !room.closed && (room.entered != turn || !room.fits(size)) {
            room = self.shared.changed.wait(room).unwrap_or_else(|e| e.into_inner());
        }
        if room.closed {
            return Err(SendError(input));
        }
        room.entered += 1;
        room.bytes += size;
        room.lines += 1;
        self.shared.changed.notify_all();
        // Under the lock, so the lines are in the channel in the order of their turns.
        self.lines.send(input)
    }
}

impl Inbox {
    pub(super) fn recv_timeout(&self, timeout: Duration) -> Result<Input, RecvTimeoutError> {
        let input = self.lines.recv_timeout(timeout)?;
        let mut room = lock(&self.shared.room);
        room.bytes -= size(&input);
        room.lines -= 1;
        self.shared.changed.notify_all();
        Ok(input)
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        lock(&self.shared.room).closed = true;
        self.shared.changed.notify_all();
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

    /// Sends `input` on a thread, waits until that send has its place in the order, and returns the result when it comes.
    fn send_beside(sink: &Sink, input: Input) -> Receiver<bool> {
        let (done, sent) = channel();
        let came = || lock(&sink.shared.room).came;
        let before = came();
        let sender = sink.clone();
        std::thread::spawn(move || done.send(sender.send(input).is_ok()));
        test_support::wait_for("the send to start", || came() > before);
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

    #[test]
    fn both_streams_end_with_the_inbox_when_both_wait() {
        let (sink, inbox) = queue();
        sink.send(text(MAX_BYTES)).unwrap();
        let waiting = [send_beside(&sink, text(1)), send_beside(&sink, text(1))];
        assert!(waiting.iter().all(still_waits));
        drop(inbox);
        for sent in waiting {
            assert_eq!(sent.recv_timeout(PATIENCE), Ok(false));
        }
    }

    #[test]
    fn a_long_reply_goes_in_before_the_events_that_came_after_it() {
        let (sink, inbox) = queue();
        let event = MAX_BYTES / 32;
        for _ in 0..32 {
            sink.send(text(event)).unwrap();
        }
        let reply = send_beside(&sink, Input { stream: Stream::Call, line: Line::Text("x".repeat(5 * event)) });
        let later = send_beside(&sink, text(event));
        for taken in 1..=4 {
            assert!(inbox.recv_timeout(PATIENCE).is_ok());
            assert!(still_waits(&reply), "{taken} events make no room for the reply");
            assert!(still_waits(&later), "the event waits for its turn behind the reply");
        }
        assert!(inbox.recv_timeout(PATIENCE).is_ok());
        assert_eq!(reply.recv_timeout(PATIENCE), Ok(true));
        assert!(inbox.recv_timeout(PATIENCE).is_ok());
        assert_eq!(later.recv_timeout(PATIENCE), Ok(true));
    }
}
