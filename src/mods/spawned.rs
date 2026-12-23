//! Long-running programs a mod starts (`spawn`): their output arrives as it is
//! written, in lines, and they end when the mod says or when its copy goes.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};

/// Lines kept for a copy that stops reading; the rest are counted, not kept.
const MAX_LINES: usize = 10_000;

/// What a program wrote since the last read, or how it ended.
#[derive(Debug, Default, PartialEq)]
pub struct Output {
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
    pub dropped: usize,
    pub exit: Option<i32>,
}

#[derive(Default)]
struct Queue {
    /// None until it runs.
    pid: Option<u32>,
    /// Open until it ends or the mod ends it. Its own thread writes: a program that does not read holds that thread, not
    /// the window.
    stdin: Option<mpsc::Sender<String>>,
    out: Output,
    readers_left: u8,
    exited: Option<i32>,
    /// The exit was handed out: later reads get nothing.
    reported: bool,
    /// Ended by kill: its exit counts even if something it started still holds its output open.
    killed: bool,
}

struct Proc {
    queue: Arc<Mutex<Queue>>,
    ready: async_channel::Receiver<()>,
}

/// One mod copy's programs. Dropping it (the copy closed or reloaded) ends them all.
#[derive(Default)]
pub struct Procs {
    next_id: u64,
    procs: HashMap<String, Proc>,
}

impl Procs {
    pub fn start(&mut self, cmd: Command, command: &str) -> Result<String, String> {
        let child = spawn(cmd, command)?;
        let (id, queue, signal, input) = self.add();
        follow(child, &queue, signal, input);
        Ok(id)
    }

    /// Starts the program `prepare` makes once it made it, on a thread: preparing can wait for the person's shell. One
    /// that cannot start says why on its stderr and ends with -1.
    pub fn start_later(&mut self, prepare: impl FnOnce() -> Command + Send + 'static, command: String) -> String {
        let (id, queue, signal, input) = self.add();
        std::thread::spawn(move || {
            let cmd = prepare();
            let started = if queue.lock().unwrap().killed { None } else { Some(spawn(cmd, &command)) };
            if let Some(Ok(child)) = started {
                return follow(child, &queue, signal, input);
            }
            let mut q = queue.lock().unwrap();
            q.out.stderr.extend(started.and_then(Result::err));
            q.readers_left = 0;
            q.exited = Some(-1);
            q.stdin = None;
            drop(q);
            let _ = signal.try_send(());
        });
        id
    }

    fn add(&mut self) -> (String, Arc<Mutex<Queue>>, async_channel::Sender<()>, mpsc::Receiver<String>) {
        let (stdin, input) = mpsc::channel();
        let queue = Arc::new(Mutex::new(Queue { readers_left: 2, stdin: Some(stdin), ..Default::default() }));
        let (signal, ready) = async_channel::bounded(1);
        self.next_id += 1;
        let id = format!("p{}", self.next_id);
        self.procs.insert(id.clone(), Proc { queue: queue.clone(), ready });
        (id, queue, signal, input)
    }

    /// The next output of `id`: lines since the last call, then (once every line
    /// was read) its exit. None after the exit was returned, or for an unknown id.
    pub fn next(&self, id: &str) -> Option<impl std::future::Future<Output = Option<Output>> + Send + use<>> {
        let p = self.procs.get(id)?;
        let (queue, ready) = (p.queue.clone(), p.ready.clone());
        Some(async move {
            loop {
                {
                    let mut q = queue.lock().unwrap();
                    if q.reported {
                        return None;
                    }
                    if !q.out.stdout.is_empty() || !q.out.stderr.is_empty() || q.out.dropped > 0 {
                        return Some(std::mem::take(&mut q.out));
                    }
                    if let (true, Some(code)) = (q.readers_left == 0 || q.killed, q.exited) {
                        q.reported = true;
                        return Some(Output { exit: Some(code), ..Default::default() });
                    }
                }
                if ready.recv().await.is_err() {
                    return None;
                }
            }
        })
    }

    /// Hands `text` to the program's input, in order.
    pub fn write(&self, id: &str, text: &str) -> Result<(), String> {
        let p = self.procs.get(id).ok_or_else(|| format!("no program {id}"))?;
        let sent = p.queue.lock().unwrap().stdin.as_ref().is_some_and(|stdin| stdin.send(text.to_owned()).is_ok());
        if sent { Ok(()) } else { Err(format!("cannot write to {id}: its input is closed")) }
    }

    /// Ends `id` and everything it started. Its remaining output and exit can still be read.
    pub fn kill(&mut self, id: &str) {
        if let Some(p) = self.procs.get(id) {
            end(&p.queue);
        }
    }
}

impl Drop for Procs {
    fn drop(&mut self) {
        for p in self.procs.values() {
            end(&p.queue);
        }
    }
}

fn spawn(mut cmd: Command, command: &str) -> Result<Child, String> {
    crate::spawn::spawn(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())).map_err(|e| format!("cannot run {command}: {e}"))
}

/// Reads a running program's output into `queue`, writes it `input` and waits for its end.
fn follow(mut child: Child, queue: &Arc<Mutex<Queue>>, signal: async_channel::Sender<()>, input: mpsc::Receiver<String>) {
    let stdout = child.stdout.take().map(|r| Box::new(r) as Box<dyn std::io::Read + Send>);
    let stderr = child.stderr.take().map(|r| Box::new(r) as Box<dyn std::io::Read + Send>);
    for (stream, err) in [(stdout, false), (stderr, true)] {
        let Some(stream) = stream else { continue };
        let (queue, signal) = (queue.clone(), signal.clone());
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stream).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(&line)).into_owned();
                let mut q = queue.lock().unwrap();
                if q.out.stdout.len() + q.out.stderr.len() >= MAX_LINES {
                    q.out.dropped += 1;
                } else if err {
                    q.out.stderr.push(line);
                } else {
                    q.out.stdout.push(line);
                }
                drop(q);
                let _ = signal.try_send(());
            }
            queue.lock().unwrap().readers_left -= 1;
            let _ = signal.try_send(());
        });
    }
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            for text in input {
                if stdin.write_all(text.as_bytes()).and_then(|()| stdin.flush()).is_err() {
                    return;
                }
            }
        });
    }
    let killed = {
        let mut q = queue.lock().unwrap();
        q.pid = Some(child.id());
        q.killed
    };
    {
        let queue = queue.clone();
        std::thread::spawn(move || {
            let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
            {
                let mut q = queue.lock().unwrap();
                q.exited = Some(code);
                q.stdin = None;
            }
            let _ = signal.try_send(());
        });
    }
    // Ended while it was starting: `end` had no process to stop yet.
    if killed {
        end(queue);
    }
}

fn end(queue: &Mutex<Queue>) {
    let pid = {
        let mut q = queue.lock().unwrap();
        if q.exited.is_some() && q.readers_left == 0 {
            return;
        }
        q.killed = true;
        q.stdin = None;
        q.pid
    };
    let Some(pid) = pid else { return };
    // spawn::detached_command made it a session leader, so its group is everything it
    // started. A child forked while the first signal goes out can miss it: the second
    // one, a moment later, ends that child too.
    #[cfg(unix)]
    std::thread::spawn(move || {
        unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
        std::thread::sleep(std::time::Duration::from_millis(200));
        unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
    });
    // Windows has no process group here: only the program itself ends.
    #[cfg(windows)]
    let _ = std::process::Command::new("taskkill").args(["/F", "/T", "/PID", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        use std::task::{Context, Poll, Wake, Waker};
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut f = std::pin::pin!(f);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut Context::from_waker(&waker)) {
                return v;
            }
            assert!(Instant::now() < deadline, "timed out");
            std::thread::park_timeout(Duration::from_millis(50));
        }
    }

    fn sh(script: &str) -> std::process::Command {
        let mut c = crate::spawn::detached_command("sh");
        c.args(["-c", script]);
        c
    }

    fn drain(procs: &Procs, id: &str) -> Output {
        let mut all = Output::default();
        while let Some(o) = block_on(procs.next(id).unwrap()) {
            all.stdout.extend(o.stdout);
            all.stderr.extend(o.stderr);
            all.dropped += o.dropped;
            if o.exit.is_some() {
                all.exit = o.exit;
            }
        }
        all
    }

    #[test]
    fn output_arrives_as_written_and_the_exit_comes_last() {
        let mut procs = Procs::default();
        let id = procs.start(sh("echo a; sleep 0.3; echo b; echo oops >&2; exit 3"), "sh").unwrap();
        let first = block_on(procs.next(&id).unwrap()).unwrap();
        assert_eq!(first.stdout, ["a"], "before the program ends");
        let rest = drain(&procs, &id);
        assert_eq!((rest.stdout, rest.stderr, rest.exit), (vec!["b".to_owned()], vec!["oops".to_owned()], Some(3)));
        assert_eq!(block_on(procs.next(&id).unwrap()), None, "after the exit, nothing");
        assert!(procs.write(&id, "x").is_err(), "its input closes with it, which ends the thread that writes");
        assert!(procs.next("p99").is_none());
    }

    #[test]
    fn input_reaches_the_program_and_kill_ends_what_it_started() {
        let mut procs = Procs::default();
        let id = procs.start(sh("read line; echo got $line; sleep 100 & sleep 100"), "sh").unwrap();
        procs.write(&id, "hello\n").unwrap();
        assert_eq!(block_on(procs.next(&id).unwrap()).unwrap().stdout, ["got hello"]);
        let started = Instant::now();
        procs.kill(&id);

        assert_eq!(drain(&procs, &id).exit, Some(-1));
        assert!(started.elapsed() < Duration::from_secs(5), "the background sleep did not hold the output open");
        assert!(procs.write(&id, "x").is_err());
    }

    #[test]
    fn a_program_whose_start_waits_holds_nobody_up() {
        let mut procs = Procs::default();
        let (open, gate) = mpsc::channel::<()>();
        let id = procs.start_later(
            move || {
                let _ = gate.recv();
                sh("read line; echo got $line")
            },
            "sh".into(),
        );
        procs.write(&id, "early\n").unwrap();
        assert!(procs.procs[&id].queue.lock().unwrap().pid.is_none(), "the mod goes on before the program runs");
        open.send(()).unwrap();
        let all = drain(&procs, &id);
        assert_eq!((all.stdout, all.exit), (vec!["got early".to_owned()], Some(0)), "what it wrote meanwhile arrives");

        let missing = procs.start_later(|| crate::spawn::detached_command("ktrlr-no-such-program"), "ktrlr-no-such-program".into());
        let all = drain(&procs, &missing);
        assert!(all.stderr[0].starts_with("cannot run ktrlr-no-such-program") && all.exit == Some(-1), "{all:?}");

        let (open, gate) = mpsc::channel::<()>();
        let ended = procs.start_later(
            move || {
                let _ = gate.recv();
                sh("echo ran")
            },
            "sh".into(),
        );
        procs.kill(&ended);
        open.send(()).unwrap();
        let all = drain(&procs, &ended);
        assert_eq!((all.stdout, all.exit), (Vec::new(), Some(-1)), "ended before it ran: it never runs");
    }

    /// The writes are more than a pipe holds, so a write on this thread would never return.
    #[test]
    fn a_program_that_never_reads_does_not_hold_the_writer() {
        let mut procs = Procs::default();
        let id = procs.start(sh("sleep 100"), "sh").unwrap();
        for _ in 0..64 {
            procs.write(&id, &"x".repeat(64 * 1024)).unwrap();
        }
    }

    #[test]
    fn a_reader_that_falls_behind_keeps_the_first_lines_and_counts_the_rest() {
        let mut procs = Procs::default();
        let id = procs.start(sh("i=0; while [ $i -lt 10005 ]; do echo $i; i=$((i+1)); done"), "sh").unwrap();
        while procs.procs[&id].queue.lock().unwrap().exited.is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(100));
        let all = drain(&procs, &id);
        assert_eq!((all.stdout.len(), all.dropped, all.exit), (MAX_LINES, 5, Some(0)));
    }

    #[test]
    fn closing_the_copy_ends_its_programs() {
        let mut procs = Procs::default();
        let id = procs.start(sh("sleep 100"), "sh").unwrap();
        let pid = procs.procs[&id].queue.lock().unwrap().pid.unwrap() as i32;
        drop(procs);
        let deadline = Instant::now() + Duration::from_secs(5);
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(Instant::now() < deadline, "still running");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
