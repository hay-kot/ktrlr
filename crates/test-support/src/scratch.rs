//! Where tests make their folders: one folder for each test process, which goes when that process ends.
//!
//! A guard such as `tempfile::TempDir` removes its folder too early for a daemon: a thread or a process of the daemon can write after
//! it, and that puts the folder back, or makes the removal stop halfway without a word. A test process that is killed drops no guard at
//! all. So guards make their folders in here, and what they leave goes with the process, when none of its threads can write any more.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The folder of this test process. Short, and under `/tmp` on Unix: a socket in it must fit `sun_path`, and macOS' own temp folder is
/// too long for that. On Windows it is the temp folder itself, which nothing removes.
pub fn root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(make)
}

#[cfg(unix)]
fn make() -> PathBuf {
    reaper::start()
}

#[cfg(not(unix))]
fn make() -> PathBuf {
    std::env::temp_dir()
}

#[cfg(unix)]
pub(crate) use reaper::end_core_with_process;
#[cfg(unix)]
pub use reaper::tell as tell_reaper;

#[cfg(unix)]
mod reaper {
    use std::io::Write;
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{ChildStdin, Command, Stdio};
    use std::sync::{Mutex, OnceLock};
    use std::time::{SystemTime, UNIX_EPOCH};

    static PIPE: OnceLock<Mutex<ChildStdin>> = OnceLock::new();

    /// Reads `started <group>`, `gone <group>` and `core <session> <hc>` until its pipe ends, which is when the test process is gone,
    /// however it ended. Then it kills the groups that are left, ends the cores and removes the folder. A daemon in a process of its
    /// own ends a few seconds after its test process and can put the folder back or start its core again, so the reaper goes on until both stayed away for ten looks.
    const SCRIPT: &str = r#"trap '' HUP INT TERM
root=$1
state=$2
groups=' '
cores=''
while read -r op id rest; do
  case $op in
    started) groups="$groups$id " ;;
    gone) groups="${groups%% $id *} ${groups#* $id }" ;;
    core) cores="$cores$id $rest
" ;;
  esac
done
for id in $groups; do kill -KILL "-$id" 2>/dev/null; done
away=0
looks=0
while [ "$away" -lt 10 ] && [ "$looks" -lt 90 ]; do
  away=$((away + 1))
  while read -r session hc; do
    [ -z "$session" ] || core_is_gone "$hc" "$session" "$state/$session" || away=0
  done <<END
$cores
END
  if [ -e "$root" ]; then
    away=0
    rm -rf "$root" || find "$root" -type d ! -perm -700 -exec chmod u+rwx {} +
  fi
  looks=$((looks + 1))
  sleep 1
done
"#;

    pub fn start() -> PathBuf {
        // Not the pid alone: pids come round again within a minute of a busy run, and the reaper of an earlier process may still look at its folder.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().subsec_nanos();
        let root = PathBuf::from(format!("/tmp/kt{}-{now:x}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&root).unwrap_or_else(|e| panic!("{}: {e}", root.display()));
        let mut command = Command::new("/bin/sh");
        // A group of its own, so that a signal to the test's group leaves the reaper.
        let state = crate::core_state_dir("-").and_then(|dir| dir.parent().map(Path::to_owned)).unwrap_or_default();
        command.args(["-c", &format!("{}{SCRIPT}", crate::cores::CORE_IS_GONE), "reaper"]).arg(&root).arg(state).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
        let mut reaper = spawn::spawn(&mut command).expect("the reaper");
        let _ = PIPE.set(Mutex::new(reaper.stdin.take().unwrap()));
        root
    }

    /// Tells the reaper that a process group `started` or is `gone`: it kills those that are left when this process ends.
    pub fn tell(op: &str, group: i32) {
        super::root();
        let mut pipe = PIPE.get().unwrap().lock().unwrap_or_else(|e| e.into_inner());
        let _ = writeln!(pipe, "{op} {group}");
    }

    /// Has the reaper end core session `name` of `hc` when this process is gone.
    pub(crate) fn end_core_with_process(hc: &Path, name: &str) {
        super::root();
        let mut pipe = PIPE.get().unwrap().lock().unwrap_or_else(|e| e.into_inner());
        let _ = writeln!(pipe, "core {name} {}", hc.display());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    const LEAVES: &str = "TEST_SUPPORT_LEAVES";
    const LEAVES_CORE: &str = "TEST_SUPPORT_LEAVES_CORE";
    const FAILS_WITH_CORE: &str = "TEST_SUPPORT_FAILS_WITH_CORE";

    /// The process that `the_folder_of_a_test_process_goes_when_it_ends_or_is_killed` starts. It does nothing in a normal run.
    #[test]
    fn leaves_folders_behind() {
        let Some(leaves) = std::env::var_os(LEAVES).map(PathBuf::from) else { return };
        let home = tempfile::Builder::new().prefix("ks").tempdir_in(root()).unwrap();
        let path = home.path().to_owned();
        drop(home);
        std::fs::create_dir_all(path.join("data/shut")).unwrap();
        std::fs::write(path.join("data/shut/late.json"), "written after the guard removed its folder").unwrap();
        std::fs::set_permissions(path.join("data/shut"), std::fs::Permissions::from_mode(0o500)).unwrap();
        std::fs::write(leaves.with_extension("part"), root().to_str().unwrap()).unwrap();
        std::fs::rename(leaves.with_extension("part"), &leaves).unwrap();
        while leaves.ends_with("is killed") {
            std::thread::park();
        }
    }

    #[test]
    fn the_folder_of_a_test_process_goes_when_it_ends_or_is_killed() {
        let out = tempfile::tempdir().unwrap();
        for ends in ["ends", "is killed"] {
            let leaves = out.path().join(ends);
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.args(["--exact", "scratch::tests::leaves_folders_behind"]).env(LEAVES, &leaves);
            command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            let mut test = spawn::spawn(&mut command).unwrap();
            crate::wait_for("the process to leave its folder", || leaves.exists() || test.try_wait().unwrap().is_some());
            let left = PathBuf::from(std::fs::read_to_string(&leaves).expect("the process left a folder"));
            assert_ne!(left, root(), "each process has a folder of its own");
            if ends == "is killed" {
                test.kill().unwrap();
            }
            assert_eq!(test.wait().unwrap().success(), ends == "ends", "a process that {ends}");
            crate::wait_for(&format!("the folder of a process that {ends} to go"), || !left.exists());
        }
    }

    /// An `hc` whose `server stop` ends the core that the folder `running` stands for.
    const FAKE_HC: &str = r#"#!/bin/sh
d=${0%/*}
[ "$*" = "server stop" ] || exit 1
if rmdir "$d/running" 2>/dev/null; then echo '{"stopped":true}'; else echo '{"stopped":false}'; fi
"#;

    /// Holds core's start lock as a start does, until `finish` exists; then the core runs.
    const SLOW_START: &str = r#"
start='while [ ! -e "$0/finish" ]; do [ -d "$0" ] || exit 1; sleep 0.05; done; mkdir "$0/running"; : > "$0/started"'
if command -v lockf >/dev/null; then exec lockf -k "$2/start.lock" /bin/sh -c "$start" "$1"; else exec flock "$2/start.lock" /bin/sh -c "$start" "$1"; fi
"#;

    /// The process that `a_core_that_is_still_starting_ends_with_its_killed_test_process` starts. It does nothing in a normal run.
    #[test]
    fn leaves_a_core_behind() {
        let Some(dir) = std::env::var_os(LEAVES_CORE).map(PathBuf::from) else { return };
        let _core = crate::CoreSession::new(dir.join("hc"), "tkfake".into());
        std::fs::write(dir.join("ready"), "").unwrap();
        loop {
            std::thread::park();
        }
    }

    /// Puts `FAKE_HC` in `dir` and a start of its core in progress.
    fn slow_start(dir: &Path, state: &Path) -> std::process::Child {
        std::fs::create_dir_all(state).unwrap();
        std::fs::write(dir.join("hc"), FAKE_HC).unwrap();
        std::fs::set_permissions(dir.join("hc"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let start = spawn::spawn(Command::new("/bin/sh").args(["-c", SLOW_START, "start"]).arg(dir).arg(state).stdin(Stdio::null())).unwrap();
        crate::wait_for("the start to hold its lock", || state.join("start.lock").exists());
        start
    }

    /// The process that `a_core_that_is_still_starting_ends_when_its_test_fails` starts: a test that panics with a core.
    #[test]
    fn fails_with_a_core() {
        let Some(dir) = std::env::var_os(FAILS_WITH_CORE).map(PathBuf::from) else { return };
        let _core = crate::CoreSession::new(dir.join("hc"), "tkfake".into());
        std::fs::write(dir.join("ready"), "").unwrap();
        panic!("a test that fails");
    }

    #[test]
    fn a_core_that_is_still_starting_ends_when_its_test_fails() {
        let out = tempfile::tempdir().unwrap();
        let (dir, state) = (out.path(), out.path().join("herdr-core/tkfake"));
        let mut start = slow_start(dir, &state);
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "scratch::tests::fails_with_a_core"]).env(FAILS_WITH_CORE, dir).env("XDG_STATE_HOME", dir);
        let mut test = spawn::spawn(command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
        crate::wait_for("the test to have its core", || dir.join("ready").exists());
        std::thread::sleep(std::time::Duration::from_secs(1)); // timing: a cleanup that ignores the start would be done by now
        assert!(test.try_wait().unwrap().is_none(), "the failed test waits for the start to end");

        std::fs::write(dir.join("finish"), "").unwrap();
        assert!(!test.wait().unwrap().success());
        assert!(start.wait().unwrap().success() && dir.join("started").exists(), "the core came up during the cleanup");
        assert!(!dir.join("running").exists() && !state.exists(), "the failed test took its core with it");
    }

    #[test]
    fn a_core_that_is_still_starting_ends_with_its_killed_test_process() {
        let out = tempfile::tempdir().unwrap();
        let (dir, state) = (out.path(), out.path().join("herdr-core/tkfake"));
        let mut start = slow_start(dir, &state);

        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "scratch::tests::leaves_a_core_behind"]).env(LEAVES_CORE, dir).env("XDG_STATE_HOME", dir);
        let mut test = spawn::spawn(command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
        crate::wait_for("the test process to have its core", || dir.join("ready").exists() || test.try_wait().unwrap().is_some());
        test.kill().unwrap();
        test.wait().unwrap();

        std::thread::sleep(std::time::Duration::from_secs(3)); // timing: a reaper that ignores the start would remove its folder by now
        assert!(state.exists(), "the reaper leaves a start in progress alone");
        std::fs::write(dir.join("finish"), "").unwrap();
        crate::wait_for("the start to end", || start.try_wait().unwrap().is_some());
        assert!(dir.join("started").exists(), "the core came up after its test process was killed");
        crate::wait_for("the core and its state folder to go", || !dir.join("running").exists() && !state.exists());
    }
}
