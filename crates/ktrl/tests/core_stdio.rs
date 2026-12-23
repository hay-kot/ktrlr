mod common;

use std::io::Write;
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::Scratch;
use core_client::types::{Labels, RunSpec};
use core_client::{ConnectOptions, Core, Stream};
use test_support::{wait_for, wait_for_some};

/// The write half of `ktrl core stdio`'s stdin, which the test can close while the core still holds it.
#[derive(Clone)]
struct Stdin(Arc<Mutex<Option<ChildStdin>>>);

impl Write for Stdin {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().as_mut().ok_or(std::io::ErrorKind::BrokenPipe)?.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.lock().unwrap().as_mut().map_or(Ok(()), Write::flush)
    }
}

fn options() -> ConnectOptions {
    ConnectOptions { hello_timeout: Some(Duration::from_secs(60)) }
}

/// Starts `command` and connects core-client to its stdio.
fn connect(mut command: Command) -> (std::process::Child, Stdin, Arc<Core>) {
    let mut child = spawn::spawn(command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())).unwrap();
    let stdin = Stdin(Arc::new(Mutex::new(child.stdin.take())));
    let core = Core::connect_stream(child.stdout.take().unwrap(), stdin.clone(), options()).expect("hello over ktrl core stdio");
    (child, stdin, core)
}

#[test]
fn core_stdio_ends_when_its_client_closes_stdin() {
    let scratch = Scratch::new();
    let (mut child, stdin, core) = connect(scratch.command(&["core", "stdio"]));
    assert!(core.list(&Labels::new(), false).unwrap().is_empty());

    stdin.0.lock().unwrap().take();
    wait_for("ktrl core stdio to exit after stdin closed", || child.try_wait().unwrap().is_some());
    assert!(child.wait().unwrap().success());
}

#[test]
fn core_stdio_fails_with_a_hint_when_hc_is_missing() {
    let scratch = Scratch::new();
    let mut command = scratch.command(&["core", "stdio"]);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command.env("KTRLR_HC", scratch.path("no-such-hc"));
    let output = spawn::spawn(&mut command).unwrap().wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(ktrlr_proto::ErrorKind::Unavailable.exit_code() as i32));
    let report: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(report["kind"], "unavailable");
}

fn pinned_hc() -> Option<PathBuf> {
    let hc = match std::env::var_os("KTRLR_TEST_HC") {
        Some(hc) => PathBuf::from(hc),
        None => core_client::pin::pinned_dir(&PathBuf::from(std::env::var_os("HOME")?)).join(format!("hc{}", std::env::consts::EXE_SUFFIX)),
    };
    let version = spawn::output(Command::new(&hc).arg("--version").stdin(Stdio::null())).ok()?;
    String::from_utf8_lossy(&version.stdout).contains(core_client::pin::pinned_version()).then_some(hc)
}

/// Stops the test's own core session, also when the test panics.
struct CoreSession {
    hc: PathBuf,
    name: String,
}

impl Drop for CoreSession {
    fn drop(&mut self) {
        test_support::end_core_session(&self.hc, &self.name);
    }
}

#[test]
#[cfg(unix)]
fn a_terminal_of_the_real_core_attaches_and_types_through_core_stdio() {
    let Some(hc) = pinned_hc() else {
        assert!(std::env::var("KTRLR_REQUIRE_CORE").as_deref() != Ok("1"), "KTRLR_REQUIRE_CORE=1 but there is no pinned core");
        eprintln!("skipping: no pinned herdr-core");
        return;
    };
    let scratch = Scratch::new();
    let session = CoreSession { hc, name: std::env::var("KTRLR_TEST_CORE_SESSION").unwrap_or_else(|_| format!("kcs{}", std::process::id())) };
    let mut command = scratch.command(&["core", "stdio"]);
    command.env("KTRLR_HC", &session.hc).env("KTRLR_HC_SESSION", &session.name);
    let (mut child, stdin, core) = connect(command);

    let address = core.run(&RunSpec::new(vec!["sh".into(), "-c".into(), "read l; echo got:$l; sleep 30".into()])).unwrap();
    let attached = core.attach(&address, 80, 24, serde_json::json!({}), false).expect("attach through ktrl core stdio");
    core.input(attached.channel, b"hello\n");
    let mut screen = Vec::new();
    wait_for_some("the typed line echoed back", || {
        while let Ok(item) = attached.stream.try_recv() {
            if let Stream::Data(bytes) = item {
                screen.extend_from_slice(&bytes);
            }
        }
        String::from_utf8_lossy(&screen).contains("got:hello").then_some(())
    });

    core.kill(&address).unwrap();
    stdin.0.lock().unwrap().take();
    wait_for("ktrl core stdio to exit after stdin closed", || child.try_wait().unwrap().is_some());
    drop(session);
}
