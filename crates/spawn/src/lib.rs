//! Child processes for a program that starts many of them from many threads.
//!
//! On macOS, std makes a pipe with `pipe()` and sets close-on-exec in a second step (it has no `pipe2`).
//! A process started on another thread between those steps inherits the write end of the pipe. Reading
//! that pipe to the end of the stream then waits for the other process, which can live as long as the
//! program does (`hc connect` for the core link).
//!
//! Two parts handle it. `spawn` starts every child under one lock, so no process starts while another
//! thread has a pipe that is not yet close-on-exec. `Drain` and `output` read a pipe only until a short
//! time after the process ended, which also covers a grandchild that keeps the pipe on purpose and
//! children started by code that does not use `spawn`.

pub mod meter;
pub mod tree;

use std::io::{self, Read};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// How long to wait for a pipe to close after its process ended.
pub const PIPE_GRACE: Duration = Duration::from_millis(500);

/// Starts `command`. Only one thread at a time creates pipes and starts a process, and the call returns
/// after the child has executed, so every pipe end of the parent is close-on-exec again when the lock opens.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    let _held = SPAWN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _span = meter::span("start", || meter::name(command));
    let child = command.spawn()?;
    if let Some(note) = ON_START.get() {
        note(command, child.id());
    }
    Ok(child)
}

static ON_START: OnceLock<fn(&Command, u32)> = OnceLock::new();

/// Calls `note` with the command and the pid of each process `spawn` starts from now on, before `spawn` returns. The first call counts.
/// `note` runs under the start lock, so it must not start a process.
/// Production: unset. The daemon's tests note what to end with a test, since the daemon, not the test, starts it.
pub fn on_start(note: fn(&Command, u32)) {
    let _ = ON_START.set(note);
}

/// Like `Command::output`, with `spawn` and a bounded read: a pipe that stays open after the process
/// ended costs at most `PIPE_GRACE`, and what the process wrote is kept. The caller sets stdin.
pub fn output(command: &mut Command) -> io::Result<Output> {
    Ok(run_output(command)?.0)
}

fn run_output(command: &mut Command) -> io::Result<(Output, bool)> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn(command)?;
    let out = Drain::start(child.stdout.take());
    let err = Drain::start(child.stderr.take());
    let status = child.wait()?;
    let (stdout, out_closed) = out.finish();
    let (stderr, err_closed) = err.finish();
    Ok((Output { status, stdout, stderr }, out_closed && err_closed))
}

/// Copies a child's pipe into memory on its own thread.
pub struct Drain {
    bytes: Arc<Mutex<Vec<u8>>>,
    closed: mpsc::Receiver<()>,
    ended: bool,
}

impl Drain {
    pub fn start<R: Read + Send + 'static>(pipe: Option<R>) -> Drain {
        Drain::start_capped(pipe, usize::MAX)
    }

    /// Like `start`, but keeps only the first `max` bytes. It still reads to the end, so the writer never blocks on a full pipe.
    pub fn start_capped<R: Read + Send + 'static>(pipe: Option<R>, max: usize) -> Drain {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (done, closed) = mpsc::channel();
        let held = Arc::clone(&bytes);
        std::thread::spawn(move || {
            if let Some(mut pipe) = pipe {
                let mut chunk = [0u8; 4096];
                while let Ok(n) = pipe.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let mut held = held.lock().unwrap_or_else(|e| e.into_inner());
                    let room = max.saturating_sub(held.len()).min(n);
                    held.extend_from_slice(&chunk[..room]);
                }
            }
            let _ = done.send(());
        });
        Drain { bytes, closed, ended: false }
    }

    /// Waits at most `limit` for the end of the stream, and tells whether it came. A process closes its pipes as it
    /// exits, so this wakes a caller at the exit where a sleep would run on. A pipe that a grandchild holds stays open
    /// after the exit, so the caller still has to look at the process itself.
    pub fn wait(&mut self, limit: Duration) -> bool {
        self.ended = self.ended || self.closed.recv_timeout(limit).is_ok();
        self.ended
    }

    /// What the process wrote, and whether the pipe reached its end. Call it after the process ended: what
    /// it wrote is then already in the pipe, so waiting `PIPE_GRACE` for the end of the stream loses nothing.
    /// The reader thread of a pipe that stays open stays blocked until the other holder closes it.
    pub fn finish(mut self) -> (Vec<u8>, bool) {
        let closed = self.wait(PIPE_GRACE);
        let bytes = self.bytes.lock().unwrap_or_else(|e| e.into_inner()).clone();
        (bytes, closed)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_pipe_held_by_a_grandchild_does_not_hold_back_the_output() {
        // `sleep` inherits both pipes and outlives the shell, as `hc connect` does when it wins the race.
        let started = Instant::now();
        let mut command = Command::new("sh");
        command.args(["-c", "echo out; echo err >&2; sleep 4 &"]).stdin(Stdio::null());
        let (output, closed) = run_output(&mut command).unwrap();
        assert!(!closed, "the grandchild still holds the pipes");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "out\n");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "err\n");
        assert!(output.status.success());
        assert!(started.elapsed() < Duration::from_secs(3), "took {:?}", started.elapsed());
    }

    #[test]
    fn a_capped_drain_keeps_the_first_bytes_and_still_reads_to_the_end() {
        let mut child = Command::new("sh").args(["-c", "head -c 300000 /dev/zero | tr '\\0' x; echo done >&2"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let out = Drain::start_capped(child.stdout.take(), 1000);
        let err = Drain::start(child.stderr.take());
        assert!(child.wait().unwrap().success(), "the writer never blocked on a full pipe");
        let (bytes, closed) = out.finish();
        assert_eq!((bytes.len(), closed), (1000, true));
        assert_eq!(err.finish().0, b"done\n");
    }

    #[test]
    fn a_wait_ends_with_the_stream_and_finish_still_knows_it_closed() {
        let (reader, writer) = std::io::pipe().unwrap();
        let mut drain = Drain::start(Some(reader));
        assert!(!drain.wait(Duration::from_millis(1)), "the writer still holds the pipe");
        drop(writer);
        assert!(drain.wait(Duration::from_secs(60)));
        assert!(drain.wait(Duration::ZERO), "asking again still says it ended");
        assert_eq!(drain.finish(), (Vec::new(), true));
    }

    #[test]
    fn output_written_just_before_exit_is_kept() {
        let mut command = Command::new("sh");
        command.args(["-c", "head -c 300000 /dev/zero | tr '\\0' x"]).stdin(Stdio::null());
        let (output, closed) = run_output(&mut command).unwrap();
        assert!(closed);
        assert_eq!(output.stdout.len(), 300000);
    }
}
