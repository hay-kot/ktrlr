//! A terminal over ssh: the in-process ssh server serves the daemon channel from a scripted daemon and the terminal channel from the
//! repo's own `ktrl core stdio` in front of a real herdr-core on a scratch session. The test checks that the channel opens on the
//! first terminal, carries keys and frames, and closes with the last terminal. Waits are on conditions, never on time.
//!
//! It needs the pinned `hc` (`KTRLR_POKE_HC`, else under the home folder) and a built `ktrl` (`KTRLR_TEST_KTRL`, else
//! `target/debug/ktrl` of this checkout: `mise run cargo build -p ktrl`).

mod support;
use support::ktrl_process::KtrlProcess;
use support::scratch_core::{StopScratchCore, hc_command, pinned_hc};
use support::scripted_daemon::ScriptedDaemon;
use support::ssh_server::{self, Exec, ExecResult, Spec};

use core_client::types::RunSpec;
use core_client::{ConnectOptions, Core};
use ktrlr_mobile::hub::{Hub, HubListener, HubOptions, LinkState};
use ktrlr_mobile::model::{HubError, Snapshot};
use ktrlr_mobile::signer::{KeySigner, SoftwareSigner};
use ktrlr_mobile::ssh::{ConnectOutcome, REMOTE_CORE_COMMAND, REMOTE_DAEMON_COMMAND, SshLinks, SshTarget};
use ktrlr_mobile::terminal::{TermKey, TermKeyCode, Terminal, TerminalListener, TerminalReopen, terminal_reopen};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const SESSION: &str = "ktrlr-poke-test-ios4";
/// The fallback test runs beside the others, so it needs a core of its own to stop.
const FALLBACK_SESSION: &str = "ktrlr-poke-ios4-fb";
/// The started-terminal test's own core, for the same reason.
const START_SESSION: &str = "ktrlr-poke-ios4-start";
/// The dropped-channel test's own core, for the same reason.
const DROP_SESSION: &str = "ktrlr-poke-ios4-drop";
const PATIENCE: Duration = Duration::from_secs(90);
const HOST_SEED: u8 = 9;

const FIXTURE: &str = r#"
printf 'ready for a key\n'
read -n1 choice
printf '\npicked: %s\n' "$choice"
sleep 120
"#;

fn ktrl() -> PathBuf {
    let ktrl = std::env::var_os("KTRLR_TEST_KTRL").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/ktrl"));
    assert!(ktrl.exists(), "no ktrl at {}: run `mise run cargo build -p ktrl`, or set KTRLR_TEST_KTRL", ktrl.display());
    ktrl
}

/// A folder in /var/tmp, the home that the scripted daemon names. Make it before the test's [`StopScratchCore`], so that the
/// core has stopped when the folder goes.
fn scratch_home() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("ktrlr-ios4-").tempdir_in("/var/tmp").unwrap()
}

/// The daemon channel from a scripted daemon, the terminal channel from `ktrl core stdio`.
struct HubBackend {
    ktrl: KtrlProcess,
}

impl Exec for HubBackend {
    fn exec(&self, command: &str) -> ExecResult {
        match command {
            REMOTE_DAEMON_COMMAND => ScriptedDaemon.exec(command),
            REMOTE_CORE_COMMAND => self.ktrl.run(&["core", "stdio"]),
            other => ExecResult::Exit { code: 127, stderr: format!("not served: {other}\n") },
        }
    }
}

struct Links(Mutex<tokio::sync::mpsc::UnboundedSender<LinkState>>);

impl HubListener for Links {
    fn on_link(&self, link: LinkState) {
        let _ = self.0.lock().unwrap().send(link);
    }

    fn on_snapshot(&self, _snapshot: Snapshot) {}

    fn on_unread(&self) {}
}

/// A hub over ssh to `port`, connected and following the daemon.
async fn connected_hub(port: u16, signer: Arc<SoftwareSigner>) -> Arc<Hub> {
    connected_hub_and_links(port, signer).await.0
}

/// As `connected_hub`, with the link states the hub goes through from then on.
async fn connected_hub_and_links(port: u16, signer: Arc<SoftwareSigner>) -> (Arc<Hub>, tokio::sync::mpsc::UnboundedReceiver<LinkState>) {
    let (tx, mut links) = tokio::sync::mpsc::unbounded_channel();
    let target = SshTarget { host: "127.0.0.1".into(), port, user: "can".into(), pinned: Some(ssh_server::openssh(&ssh_server::host_key(HOST_SEED))), key_comment: "ktrlr-ios test".into() };
    let hub = Hub::over_ssh_with(Arc::new(SshLinks::new(target, signer as Arc<dyn KeySigner>)), Arc::new(Links(Mutex::new(tx))), None, HubOptions::default());
    assert!(matches!(hub.connect().await, ConnectOutcome::Connected { .. }));
    while !matches!(links.recv().await.expect("the hub is gone"), LinkState::Connected { .. }) {}
    (hub, links)
}

/// Hears a terminal's frames and how it closed.
struct Heard {
    dirty: Mutex<mpsc::Sender<()>>,
    closed: Mutex<mpsc::Sender<String>>,
}

impl TerminalListener for Heard {
    fn on_dirty(&self) {
        let _ = self.dirty.lock().unwrap().send(());
    }

    fn on_closed(&self, reason: String) {
        let _ = self.closed.lock().unwrap().send(reason);
    }
}

struct Dirty(Mutex<mpsc::Sender<()>>);

impl TerminalListener for Dirty {
    fn on_dirty(&self) {
        let _ = self.0.lock().unwrap().send(());
    }

    fn on_closed(&self, _reason: String) {}
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "gave up waiting for {what}");
        std::thread::sleep(Duration::from_millis(20)); // timing: the poll interval of a condition the test can see
    }
}

fn screen_text(terminal: &Terminal, seen: &mut std::collections::BTreeMap<u16, String>) -> String {
    for row in terminal.frame().dirty {
        seen.insert(row.index, row.runs.iter().map(|run| run.text.as_str()).collect());
    }
    seen.values().cloned().collect::<Vec<_>>().join("\n")
}

async fn open(hub: &Hub, address: &str) -> (Arc<Terminal>, mpsc::Receiver<()>) {
    let (tx, dirty) = mpsc::channel();
    let terminal = hub.open_terminal(address.to_owned(), 50, 12, support::hive_palette(), Arc::new(Dirty(Mutex::new(tx)))).await.expect("open the terminal over ssh");
    (terminal, dirty)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_terminal_opens_over_ssh_takes_a_key_and_the_channel_closes_with_the_last_terminal() {
    let hc = pinned_hc();
    let ktrl = ktrl();
    let app_home = scratch_home();
    let _stop = StopScratchCore(SESSION);
    let ended = Arc::new(AtomicUsize::new(0));
    let process = KtrlProcess {
        ktrl: ktrl.into_os_string(),
        env: vec![("KTRLR_APP_HOME", app_home.path().into()), ("KTRLR_HC_SESSION", SESSION.into()), ("KTRLR_HC", hc.clone().into_os_string())],
        ended: ended.clone(),
    };

    let desk = Core::connect(hc_command(SESSION), ConnectOptions { hello_timeout: Some(Duration::from_secs(60)) }).expect("connect to the scratch core");
    let address = desk.run(&RunSpec::new(vec!["bash".into(), "-c".into(), FIXTURE.into()])).expect("start the fixture terminal");

    let (signer, _) = SoftwareSigner::generate();
    let signer = Arc::new(signer);
    let device_key = ktrlr_mobile::signer::public_key(signer.as_ref(), "").unwrap();
    let spec = Spec { host_key: ssh_server::host_key(HOST_SEED), authorized: vec![device_key], authorized_file: None, kex: None, exec: Arc::new(HubBackend { ktrl: process }) };
    let server = ssh_server::start(spec, "127.0.0.1:0").await;
    let hub = connected_hub(server.addr.port(), signer).await;

    let core_commands = || server.stats.commands.lock().unwrap().iter().filter(|c| c.as_str() == REMOTE_CORE_COMMAND).count();
    assert_eq!(core_commands(), 0, "the terminal channel is opened by the first terminal, not by connect");

    let (first, first_dirty) = open(&hub, &address).await;
    assert_eq!(core_commands(), 1);
    let mut seen = Default::default();
    wait_until("the fixture's prompt on the phone", || {
        let _ = first_dirty.try_recv();
        screen_text(&first, &mut seen).contains("ready for a key")
    });
    first.key(TermKey { key: TermKeyCode::Character { text: "k".into() }, ctrl: false, alt: false, shift: false });
    wait_until("the typed key echoed back through the hub", || {
        let _ = first_dirty.try_recv();
        screen_text(&first, &mut seen).contains("picked: k")
    });

    let (second, _second_dirty) = open(&hub, &address).await;
    assert_eq!(core_commands(), 1, "a second terminal shares the channel");
    first.close();
    drop(first);
    assert_eq!(ended.load(Ordering::SeqCst), 0, "the channel stays while a terminal is open");
    second.close();
    drop(second);
    wait_until("ktrl core stdio to end with the last terminal", || ended.load(Ordering::SeqCst) == 1);

    let (third, _third_dirty) = open(&hub, &address).await;
    assert_eq!(core_commands(), 2, "the next terminal opens a new channel");
    third.close();
    drop(third);
    wait_until("the second ktrl core stdio to end", || ended.load(Ordering::SeqCst) == 2);

    let document =
        |name: &str| serde_json::json!({"spaces": [{"id": "terminals", "tabs": [{"id": "tb1", "name": name, "root": {"id": "p1", "type": "block", "content": {"terminal": address}}}]}], "kept": 1});
    let version = desk.call("doc.get", serde_json::json!({"name": "ktrlr"})).unwrap()["version"].clone();
    desk.call("doc.set", serde_json::json!({"name": "ktrlr", "version": version, "value": document("shell")})).expect("the desktop's layout");
    hub.rename_terminal("local".into(), address.clone(), " fixture logs ".into()).await.expect("a rename over ssh");
    let written = desk.call("doc.get", serde_json::json!({"name": "ktrlr"})).unwrap();
    assert_eq!(written["value"], document("fixture logs"), "the name is where the desktop reads it and the rest is as it was");
    hub.close_terminal(address.clone()).await.expect("a close over ssh");
    hub.close_terminal(address.clone()).await.expect("one that is gone counts as closed");
    hub.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_started_terminal_is_a_shell_in_its_folder_that_the_desktop_can_place() {
    let hc = pinned_hc();
    let ktrl = ktrl();
    let app_home = scratch_home();
    let _stop = StopScratchCore(START_SESSION);
    let code = app_home.path().join("code");
    std::fs::create_dir_all(&code).unwrap();
    let process = KtrlProcess {
        ktrl: ktrl.into_os_string(),
        env: vec![("KTRLR_APP_HOME", app_home.path().into()), ("KTRLR_HC_SESSION", START_SESSION.into()), ("KTRLR_HC", hc.clone().into_os_string())],
        ended: Arc::new(AtomicUsize::new(0)),
    };
    let desk = Core::connect(hc_command(START_SESSION), ConnectOptions { hello_timeout: Some(Duration::from_secs(60)) }).expect("connect to the scratch core");

    let (signer, _) = SoftwareSigner::generate();
    let signer = Arc::new(signer);
    let device_key = ktrlr_mobile::signer::public_key(signer.as_ref(), "").unwrap();
    let spec = Spec { host_key: ssh_server::host_key(HOST_SEED), authorized: vec![device_key], authorized_file: None, kex: None, exec: Arc::new(HubBackend { ktrl: process }) };
    let server = ssh_server::start(spec, "127.0.0.1:0").await;
    let hub = connected_hub(server.addr.port(), signer).await;

    let at_home = hub.start_terminal("local".into(), None).await.expect("start a terminal at home");
    let in_code = hub.start_terminal("local".into(), Some(format!("~/{}/code", app_home.path().file_name().unwrap().to_str().unwrap()))).await.expect("start a terminal under home");
    let listed = desk.list(&[("ktrlr.space".to_owned(), "terminals".to_owned())].into(), false).expect("the desktop's client lists the terminals");
    let record = |address: &str| listed.iter().find(|t| t.address == address).unwrap_or_else(|| panic!("{address} is not labelled for the desktop: {listed:?}"));
    assert_eq!(record(&at_home.address).cwd, "/var/tmp", "the home the daemon named, not the core's own folder");
    assert_eq!(record(&in_code.address).cwd, code.to_string_lossy());
    assert_ne!(record(&at_home.address).labels["ktrlr.tab"], record(&in_code.address).labels["ktrlr.tab"], "each gets a tab of its own");
    assert!(!at_home.name.is_empty() && at_home.name != at_home.address, "it is named after its shell: {at_home:?}");

    let HubError::Failed { kind, message } = hub.start_terminal("local".into(), Some("/var/tmp/ktrlr-ios4-no-such-folder".into())).await.unwrap_err();
    assert_eq!(kind, "spawn_failed");
    assert!(message.contains("/var/tmp/ktrlr-ios4-no-such-folder"), "{message}");

    let (terminal, dirty) = open(&hub, &in_code.address).await;
    terminal.text("stty size; echo in-$(basename \"$PWD\")\r".into());
    let mut seen = Default::default();
    wait_until("the shell to answer at the phone's size", || {
        let _ = dirty.try_recv();
        let screen = screen_text(&terminal, &mut seen);
        screen.contains("12 50") && screen.contains("in-code")
    });
    terminal.close();
    drop(terminal);
    for started in [&at_home, &in_code] {
        desk.kill(&started.address).expect("end the started terminal");
    }
    hub.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_terminal_whose_channel_drops_hears_lost_and_opens_again_once_the_link_is_back() {
    let hc = pinned_hc();
    let ktrl = ktrl();
    let app_home = scratch_home();
    let _stop = StopScratchCore(DROP_SESSION);
    let process = KtrlProcess {
        ktrl: ktrl.into_os_string(),
        env: vec![("KTRLR_APP_HOME", app_home.path().into()), ("KTRLR_HC_SESSION", DROP_SESSION.into()), ("KTRLR_HC", hc.clone().into_os_string())],
        ended: Arc::new(AtomicUsize::new(0)),
    };
    let desk = Core::connect(hc_command(DROP_SESSION), ConnectOptions { hello_timeout: Some(Duration::from_secs(60)) }).expect("connect to the scratch core");
    let address = desk.run(&RunSpec::new(vec!["bash".into(), "-c".into(), FIXTURE.into()])).expect("start the fixture terminal");

    let (signer, _) = SoftwareSigner::generate();
    let signer = Arc::new(signer);
    let device_key = ktrlr_mobile::signer::public_key(signer.as_ref(), "").unwrap();
    let spec = Spec { host_key: ssh_server::host_key(HOST_SEED), authorized: vec![device_key], authorized_file: None, kex: None, exec: Arc::new(HubBackend { ktrl: process }) };
    let server = ssh_server::start(spec, "127.0.0.1:0").await;
    let (hub, mut links) = connected_hub_and_links(server.addr.port(), signer).await;

    let (dirty_tx, dirty) = mpsc::channel();
    let (closed_tx, closed) = mpsc::channel();
    let listener = Arc::new(Heard { dirty: Mutex::new(dirty_tx), closed: Mutex::new(closed_tx) });
    let terminal = hub.open_terminal(address.clone(), 50, 12, support::hive_palette(), listener).await.expect("open the terminal over ssh");
    let mut seen = Default::default();
    wait_until("the fixture's prompt on the phone", || {
        let _ = dirty.try_recv();
        screen_text(&terminal, &mut seen).contains("ready for a key")
    });

    // Every channel ends under the app, as when the hub's core or daemon restarts: the terminal says it was lost, which is the
    // reason the screen opens it again for.
    server.drop_exec_channels().await;
    let reason = closed.recv_timeout(PATIENCE).expect("the terminal hears that it closed");
    assert_eq!(reason, "lost");
    assert_eq!(terminal_reopen(Some(reason), 0, true), TerminalReopen::After { ms: 0 });
    terminal.close();
    drop(terminal);

    while !matches!(links.recv().await.expect("the hub is gone"), LinkState::Connected { .. }) {}
    let (again, again_dirty) = open(&hub, &address).await;
    let mut seen = Default::default();
    wait_until("the same screen on the terminal opened again", || {
        let _ = again_dirty.try_recv();
        screen_text(&again, &mut seen).contains("ready for a key")
    });
    again.key(TermKey { key: TermKeyCode::Character { text: "z".into() }, ctrl: false, alt: false, shift: false });
    wait_until("a key typed after the reopen", || {
        let _ = again_dirty.try_recv();
        screen_text(&again, &mut seen).contains("picked: z")
    });
    again.close();
    drop(again);
    desk.kill(&address).expect("end the fixture terminal");
    hub.disconnect().await;
}

/// A hub home whose ktrl rejects `core` as release 0.1.290 does, and whose pinned `hc` is the scratch run's (it restores the real
/// HOME, because herdr-core finds its sockets under it and the test's own client uses the real one).
fn old_ktrl_home(hc: &std::path::Path) -> tempfile::TempDir {
    let home = scratch_home();
    let bin = home.path().join(".local/share/ktrlr/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let write_script = |file: &str, body: String| {
        let path = bin.join(file);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    };
    write_script("ktrl", "#!/bin/sh\necho \"error: unrecognized subcommand 'core'\" >&2\nexit 2\n".into());
    write_script("hc", format!("#!/bin/sh\nHOME='{}' exec '{}' \"$@\"\n", std::env::var("HOME").unwrap(), hc.display()));
    home
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_terminal_opens_over_ssh_on_a_hub_whose_ktrl_has_no_core_stdio_through_hc_connect() {
    let hc = pinned_hc();
    let home = old_ktrl_home(&hc);
    let _stop = StopScratchCore(FALLBACK_SESSION);
    let ended = Arc::new(AtomicUsize::new(0));
    let process = KtrlProcess { ktrl: "sh".into(), env: vec![("HOME", home.path().into()), ("KTRLR_HC_SESSION", FALLBACK_SESSION.into())], ended: ended.clone() };

    let desk = Core::connect(hc_command(FALLBACK_SESSION), ConnectOptions { hello_timeout: Some(Duration::from_secs(60)) }).expect("connect to the scratch core");
    let address = desk.run(&RunSpec::new(vec!["bash".into(), "-c".into(), FIXTURE.into()])).expect("start the fixture terminal");

    struct ShellBackend(KtrlProcess);
    impl Exec for ShellBackend {
        fn exec(&self, command: &str) -> ExecResult {
            match command {
                REMOTE_DAEMON_COMMAND => ScriptedDaemon.exec(command),
                REMOTE_CORE_COMMAND => self.0.run_shell(command),
                other => ExecResult::Exit { code: 127, stderr: format!("not served: {other}\n") },
            }
        }
    }

    let (signer, _) = SoftwareSigner::generate();
    let signer = Arc::new(signer);
    let device_key = ktrlr_mobile::signer::public_key(signer.as_ref(), "").unwrap();
    let spec = Spec { host_key: ssh_server::host_key(HOST_SEED), authorized: vec![device_key], authorized_file: None, kex: None, exec: Arc::new(ShellBackend(process)) };
    let server = ssh_server::start(spec, "127.0.0.1:0").await;
    let hub = connected_hub(server.addr.port(), signer).await;

    let (terminal, dirty) = open(&hub, &address).await;
    let mut seen = Default::default();
    wait_until("the fixture's prompt through hc connect", || {
        let _ = dirty.try_recv();
        screen_text(&terminal, &mut seen).contains("ready for a key")
    });
    terminal.key(TermKey { key: TermKeyCode::Character { text: "q".into() }, ctrl: false, alt: false, shift: false });
    wait_until("the typed key echoed back", || {
        let _ = dirty.try_recv();
        screen_text(&terminal, &mut seen).contains("picked: q")
    });
    terminal.close();
    drop(terminal);
    wait_until("hc connect to end with the last terminal", || ended.load(Ordering::SeqCst) == 1);

    desk.kill(&address).expect("end the fixture terminal");
    hub.disconnect().await;
}

#[test]
fn the_core_command_runs_ktrl_core_stdio_when_the_hub_has_it() {
    let home = scratch_home();
    let bin = home.path().join(".local/share/ktrlr/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let write_script = |file: &str, body: &str| {
        let path = bin.join(file);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    };
    write_script("ktrl", "#!/bin/sh\n[ \"$1 $2\" = 'core stdio' ] || exit 2\n[ \"$3\" = --help ] && exit 0\necho ktrl core stdio\n");
    write_script("hc", "#!/bin/sh\necho \"hc $1 in $HC_SESSION\"\n");
    let run = |home: &std::path::Path| {
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(REMOTE_CORE_COMMAND)
            .env("HOME", home)
            // The command falls back to a ktrl on PATH, and a machine with ktrlr installed has one.
            .env("PATH", "/usr/bin:/bin")
            .env_remove("KTRLR_HC")
            .env_remove("KTRLR_HC_SESSION")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).trim().to_owned(), String::from_utf8_lossy(&out.stderr).trim().to_owned())
    };
    assert_eq!(run(home.path()), (Some(0), "ktrl core stdio".into(), String::new()));

    write_script("ktrl", "#!/bin/sh\nexit 2\n");
    assert_eq!(run(home.path()), (Some(0), "hc connect in ktrlr".into(), String::new()), "an old ktrl falls back to hc connect in the ktrlr session");

    let _ = std::fs::remove_file(bin.join("ktrl"));
    assert_eq!(run(home.path()).1, "hc connect in ktrlr", "no ktrl at all still reaches hc");

    let _ = std::fs::remove_file(bin.join("hc"));
    let (code, _, stderr) = run(home.path());
    assert_eq!(code, Some(127));
    assert!(stderr.contains("start the ktrlr app"), "{stderr}");
}

#[test]
fn the_real_ktrl_answers_the_core_stdio_probe() {
    let status = Command::new(ktrl()).args(["core", "stdio", "--help"]).output().unwrap().status;
    assert!(status.success(), "the script's probe would send this ktrl to the fallback");
}

struct NoCoreKtrl;

impl Exec for NoCoreKtrl {
    fn exec(&self, command: &str) -> ExecResult {
        if command == REMOTE_CORE_COMMAND {
            return ExecResult::Exit { code: 2, stderr: "error: unrecognized subcommand 'core'\n".into() };
        }
        ScriptedDaemon.exec(command)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hub_whose_ktrl_has_no_core_stdio_fails_the_terminal_with_the_reason() {
    let (signer, _) = SoftwareSigner::generate();
    let signer = Arc::new(signer);
    let device_key = ktrlr_mobile::signer::public_key(signer.as_ref(), "").unwrap();
    let spec = Spec { host_key: ssh_server::host_key(HOST_SEED), authorized: vec![device_key], authorized_file: None, kex: None, exec: Arc::new(NoCoreKtrl) };
    let server = ssh_server::start(spec, "127.0.0.1:0").await;
    let hub = connected_hub(server.addr.port(), signer).await;

    let (tx, _dirty) = mpsc::channel();
    let Err(HubError::Failed { kind, message }) = hub.open_terminal("local/t1".into(), 50, 12, support::hive_palette(), Arc::new(Dirty(Mutex::new(tx)))).await else {
        panic!("the terminal must not open")
    };
    assert_eq!(kind, "unavailable");
    assert!(message.contains("exited with 2") && message.contains("unrecognized subcommand"), "{message}");
}
