//! A made-up hub for the simulator: an ssh server on localhost with a made-up host key, serving `ktrl daemon stdio` of a scratch
//! daemon. The app connects to it as to a real hub, so Add a device, the trust sheet and Needs you can run end to end.
//!
//!   demo_hub [--port N] [--home DIR] [--hc-session NAME] [--ktrl PATH] [--authorize 'ecdsa-sha2-nistp256 AAAA...']
//!
//! Defaults: a random port on 127.0.0.1, home /var/tmp/ktrlr-ios-demo-hub, core session ktrlr-demo-hub, `ktrl` from PATH
//! (or KTRLR_DEMO_KTRL). The daemon runs with KTRLR_APP_HOME and KTRLR_HC_SESSION set to those, never your own, and exits with
//! this process. Keys that may log in: every `--authorize` line, the demo test key (`<home>/ssh/test-key.pkcs8`, made on first run), and
//! whatever lines are in `<home>/ssh/authorized_keys`, read again at each attempt: append the key the app shows under "copy key".
//! The host key is the same on every run; its fingerprint is printed. Ctrl-c stops it.

#[path = "../tests/support/mod.rs"]
mod support;

use ktrlr_mobile::signer::{SoftwareSigner, authorized_keys_line, public_key};
use ktrlr_mobile::ssh::REMOTE_DAEMON_COMMAND;
use russh::keys::ssh_key::PublicKey;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use support::ssh_server::{self, Exec, ExecResult, Spec};
use tokio::process::Command;

/// The made-up host key's seed: it is public, and only this demo trusts it.
const DEMO_HOST_SEED: u8 = 0x42;

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|at| args.get(at + 1).cloned())
}

struct ScratchDaemon {
    ktrl: String,
    home: PathBuf,
    hc_session: String,
}

impl Exec for ScratchDaemon {
    fn exec(&self, command: &str) -> ExecResult {
        if command != REMOTE_DAEMON_COMMAND {
            return ExecResult::Exit { code: 127, stderr: format!("demo_hub only serves the app's ktrl daemon stdio, not {command:?}\n") };
        }
        let child = Command::new(&self.ktrl)
            .args(["daemon", "stdio"])
            .env("KTRLR_APP_HOME", &self.home)
            .env("KTRLR_HC_SESSION", &self.hc_session)
            .env("KTRLR_DAEMON_EXIT_WITH", std::process::id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        match child {
            Ok(mut child) => {
                let stdin = child.stdin.take().unwrap();
                let stdout = child.stdout.take().unwrap();
                tokio::spawn(async move {
                    let _ = child.wait().await;
                });
                ExecResult::Run(Box::new(stdout), Box::new(stdin))
            }
            Err(error) => ExecResult::Exit { code: 127, stderr: format!("cannot start {}: {error}\n", self.ktrl) },
        }
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let home = PathBuf::from(flag(&args, "--home").unwrap_or_else(|| "/var/tmp/ktrlr-ios-demo-hub".into()));
    let hc_session = flag(&args, "--hc-session").unwrap_or_else(|| "ktrlr-demo-hub".into());
    let ktrl = flag(&args, "--ktrl").or_else(|| std::env::var("KTRLR_DEMO_KTRL").ok()).unwrap_or_else(|| "ktrl".into());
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

    let host_key = ssh_server::host_key(DEMO_HOST_SEED);
    let spec = Spec { host_key: host_key.clone(), authorized, authorized_file: Some(authorized_file.clone()), kex: None, exec: Arc::new(ScratchDaemon { ktrl, home: home.join("app"), hc_session }) };
    let bind = format!("127.0.0.1:{}", flag(&args, "--port").unwrap_or_else(|| "0".into()));
    let server = ssh_server::start(spec, &bind).await;

    println!("demo_hub: listening on {}", server.addr);
    println!("demo_hub: host key {} {}", host_key.algorithm(), ssh_server::fingerprint(&host_key));
    println!("demo_hub: host key line {}", ssh_server::openssh(&host_key));
    println!("demo_hub: test key file {}", key_file.display());
    println!("demo_hub: test key line {}", authorized_keys_line(&test_signer, "demo test key").unwrap());
    println!("demo_hub: authorize more keys by appending to {}", authorized_file.display());
    let _ = tokio::signal::ctrl_c().await;
    println!("demo_hub: stopping");
}
