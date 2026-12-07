//! Long-running programs a mod starts (`spawn`): their output arrives as it is
//! written, in lines, and they end when the mod says or when its copy goes.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::process::{ChildStdin, Stdio};
use std::sync::{Arc, Mutex};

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
    out: Output,
    readers_left: u8,
    exited: Option<i32>,
    /// The exit was handed out: later reads get nothing.
    reported: bool,
    /// Ended by kill: its exit counts even if something it started still holds its output open.
    killed: bool,
}

struct Proc {
    pid: u32,
    stdin: Option<ChildStdin>,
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
    pub fn start(
        &mut self,
        mut cmd: std::process::Command,
        command: &str,
    ) -> Result<String, String> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run {command}: {e}"))?;
        let queue = Arc::new(Mutex::new(Queue {
            readers_left: 2,
            ..Default::default()
        }));
        let (signal, ready) = async_channel::bounded(1);
        let stdout = child
            .stdout
            .take()
            .map(|r| Box::new(r) as Box<dyn std::io::Read + Send>);
        let stderr = child
            .stderr
            .take()
            .map(|r| Box::new(r) as Box<dyn std::io::Read + Send>);
        for (stream, err) in [(stdout, false), (stderr, true)] {
            let Some(stream) = stream else { continue };
            let (queue, signal) = (queue.clone(), signal.clone());
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(stream)
                    .split(b'\n')
                    .map_while(Result::ok)
                {
                    let line = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(&line))
                        .into_owned();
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
        let pid = child.id();
        let stdin = child.stdin.take();
        {
            let (queue, signal) = (queue.clone(), signal);
            std::thread::spawn(move || {
                let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
                queue.lock().unwrap().exited = Some(code);
                let _ = signal.try_send(());
            });
        }
        self.next_id += 1;
        let id = format!("p{}", self.next_id);
        self.procs.insert(
            id.clone(),
            Proc {
                pid,
                stdin,
                queue,
                ready,
            },
        );
        Ok(id)
    }

    /// The next output of `id`: lines since the last call, then (once every line
    /// was read) its exit. None after the exit was returned, or for an unknown id.
    pub fn next(
        &self,
        id: &str,
    ) -> Option<impl std::future::Future<Output = Option<Output>> + Send + use<>> {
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
                        return Some(Output {
                            exit: Some(code),
                            ..Default::default()
                        });
                    }
                }
                if ready.recv().await.is_err() {
                    return None;
                }
            }
        })
    }

    pub fn write(&mut self, id: &str, text: &str) -> Result<(), String> {
        let p = self
            .procs
            .get_mut(id)
            .ok_or_else(|| format!("no program {id}"))?;
        let stdin = p.stdin.as_mut().ok_or("its input is closed")?;
        stdin
            .write_all(text.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("cannot write to {id}: {e}"))
    }

    /// Ends `id` and everything it started. Its remaining output and exit can still be read.
    pub fn kill(&mut self, id: &str) {
        if let Some(p) = self.procs.get_mut(id) {
            p.stdin = None;
            end(p.pid, &p.queue);
        }
    }
}

impl Drop for Procs {
    fn drop(&mut self) {
        for p in self.procs.values() {
            end(p.pid, &p.queue);
        }
    }
}

fn end(pid: u32, queue: &Mutex<Queue>) {
    {
        let mut q = queue.lock().unwrap();
        if q.exited.is_some() && q.readers_left == 0 {
            return;
        }
        q.killed = true;
    }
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
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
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
        let id = procs
            .start(sh("echo a; sleep 0.3; echo b; echo oops >&2; exit 3"), "sh")
            .unwrap();
        let first = block_on(procs.next(&id).unwrap()).unwrap();
        assert_eq!(first.stdout, ["a"], "before the program ends");
        let rest = drain(&procs, &id);
        assert_eq!(
            (rest.stdout, rest.stderr, rest.exit),
            (vec!["b".to_owned()], vec!["oops".to_owned()], Some(3))
        );
        assert_eq!(
            block_on(procs.next(&id).unwrap()),
            None,
            "after the exit, nothing"
        );
        assert!(procs.next("p99").is_none());
    }

    #[test]
    fn input_reaches_the_program_and_kill_ends_what_it_started() {
        let mut procs = Procs::default();
        let id = procs
            .start(sh("read line; echo got $line; sleep 100 & sleep 100"), "sh")
            .unwrap();
        procs.write(&id, "hello\n").unwrap();
        assert_eq!(
            block_on(procs.next(&id).unwrap()).unwrap().stdout,
            ["got hello"]
        );
        let started = Instant::now();
        procs.kill(&id);

        assert_eq!(drain(&procs, &id).exit, Some(-1));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the background sleep did not hold the output open"
        );
        assert!(procs.write(&id, "x").is_err());
    }

    #[test]
    fn a_reader_that_falls_behind_keeps_the_first_lines_and_counts_the_rest() {
        let mut procs = Procs::default();
        let id = procs
            .start(
                sh("i=0; while [ $i -lt 10005 ]; do echo $i; i=$((i+1)); done"),
                "sh",
            )
            .unwrap();
        while procs.procs[&id].queue.lock().unwrap().exited.is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(100));
        let all = drain(&procs, &id);
        assert_eq!(
            (all.stdout.len(), all.dropped, all.exit),
            (MAX_LINES, 5, Some(0))
        );
    }

    #[test]
    fn closing_the_copy_ends_its_programs() {
        let mut procs = Procs::default();
        let id = procs.start(sh("sleep 100"), "sh").unwrap();
        let pid = procs.procs[&id].pid as i32;
        drop(procs);
        let deadline = Instant::now() + Duration::from_secs(5);
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(Instant::now() < deadline, "still running");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
