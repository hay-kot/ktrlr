//! Running git: the one runner behind every git call of the daemon, and the flags, environment, time limit and
//! output cap of this crate's reads.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::GitError;

/// The environment every git call gets. The daemon has no terminal to ask for
/// a password on: git must fail instead of hanging.
pub const GIT_ENV: [(&str, &str); 1] = [("GIT_TERMINAL_PROMPT", "0")];

/// Reads run beside an agent in the checkout, so they must not write under `.git`.
/// `core.fsmonitor=false` also keeps a repo's hook from running on each read. Clean filters stay on: without
/// them every LFS file reads as changed. Paths are literal because a file can be named `[id].vue`.
const READ_FLAGS: [&str; 6] = ["--no-optional-locks", "--literal-pathspecs", "-c", "core.fsmonitor=false", "-c", "core.quotePath=false"];

/// Config can set `color.ui=always`, other prefixes or another submodule format, which would break the parsers.
pub(crate) const DIFF_FLAGS: [&str; 6] = ["--no-ext-diff", "--no-textconv", "--no-color", "--src-prefix=a/", "--dst-prefix=b/", "--submodule=short"];

const ERROR_BYTES: usize = 500;

/// One git call: `git [-C dir] [read flags] <args>` with `GIT_ENV`, stdin closed, and the options set here.
/// Without a timeout it waits for git to end; without caps it keeps all of stdout and stderr.
#[derive(Clone, Debug, Default)]
pub struct Git {
    dir: Option<OsString>,
    read: bool,
    env: Vec<(OsString, OsString)>,
    timeout: Option<Duration>,
    stdout_cap: Option<usize>,
    stderr_cap: Option<usize>,
}

/// What a git call printed and whether it exited zero. A non-zero exit is an answer here, not an error.
#[derive(Clone, Debug)]
pub struct GitOutput {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// More than the stdout cap came out; `stdout` holds the first `cap` bytes.
    pub overflowed: bool,
}

impl Git {
    pub fn new() -> Git {
        Git::default()
    }

    /// Runs in `dir` (`git -C dir`).
    pub fn dir(mut self, dir: impl AsRef<Path>) -> Git {
        self.dir = Some(dir.as_ref().as_os_str().to_owned());
        self
    }

    /// Adds this crate's read flags: no optional locks, no fsmonitor, literal pathspecs, unquoted paths.
    pub fn read(mut self) -> Git {
        self.read = true;
        self
    }

    pub fn env(mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> Git {
        self.env.push((key.as_ref().to_owned(), value.as_ref().to_owned()));
        self
    }

    /// Kills git at `timeout` and answers `GitError::Timeout`.
    pub fn timeout(mut self, timeout: Duration) -> Git {
        self.timeout = Some(timeout);
        self
    }

    pub fn stdout_cap(mut self, cap: usize) -> Git {
        self.stdout_cap = Some(cap);
        self
    }

    pub fn stderr_cap(mut self, cap: usize) -> Git {
        self.stderr_cap = Some(cap);
        self
    }

    /// Runs `git <args>`. Errors only when git did not start or outlived the timeout.
    pub fn run<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<GitOutput, GitError> {
        let mut command = Command::new("git");
        if let Some(dir) = &self.dir {
            command.arg("-C").arg(dir);
        }
        if self.read {
            command.args(READ_FLAGS);
        }
        command.args(args).envs(GIT_ENV).envs(self.env.iter().map(|(k, v)| (k, v))).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = spawn::spawn(&mut command).map_err(|e| GitError::Io(format!("cannot run git: {e}")))?;
        let stdout_cap = self.stdout_cap.map_or(usize::MAX, |cap| cap.saturating_add(1));
        let out = spawn::Drain::start_capped(child.stdout.take(), stdout_cap);
        let err = spawn::Drain::start_capped(child.stderr.take(), self.stderr_cap.unwrap_or(usize::MAX));
        let status = match self.timeout {
            None => child.wait().map_err(|e| GitError::Io(e.to_string()))?,
            Some(timeout) => {
                let deadline = Instant::now() + timeout;
                let mut pause = Duration::from_millis(1);
                loop {
                    match child.try_wait() {
                        Ok(Some(status)) => break status,
                        Ok(None) if Instant::now() >= deadline => {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Err(GitError::Timeout);
                        }
                        Ok(None) => {
                            std::thread::sleep(pause);
                            pause = (pause * 2).min(Duration::from_millis(20));
                        }
                        Err(e) => return Err(GitError::Io(e.to_string())),
                    }
                }
            }
        };
        let (mut stdout, _) = out.finish();
        let (stderr, _) = err.finish();
        let overflowed = self.stdout_cap.is_some_and(|cap| stdout.len() > cap);
        if let Some(cap) = self.stdout_cap {
            stdout.truncate(cap);
        }
        Ok(GitOutput { success: status.success(), stdout, stderr, overflowed })
    }
}

pub(crate) struct Captured {
    pub bytes: Vec<u8>,
    /// More than `cap` bytes came out; `bytes` holds the first `cap`.
    pub overflowed: bool,
}

pub(crate) fn strs(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

/// Runs `git -C dir <read flags> <args>` and kills it at `timeout`. Only stdout reaches the caller: git writes
/// warnings to stderr, and those must not reach a parser.
pub(crate) fn run_git(dir: &Path, args: &[String], index: Option<&Path>, timeout: Duration, cap: usize) -> Result<Captured, GitError> {
    if !dir.is_dir() {
        return Err(GitError::NotARepository);
    }
    let mut git = Git::new()
        .dir(dir)
        .read()
        .env("GIT_OPTIONAL_LOCKS", "0")
        // Stable stderr text: `NotARepository` is told apart by it.
        .env("LC_ALL", "C")
        .timeout(timeout)
        .stdout_cap(cap)
        .stderr_cap(ERROR_BYTES);
    if let Some(index) = index {
        git = git.env("GIT_INDEX_FILE", index);
    }
    let out = git.run(args)?;
    if !out.success {
        let text = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        if text.contains("not a git repository") {
            return Err(GitError::NotARepository);
        }
        return Err(GitError::Git(text));
    }
    Ok(Captured { bytes: out.stdout, overflowed: out.overflowed })
}

/// The non-empty fields of `-z` output.
pub(crate) fn nul_fields(bytes: &[u8]) -> Vec<String> {
    bytes.split(|b| *b == 0).filter(|f| !f.is_empty()).map(|f| String::from_utf8_lossy(f).into_owned()).collect()
}
