//! A child together with every process it starts, stopped or killed as one.
//!
//! Unix puts the child in a process group of its own and signals the group. Windows puts it in a process
//! group of its own, so a Ctrl+Break can reach it alone, and in a job object, which ends every process the
//! child started. A child joins its job right after it starts, before it has done any work, so a process it
//! starts cannot get out of the job in practice; a suspended start would close the gap but needs an
//! undocumented resume.
//!
//! The polite stop on Windows is a Ctrl+Break on the console the caller shares with the child. The daemon
//! has a console nobody sees (`ktrlr-client`'s `detach`), and the children it starts share it.

use std::process::{Child, Command, ExitStatus};

/// Makes `command` start in a group of its own. On Windows this sets the creation flags, so a caller that
/// sets its own flags as well calls this last and adds them to [`CREATE_NEW_PROCESS_GROUP`].
pub fn own_tree(command: &mut Command) {
    sys::own_tree(command)
}

/// The child's process tree. Make it right after the child started, with [`own_tree`] set on its command.
/// Dropping it leaves the processes running.
pub struct Tree(sys::Tree);

impl Tree {
    pub fn attach(child: &Child) -> Tree {
        Tree(sys::Tree::attach(child))
    }

    /// Asks every process of the tree to end: SIGTERM to the group, or Ctrl+Break on Windows.
    pub fn stop(&self) {
        self.0.stop()
    }

    /// Ends every process of the tree now: SIGKILL to the group, or the job terminated on Windows.
    pub fn kill(&self) {
        self.0.kill()
    }
}

/// Ends the process `pid` now. The caller must hold the child unwaited: until then the pid cannot name
/// another process (on Unix the child stays a zombie, on Windows std keeps its handle open).
pub fn kill_pid(pid: u32) {
    sys::kill_pid(pid)
}

/// How a process ended, for a log line: `exited with code 2`, `ended by signal 9`, or on Windows the
/// code with what it means when it is a known system status (`... (Ctrl+Break or Ctrl+C)`).
pub fn describe_exit(status: &ExitStatus) -> String {
    match status.code() {
        Some(code) => match sys::status_meaning(code) {
            Some(meaning) => format!("exited with code {:#X} ({meaning})", code as u32),
            None => format!("exited with code {code}"),
        },
        None => format!("ended by {}", sys::signal_of(status)),
    }
}

#[cfg(unix)]
mod sys {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command, ExitStatus};

    pub(super) fn own_tree(command: &mut Command) {
        command.process_group(0);
    }

    pub(super) struct Tree(libc::pid_t);

    impl Tree {
        pub(super) fn attach(child: &Child) -> Tree {
            Tree(libc::pid_t::try_from(child.id()).unwrap_or(0))
        }

        pub(super) fn stop(&self) {
            self.signal(libc::SIGTERM);
        }

        pub(super) fn kill(&self) {
            self.signal(libc::SIGKILL);
        }

        fn signal(&self, signal: libc::c_int) {
            if self.0 > 0 {
                // SAFETY: killpg takes plain integers. The child leads its own group, so its pid is the group id;
                // a group that no longer exists answers ESRCH, which is fine.
                unsafe { libc::killpg(self.0, signal) };
            }
        }
    }

    pub(super) fn kill_pid(pid: u32) {
        if let Ok(pid) = libc::pid_t::try_from(pid) {
            // SAFETY: kill only sends a signal.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }

    pub(super) fn status_meaning(_code: i32) -> Option<&'static str> {
        None
    }

    pub(super) fn signal_of(status: &ExitStatus) -> String {
        match status.signal() {
            Some(signal) => format!("signal {signal}"),
            None => "an unknown cause".to_owned(),
        }
    }
}

#[cfg(windows)]
mod sys {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, ExitStatus};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject};
    use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, OpenProcess, PROCESS_TERMINATE, TerminateProcess};

    pub(super) fn own_tree(command: &mut Command) {
        command.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    pub(super) struct Tree {
        job: HANDLE,
        pid: u32,
    }

    // SAFETY: a job handle may be used and closed from any thread.
    unsafe impl Send for Tree {}
    unsafe impl Sync for Tree {}

    impl Tree {
        pub(super) fn attach(child: &Child) -> Tree {
            // SAFETY: plain Win32 calls on a handle this function owns and the child's live process handle.
            let job = unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if !job.is_null() && AssignProcessToJobObject(job, child.as_raw_handle()) == 0 {
                    CloseHandle(job);
                    std::ptr::null_mut()
                } else {
                    job
                }
            };
            Tree { job, pid: child.id() }
        }

        /// The group's id is its first process's pid. A group that no longer exists fails the call, which is fine.
        pub(super) fn stop(&self) {
            // SAFETY: a plain Win32 call with integers.
            unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, self.pid) };
        }

        /// Without a job (the assignment failed) only the child itself can be ended.
        pub(super) fn kill(&self) {
            if self.job.is_null() {
                kill_pid(self.pid);
            } else {
                // SAFETY: the job handle is open until drop.
                unsafe { TerminateJobObject(self.job, 1) };
            }
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            if !self.job.is_null() {
                // SAFETY: the handle came from CreateJobObjectW and closes once.
                unsafe { CloseHandle(self.job) };
            }
        }
    }

    pub(super) fn kill_pid(pid: u32) {
        // SAFETY: OpenProcess returns a handle or null; the handle is closed below.
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !process.is_null() {
                TerminateProcess(process, 1);
                CloseHandle(process);
            }
        }
    }

    /// The NTSTATUS values a stopped or crashed process exits with, which say more than the number.
    pub(super) fn status_meaning(code: i32) -> Option<&'static str> {
        Some(match code as u32 {
            0xC000_013A => "Ctrl+Break or Ctrl+C",
            0xC000_0005 => "crashed: access violation",
            0xC000_00FD => "crashed: stack overflow",
            0xC000_0409 => "crashed: fail-fast exception",
            0xC000_001D => "crashed: illegal instruction",
            0xC000_0094 => "crashed: integer division by zero",
            0xC000_0135 => "a DLL it needs was not found",
            0x4001_0004 => "ended by a debugger",
            _ => return None,
        })
    }

    pub(super) fn signal_of(_status: &ExitStatus) -> String {
        "an unknown cause".to_owned()
    }
}

#[cfg(not(any(unix, windows)))]
mod sys {
    use std::process::{Child, Command, ExitStatus};

    pub(super) fn own_tree(_command: &mut Command) {}

    pub(super) struct Tree;

    impl Tree {
        pub(super) fn attach(_child: &Child) -> Tree {
            Tree
        }

        pub(super) fn stop(&self) {}

        pub(super) fn kill(&self) {}
    }

    pub(super) fn kill_pid(_pid: u32) {}

    pub(super) fn status_meaning(_code: i32) -> Option<&'static str> {
        None
    }

    pub(super) fn signal_of(_status: &ExitStatus) -> String {
        "an unknown cause".to_owned()
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const ROLE: &str = "KTRLR_TREE_TEST_ROLE";
    const DIR: &str = "KTRLR_TREE_TEST_DIR";
    const HELPER: &str = "tree::tests::tree_test_helper";

    /// The test binary itself plays the child and the grandchild, so the tests need no shell and run the same on every OS.
    fn helper(role: &str, dir: &Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", HELPER, "--nocapture", "--test-threads=1"]).env(ROLE, role).env(DIR, dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        command
    }

    /// Not a test: as `child` it waits for `go`, starts a grandchild, writes the grandchild's pid and then
    /// sleeps; as `grandchild` it sleeps. Without the role it returns at once.
    #[test]
    fn tree_test_helper() {
        let Ok(role) = std::env::var(ROLE) else { return };
        let dir = PathBuf::from(std::env::var(DIR).unwrap());
        if role == "child" {
            wait_for(|| dir.join("go").exists(), "the go file");
            let grandchild = helper("grandchild", &dir).spawn().unwrap();
            std::fs::write(dir.join("grandchild.tmp"), grandchild.id().to_string()).unwrap();
            std::fs::rename(dir.join("grandchild.tmp"), dir.join("grandchild")).unwrap();
        }
        std::thread::sleep(Duration::from_secs(120));
    }

    fn wait_for(mut done: impl FnMut() -> bool, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done() {
            assert!(Instant::now() < deadline, "{what} never came");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    fn alive(pid: u32) -> bool {
        // SAFETY: signal 0 only checks that the process exists. The grandchild's parent is gone, so init reaps it.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }

    #[cfg(windows)]
    fn alive(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
        // SAFETY: OpenProcess returns a handle or null; the handle is closed below.
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if handle.is_null() {
                return false;
            }
            let running = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
            CloseHandle(handle);
            running
        }
    }

    /// Starts the child in its own tree and answers it with the tree and the grandchild's pid once both run.
    fn started(dir: &Path) -> (Child, Tree, u32) {
        let mut command = helper("child", dir);
        own_tree(&mut command);
        let child = crate::spawn(&mut command).unwrap();
        let tree = Tree::attach(&child);
        std::fs::write(dir.join("go"), "").unwrap();
        wait_for(|| dir.join("grandchild").exists(), "the grandchild's pid");
        let grandchild = std::fs::read_to_string(dir.join("grandchild")).unwrap().parse().unwrap();
        (child, tree, grandchild)
    }

    #[test]
    fn a_stop_ends_the_child_and_its_grandchild() {
        let dir = tempfile::tempdir().unwrap();
        let (mut child, tree, grandchild) = started(dir.path());
        tree.stop();
        let status = child.wait().unwrap();
        wait_for(|| !alive(grandchild), "the grandchild's end");
        let said = describe_exit(&status);
        let want = if cfg!(windows) { "exited with code 0xC000013A (Ctrl+Break or Ctrl+C)" } else { "ended by signal 15" };
        assert_eq!(said, want);
    }

    #[test]
    fn a_kill_ends_the_child_and_its_grandchild() {
        let dir = tempfile::tempdir().unwrap();
        let (mut child, tree, grandchild) = started(dir.path());
        tree.kill();
        let status = child.wait().unwrap();
        wait_for(|| !alive(grandchild), "the grandchild's end");
        assert!(!status.success());
    }

    #[test]
    fn kill_pid_ends_an_unwaited_child() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = crate::spawn(&mut helper("grandchild", dir.path())).unwrap();
        kill_pid(child.id());
        assert!(!child.wait().unwrap().success());
    }

    #[test]
    fn a_plain_exit_says_its_code() {
        let status = crate::output(Command::new(std::env::current_exe().unwrap()).args(["--exact", "no::such::test", "--no-such-flag"]).stdin(Stdio::null())).unwrap().status;
        assert_eq!(describe_exit(&status), format!("exited with code {}", status.code().unwrap()));
    }
}
