//! A conversation's agent process and everything it started (tool commands, MCP servers, hooks), ended as one. On
//! Unix the agent leads a process group of its own and an end signals the whole group, so a tool command does not
//! outlive the agent that ran it (t-06bz53ya). Windows has no process group to signal here: an end there reaches the
//! agent alone (`Child::kill`), as before. The check of codex's home (`probe_codex_home_within`) uses the same group
//! start and kill for its login shell, so a process the person's profile leaves behind ends with it.

use std::collections::BTreeSet;
use std::process::Command;
use std::sync::Mutex;

/// The process groups of this daemon's running conversation agents, by their leader's pid.
#[derive(Default)]
pub(crate) struct Groups {
    pids: Mutex<BTreeSet<u32>>,
}

impl Groups {
    pub(super) fn add(&self, pid: u32) {
        self.lock().insert(pid);
    }

    pub(super) fn remove(&self, pid: u32) {
        self.lock().remove(&pid);
    }

    /// Ends every running agent and what it started, at once and without the state lock: the daemon's stop runs it
    /// before anything that can block, and the exit path before `process::exit`, which skips `Drop`.
    pub(crate) fn kill_all(&self) {
        for pid in std::mem::take(&mut *self.lock()) {
            kill(pid);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeSet<u32>> {
        crate::lock(&self.pids)
    }
}

/// Starts the command as the leader of a new process group.
pub(super) fn own_group(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(not(unix))]
    let _ = command;
}

/// The process group `pid` leads, stopped: it can neither read nor act while the daemon decides about it. It goes on when this drops.
/// Nothing happens on Windows, where no agent has an input that tells what was read.
pub(super) struct Frozen(u32);

impl Frozen {
    pub(super) fn new(pid: u32) -> Frozen {
        #[cfg(unix)]
        signal(pid, libc::SIGSTOP);
        Frozen(pid)
    }

    /// Ends the group with no moment in which it runs again. A SIGTERM would give it one.
    pub(super) fn kill(self) {
        kill(self.0);
        std::mem::forget(self);
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        go_on(self.0);
    }
}

/// Lets the process group `pid` leads run again when it is stopped.
pub(super) fn go_on(pid: u32) {
    #[cfg(unix)]
    signal(pid, libc::SIGCONT);
    #[cfg(not(unix))]
    let _ = pid;
}

#[cfg(unix)]
fn signal(pid: u32, signal: libc::c_int) {
    if let Ok(pid) = libc::pid_t::try_from(pid) {
        // SAFETY: killpg takes plain integers; it signals the group or fails with ESRCH when the group is gone.
        unsafe {
            libc::killpg(pid, signal);
        }
    }
}

/// Kills the process group `pid` leads. It runs after the leader may have ended: its group lives on while a process
/// it started does, and the kernel does not give a live group's id to a new process.
pub(super) fn kill(pid: u32) {
    #[cfg(unix)]
    signal(pid, libc::SIGKILL);
    #[cfg(not(unix))]
    let _ = pid;
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    fn alive(pid: u32) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }

    #[test]
    fn killing_the_group_ends_a_process_the_agent_started_after_the_agent_itself_ended() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg(format!("sleep 300 & echo $! > '{}'; exit 0", pid_file.display())).stdin(Stdio::null());
        own_group(&mut command);
        let mut agent = spawn::spawn(&mut command).unwrap();
        let leader = agent.id();
        agent.wait().unwrap();
        let child: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        assert!(alive(child), "the tool command outlives its agent");

        let groups = Groups::default();
        groups.add(leader);
        groups.kill_all();
        let deadline = Instant::now() + Duration::from_secs(10);
        // A killed child stays a zombie of launchd or init until reaped; a zombie still answers signal 0, so wait on
        // its state instead.
        while ps_state(child).is_some_and(|s| !s.starts_with('Z')) {
            assert!(Instant::now() < deadline, "the tool command still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(groups.lock().is_empty());
    }

    fn ps_state(pid: u32) -> Option<String> {
        let out = spawn::output(Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()])).ok()?;
        let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!state.is_empty()).then_some(state)
    }
}
