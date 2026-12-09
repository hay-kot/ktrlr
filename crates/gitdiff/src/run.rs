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
        self.run_reporting_pipes(args).0
    }

    /// `run`, and whether both of git's pipes reached their end, so no reader thread still waits on them.
    fn run_reporting_pipes<S: AsRef<OsStr>>(&self, args: &[S]) -> (Result<GitOutput, GitError>, bool) {
        match self.run_child(args) {
            Ok(ran) => ran,
            Err(e) => (Err(e), true),
        }
    }

    fn run_child<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<(Result<GitOutput, GitError>, bool), GitError> {
        let mut command = Command::new("git");
        if let Some(dir) = &self.dir {
            command.arg("-C").arg(dir);
        }
        if self.read {
            command.args(READ_FLAGS);
        }
        command.args(args).envs(GIT_ENV).envs(self.env.iter().map(|(k, v)| (k, v))).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if self.timeout.is_some() {
            tree::own_group(&mut command);
        }
        let mut child = spawn::spawn(&mut command).map_err(|e| GitError::Io(format!("cannot run git: {e}")))?;
        let tree = self.timeout.map(|_| tree::Tree::attach(&child));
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
                            // A hook git started holds git's pipes and outlives git: kill everything git started,
                            // or the reader threads wait on the hook (t-d1zfgd1p).
                            if let Some(tree) = &tree {
                                tree.kill();
                            }
                            let _ = child.kill();
                            let _ = child.wait();
                            let closed = out.finish().1 & err.finish().1;
                            return Ok((Err(GitError::Timeout), closed));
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
        let (mut stdout, out_closed) = out.finish();
        let (stderr, err_closed) = err.finish();
        let overflowed = self.stdout_cap.is_some_and(|cap| stdout.len() > cap);
        if let Some(cap) = self.stdout_cap {
            stdout.truncate(cap);
        }
        Ok((Ok(GitOutput { success: status.success(), stdout, stderr, overflowed }), out_closed && err_closed))
    }
}

/// Everything a timed git call started, killed as one when it times out. A git that ends in time leaves what it
/// started alone: `git gc --auto` and the like run on after it on purpose.
mod tree {
    use std::process::{Child, Command};

    #[cfg(unix)]
    pub(super) fn own_group(command: &mut Command) {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    #[cfg(not(unix))]
    pub(super) fn own_group(_command: &mut Command) {}

    #[cfg(unix)]
    pub(super) struct Tree(libc::pid_t);

    #[cfg(unix)]
    impl Tree {
        pub(super) fn attach(child: &Child) -> Tree {
            Tree(libc::pid_t::try_from(child.id()).unwrap_or(0))
        }

        pub(super) fn kill(&self) {
            if self.0 > 0 {
                // SAFETY: killpg takes plain integers. git still runs here, so its group exists and is git's.
                unsafe {
                    libc::killpg(self.0, libc::SIGKILL);
                }
            }
        }
    }

    /// A job object holding git. Git joins it right after it starts, before it has read its config, so a hook
    /// cannot start outside it in practice; a suspended start would close that gap but needs an undocumented resume.
    #[cfg(windows)]
    pub(super) struct Tree(windows_sys::Win32::Foundation::HANDLE);

    #[cfg(windows)]
    impl Tree {
        pub(super) fn attach(child: &Child) -> Tree {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
            // SAFETY: plain Win32 calls on a handle this function owns and the child's live process handle.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if !job.is_null() {
                    AssignProcessToJobObject(job, child.as_raw_handle());
                }
                Tree(job)
            }
        }

        pub(super) fn kill(&self) {
            if !self.0.is_null() {
                // SAFETY: the job handle is open until drop.
                unsafe {
                    windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
                }
            }
        }
    }

    #[cfg(windows)]
    impl Drop for Tree {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the handle came from CreateJobObjectW and closes once.
                unsafe {
                    windows_sys::Win32::Foundation::CloseHandle(self.0);
                }
            }
        }
    }

    #[cfg(not(any(unix, windows)))]
    pub(super) struct Tree;

    #[cfg(not(any(unix, windows)))]
    impl Tree {
        pub(super) fn attach(_child: &Child) -> Tree {
            Tree
        }

        pub(super) fn kill(&self) {}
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn ps_state(pid: &str) -> Option<String> {
        let out = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().ok()?;
        let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!state.is_empty()).then_some(state)
    }

    #[test]
    fn a_timeout_kills_the_hook_git_started_and_frees_the_pipe_readers() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let hooks = dir.path().join("hooks");
        let pid_file = dir.path().join("hook.pid");
        std::fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("pre-commit");
        std::fs::write(&hook, format!("#!/bin/sh\necho $$ > '{}'\nexec sleep 300\n", pid_file.display())).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let isolated = |git: Git| {
            git.env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
        };
        assert!(isolated(Git::new()).run(&[OsStr::new("init"), OsStr::new("-q"), repo.as_os_str()]).unwrap().success);

        let hooks_path = format!("core.hooksPath={}", hooks.display());
        let commit = isolated(Git::new().dir(&repo)).timeout(Duration::from_secs(5));
        let (result, pipes_closed) = commit.run_reporting_pipes(&["-c", &hooks_path, "commit", "-q", "--allow-empty", "-m", "x"]);

        assert!(matches!(result, Err(GitError::Timeout)), "{result:?}");
        assert!(pipes_closed, "a reader thread still waits on a pipe the hook holds");
        let hook_pid = std::fs::read_to_string(&pid_file).expect("the hook ran before the timeout").trim().to_owned();
        let deadline = Instant::now() + Duration::from_secs(10);
        // A killed orphan stays a zombie until launchd or init reaps it, and a zombie still answers signal 0.
        while ps_state(&hook_pid).is_some_and(|s| !s.starts_with('Z')) {
            assert!(Instant::now() < deadline, "the hook still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
