//! What the daemon writes to an agent's stdin: its pipe, or a hosted agent's FIFO. A thread of its own does the writes, so
//! nobody waits on an agent that stopped reading. A record larger than the pipe holds (a message with an image) would
//! otherwise block the send for good, and Stop behind it. The daemon holds a FIFO's read end too, so the agent's death does
//! not fail a write to it: only `AgentInput::close` or the writer's own limit ends it (t-j330meef).

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::Value;

use super::host::Link;
use crate::lock;

/// How much goes out at once: each piece the agent takes counts as a sign that it reads.
const PIECE: usize = 8 * 1024;
/// How often a blocked write looks whether it should give up.
const LOOK: Duration = Duration::from_millis(50);
/// How long a writer gets to give a record up. Only a blocking pipe (Windows) takes longer, until its agent ends.
const LET_GO: Duration = Duration::from_secs(1);

/// How long a wait for the agent lasts. An agent shows that it reads when it answers a record or makes room in a full pipe.
/// Until then it may only be slow to start (pi on a loaded Mac takes many seconds), and what it "took" is the pipe's buffer.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    /// For an agent that reads: how long it may take nothing.
    pub reads: Duration,
    /// For one that has not read yet, from when the record was queued.
    pub starts: Duration,
    /// For one that has read before: how long a record that went in whole may wait unread while the agent says nothing.
    pub unread: Duration,
}

impl Limits {
    pub(super) fn both(limit: Duration) -> Limits {
        Limits { reads: limit, starts: limit, unread: limit }
    }
}

/// Why a record did not reach the agent whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Undelivered {
    /// The agent read nothing for the whole limit.
    Stalled,
    /// The agent's process was ended, or ended itself.
    Closed,
    Broken(String),
}

impl Undelivered {
    pub(super) fn error(&self) -> RpcError {
        match self {
            Undelivered::Stalled => {
                RpcError::new(ErrorKind::Unavailable, "the agent does not read its input").hint("stop it with conversation.interrupt; the next message starts it again with its conversation")
            }
            Undelivered::Closed => RpcError::new(ErrorKind::Unavailable, "the agent ended before it read this"),
            Undelivered::Broken(why) => RpcError::new(ErrorKind::Unavailable, format!("the agent's process does not take input: {why}")),
        }
    }
}

struct Record {
    /// None ends a torn line and sends nothing else.
    value: Option<Value>,
    /// The log offset its notes carry (`Link::noting_offset`), taken when it was made.
    at: u64,
    /// The person's message this record completes, by its item's id.
    message: Option<String>,
    fate: Arc<Fate>,
}

#[derive(Default)]
struct Fate {
    outcome: OnceLock<Result<(), Undelivered>>,
    /// How many bytes had gone into the pipe with the last one of this record.
    end: OnceLock<u64>,
    /// Nobody waits for it any more, so the writer must not begin or go on with it.
    given_up: AtomicBool,
}

struct Queue {
    records: VecDeque<Record>,
    writing: bool,
    closed: bool,
    /// The agent has read something, so it is past its start.
    reads: bool,
    /// The writer took a record and notes and encodes it. The agent has nothing new to read yet, so its silence does not
    /// count: a large record (an image) on a loaded machine or a slow disk took longer than a short read limit there.
    preparing: bool,
    /// When the agent last took a piece or first showed that it reads, when a record came to an idle writer, or when the
    /// writer began to prepare a record.
    moved: Instant,
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    put_in: AtomicU64,
    /// A FIFO's read end, only to count what waits in it. Never read from it: an agent that was told of input blocks for good when
    /// the input is gone.
    #[cfg(unix)]
    unread: Option<std::fs::File>,
}

impl Shared {
    /// How many of the first `end` bytes that went in the agent has not read. None when nothing tells, which is not the same as none.
    #[cfg(unix)]
    fn unread_before(&self, end: u64) -> Option<u64> {
        use std::os::fd::AsRawFd;
        // Before the count: a write between the two makes the record look unread for a moment, never read.
        let behind = self.put_in.load(Ordering::SeqCst).saturating_sub(end);
        let mut count: libc::c_int = -1;
        // SAFETY: FIONREAD writes one int, for a descriptor this keeps open.
        let answer = unsafe { libc::ioctl(self.unread.as_ref()?.as_raw_fd(), libc::FIONREAD, &mut count) };
        if answer == 0 { Some(u64::try_from(count).ok()?.saturating_sub(behind)) } else { None }
    }

    #[cfg(not(unix))]
    fn unread_before(&self, _: u64) -> Option<u64> {
        None
    }
}

/// An agent's stdin. It closes when the last holder lets go of it.
pub(super) struct AgentInput {
    shared: Arc<Shared>,
    link: Option<Link>,
    limits: Limits,
}

/// One record on its way to the agent.
#[derive(Clone)]
pub(super) struct Ticket {
    shared: Arc<Shared>,
    fate: Arc<Fate>,
    queued: Instant,
}

impl AgentInput {
    /// `torn`: the pipe may hold the start of a line an earlier daemon did not finish, so the first write ends that line.
    pub(super) fn new(#[cfg_attr(not(unix), allow(unused_mut))] mut pipe: Pipe, link: Option<Link>, torn: bool, limits: Limits) -> io::Result<AgentInput> {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue { records: VecDeque::new(), writing: false, closed: false, reads: false, preparing: false, moved: Instant::now() }),
            wake: Condvar::new(),
            put_in: AtomicU64::new(0),
            #[cfg(unix)]
            unread: pipe.unread.take(),
        });
        let (writer, notes) = (Arc::clone(&shared), link.clone());
        std::thread::Builder::new().name("conversation-input".into()).spawn(move || write_all(&writer, pipe, notes.as_ref(), torn))?;
        Ok(AgentInput { shared, link, limits })
    }

    /// Queues `record` and returns at once, so it may run under the state lock. `message` is the item of the person's
    /// message the record completes.
    pub(super) fn push(&self, record: &Value, message: Option<&str>) -> Ticket {
        self.queue(Some(record.clone()), message)
    }

    /// Ends the line an earlier daemon left torn.
    pub(super) fn mend(&self) -> Ticket {
        self.queue(None, None)
    }

    /// Queues `record` and waits until the agent's pipe has it whole.
    pub(super) fn write(&self, record: &Value) -> Result<(), RpcError> {
        self.push(record, None).wait(Limits::both(self.limits.reads)).map_err(|refused| match refused {
            Undelivered::Stalled if !self.reads() => RpcError::new(ErrorKind::Unavailable, "the agent is still starting").hint("try again once it has started"),
            refused => refused.error(),
        })
    }

    pub(super) fn limits(&self) -> Limits {
        self.limits
    }

    /// The agent answered something, so it reads: from here its silence counts.
    pub(super) fn has_read(&self) {
        has_read(&self.shared);
    }

    /// Whether the agent has read anything yet.
    pub(super) fn reads(&self) -> bool {
        lock(&self.shared.queue).reads
    }

    /// Waits until the agent has read something.
    pub(super) fn started(&self, within: Duration) -> Result<(), Undelivered> {
        let deadline = Instant::now() + within;
        let mut queue = lock(&self.shared.queue);
        loop {
            if queue.reads {
                return Ok(());
            }
            if queue.closed {
                return Err(Undelivered::Closed);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Undelivered::Stalled);
            }
            queue = self.shared.wake.wait_timeout(queue, left).unwrap_or_else(std::sync::PoisonError::into_inner).0;
        }
    }

    /// Refuses what is queued, stops the write that runs and closes the pipe.
    pub(super) fn close(&self) {
        lock(&self.shared.queue).closed = true;
        self.shared.wake.notify_all();
    }

    fn queue(&self, value: Option<Value>, message: Option<&str>) -> Ticket {
        let fate = Arc::new(Fate::default());
        let at = self.link.as_ref().map_or(0, Link::noting_offset);
        let mut queue = lock(&self.shared.queue);
        if queue.closed {
            let _ = fate.outcome.set(Err(Undelivered::Closed));
        } else {
            if queue.records.is_empty() && !queue.writing {
                queue.moved = Instant::now();
            }
            queue.records.push_back(Record { value, at, message: message.map(str::to_owned), fate: Arc::clone(&fate) });
        }
        drop(queue);
        self.shared.wake.notify_all();
        Ticket { shared: Arc::clone(&self.shared), fate, queued: Instant::now() }
    }
}

fn has_read(shared: &Shared) {
    let mut queue = lock(&shared.queue);
    if !queue.reads {
        queue.reads = true;
        queue.moved = Instant::now();
        drop(queue);
        shared.wake.notify_all();
    }
}

impl Drop for AgentInput {
    fn drop(&mut self) {
        self.close();
    }
}

/// Waits until all of one message's records went in. When one does not, none of the later ones may go either: the message
/// counts as not sent.
pub(super) fn wait_all(tickets: &[Ticket], limits: Limits) -> Result<(), Undelivered> {
    (0..tickets.len()).try_for_each(|n| tickets[n].wait_before(&tickets[n..], limits))
}

impl Ticket {
    fn written(&self) -> bool {
        matches!(self.fate.outcome.get(), Some(Ok(())))
    }

    /// Whether the agent has the record. Where nothing counts what it read (a child's own pipe, Windows), whether the record went in.
    pub(super) fn arrived(&self) -> bool {
        self.written() && self.unread().is_none_or(|unread| unread == 0)
    }

    /// How many bytes up to the record's end the agent has not read. None when nothing tells.
    pub(super) fn unread(&self) -> Option<u64> {
        self.fate.end.get().and_then(|end| self.shared.unread_before(*end))
    }

    /// Waits until the record went in whole, or gives it up once the agent has read nothing for as long as `limits` says.
    pub(super) fn wait(&self, limits: Limits) -> Result<(), Undelivered> {
        self.wait_before(std::slice::from_ref(self), limits)
    }

    fn wait_before(&self, rest: &[Ticket], limits: Limits) -> Result<(), Undelivered> {
        let mut queue = lock(&self.shared.queue);
        let mut until: Option<Instant> = None;
        loop {
            if let Some(outcome) = self.fate.outcome.get() {
                return outcome.clone();
            }
            let left = match until {
                Some(until) => until.saturating_duration_since(Instant::now()),
                None if queue.preparing => limits.starts.saturating_sub(queue.moved.elapsed()),
                None if queue.reads => limits.reads.saturating_sub(queue.moved.elapsed()),
                None => limits.starts.saturating_sub(self.queued.elapsed()),
            };
            if left.is_zero() {
                if until.is_some() {
                    return Err(Undelivered::Stalled);
                }
                // The writer decides, not this thread: it alone knows whether the last piece just went.
                rest.iter().for_each(|ticket| ticket.fate.given_up.store(true, Ordering::SeqCst));
                until = Some(Instant::now() + LET_GO);
                continue;
            }
            queue = self.shared.wake.wait_timeout(queue, left).unwrap_or_else(std::sync::PoisonError::into_inner).0;
        }
    }
}

fn write_all(shared: &Shared, mut pipe: Pipe, link: Option<&Link>, mut torn: bool) {
    while let Some(record) = next(shared) {
        if let (Some(link), Some(value), false) = (link, &record.value, record.fate.given_up.load(Ordering::SeqCst)) {
            // Before it goes: its replies can only come after.
            link.note_sent(value, record.at);
        }
        let outcome = put(shared, &mut pipe, &record, &mut torn);
        let whole = outcome.is_ok();
        let mut queue = lock(&shared.queue);
        queue.writing = false;
        let _ = record.fate.outcome.set(outcome);
        drop(queue);
        shared.wake.notify_all();
        // After the outcome: a slow disk must not make a record that went in look stalled.
        if let (Some(link), Some(_), true) = (link, &record.value, whole) {
            link.note_wrote(record.at, record.message.as_deref());
        }
    }
    // Under the lock, as above: a waiter between its look at the outcome and its wait would miss the wake.
    let mut queue = lock(&shared.queue);
    for record in queue.records.drain(..) {
        let _ = record.fate.outcome.set(Err(Undelivered::Closed));
    }
    drop(queue);
    shared.wake.notify_all();
}

/// The next record, once there is one; None when the input closed.
fn next(shared: &Shared) -> Option<Record> {
    let mut queue = lock(&shared.queue);
    loop {
        if queue.closed {
            return None;
        }
        if let Some(record) = queue.records.pop_front() {
            queue.writing = true;
            queue.preparing = true;
            queue.moved = Instant::now();
            return Some(record);
        }
        queue = shared.wake.wait(queue).unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

/// Writes one record as a line. `torn` says whether the pipe holds the start of a line that was given up: the next
/// record ends it first, so the agent drops one bad line instead of reading two records as one.
fn put(shared: &Shared, pipe: &mut Pipe, record: &Record, torn: &mut bool) -> Result<(), Undelivered> {
    let mut line = Vec::new();
    match &record.value {
        Some(value) => {
            line.extend(torn.then_some(b'\n'));
            serde_json::to_writer(&mut line, value).expect("a record is JSON");
            line.push(b'\n');
        }
        // A full pipe can have room for one more byte. A whole piece goes in only once the agent took some, so this going
        // through shows that it reads. The blanks join the torn line, which is dropped anyway.
        None => {
            line.resize(PIECE, b' ');
            line.push(b'\n');
        }
    }
    let mut queue = lock(&shared.queue);
    queue.preparing = false;
    queue.moved = Instant::now();
    drop(queue);
    shared.wake.notify_all();
    let mut gone = 0;
    let mut full = false;
    let refused = loop {
        if gone == line.len() {
            *torn = false;
            let _ = record.fate.end.set(shared.put_in.load(Ordering::SeqCst));
            return Ok(());
        }
        // Looked at before each piece: a record nobody waits for any more must not go out later behind their back.
        if lock(&shared.queue).closed {
            break Undelivered::Closed;
        }
        if record.fate.given_up.load(Ordering::SeqCst) {
            break Undelivered::Stalled;
        }
        match pipe.write(&line[gone..line.len().min(gone + PIECE)]) {
            Ok(0) => break Undelivered::Broken("it closed its input".to_owned()),
            Ok(n) => {
                gone += n;
                shared.put_in.fetch_add(n as u64, Ordering::SeqCst);
                if std::mem::take(&mut full) {
                    has_read(shared);
                }
                lock(&shared.queue).moved = Instant::now();
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                full = true;
                pipe.wait_for_room();
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => break Undelivered::Broken(e.to_string()),
        }
    };
    *torn |= gone > 0;
    Err(refused)
}

/// The end the daemon writes to. On Unix a full pipe answers at once instead of blocking, so a write can be given up.
/// Windows has no such mode for a child's stdin: there a blocked write ends with its agent.
pub(super) struct Pipe {
    to: Box<dyn Write + Send>,
    #[cfg(unix)]
    fd: std::os::fd::RawFd,
    #[cfg(unix)]
    unread: Option<std::fs::File>,
}

impl Pipe {
    #[cfg(unix)]
    pub(super) fn new(to: impl Write + std::os::fd::AsRawFd + Send + 'static) -> io::Result<Pipe> {
        let fd = to.as_raw_fd();
        // SAFETY: fcntl reads and sets the flags of a descriptor `to` keeps open.
        let set = unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            flags >= 0 && libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0
        };
        if !set {
            return Err(io::Error::last_os_error());
        }
        Ok(Pipe { to: Box::new(to), fd, unread: None })
    }

    /// The FIFO at `path`, open in `to`. The count needs a descriptor that is open for reading only: macOS answers 0 on one that is
    /// open for both, whatever waits in the FIFO. Without that descriptor the pipe works, but nothing tells what was read.
    #[cfg(unix)]
    pub(super) fn fifo(to: std::fs::File, path: &std::path::Path) -> io::Result<Pipe> {
        use std::os::unix::fs::OpenOptionsExt;
        let unread = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path);
        let unread = unread.inspect_err(|e| tracing::warn!(path = %path.display(), "cannot tell what the agent reads: {e}")).ok();
        Ok(Pipe { unread, ..Pipe::new(to)? })
    }

    #[cfg(not(unix))]
    pub(super) fn fifo(to: std::fs::File, _: &std::path::Path) -> io::Result<Pipe> {
        Pipe::new(to)
    }

    #[cfg(not(unix))]
    pub(super) fn new(to: impl Write + Send + 'static) -> io::Result<Pipe> {
        Ok(Pipe { to: Box::new(to) })
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.to.write(bytes)
    }

    fn wait_for_room(&self) {
        #[cfg(unix)]
        {
            let mut poll = libc::pollfd { fd: self.fd, events: libc::POLLOUT, revents: 0 };
            // SAFETY: one pollfd, for a descriptor this pipe keeps open.
            unsafe { libc::poll(&mut poll, 1, LOOK.as_millis() as libc::c_int) };
        }
        #[cfg(not(unix))]
        std::thread::sleep(LOOK);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::Read;
    use std::os::unix::net::UnixStream;

    use serde_json::json;

    use super::*;

    const LONG: Limits = Limits { reads: Duration::from_secs(60), starts: Duration::from_secs(60), unread: Duration::from_secs(60) };
    const SHORT: Limits = Limits { reads: Duration::from_millis(100), starts: Duration::from_millis(100), unread: Duration::from_millis(100) };

    fn input(limits: Limits) -> (AgentInput, UnixStream) {
        let (ours, agents) = UnixStream::pair().unwrap();
        (AgentInput::new(Pipe::new(ours).unwrap(), None, false, limits).unwrap(), agents)
    }

    fn big() -> Value {
        json!({ "image": "x".repeat(4 * 1024 * 1024) })
    }

    /// Waits until the agent's end can read the start of a record. A record given up before its first piece went out leaves no
    /// torn line, so a test of the torn line waits here first: under load the writer may start only after the short limit.
    fn first_piece_out(agents: &impl std::os::fd::AsRawFd) {
        let mut fd = libc::pollfd { fd: agents.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd that lives for the call.
        let ready = unsafe { libc::poll(&mut fd, 1, 60_000) };
        assert_eq!(ready, 1, "the first piece of the record never went out");
    }

    /// The lines the agent reads until its input closes.
    fn lines(mut agents: UnixStream) -> Vec<String> {
        let mut text = String::new();
        agents.read_to_string(&mut text).unwrap();
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_record_in_a_fifo_arrived_once_the_agent_read_all_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("in");
        let name = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: a valid C string for the path.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let open = || std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let mut agents = open();
        agents.write_all(b"left by an earlier daemon\n").unwrap();
        let input = AgentInput::new(Pipe::fifo(open(), &path).unwrap(), None, false, LONG).unwrap();
        let sent = [1, 2].map(|n| input.push(&json!({ "n": n }), None));
        sent.iter().for_each(|ticket| ticket.wait(LONG).unwrap());
        let arrived = || [0, 1].map(|n| sent[n].arrived());
        let mut read = |bytes: usize| {
            first_piece_out(&agents);
            assert_eq!(agents.read(&mut vec![0; bytes]).unwrap(), bytes);
        };
        assert_eq!(arrived(), [false, false]);
        read("left by an earlier daemon\n".len());
        assert_eq!(arrived(), [false, false]);
        read(7);
        assert_eq!(arrived(), [false, false], "its last byte waits");
        read(1);
        assert_eq!(arrived(), [true, false]);
        read(8);
        assert_eq!(arrived(), [true, true]);
        assert!(!input.reads(), "only the agent's own answers and a full pipe say that");
    }

    #[test]
    fn a_pipe_that_cannot_be_counted_says_nothing_about_the_agent() {
        let (input, _agents) = input(LONG);
        let sent = input.push(&json!({ "n": 1 }), None);
        sent.wait(LONG).unwrap();
        assert_eq!(input.shared.unread_before(8), None, "unknown is not zero");
        assert!(sent.arrived(), "it went in, and nothing tells more here");
        assert!(!input.reads());
    }

    #[test]
    fn a_record_larger_than_the_pipe_goes_whole_to_an_agent_that_reads() {
        let (input, agents) = input(LONG);
        let reader = std::thread::spawn(move || lines(agents));
        input.write(&big()).unwrap();
        input.write(&json!({ "n": 2 })).unwrap();
        drop(input);
        let got = reader.join().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(serde_json::from_str::<Value>(&got[0]).unwrap(), big());
    }

    #[test]
    fn an_agent_that_reads_nothing_fails_the_record_and_everything_behind_it() {
        let (input, agents) = input(SHORT);
        let (first, second) = (input.push(&big(), None), input.push(&json!({ "n": 2 }), None));
        first_piece_out(&agents);
        assert_eq!(first.wait(input.limits()), Err(Undelivered::Stalled));
        assert!(!first.written());
        let _ = second.wait(input.limits());
        assert!(!second.written(), "it waits behind a torn line the agent does not read");
    }

    #[test]
    fn an_agent_that_has_not_read_yet_gets_the_time_to_start() {
        let (input, agents) = input(Limits { reads: Duration::from_millis(100), ..LONG });
        let first = input.push(&big(), None);
        // timing: nothing may give the record up in a window of several read limits.
        std::thread::sleep(Duration::from_millis(400));
        assert!(first.fate.outcome.get().is_none());
        assert!(!input.reads());
        let reader = std::thread::spawn(move || lines(agents));
        first.wait(LONG).unwrap();
        assert!(input.reads(), "room in a full pipe shows that it reads");
        drop(input);
        assert_eq!(reader.join().unwrap().len(), 1);
    }

    #[test]
    fn the_read_limit_counts_from_when_the_agent_first_read() {
        let (input, _agents) = input(Limits { reads: Duration::from_millis(100), ..LONG });
        let stuck = input.push(&big(), None);
        // timing: longer than the read limit, which must not have begun.
        std::thread::sleep(Duration::from_millis(200));
        input.has_read();
        let from = Instant::now();
        assert_eq!(stuck.wait(input.limits()), Err(Undelivered::Stalled));
        assert!(from.elapsed() >= Duration::from_millis(80), "it got the whole limit from its first read");
    }

    #[test]
    fn the_time_the_daemon_takes_to_note_a_record_does_not_count_against_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let noted = dir.path().join("noted");
        let path = std::ffi::CString::new(noted.to_str().unwrap()).unwrap();
        // SAFETY: a valid C string for the path.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        let (ours, agents) = UnixStream::pair().unwrap();
        let link = Link::new(dir.path().to_owned(), 0);
        let input = AgentInput::new(Pipe::new(ours).unwrap(), Some(link), false, Limits { reads: Duration::from_millis(100), ..LONG }).unwrap();
        input.has_read();
        let ticket = input.push(&big(), None);
        let limits = input.limits();
        let waiter = std::thread::spawn(move || ticket.wait(limits));
        // timing: the note blocks on the FIFO, as on a slow disk, for several read limits.
        std::thread::sleep(Duration::from_millis(400));
        // The note before the record and the one after it.
        let notes = std::thread::spawn(move || (0..2).for_each(|_| drop(std::io::read_to_string(std::fs::File::open(&noted).unwrap()))));
        let reader = std::thread::spawn(move || lines(agents));
        assert_eq!(waiter.join().unwrap(), Ok(()));
        notes.join().unwrap();
        drop(input);
        assert_eq!(reader.join().unwrap().len(), 1);
    }

    #[test]
    fn the_read_limit_counts_from_the_last_piece_the_agent_took() {
        let (input, mut agents) = input(Limits { reads: Duration::from_secs(2), ..LONG });
        input.has_read();
        let slow = input.push(&big(), None);
        let from = Instant::now();
        let reader = std::thread::spawn(move || {
            let mut piece = vec![0; 256 * 1024];
            while agents.read(&mut piece).unwrap() > 0 {
                // timing: the whole record takes longer than the limit, each piece much less.
                std::thread::sleep(Duration::from_millis(60));
            }
        });
        slow.wait(input.limits()).unwrap();
        assert!(from.elapsed() > Duration::from_secs(2), "the test must outlast the limit: {:?}", from.elapsed());
        drop(input);
        reader.join().unwrap();
    }

    #[test]
    fn a_message_given_up_takes_its_later_records_with_it() {
        let (input, agents) = input(SHORT);
        let tickets = [input.push(&big(), None), input.push(&json!({ "n": 2 }), None)];
        first_piece_out(&agents);
        assert_eq!(wait_all(&tickets, SHORT), Err(Undelivered::Stalled));
        let reader = std::thread::spawn(move || lines(agents));
        input.push(&json!({ "n": 3 }), None).wait(LONG).unwrap();
        drop(input);
        assert_eq!(reader.join().unwrap()[1..], [r#"{"n":3}"#]);
    }

    #[test]
    fn closing_frees_a_stuck_write_at_once() {
        let (input, _agents) = input(LONG);
        let stuck = input.push(&big(), None);
        input.close();
        assert_eq!(stuck.wait(LONG), Err(Undelivered::Closed));
        assert_eq!(input.push(&json!({}), None).wait(LONG), Err(Undelivered::Closed));
    }

    #[test]
    fn a_record_after_one_that_was_given_up_is_a_line_of_its_own() {
        let (input, agents) = input(SHORT);
        let big = input.push(&big(), None);
        first_piece_out(&agents);
        assert_eq!(big.wait(input.limits()), Err(Undelivered::Stalled));
        let reader = std::thread::spawn(move || lines(agents));
        input.push(&json!({ "n": 2 }), None).wait(LONG).unwrap();
        drop(input);
        let got = reader.join().unwrap();
        assert_eq!(got.len(), 2, "the torn line, then the record");
        assert!(serde_json::from_str::<Value>(&got[0]).is_err());
        assert_eq!(got[1], r#"{"n":2}"#);
    }

    #[test]
    fn a_full_pipe_with_a_byte_of_room_does_not_take_the_end_of_a_torn_line() {
        let (ours, mut agents) = UnixStream::pair().unwrap();
        let mut full = ours.try_clone().unwrap();
        full.set_nonblocking(true).unwrap();
        while full.write(&[b'x'; PIECE]).is_ok() {}
        while full.write(b"x").is_ok() {}
        agents.read_exact(&mut [0]).unwrap();
        let input = AgentInput::new(Pipe::new(ours).unwrap(), None, true, SHORT).unwrap();
        assert_eq!(input.mend().wait(SHORT), Err(Undelivered::Stalled));
    }

    #[test]
    fn a_line_an_earlier_daemon_left_torn_is_ended_first() {
        let (ours, agents) = UnixStream::pair().unwrap();
        let input = AgentInput::new(Pipe::new(ours).unwrap(), None, true, LONG).unwrap();
        let reader = std::thread::spawn(move || lines(agents));
        input.mend().wait(LONG).unwrap();
        input.write(&json!({ "n": 1 })).unwrap();
        drop(input);
        let got = reader.join().unwrap();
        assert_eq!((got.len(), got[0].trim(), got[1].as_str()), (2, "", r#"{"n":1}"#));
    }
}
