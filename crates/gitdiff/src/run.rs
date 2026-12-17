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

/// As config, not `--ignore-submodules`: the flag would override a repository's own `submodule.<name>.ignore`.
pub const SUBMODULE_COMMITS_ONLY: [&str; 2] = ["-c", "diff.ignoreSubmodules=dirty"];

/// Config can set `color.ui=always`, other prefixes or another submodule format, which would break the parsers.
pub(crate) const DIFF_FLAGS: [&str; 6] = ["--no-ext-diff", "--no-textconv", "--no-color", "--src-prefix=a/", "--dst-prefix=b/", "--submodule=short"];

const ERROR_BYTES: usize = 500;

/// One git call: `git [-C dir] [read flags] <args>` with `GIT_ENV`, stdin closed, and the options set here.
/// Without a timeout it waits for git to end; without caps it keeps all of stdout and stderr.
#[derive(Clone, Debug, Default)]
pub struct Git {
    dir: Option<OsString>,
    read: bool,
    submodule_commits_only: bool,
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

    /// A submodule counts as changed when its commit moved or is staged, not for edits and new files inside it: to find
    /// those, git runs a full status in every submodule. Not for a check that guards a delete, which would lose them.
    pub fn submodule_commits_only(mut self) -> Git {
        self.submodule_commits_only = true;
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
        if self.submodule_commits_only {
            command.args(SUBMODULE_COMMITS_ONLY);
        }
        command.args(args).envs(GIT_ENV).envs(self.env.iter().map(|(k, v)| (k, v))).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if self.timeout.is_some() {
            spawn::tree::own_tree(&mut command);
        }
        let _span = spawn::meter::span("git", || args.iter().map(|a| a.as_ref().to_string_lossy()).find(|a| !a.starts_with('-')).unwrap_or_default().into_owned());
        let mut child = spawn::spawn(&mut command).map_err(|e| GitError::Io(format!("cannot run git: {e}")))?;
        let tree = self.timeout.map(|_| spawn::tree::Tree::attach(&child));
        let stdout_cap = self.stdout_cap.map_or(usize::MAX, |cap| cap.saturating_add(1));
        let mut out = spawn::Drain::start_capped(child.stdout.take(), stdout_cap);
        let err = spawn::Drain::start_capped(child.stderr.take(), self.stderr_cap.unwrap_or(usize::MAX));
        let status = match self.timeout {
            None => child.wait().map_err(|e| GitError::Io(e.to_string()))?,
            Some(timeout) => {
                let deadline = Instant::now() + timeout;
                let mut pause = Duration::from_millis(1);
                let mut closed_output = false;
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
                            // Git closes its output as it exits: wake then instead of sleeping on (t-syl0b7ik). It
                            // can also close it early, or leave it to a hook that outlives it, so keep looking.
                            if !closed_output && out.wait(pause) {
                                closed_output = true;
                                pause = Duration::from_micros(50);
                                continue;
                            }
                            if closed_output {
                                std::thread::sleep(pause);
                            }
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
        .submodule_commits_only()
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
    fn stdout_that_fills_the_cap_exactly_is_not_an_overflow() {
        let normalize = ["check-ref-format", "--normalize", "refs/heads/abc"];
        let printed = "refs/heads/abc\n".len();

        let exact = Git::new().stdout_cap(printed).run(&normalize).unwrap();
        assert_eq!((exact.stdout.len(), exact.overflowed), (printed, false));

        let over = Git::new().stdout_cap(printed - 1).run(&normalize).unwrap();
        assert_eq!((over.stdout.as_slice(), over.overflowed), (&b"refs/heads/abc"[..], true));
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
        // Under load git can take longer than any fixed timeout to reach the hook, and the test is about a hook that
        // runs. A run whose timeout came first proves nothing either way, so try again with twice the time.
        let mut timeout = Duration::from_secs(2);
        let hook_pid = loop {
            let commit = isolated(Git::new().dir(&repo)).timeout(timeout);
            let (result, pipes_closed) = commit.run_reporting_pipes(&["-c", &hooks_path, "commit", "-q", "--allow-empty", "-m", "x"]);
            assert!(matches!(result, Err(GitError::Timeout)), "{result:?}");
            assert!(pipes_closed, "a reader thread still waits on a pipe the hook holds");
            let written = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if written.ends_with('\n') {
                break written.trim().to_owned();
            }
            assert!(timeout < Duration::from_secs(120), "git never reached the hook");
            timeout *= 2;
        };
        // Without this, a `ps` that cannot run would read as "the hook is gone" and pass the wait below.
        assert!(ps_state(&std::process::id().to_string()).is_some(), "ps cannot see this test's own process");
        let deadline = Instant::now() + Duration::from_secs(60);
        // A killed orphan stays a zombie until launchd or init reaps it, and a zombie still answers signal 0.
        while ps_state(&hook_pid).is_some_and(|s| !s.starts_with('Z')) {
            assert!(Instant::now() < deadline, "the hook still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
