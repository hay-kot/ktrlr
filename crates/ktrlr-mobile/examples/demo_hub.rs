//! A made-up hub for the simulator: an ssh server on localhost with a made-up host key, serving `ktrl daemon stdio` of a scratch
//! daemon and `ktrl core stdio` of the scratch core session, which holds one made-up terminal (a key menu) for the app to open. The app connects to it as to a real hub, so Add a device, the trust sheet and Needs you can run end to end.
//!
//!   demo_hub [--port N] [--home DIR] [--hc-session NAME] [--ktrl PATH] [--authorize 'ecdsa-sha2-nistp256 AAAA...'] [--pair-extra HOST]
//!
//! Defaults: a random port on 127.0.0.1, home /var/tmp/ktrlr-ios-demo-hub, core session ktrlr-demo-hub, `ktrl` from PATH
//! (or KTRLR_DEMO_KTRL), `hc` from KTRLR_HC or the app's pinned one. The daemon runs with KTRLR_APP_HOME and KTRLR_HC_SESSION set to those, never your own, and exits with
//! this process. Keys that may log in: every `--authorize` line, the demo test key (`<home>/ssh/test-key.pkcs8`, made on first run), and
//! whatever lines are in `<home>/ssh/authorized_keys`, read again at each attempt: append the key the app shows under "copy key".
//! The host key is the same on every run; its fingerprint is printed. Ctrl-c stops it.

#[path = "../tests/support/mod.rs"]
mod support;

use core_client::types::{Labels, RunSpec};
use core_client::{ConnectOptions, Core};
use ktrlr_mobile::pairing::{Pairing, PairingRoute, encode_pairing};
use ktrlr_mobile::signer::{SoftwareSigner, authorized_keys_line, public_key};
use ktrlr_mobile::ssh::{REMOTE_CORE_COMMAND, REMOTE_DAEMON_COMMAND};
use russh::keys::ssh_key::PublicKey;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use support::ktrl_process::KtrlProcess;
use support::ssh_server::{self, Exec, ExecResult, Spec};

/// The made-up host key's seed: it is public, and only this demo trusts it.
const DEMO_HOST_SEED: u8 = 0x42;

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|at| args.get(at + 1).cloned())
}

struct ScratchHub {
    process: KtrlProcess,
}

impl Exec for ScratchHub {
    fn exec(&self, command: &str) -> ExecResult {
        match command {
            REMOTE_DAEMON_COMMAND => self.process.run(&["daemon", "stdio"]),
            REMOTE_CORE_COMMAND => self.process.run(&["core", "stdio"]),
            other => ExecResult::Exit { code: 127, stderr: format!("demo_hub only serves the app's ktrl daemon stdio and ktrl core stdio, not {other:?}\n") },
        }
    }
}

/// A made-up terminal in the scratch core session, for the app to open: a menu that takes one key and says what it got.
const DEMO_TERMINAL: &str = r#"
printf 'demo-hub terminal\n\n1. Review the diff\n2. Run the tests\n3. Ship it\n\npick one: '
while read -r -n1 choice; do
  printf '\nyou picked %s\n\npick one: ' "$choice"
done
"#;

/// The terminal's script file, so the core names it "bash demo-terminal.sh".
const DEMO_TERMINAL_FILE: &str = "demo-terminal.sh";

/// Starts the demo terminal when the scratch session has none, as a scratch core client that ends again at once: the terminal lives in the core.
fn start_demo_terminal(hc: &std::path::Path, session: &str, home: &std::path::Path) {
    let script = home.join(DEMO_TERMINAL_FILE);
    std::fs::write(&script, DEMO_TERMINAL).expect("the demo terminal's script is written");
    let mut command = std::process::Command::new(hc);
    command.env("HC_SESSION", session);
    let core =
        Core::connect(command, ConnectOptions { hello_timeout: Some(Duration::from_secs(60)) }).expect("the scratch core answers (run the ktrlr app once to unpack herdr-core, or set KTRLR_HC)");
    let mut labels = Labels::new();
    labels.insert("ktrlr.demo".into(), "hub-terminal".into());
    if core.list(&labels, false).expect("the scratch core lists its terminals").is_empty() {
        let mut spec = RunSpec::new(vec!["bash".into(), script.display().to_string()]);
        spec.labels = labels;
        core.run(&spec).expect("the demo terminal starts");
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let home = PathBuf::from(flag(&args, "--home").unwrap_or_else(|| "/var/tmp/ktrlr-ios-demo-hub".into()));
    let hc_session = flag(&args, "--hc-session").unwrap_or_else(|| "ktrlr-demo-hub".into());
    let ktrl = flag(&args, "--ktrl").or_else(|| std::env::var("KTRLR_DEMO_KTRL").ok()).unwrap_or_else(|| "ktrl".into());
    let hc = std::env::var_os("KTRLR_HC").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").expect("HOME is set")).join(".local/share/ktrlr/bin/hc"));
    let app_home = home.join("app");
    let process = KtrlProcess {
        ktrl: ktrl.into(),
        env: vec![
            ("KTRLR_APP_HOME", app_home.into_os_string()),
            ("KTRLR_HC_SESSION", hc_session.clone().into()),
            ("KTRLR_HC", hc.clone().into_os_string()),
            ("KTRLR_DAEMON_EXIT_WITH", std::process::id().to_string().into()),
        ],
        ended: Default::default(),
    };
    let ssh_dir = home.join("ssh");
    std::fs::create_dir_all(&ssh_dir).expect("the demo home is writable");

    let key_file = ssh_dir.join("test-key.pkcs8");
    let test_signer = match std::fs::read(&key_file).ok().and_then(|bytes| SoftwareSigner::from_pkcs8(&bytes).ok()) {
        Some(signer) => signer,
        None => {
            let (signer, pkcs8) = SoftwareSigner::generate();
            std::fs::write(&key_file, pkcs8).expect("the test key is written");
            signer
        }
    };
    let mut authorized = vec![public_key(&test_signer, "demo test key").unwrap()];
    for line in args.iter().enumerate().filter(|(_, a)| *a == "--authorize").filter_map(|(at, _)| args.get(at + 1)) {
        authorized.push(PublicKey::from_openssh(line).expect("--authorize takes an authorized_keys line"));
    }
    let authorized_file = ssh_dir.join("authorized_keys");
    if !authorized_file.exists() {
        std::fs::write(&authorized_file, "").expect("authorized_keys is written");
    }

    start_demo_terminal(&hc, &hc_session, &home);
    let host_key = ssh_server::host_key(DEMO_HOST_SEED);
    let spec = Spec { host_key: host_key.clone(), authorized, authorized_file: Some(authorized_file.clone()), kex: None, exec: Arc::new(ScratchHub { process }) };
    let bind = format!("127.0.0.1:{}", flag(&args, "--port").unwrap_or_else(|| "0".into()));
    let server = ssh_server::start(spec, &bind).await;

    println!("demo_hub: listening on {}", server.addr);
    println!("demo_hub: host key {} {}", host_key.algorithm(), ssh_server::fingerprint(&host_key));
    println!("demo_hub: host key line {}", ssh_server::openssh(&host_key));
    println!("demo_hub: test key file {}", key_file.display());
    println!("demo_hub: test key line {}", authorized_keys_line(&test_signer, "demo test key").unwrap());
    println!("demo_hub: authorize more keys by appending to {}", authorized_file.display());
    let routes = flag(&args, "--pair-extra").map(|host| vec![PairingRoute { label: "Tailscale".into(), host, port: None }]).unwrap_or_default();
    let pairing = Pairing { name: "Demo hub".into(), user: "demo".into(), host: server.addr.ip().to_string(), port: server.addr.port(), host_key: ssh_server::openssh(&host_key), routes };
    println!("demo_hub: pairing link {}", encode_pairing(pairing));
    let _ = tokio::signal::ctrl_c().await;
    println!("demo_hub: stopping");
}
