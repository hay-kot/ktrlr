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
pub use reaper::tell as tell_reaper;

#[cfg(unix)]
mod reaper {
    use std::io::Write;
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{ChildStdin, Command, Stdio};
    use std::sync::{Mutex, OnceLock};
    use std::time::{SystemTime, UNIX_EPOCH};

    static PIPE: OnceLock<Mutex<ChildStdin>> = OnceLock::new();

    /// Reads `started <group>` and `gone <group>` until its pipe ends, which is when the test process is gone, however it ended. Then it
    /// kills the groups that are left and removes the folder. A daemon in a process of its own ends a few seconds after its test process
    /// and can put the folder back, so the reaper goes on until the folder stayed away for ten looks.
    const SCRIPT: &str = r#"trap '' HUP INT TERM
root=$1
groups=' '
while read -r op id; do
  case $op in
    started) groups="$groups$id " ;;
    gone) groups="${groups%% $id *} ${groups#* $id }" ;;
  esac
done
for id in $groups; do kill -KILL "-$id" 2>/dev/null; done
away=0
looks=0
while [ "$away" -lt 10 ] && [ "$looks" -lt 90 ]; do
  if [ -e "$root" ]; then
    away=0
    rm -rf "$root" || find "$root" -type d ! -perm -700 -exec chmod u+rwx {} +
  else
    away=$((away + 1))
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
        command.args(["-c", SCRIPT, "reaper"]).arg(&root).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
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
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    const LEAVES: &str = "TEST_SUPPORT_LEAVES";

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
}
