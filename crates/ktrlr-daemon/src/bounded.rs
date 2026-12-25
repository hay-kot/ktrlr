//! Work that may never return: a read of a file on a dead mount, in a cloud folder that is offline, or behind a macOS
//! privacy prompt. No call can cancel such a read, so it runs on a thread of its own and its caller stops waiting
//! (t-0ca6u78j: image reads that hung held every connection of the app).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use ktrlr_proto::{ErrorKind, RpcError};

use crate::lock;

/// How long a conversation image may take. A view waits on it, and a file that takes longer is as good as gone.
const IMAGE: Duration = Duration::from_secs(10);
/// How long any other read may take: a cloud folder downloads the file first. Under the client's 60 s, so the caller
/// gets this error and its connection back.
const READ: Duration = Duration::from_secs(45);
/// Reads of one kind that may be late at once; the next is refused, not given a thread. Counted by kind, so images on a
/// dead mount cannot refuse a Drive read.
const MAX_LATE: usize = 64;

/// The reads that ran past their limit and have not ended.
static LATE: Mutex<Vec<Late>> = Mutex::new(Vec::new());

struct Late {
    id: u64,
    kind: String,
    reads: String,
}

/// The limit of an op that reads files a caller or an agent named. None for an op that is not only a read.
pub(crate) fn limit(method: &str) -> Option<Duration> {
    match method {
        "conversation.image" => Some(IMAGE),
        "conversation.files"
        | "conversation.subagent_show"
        | "file.read"
        | "file.bytes"
        | "file.list"
        | "file.watch"
        | "drive.list"
        | "drive.read"
        | "drive.file"
        | "drive.table"
        | "drive.comments"
        | "drive.resolve"
        | "glossary.match" => Some(READ),
        _ => None,
    }
}

/// Takes a late read off the list when it ends, also when its work panics.
struct Finish {
    id: u64,
    ended: Arc<Mutex<bool>>,
}

impl Drop for Finish {
    fn drop(&mut self) {
        *lock(&self.ended) = true;
        lock(&LATE).retain(|late| late.id != self.id);
    }
}

/// Runs `work` on a thread of its own and waits `limit` for it. Work that runs past it goes on alone, and its answer is
/// dropped. `reads` names what it reads: while a late read of the same thing goes on, another is refused at once.
pub(crate) fn run<T: Send + 'static>(kind: &str, reads: &str, limit: Duration, work: impl FnOnce() -> T + Send + 'static) -> Result<T, RpcError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let failed = |message: String| RpcError::new(ErrorKind::Internal, message);
    {
        let late = lock(&LATE);
        if late.iter().any(|l| l.kind == kind && l.reads == reads) {
            return Err(failed(format!("{kind}: an earlier read of the same file has not ended")));
        }
        if late.iter().filter(|l| l.kind == kind).count() >= MAX_LATE {
            return Err(failed(format!("{kind}: {MAX_LATE} earlier reads have not ended; check the disk or network folder they read")));
        }
    }
    let (answer, answered) = mpsc::channel();
    let (id, ended) = (NEXT.fetch_add(1, Ordering::Relaxed), Arc::new(Mutex::new(false)));
    let finish = Finish { id, ended: Arc::clone(&ended) };
    std::thread::Builder::new()
        .name("bounded-read".into())
        .spawn(move || {
            let _finish = finish;
            let _ = answer.send(work());
        })
        .map_err(|e| failed(format!("{kind}: {e}")))?;
    match answered.recv_timeout(limit) {
        Ok(done) => return Ok(done),
        Err(mpsc::RecvTimeoutError::Disconnected) => return Err(failed(format!("{kind} failed"))),
        Err(mpsc::RecvTimeoutError::Timeout) => {}
    }
    {
        // Held while the read goes on the list: it cannot end in between and stay there.
        let ended = lock(&ended);
        if *ended {
            return answered.recv().map_err(|_| failed(format!("{kind} failed")));
        }
        lock(&LATE).push(Late { id, kind: kind.to_owned(), reads: reads.to_owned() });
    }
    tracing::warn!(kind, limit_ms = limit.as_millis() as u64, "a read does not end; its caller stopped waiting");
    Err(failed(format!("{kind} did not finish within {}s", limit.as_secs())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    fn late(kind: &str) -> usize {
        lock(&LATE).iter().filter(|l| l.kind == kind).count()
    }

    #[test]
    fn a_read_that_hangs_gives_its_caller_an_error_and_holds_up_only_itself() {
        let (release, held) = mpsc::channel::<()>();
        let error = run("a read", "/dead", Duration::from_millis(20), move || held.recv()).unwrap_err();
        assert!(error.message.contains("a read did not finish"), "{}", error.message);
        assert_eq!(late("a read"), 1);
        assert!(run("a read", "/dead", LONG, || 7).is_err(), "the same file gets no second thread");
        assert_eq!(run("a read", "/fine", LONG, || 7).unwrap(), 7);
        release.send(()).unwrap();
        test_support::wait_for("the late read to end", || late("a read") == 0);
        assert_eq!(run("a read", "/dead", LONG, || 7).unwrap(), 7);
        assert!(run("a read", "/dead", LONG, || -> u8 { panic!("broken") }).is_err(), "work that panics answers at once");
    }

    #[test]
    fn too_many_late_reads_of_one_kind_refuse_no_other_kind() {
        let (release, held) = mpsc::channel::<()>();
        let held = Arc::new(Mutex::new(held));
        for n in 0..MAX_LATE {
            let held = Arc::clone(&held);
            assert!(run("images", &n.to_string(), Duration::ZERO, move || lock(&held).recv()).is_err());
        }
        assert!(run("images", "another", LONG, || 7).unwrap_err().message.contains("64 earlier reads"));
        assert_eq!(run("documents", "another", LONG, || 7).unwrap(), 7);
        drop(release);
        test_support::wait_for("the late reads to end", || late("images") == 0);
    }

    /// The caller must hear from the daemon before its client gives up and sends the call again.
    #[test]
    fn every_limit_is_shorter_than_the_clients_patience_and_names_an_op() {
        let catalog = include_str!("../../../api/ktrl-ops.json");
        for op in [
            "conversation.image",
            "conversation.files",
            "conversation.subagent_show",
            "file.read",
            "file.bytes",
            "file.list",
            "file.watch",
            "drive.list",
            "drive.read",
            "drive.file",
            "drive.table",
            "drive.comments",
            "drive.resolve",
            "glossary.match",
        ] {
            assert!(limit(op).is_some_and(|limit| limit < Duration::from_secs(60)), "{op}");
            assert!(catalog.contains(&format!("\"{op}\"")), "{op} is no op in api/ktrl-ops.json");
        }
        assert_eq!(limit("session.create"), None);
    }
}
