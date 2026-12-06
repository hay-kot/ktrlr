//! Running git: the flags, the environment, the time limit and the output cap of every read.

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
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(READ_FLAGS)
        .args(args)
        .envs(GIT_ENV)
        .env("GIT_OPTIONAL_LOCKS", "0")
        // Stable stderr text: `NotARepository` is told apart by it.
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let mut child = spawn::spawn(&mut command).map_err(|e| GitError::Io(format!("cannot run git: {e}")))?;
    let out = spawn::Drain::start_capped(child.stdout.take(), cap + 1);
    let err = spawn::Drain::start_capped(child.stderr.take(), ERROR_BYTES);
    let deadline = Instant::now() + timeout;
    let mut pause = Duration::from_millis(1);
    let status = loop {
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
    };
    let (mut bytes, _) = out.finish();
    let (stderr, _) = err.finish();
    if !status.success() {
        let text = String::from_utf8_lossy(&stderr).trim().to_owned();
        if text.contains("not a git repository") {
            return Err(GitError::NotARepository);
        }
        return Err(GitError::Git(text));
    }
    let overflowed = bytes.len() > cap;
    bytes.truncate(cap);
    Ok(Captured { bytes, overflowed })
}

/// The non-empty fields of `-z` output.
pub(crate) fn nul_fields(bytes: &[u8]) -> Vec<String> {
    bytes.split(|b| *b == 0).filter(|f| !f.is_empty()).map(|f| String::from_utf8_lossy(f).into_owned()).collect()
}
