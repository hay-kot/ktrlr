//! The two things a hub does to the world outside its own process: ask
//! herdr-core for the machine list (`hc machine ...`), and put `ktrl` on a
//! machine over ssh. Both sit behind a trait so tests run without either.

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ktrlr_proto::{ErrorKind, RpcError};
use serde::Deserialize;
use serde_json::Value;

/// What `hc` printed and how it ended.
pub struct HcOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `hc` on this machine's core, in the app's core session.
pub trait MachineCatalog: Send + Sync {
    /// Runs `hc <args>` and waits at most `timeout`.
    fn hc(&self, args: &[&str], timeout: Duration) -> io::Result<HcOutput>;
}

/// The pinned `hc`, as the terminal ops find it (`KTRLR_HC`, `KTRLR_HC_SESSION`).
pub struct HcMachines {
    hc: PathBuf,
}

impl HcMachines {
    pub fn pinned() -> Self {
        HcMachines { hc: crate::terminals::pinned_hc() }
    }
}

impl MachineCatalog for HcMachines {
    fn hc(&self, args: &[&str], timeout: Duration) -> io::Result<HcOutput> {
        let mut command = Command::new(&self.hc);
        command.args(args).env("HC_SESSION", core_client::pin::session_name());
        capture(command, None, timeout)
    }
}

/// Runs `command` with `stdin`, and kills it when it outlives `timeout`.
fn capture(mut command: Command, stdin: Option<Stdio>, timeout: Duration) -> io::Result<HcOutput> {
    let mut child = command.stdin(stdin.unwrap_or_else(Stdio::null)).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let out = Drain::start(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = Drain::start(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut, format!("did not finish in {} s", timeout.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok(HcOutput { code: status.code().unwrap_or(-1), stdout: out.finish(), stderr: err.finish() })
}

/// How long to wait for a pipe to close after the process ended.
const PIPE_GRACE: Duration = Duration::from_millis(500);

/// Copies a child's pipe into memory on its own thread.
struct Drain {
    text: Arc<Mutex<Vec<u8>>>,
    closed: mpsc::Receiver<()>,
}

impl Drain {
    fn start(pipe: Option<Box<dyn Read + Send>>) -> Drain {
        let text = Arc::new(Mutex::new(Vec::new()));
        let (done, closed) = mpsc::channel();
        let held = Arc::clone(&text);
        std::thread::spawn(move || {
            if let Some(mut pipe) = pipe {
                let mut chunk = [0u8; 4096];
                while let Ok(n) = pipe.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    held.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(&chunk[..n]);
                }
            }
            let _ = done.send(());
        });
        Drain { text, closed }
    }

    /// What the process wrote. Another process that started while the pipe was being made can inherit its write end
    /// (std makes it close-on-exec in a second step, which a fork on another thread can beat), and then the pipe
    /// stays open for as long as that process lives. The process has ended, so what it wrote is already here:
    /// wait a moment for the end of the stream, then take what came.
    fn finish(self) -> String {
        let _ = self.closed.recv_timeout(PIPE_GRACE);
        String::from_utf8_lossy(&self.text.lock().unwrap_or_else(|e| e.into_inner())).into_owned()
    }
}

/// One row of `hc machine ls --json`.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct CoreMachine {
    pub name: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub temporary: bool,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

pub(crate) const LIST_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const CHANGE_TIMEOUT: Duration = Duration::from_secs(180);

/// Core's machines that are not temporary, by name.
pub(crate) fn list(catalog: &dyn MachineCatalog) -> Result<Vec<CoreMachine>, RpcError> {
    let output = catalog.hc(&["machine", "ls", "--json"], LIST_TIMEOUT).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot run hc machine ls: {e}")))?;
    if output.code != 0 {
        return Err(hc_error(&output));
    }
    #[derive(Deserialize)]
    struct Listed {
        machines: Vec<CoreMachine>,
    }
    let listed: Listed = serde_json::from_str(output.stdout.trim()).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("hc machine ls printed something else than its JSON: {e}")))?;
    let mut machines: Vec<CoreMachine> = listed.machines.into_iter().filter(|m| !m.temporary).collect();
    machines.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(machines)
}

/// The host part of an ssh target: what core calls the machine when no name is given.
pub(crate) fn host_of(target: &str) -> String {
    let after_user = target.rsplit_once('@').map_or(target, |(_, rest)| rest);
    match after_user.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !host.is_empty() => host.to_owned(),
        _ => after_user.to_owned(),
    }
}

/// An `hc` failure as an RPC error. The reason core gives (`host_key`, `login_needed`, ...) goes in `detail.reason`, as the machine-add mod reads it.
pub(crate) fn hc_error(output: &HcOutput) -> RpcError {
    let parsed = [&output.stdout, &output.stderr].into_iter().find_map(|text| serde_json::from_str::<Value>(text.trim()).ok()).and_then(|v| v.get("error").cloned());
    let reason = parsed.as_ref().and_then(|e| e.get("kind")).and_then(Value::as_str).unwrap_or("").to_owned();
    let message = parsed
        .as_ref()
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| [output.stderr.trim(), output.stdout.trim()].into_iter().find(|t| !t.is_empty()).unwrap_or("hc failed with no message").to_owned());
    let kind = match reason.as_str() {
        "not_found" => ErrorKind::NotFound,
        "already_added" | "conflict" => ErrorKind::Conflict,
        "invalid" | "invalid_params" => ErrorKind::Invalid,
        _ => ErrorKind::Unavailable,
    };
    let error = RpcError::new(kind, format!("hc: {message}"));
    if reason.is_empty() { error } else { error.detail(serde_json::json!({ "reason": reason })) }
}

/// Where `ktrl` of this version goes on a machine. The shell on the machine expands `$HOME`, so nothing depends on its PATH.
pub(crate) fn remote_ktrl() -> String {
    format!("$HOME/.local/share/ktrlr/bin/ktrl-{}", env!("CARGO_PKG_VERSION"))
}

/// `ssh` with the flags that make it fail instead of ask, up to and including the host.
pub(crate) fn ssh_base(target: &str) -> Vec<String> {
    let (host, port) = match target.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => (host, Some(port)),
        _ => (target, None),
    };
    let mut argv: Vec<String> = ["ssh", "-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3"].map(str::to_owned).to_vec();
    if let Some(port) = port {
        argv.extend(["-p".to_owned(), port.to_owned()]);
    }
    argv.push(host.to_owned());
    argv
}

/// The command that reaches the machine's `ktrl daemon stdio` over ssh.
pub(crate) fn default_argv(target: &str) -> Vec<String> {
    let mut argv = ssh_base(target);
    argv.extend(["--".to_owned(), remote_ktrl(), "daemon".to_owned(), "stdio".to_owned()]);
    argv
}

/// Puts this daemon's `ktrl` on a machine.
pub trait Installer: Send + Sync {
    /// Makes `ktrl` of this version runnable at the path `default_argv` names. Each line of progress goes to `log`.
    fn install(&self, target: &str, log: &dyn Fn(&str)) -> Result<(), RpcError>;
}

/// Copies the running `ktrl` binary over ssh. The hub ships only its own build, so a machine of another OS or CPU is refused.
pub struct SshInstaller;

fn install_failed(reason: &str, message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, message).detail(serde_json::json!({ "reason": reason }))
}

/// A reason name for what ssh printed, in the machine-add mod's vocabulary.
fn ssh_reason(stderr: &str) -> &'static str {
    let lower = stderr.to_lowercase();
    if lower.contains("host key verification failed") || lower.contains("remote host identification has changed") {
        "host_key"
    } else if lower.contains("permission denied") {
        "auth_failed"
    } else {
        "install_failed"
    }
}

fn remote(target: &str, script: &str, stdin: Option<Stdio>, timeout: Duration) -> Result<HcOutput, RpcError> {
    let mut argv = ssh_base(target);
    argv.push("--".to_owned());
    argv.push(script.to_owned());
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    let output = capture(command, stdin, timeout).map_err(|e| install_failed("install_failed", format!("ssh to {target}: {e}")))?;
    // ssh itself exits 255 when it cannot connect or log in; any other code is the remote command's.
    if output.code == 255 {
        return Err(install_failed(ssh_reason(&output.stderr), format!("ssh to {target} failed: {}", output.stderr.trim())));
    }
    Ok(output)
}

impl Installer for SshInstaller {
    fn install(&self, target: &str, log: &dyn Fn(&str)) -> Result<(), RpcError> {
        let path = remote_ktrl();
        let probe = remote(target, &format!("uname -sm; test -x {path} && echo present"), None, Duration::from_secs(30))?;
        let mut lines = probe.stdout.lines();
        let platform = lines.next().unwrap_or("").trim().to_owned();
        log(&format!("{target}: {platform}"));
        let expected = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => "Darwin arm64",
            ("macos", "x86_64") => "Darwin x86_64",
            ("linux", "aarch64") => "Linux aarch64",
            ("linux", "x86_64") => "Linux x86_64",
            (os, arch) => return Err(install_failed("install_failed", format!("this daemon runs on {os}/{arch}, which has no ktrl build to copy"))),
        };
        if platform != expected {
            return Err(install_failed("install_failed", format!("{target} is {platform:?} but this ktrl is for {expected:?}; the hub copies only its own build")));
        }
        if lines.any(|l| l.trim() == "present") {
            log(&format!("ktrl {} is already at {path}", env!("CARGO_PKG_VERSION")));
            return Ok(());
        }
        let binary = std::env::current_exe().and_then(std::fs::File::open).map_err(|e| install_failed("install_failed", format!("cannot read this ktrl to copy it: {e}")))?;
        log(&format!("copying ktrl to {path}"));
        let script = format!("mkdir -p $HOME/.local/share/ktrlr/bin && cat > {path}.part && chmod 755 {path}.part && mv {path}.part {path}");
        let copied = remote(target, &script, Some(Stdio::from(binary)), Duration::from_secs(600))?;
        if copied.code != 0 {
            return Err(install_failed("install_failed", format!("copying ktrl to {target} failed: {}", copied.stderr.trim())));
        }
        let check = remote(target, &format!("{path} --version"), None, Duration::from_secs(30))?;
        if check.code != 0 || !check.stdout.contains(env!("CARGO_PKG_VERSION")) {
            return Err(install_failed("install_failed", format!("{path} --version on {target} said {:?}", check.stdout.trim())));
        }
        log(&format!("installed {}", check.stdout.trim()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_of_a_target_drops_the_user_and_port() {
        assert_eq!(host_of("vps"), "vps");
        assert_eq!(host_of("can@10.0.0.7"), "10.0.0.7");
        assert_eq!(host_of("can@10.0.0.7:2222"), "10.0.0.7");
    }

    #[test]
    fn the_default_argv_sets_the_port_and_names_the_remote_ktrl_by_absolute_path() {
        let argv = default_argv("can@10.0.0.7:2222");
        assert_eq!(&argv[..2], ["ssh", "-T"]);
        let at = argv.iter().position(|a| a == "-p").unwrap();
        assert_eq!((argv[at + 1].as_str(), argv[at + 2].as_str()), ("2222", "can@10.0.0.7"));
        assert!(argv.contains(&"BatchMode=yes".to_owned()) && argv.contains(&"StrictHostKeyChecking=yes".to_owned()));
        assert_eq!(&argv[argv.len() - 3..], [remote_ktrl().as_str(), "daemon", "stdio"]);
        assert!(remote_ktrl().starts_with("$HOME/"));
    }

    #[test]
    fn an_hc_error_keeps_the_reason_core_gave() {
        let output = HcOutput { code: 1, stdout: String::new(), stderr: r#"{"error":{"kind":"host_key","message":"host key changed"}}"#.into() };
        let error = hc_error(&output);
        assert_eq!((error.kind(), error.message.as_str()), (ErrorKind::Unavailable, "hc: host key changed"));
        assert_eq!(error.data.detail.unwrap()["reason"], "host_key");
        let plain = hc_error(&HcOutput { code: 2, stdout: String::new(), stderr: "boom\n".into() });
        assert_eq!(plain.message, "hc: boom");
    }
}
