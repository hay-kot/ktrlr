//! A terminal over ssh: the in-process ssh server serves the daemon channel from a scripted daemon and the terminal channel from the
//! repo's own `ktrl core stdio` in front of a real herdr-core on a scratch session. The test checks that the channel opens on the
//! first terminal, carries keys and frames, and closes with the last terminal. Waits are on conditions, never on time.
//!
//! It needs the pinned `hc` (`KTRLR_POKE_HC`, else under the home folder) and a built `ktrl` (`KTRLR_TEST_KTRL`, else
//! `target/debug/ktrl` of this checkout: `just cargo build -p ktrl`).

mod support;
use support::ktrl_process::KtrlProcess;
use support::scripted_daemon::ScriptedDaemon;
use support::ssh_server::{self, Exec, ExecResult, Spec};

use core_client::types::RunSpec;
use core_client::{ConnectOptions, Core};
use ktrlr_mobile::hub::{Hub, HubListener, HubOptions, LinkState};
use ktrlr_mobile::model::{HubError, Snapshot};
use ktrlr_mobile::signer::{KeySigner, SoftwareSigner};
use ktrlr_mobile::ssh::{ConnectOutcome, REMOTE_CORE_COMMAND, REMOTE_DAEMON_COMMAND, SshLinks, SshTarget};
use ktrlr_mobile::terminal::{TermKey, TermKeyCode, Terminal, TerminalListener};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const SESSION: &str = "ktrlr-poke-test-ios4";
const PATIENCE: Duration = Duration::from_secs(90);
const HOST_SEED: u8 = 9;

const FIXTURE: &str = r#"
printf 'ready for a key\n'
read -n1 choice
printf '\npicked: %s\n' "$choice"
sleep 120
"#;

fn pinned_hc() -> PathBuf {
    let hc = std::env::var_os("KTRLR_POKE_HC").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").expect("HOME is not set")).join(".local/share/ktrlr/bin/hc"));
    assert!(hc.exists(), "the pinned hc is missing at {}: run the ktrlr app once to unpack it, or set KTRLR_POKE_HC", hc.display());
    hc
}

fn ktrl() -> PathBuf {
    let ktrl = std::env::var_os("KTRLR_TEST_KTRL").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/ktrl"));
    assert!(ktrl.exists(), "no ktrl at {}: run `just cargo build -p ktrl`, or set KTRLR_TEST_KTRL", ktrl.display());
    ktrl
}

struct StopScratchCore;

impl Drop for StopScratchCore {
    fn drop(&mut self) {
        let _ = Command::new(pinned_hc()).args(["server", "stop"]).env("HC_SESSION", SESSION).output();
    }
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
}

/// A hub over ssh to `port`, connected and following the daemon.
async fn connected_hub(port: u16, signer: Arc<SoftwareSigner>) -> Arc<Hub> {
    let (tx, mut links) = tokio::sync::mpsc::unbounded_channel();
    let target = SshTarget { host: "127.0.0.1".into(), port, user: "can".into(), pinned: Some(ssh_server::openssh(&ssh_server::host_key(HOST_SEED))), key_comment: "ktrlr-ios test".into() };
    let hub = Hub::over_ssh_with(Arc::new(SshLinks::new(target, signer as Arc<dyn KeySigner>)), Arc::new(Links(Mutex::new(tx))), None, HubOptions::default());
    assert!(matches!(hub.connect().await, ConnectOutcome::Connected { .. }));
    while !matches!(links.recv().await.expect("the hub is gone"), LinkState::Connected { .. }) {}
    hub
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
    let _stop = StopScratchCore;
    let app_home = PathBuf::from("/var/tmp/ktrlr-ios4-ssh-terminal");
    std::fs::create_dir_all(&app_home).unwrap();
    let ended = Arc::new(AtomicUsize::new(0));
    let process = KtrlProcess {
        ktrl: ktrl.into_os_string(),
        env: vec![("KTRLR_APP_HOME", app_home.into_os_string()), ("KTRLR_HC_SESSION", SESSION.into()), ("KTRLR_HC", hc.clone().into_os_string())],
        ended: ended.clone(),
    };

    let mut hc_command = Command::new(&hc);
    hc_command.env("HC_SESSION", SESSION);
    let desk = Core::connect(hc_command, ConnectOptions { hello_timeout: Some(Duration::from_secs(60)) }).expect("connect to the scratch core");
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

    desk.kill(&address).expect("end the fixture terminal");
    hub.disconnect().await;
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
