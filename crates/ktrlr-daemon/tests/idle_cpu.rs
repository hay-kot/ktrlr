//! A daemon with nothing to do uses almost no CPU. The share thread once spun at full speed in every daemon (t-6nddum4e) and
//! no assertion failed, because a spin only makes other work slower. This test opens a daemon with its background threads
//! running, leaves it alone, and reads the CPU time the whole process used. It is the only test in this binary, so no other
//! test adds to the count.

#![cfg(unix)]

use std::time::Duration;

use ktrlr_daemon::{Daemon, DaemonOptions};
use ktrlr_proto::Paths;
use serde_json::json;

mod common;
use common::Conn;

/// CPU seconds the opening of a daemon may use before the quiet window starts: scans and first reads.
const SETTLE: Duration = Duration::from_secs(5);
const WINDOW: Duration = Duration::from_secs(15);
/// A spinning thread uses all of `WINDOW`. A quiet daemon uses a few hundredths of a second; the rest is room for a loaded machine.
const LIMIT_SECS: f64 = 1.0;

fn process_cpu_secs() -> f64 {
    let mut usage = unsafe { std::mem::zeroed::<libc::rusage>() };
    assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) }, 0);
    let secs = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    secs(usage.ru_utime) + secs(usage.ru_stime)
}

#[test]
fn an_idle_daemon_uses_almost_no_cpu() {
    let dir = common::socket_tempdir("ki");
    let paths = Paths::under(dir.path());
    std::fs::create_dir_all(&paths.run_dir).unwrap();
    std::fs::create_dir_all(&paths.config_home).unwrap();
    let unwatched = dir.path().join("no-such-parent/drive");
    std::fs::write(paths.config_home.join("daemon.json"), json!({"drive": {"root": unwatched}}).to_string()).unwrap();
    let mut options = DaemonOptions::new(paths.clone());
    options.built_in_plugin = false;
    options.file_events = false;
    let daemon = Daemon::open(options).unwrap();
    common::serve(&daemon, &paths);
    let mut conn = Conn::greeted(&paths.socket);
    conn.call("share.settings", json!({})).unwrap();

    std::thread::sleep(SETTLE); // timing: the daemon's own start-up work must be over before the quiet window opens
    let before = process_cpu_secs();
    std::thread::sleep(WINDOW); // timing: CPU use over a quiet stretch is the thing measured
    let used = process_cpu_secs() - before;
    daemon.stop();
    assert!(used < LIMIT_SECS, "an idle daemon used {used:.2} s of CPU in {WINDOW:?}: a thread does not block");
}
