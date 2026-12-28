//! Ends the processes a test's daemon started, with the test. Each process that leads a group of its own is noted when it starts
//! (`spawn::on_start`). A [`Home`](super::Home) that drops kills the groups that name its folder. A test process that is killed drops nothing,
//! so a shell outside its group, the reaper, waits for the end of a pipe from it and then kills the groups that are left.

use std::io::Write;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

struct Group {
    id: libc::pid_t,
    /// The name of the home folder that its command line, working folder or environment names.
    home: Option<String>,
}

struct Started {
    running: Vec<Group>,
    homes: Vec<String>,
    /// Homes that are gone: a daemon thread can still start a process for one.
    ended: Vec<String>,
    reaper: ChildStdin,
}

static STARTED: Mutex<Option<Started>> = Mutex::new(None);

/// How long a killed group gets to go. It takes milliseconds: the limit only keeps a test from hanging in its drop.
const GONE_WITHIN: Duration = Duration::from_secs(10);
const LOOK_EVERY: Duration = Duration::from_millis(100);

const REAPER: &str = r#"trap '' HUP INT TERM
groups=' '
while read -r op id; do
  case $op in
    started) groups="$groups$id " ;;
    gone) groups="${groups%% $id *} ${groups#* $id }" ;;
  esac
done
for id in $groups; do kill -KILL "-$id" 2>/dev/null; done
"#;

fn started() -> MutexGuard<'static, Option<Started>> {
    STARTED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Notes from now on what is started for the home folder `name`.
pub fn watch(name: &str) {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(install);
    started().as_mut().unwrap().homes.push(name.to_owned());
}

fn install() {
    use std::os::unix::process::CommandExt;
    let mut reaper = spawn::spawn(Command::new("/bin/sh").args(["-c", REAPER]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0)).expect("the reaper");
    let stdin = reaper.stdin.take().unwrap();
    *started() = Some(Started { running: Vec::new(), homes: Vec::new(), ended: Vec::new(), reaper: stdin });
    spawn::on_start(note);
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(LOOK_EVERY); // timing: a group's id is free for another process once the group is gone, so it is forgotten soon.
            started().as_mut().unwrap().forget_gone();
        }
    });
}

fn note(command: &Command, pid: u32) {
    let id = pid as libc::pid_t;
    if !group_exists(id) {
        return;
    }
    let mut started = started();
    let started = started.as_mut().unwrap();
    let words: Vec<String> = [command.get_program()]
        .into_iter()
        .chain(command.get_args())
        .chain(command.get_current_dir().map(|dir| dir.as_os_str()))
        .chain(command.get_envs().filter_map(|(_, value)| value))
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let of = |homes: &[String]| homes.iter().find(|home| words.iter().any(|word| word.contains(home.as_str()))).cloned();
    if of(&started.ended).is_some() {
        kill(id);
        return;
    }
    let home = of(&started.homes);
    started.running.push(Group { id, home });
    started.tell("started", id);
}

/// Kills every group that was started for the home folder `name`, now and later, and waits until they are gone.
pub fn end(name: &str) {
    let ids: Vec<libc::pid_t> = {
        let mut started = started();
        let started = started.as_mut().unwrap();
        started.homes.retain(|home| home != name);
        started.ended.push(name.to_owned());
        started.forget_gone();
        let ids: Vec<_> = started.running.iter().filter(|group| group.home.as_deref() == Some(name)).map(|group| group.id).collect();
        ids.iter().for_each(|id| kill(*id));
        ids
    };
    let deadline = Instant::now() + GONE_WITHIN;
    while ids.iter().any(|id| group_exists(*id)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5)); // timing: a poll with a deadline that must not panic, since it runs in a drop.
    }
}

/// The groups that run for the home folder `name`.
pub fn groups_of(name: &str) -> Vec<libc::pid_t> {
    started().as_ref().unwrap().running.iter().filter(|group| group.home.as_deref() == Some(name)).map(|group| group.id).collect()
}

impl Started {
    fn forget_gone(&mut self) {
        let (running, gone) = std::mem::take(&mut self.running).into_iter().partition(|group| group_exists(group.id));
        self.running = running;
        gone.iter().for_each(|group: &Group| self.tell("gone", group.id));
    }

    fn tell(&mut self, op: &str, id: libc::pid_t) {
        let _ = writeln!(self.reaper, "{op} {id}");
    }
}

/// Whether the group `id` has a process. macOS answers EPERM for a group of zombies only.
pub fn group_exists(id: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks that the group exists.
    unsafe { libc::killpg(id, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) }
}

fn kill(id: libc::pid_t) {
    // SAFETY: killpg takes plain integers; it fails with ESRCH when the group is gone.
    unsafe { libc::killpg(id, libc::SIGKILL) };
}
