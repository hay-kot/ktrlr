//! Runs the typed calls against a real herdr-core: `KTRLR_TEST_HC`, else the
//! pinned `hc` under the home directory. Without one the tests print why and
//! pass; `KTRLR_REQUIRE_CORE=1` makes that a failure.

use core_client::pin;
use core_client::types::{Labels, RunSpec, SendOptions, Terminal};
use core_client::watch::{Change, Filter, StatusBoard};
use core_client::{ConnectOptions, Core};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use test_support::wait_for_some;

const SESSION_KEY: &str = "ktrlr.session";
static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A core session of this test only. Dropping it stops that core. The name is short because
/// the session's socket path has a length limit (103 bytes on macOS).
struct Session {
    hc: PathBuf,
    name: String,
    core: Arc<Core>,
}

impl Drop for Session {
    fn drop(&mut self) {
        test_support::end_core_session(&self.hc, &self.name);
    }
}

fn command(hc: &PathBuf, session: &str) -> Command {
    let mut command = Command::new(hc);
    command.env("HC_SESSION", session);
    command
}

fn pinned_hc() -> Result<PathBuf, String> {
    let hc = match std::env::var_os("KTRLR_TEST_HC") {
        Some(hc) => PathBuf::from(hc),
        None => {
            let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
            pin::pinned_dir(&PathBuf::from(home)).join("hc")
        }
    };
    let out = Command::new(&hc).arg("--version").output().map_err(|e| format!("cannot run {}: {e}", hc.display()))?;
    let version = String::from_utf8_lossy(&out.stdout);
    if !version.contains(pin::pinned_version()) {
        return Err(format!("{} is `{}`, not the pinned {}", hc.display(), version.trim(), pin::pinned_version()));
    }
    Ok(hc)
}

/// None when there is no pinned core and the test may skip.
fn session() -> Option<Session> {
    let hc = match pinned_hc() {
        Ok(hc) => hc,
        Err(why) => {
            assert!(std::env::var("KTRLR_REQUIRE_CORE").as_deref() != Ok("1"), "KTRLR_REQUIRE_CORE=1 but there is no core: {why}");
            eprintln!("skipping: {why}");
            return None;
        }
    };
    let name = format!("test-cc-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
    let core = Core::connect(command(&hc, &name), ConnectOptions::default()).expect("connect to the test core");
    Some(Session { hc, name, core })
}

fn labelled(key: &str, value: &str) -> Labels {
    Labels::from([(key.to_owned(), value.to_owned())])
}

fn sh(program: &str) -> RunSpec {
    RunSpec::new(vec!["sh".into(), "-c".into(), program.into()])
}

fn scratch_dir(session: &Session) -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::Builder::new().prefix(&session.name).tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    (temp, dir)
}

#[test]
fn run_lists_by_label_and_read_sees_the_output() {
    let Some(session) = session() else { return };
    let (_temp, dir) = scratch_dir(&session);
    let mut spec = sh("echo printed-by-run; sleep 30");
    spec.cwd = Some(dir.to_string_lossy().into_owned());
    spec.labels = labelled(SESSION_KEY, "s1");
    let address = session.core.run(&spec).unwrap();

    let listed = session.core.list(&labelled(SESSION_KEY, "s1"), false).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].address, address);
    assert_eq!(PathBuf::from(&listed[0].cwd).canonicalize().unwrap(), dir);
    assert!(session.core.list(&labelled(SESSION_KEY, "other"), false).unwrap().is_empty());

    wait_for_some("the program's output", || session.core.read(&address, 0).ok().filter(|r| r.text.contains("printed-by-run")));
    session.core.kill(&address).unwrap();
}

#[test]
fn a_test_session_leaves_no_state_folder_behind() {
    let Some(session) = session() else { return };
    let address = session.core.run(&sh("sleep 30")).unwrap();
    session.core.kill(&address).unwrap();
    let state = test_support::core_state_dir(&session.name);
    assert!(state.as_ref().is_none_or(|dir| dir.is_dir()), "core keeps its state in {state:?}; the check below would see nothing");
    drop(session);
    assert!(state.is_none_or(|dir| !dir.exists()), "the test's core session leaves no state folder behind");
}

#[test]
fn send_text_reaches_the_program() {
    let Some(session) = session() else { return };
    let address = session.core.run(&sh("read l; echo got:$l; sleep 30")).unwrap();
    session.core.send_text(&address, "ping", &SendOptions { force: true, ..Default::default() }).unwrap();
    wait_for_some("the echoed input", || session.core.read(&address, 0).ok().filter(|r| r.text.contains("got:ping")));
    session.core.kill(&address).unwrap();
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    bytes
        .chunks(3)
        .flat_map(|chunk| {
            let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
            (0..4).map(move |i| if i <= chunk.len() { ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' })
        })
        .collect()
}

fn osc_7501(body: &str) -> String {
    format!("\x1b]7501;{body}\x1b\\")
}

#[cfg(unix)]
#[test]
fn a_login_label_reaches_the_status_board_until_the_agent_reports() {
    let Some(session) = session() else { return };
    let mut watch = session.core.watch(&Filter::default()).unwrap();
    let mut board = StatusBoard::new(SESSION_KEY);
    let idle = osc_7501("state=idle:app=test");
    let mut spec = sh(&format!("read answer; printf '%s' '{idle}'; sleep 30"));
    spec.labels = labelled(SESSION_KEY, "s1");
    let address = session.core.run(&spec).unwrap();
    session
        .core
        .call(
            "terminal.label",
            serde_json::json!({
                "terminal": address,
                "labels": { (core_client::startup::LOGIN_LABEL): "Sign in to test" }
            }),
        )
        .unwrap();
    let wait_for_status = |watch: &mut core_client::watch::Watch, board: &mut StatusBoard, want: &str| {
        wait_for_some(want, || {
            for change in watch.try_next() {
                board.apply(&change);
            }
            board.all().find_map(|terminal| terminal.status.clone().filter(|status| status.state == want))
        })
    };
    let blocked = wait_for_status(&mut watch, &mut board, "blocked");
    assert_eq!(blocked.msg.as_deref(), Some("Sign in to test"));
    session.core.send_text(&address, "signed in", &SendOptions { force: true, ..Default::default() }).unwrap();
    assert_eq!(wait_for_status(&mut watch, &mut board, "idle").app.as_deref(), Some("test"));
    session.core.kill(&address).unwrap();
}

#[test]
fn a_status_board_follows_working_blocked_done() {
    let Some(session) = session() else { return };
    let mut watch = session.core.watch(&Filter::default()).unwrap();
    let mut board = StatusBoard::new(SESSION_KEY);

    let blocked = format!("state=blocked:kind=permission:app=test:msg={}", base64(b"approve Bash: touch x"));
    let program = format!("printf %s '{}'; sleep 0.3; printf %s '{}'; sleep 0.3; printf %s '{}'; sleep 30", osc_7501("state=working:app=test"), osc_7501(&blocked), osc_7501("state=done:app=test"),);
    let mut spec = sh(&program);
    spec.labels = labelled(SESSION_KEY, "s1");
    let address = session.core.run(&spec).unwrap();

    let mut seen: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    wait_for_some("the done status", || {
        for change in watch.try_next() {
            for status_change in board.apply(&change) {
                assert_eq!(status_change.value, "s1");
                let Some(status) = status_change.status else { continue };
                let report = (status.state, status.kind, status.msg);
                if seen.last() != Some(&report) {
                    seen.push(report);
                }
            }
        }
        seen.iter().any(|(state, ..)| state == "done").then_some(())
    });
    let words = |kind: Option<&str>, msg: Option<&str>| (kind.map(str::to_owned), msg.map(str::to_owned));
    let states: Vec<&str> = seen.iter().map(|(state, ..)| state.as_str()).collect();
    assert_eq!(states, ["working", "blocked", "done"], "{seen:?}");
    assert_eq!((seen[1].1.clone(), seen[1].2.clone()), words(Some("permission"), Some("approve Bash: touch x")));
    assert_eq!(board.terminals("s1").map(|t: &Terminal| t.address.as_str()).collect::<Vec<_>>(), [address.as_str()]);

    assert!(matches!(watch.try_next().as_slice(), [] | [Change::Event(_), ..]));
    session.core.kill(&address).unwrap();
}

#[test]
fn a_paint_keeps_dim_text_and_leaves_the_size_alone() {
    let Some(session) = session() else { return };
    let address = session.core.run(&sh("printf 'typed \\033[2mdim\\033[0m done'; sleep 30")).unwrap();
    wait_for_some("the program's output", || session.core.read(&address, 0).ok().filter(|r| r.text.contains("done")));
    let size = || {
        let t = session.core.call("terminal.get", serde_json::json!({"terminal": address})).unwrap();
        (t["cols"].as_u64().unwrap() as u16, t["rows"].as_u64().unwrap() as u16)
    };
    let before = size();

    let paint = session.core.paint(&address, Duration::from_millis(40), Duration::from_millis(250), Duration::from_secs(2)).unwrap();
    let text = String::from_utf8_lossy(&paint.bytes);
    assert!(text.contains("typed ") && text.contains("\x1b[2mdim"), "the paint keeps the dim style: {text:?}");
    assert_eq!((paint.cols, paint.rows), before, "the paint is of the terminal's own size");
    assert_eq!(paint.ended, core_client::PaintEnd::Quiet, "a still screen ends the paint on quiet, not at the limit");
    assert_eq!(size(), before, "a watch-only attach never resizes");
    session.core.kill(&address).unwrap();
}

/// t-hwy9pclj: a paint of a spinner used to run to its limit, so every `session.read` of a working agent took 2 s.
#[test]
fn a_paint_of_a_program_that_never_pauses_ends_soon_after_its_first_frame() {
    let Some(session) = session() else { return };
    let address = session.core.run(&sh("while :; do printf '\\rtick'; done")).unwrap();
    wait_for_some("the ticks", || session.core.read(&address, 0).ok().filter(|r| r.text.contains("tick")));

    let paint = session.core.paint(&address, Duration::from_millis(40), Duration::from_millis(250), Duration::from_secs(60)).unwrap();
    // A loaded machine can still leave a 40 ms gap, which ends the paint on quiet: also early, also right.
    assert!(matches!(paint.ended, core_client::PaintEnd::Busy | core_client::PaintEnd::Quiet), "{:?}", paint.ended);
    assert!(String::from_utf8_lossy(&paint.bytes).contains("tick"), "the paint holds the screen");
    // timing: ending early is the behavior under test; the limit is far above the busy time, so load cannot blur the two.
    assert!(paint.wait < Duration::from_secs(30), "the paint ended at the busy time, not at its limit: {:?}", paint.wait);
    session.core.kill(&address).unwrap();
}
