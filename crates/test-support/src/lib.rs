//! Test helpers shared by ktrlr's crates. Add it under `[dev-dependencies]`
//! only; the async [`eventually`] needs the `tokio` feature.
//!
//! The waits poll a condition; the git helpers build fixture repositories.
//!
//! Every wait polls a condition it can see and gives up after [`PATIENCE`].
//! The deadline only matters when a test fails: tests share the machine with
//! other builds, so it is long enough that load alone never trips it.

pub mod scratch;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// How long a wait polls before it fails the test.
pub const PATIENCE: Duration = Duration::from_secs(60);

const EVERY: Duration = Duration::from_millis(50);

/// Polls `probe` every 50 ms until it holds, and panics naming `what` after [`PATIENCE`].
#[track_caller]
pub fn wait_for(what: &str, mut probe: impl FnMut() -> bool) {
    poll(what, EVERY, || probe().then_some(()))
}

/// Polls `probe` every 50 ms until it returns `Some`, and returns that value.
#[track_caller]
pub fn wait_for_some<T>(what: &str, probe: impl FnMut() -> Option<T>) -> T {
    poll(what, EVERY, probe)
}

/// [`wait_for_some`] with its own interval, for a probe that costs a process
/// or a round trip each time it runs.
#[track_caller]
pub fn poll<T>(what: &str, every: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(found) = probe() {
            return found;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(every);
    }
}

/// The async [`wait_for`]: awaits `check` every 50 ms on tokio's clock.
#[cfg(feature = "tokio")]
pub async fn eventually(what: &str, mut check: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !check().await {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(EVERY).await;
    }
}

/// The folder where herdr-core keeps the state of core session `name`: `$XDG_STATE_HOME/herdr-core/<name>`, else
/// `~/.local/state/herdr-core/<name>`. None on Windows, where core keeps it elsewhere, and without a home.
pub fn core_state_dir(name: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    let state = std::env::var_os("XDG_STATE_HOME").filter(|dir| !dir.is_empty()).map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(state.join("herdr-core").join(name))
}

/// Stops core session `name` of `hc` and removes its state folder. Core keeps a folder per session and never removes one, so a
/// test that starts a session of its own calls this when it ends; otherwise every run leaves folders behind (6,141 of them by
/// 2026-12-12). Refuses the names the app and other clients use, so a slip cannot delete a real session's state.
pub fn end_core_session(hc: &Path, name: &str) {
    assert!(!name.is_empty() && !name.contains(['/', '\\']) && !name.starts_with('.') && !["ktrlr", "ktrlr-dev", "default"].contains(&name), "{name:?} is not a test's own core session");
    let _ = spawn::output(Command::new(hc).args(["server", "stop"]).env("HC_SESSION", name).stdin(Stdio::null()));
    if let Some(dir) = core_state_dir(name) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Runs `git -C dir args` and returns its stdout, panicking with git's stderr when it fails.
///
/// Neither the person's global config nor the system config is read: no hook, `core.hooksPath`,
/// signing or default-branch setting of theirs reaches a fixture. The identity is fixed, signing
/// is off and a new repository starts on `main`, so a fixture is built the same way on every machine.
#[track_caller]
pub fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", "-c", "init.defaultBranch=main"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", empty_git_config())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null());
    let out = spawn::output(&mut command).expect("run git");
    assert!(out.status.success(), "git {args:?} in {}: {}", dir.display(), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// An empty file for `GIT_CONFIG_GLOBAL`. Windows has no `/dev/null`, so there it is a real file, which stays behind: a
/// static never drops.
fn empty_git_config() -> &'static Path {
    if cfg!(unix) {
        return Path::new("/dev/null");
    }
    static EMPTY: OnceLock<PathBuf> = OnceLock::new();
    EMPTY.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("ktrlr-test-support-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("make the empty git config's folder");
        let file = dir.join("gitconfig");
        std::fs::write(&file, "").expect("write the empty git config");
        file
    })
}

/// Makes `dir`, which must exist, a repository on `main` with one empty commit.
#[track_caller]
pub fn repo_with_commit(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "one"]);
}

/// A bare `root/origin.git` whose `main` has one commit, seeded from `root/seed`.
#[track_caller]
pub fn bare_origin(root: &Path) -> PathBuf {
    let seed = root.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    repo_with_commit(&seed);
    let bare = root.join("origin.git");
    git(root, &["clone", "-q", "--bare", &seed.to_string_lossy(), &bare.to_string_lossy()]);
    bare
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_reads_no_global_config() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        repo_with_commit(dir);
        let global = git(dir, &["config", "--global", "--list"]);
        assert_eq!(global, "", "the person's global git config reached a fixture");
    }

    #[test]
    fn wait_for_some_returns_the_first_value_the_probe_finds() {
        let mut turns = 0;
        let found = wait_for_some("the third turn", || {
            turns += 1;
            (turns == 3).then_some(turns)
        });
        assert_eq!(found, 3);
    }
}
