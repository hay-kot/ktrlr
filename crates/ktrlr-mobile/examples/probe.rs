//! Connects to a real sshd with a P-256 key file and prints what the phone's ssh link would see: the outcome, the negotiated key
//! exchange, whether it is post-quantum, and the host key.
//!
//!   probe <host[:port]> [--user NAME] [--key FILE] [--pin 'ssh-ed25519 AAAA...' | --trust]
//!
//! `--key` is a PKCS#8 document (made on first use, and its authorized_keys line printed) or an unencrypted OpenSSH P-256 key.
//! The host key is never read from known_hosts: without `--pin` the probe stops at first contact, and `--trust` pins what the
//! host offers and goes on. It runs `ktrl daemon stdio` on the host and says hello, as the app does.

use ktrlr_mobile::signer::{KeySigner, SoftwareSigner, authorized_keys_line};
use ktrlr_mobile::ssh::{self, ConnectOutcome, SshLinks, SshTarget};
use russh::keys::PrivateKey;
use russh::keys::ssh_key::private::{EcdsaKeypair, KeypairData};
use std::path::Path;
use std::sync::Arc;

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|at| args.get(at + 1).cloned())
}

fn load_key(path: &Path) -> Result<SoftwareSigner, String> {
    if !path.exists() {
        let (signer, pkcs8) = SoftwareSigner::generate();
        std::fs::write(path, pkcs8).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        #[cfg(unix)]
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).map_err(|e| e.to_string())?;
        println!("made a new key in {}", path.display());
        return Ok(signer);
    }
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if let Ok(signer) = SoftwareSigner::from_pkcs8(&bytes) {
        return Ok(signer);
    }
    let key = PrivateKey::from_openssh(&bytes).map_err(|e| format!("{} is neither PKCS#8 nor an OpenSSH key: {e}", path.display()))?;
    match key.key_data() {
        KeypairData::Ecdsa(EcdsaKeypair::NistP256 { private, public }) => SoftwareSigner::from_scalar_and_point(private.as_slice(), public.as_bytes()).map_err(|e| e.to_string()),
        _ => Err("the key is not ECDSA P-256".into()),
    }
}

fn print_outcome(outcome: &ConnectOutcome) {
    match outcome {
        ConnectOutcome::Connected { kex, post_quantum, host_key } => {
            println!("connected: kex {kex}, post_quantum: {post_quantum}");
            println!("host key: {} {}", host_key.algorithm, host_key.sha256);
        }
        ConnectOutcome::HostKeyUnknown { host_key, kex, post_quantum } => {
            println!("first contact: kex {kex}, post_quantum: {post_quantum}");
            println!("host key: {} {}", host_key.algorithm, host_key.sha256);
            println!("pin it with: --pin '{}'  (or --trust)", host_key.openssh);
        }
        other => println!("{other:#?}"),
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(target) = args.first().filter(|a| !a.starts_with("--")) else {
        eprintln!("usage: probe <host[:port]> [--user NAME] [--key FILE] [--pin 'type base64' | --trust]");
        std::process::exit(2);
    };
    let (host, port) = match target.rsplit_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => (host.to_owned(), port.parse().unwrap()),
        _ => (target.clone(), 22),
    };
    let user = flag(&args, "--user").unwrap_or_else(|| std::env::var("USER").unwrap_or_else(|_| "root".into()));
    let key_path = flag(&args, "--key").unwrap_or_else(|| "probe-key.pkcs8".into());
    let signer = match load_key(Path::new(&key_path)) {
        Ok(signer) => Arc::new(signer),
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    println!("authorized_keys line: {}", authorized_keys_line(signer.as_ref(), "ktrlr-ios probe").unwrap());

    let target = SshTarget { host, port, user, pinned: flag(&args, "--pin"), key_comment: "ktrlr-ios probe".into() };
    let links = SshLinks::new(target, signer as Arc<dyn KeySigner>);
    let mut outcome = ssh::connect(&links).await;
    print_outcome(&outcome);
    if let (true, ConnectOutcome::HostKeyUnknown { host_key, .. }) = (args.iter().any(|a| a == "--trust"), &outcome) {
        links.pin(host_key.openssh.clone());
        outcome = ssh::connect(&links).await;
        print_outcome(&outcome);
    }
    links.disconnect().await;
    if !matches!(outcome, ConnectOutcome::Connected { .. } | ConnectOutcome::HostKeyUnknown { .. }) {
        std::process::exit(1);
    }
}
