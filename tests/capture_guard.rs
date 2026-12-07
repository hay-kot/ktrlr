//! Captures are public (t-7jsegtyp): `scripts/capture` refuses an app that does not run on a demo home or that
//! carries a terminal session's variables. `capture check <pid>` is the check shot, record and up run, here against
//! stand-in processes with the environment each case needs.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};

struct Stand(Child);

impl Drop for Stand {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A process that waits with exactly `env`: this test binary running `stand_in_waits`. Not `/bin/sleep`: macOS hides
/// the environment of its own system binaries from `ps -E`, which the app is not.
fn stand_in(env: &[(&str, &Path)], extra: &[(&str, &str)]) -> Stand {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "stand_in_waits", "--ignored", "--quiet"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("KTRLR_CAPTURE_STAND_IN", "1");
    for (k, v) in env {
        cmd.env(k, v);
    }
    for (k, v) in extra {
        cmd.env(k, v);
    }
    Stand(cmd.spawn().expect("the stand-in starts"))
}

#[test]
#[ignore = "run by capture_refuses_an_app_off_the_demo_home_or_with_session_variables as its stand-in app"]
fn stand_in_waits() {
    if std::env::var_os("KTRLR_CAPTURE_STAND_IN").is_some() {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

fn check(stand: &Stand) -> Output {
    // ps -E can miss the environment of a process that has not finished exec yet.
    std::thread::sleep(std::time::Duration::from_millis(200));
    Command::new("bash")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/capture"))
        .arg("check")
        .arg(stand.0.id().to_string())
        .output()
        .expect("capture runs")
}

fn scratch(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ktrlr-capture-guard-{}-{name}", std::process::id()));
    std::fs::create_dir_all(dir.join(".config")).unwrap();
    dir
}

#[test]
fn capture_refuses_an_app_off_the_demo_home_or_with_session_variables() {
    let demo = scratch("demo");
    std::fs::write(demo.join(".ktrlr-demo-home"), "").unwrap();
    let real = scratch("real");
    let config = demo.join(".config");

    let ok = check(&stand_in(
        &[("HOME", &demo), ("XDG_CONFIG_HOME", &config)],
        &[],
    ));
    assert!(
        ok.status.success(),
        "a demo home passes: {}",
        String::from_utf8_lossy(&ok.stderr)
    );

    let off = check(&stand_in(&[("HOME", &real)], &[]));
    assert!(
        !off.status.success(),
        "a HOME without the demo marker is refused"
    );
    assert!(String::from_utf8_lossy(&off.stderr).contains("not a demo home"));

    let outside = check(&stand_in(
        &[("HOME", &demo), ("XDG_CONFIG_HOME", &real)],
        &[],
    ));
    assert!(
        !outside.status.success(),
        "a config home outside the demo home is refused"
    );

    for var in [
        "KTRLR_TOKEN",
        "KTRLR_SESSION",
        "HC_TERMINAL_SOCKET",
        "HC_TERMINAL_ID",
        "HC_SCOPE",
    ] {
        let leaky = check(&stand_in(&[("HOME", &demo)], &[(var, "x")]));
        assert!(
            !leaky.status.success(),
            "{var} from a terminal session is refused"
        );
        assert!(String::from_utf8_lossy(&leaky.stderr).contains(var));
    }

    let _ = std::fs::remove_dir_all(&demo);
    let _ = std::fs::remove_dir_all(&real);
}
