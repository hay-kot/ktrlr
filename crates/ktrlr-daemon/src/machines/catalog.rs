//! How a hub asks herdr-core about machines (`hc machine ...`, `hc exec --on`),
//! behind a trait so tests run without core.

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ktrlr_proto::{ErrorKind, RpcError};
use serde::Deserialize;
use serde_json::Value;
use spawn::Drain;

use super::install::KtrlVersion;
use crate::terminals::CoreLink;

/// What `hc` printed and how it ended.
pub struct HcOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `hc` on this machine's core, in the app's core session.
pub trait MachineCatalog: Send + Sync {
    /// Runs `hc <args>` with `input` as its stdin (closed without) and waits at most `timeout`.
    fn hc(&self, args: &[&str], input: Option<&[u8]>, timeout: Duration) -> io::Result<HcOutput>;
}

/// The pinned `hc`, as the terminal ops find it (`KTRLR_HC`, `KTRLR_HC_SESSION`).
pub struct HcMachines {
    hc: PathBuf,
    core: Arc<CoreLink>,
}

impl HcMachines {
    /// `core` is the daemon's link to the same core: it starts the core, and an `hc` that needs one waits for it.
    pub fn pinned(core: Arc<CoreLink>) -> Self {
        HcMachines { hc: crate::terminals::pinned_hc(), core }
    }
}

/// Whether `hc <args>` talks to a core, and so starts one that is down. `hc server stop` and its like do not wait for a
/// core: they are how a person gets out of a broken one.
fn needs_core(args: &[&str]) -> bool {
    let mut words = args.iter().filter(|arg| !arg.starts_with('-'));
    match words.next() {
        None | Some(&("help" | "update")) => false,
        Some(&"server") => words.next() == Some(&"status"),
        Some(_) => true,
    }
}

impl MachineCatalog for HcMachines {
    fn hc(&self, args: &[&str], input: Option<&[u8]>, timeout: Duration) -> io::Result<HcOutput> {
        let started = Instant::now();
        // Not `TimedOut`, which says that hc ran and may have acted.
        if needs_core(args) {
            self.core.await_core(timeout).map_err(|e| io::Error::new(io::ErrorKind::NotConnected, e.message))?;
        }
        // A caller such as a hub's forward counts on `timeout` for the whole call. The second is for an hc whose core came up
        // at the last moment.
        let timeout = timeout.saturating_sub(started.elapsed()).max(Duration::from_secs(1).min(timeout));
        let mut command = Command::new(&self.hc);
        command.args(args).env("HC_SESSION", core_client::pin::session_name());
        let output = capture_command(command, input, timeout)?;
        let mut stderr = lossy(output.stderr);
        // A killed hc writes nothing, and its error would read "hc failed with no message"; the signal says who to suspect.
        if let (Some(signal), true) = (output.signal, stderr.trim().is_empty()) {
            stderr = format!("hc ended on signal {signal}");
        }
        Ok(HcOutput { code: output.code, stdout: lossy(output.stdout), stderr })
    }
}

/// What a finished command wrote, as bytes.
pub(crate) struct Captured {
    pub code: i32,
    /// The signal that ended the command, on Unix; `code` is then -1.
    pub signal: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Runs `command` with `input` as its stdin, and kills it when it outlives `timeout`.
pub(crate) fn capture_command(command: Command, input: Option<&[u8]>, timeout: Duration) -> io::Result<Captured> {
    capture_command_capped(command, input, timeout, usize::MAX)
}

/// Like `capture_command`, keeping only the first `max_stdout` bytes of stdout.
pub(crate) fn capture_command_capped(command: Command, input: Option<&[u8]>, timeout: Duration, max_stdout: usize) -> io::Result<Captured> {
    capture(command, input, timeout, max_stdout, |child| {
        let _ = child.kill();
    })
}

/// Like `capture_command_capped`, but the command leads its own process group and a timeout kills the whole group, so what a
/// shell line started (`sh -c 'make'`) ends with it. On Windows a timeout ends only the command itself.
pub(crate) fn capture_command_group(mut command: Command, input: Option<&[u8]>, timeout: Duration, max_stdout: usize) -> io::Result<Captured> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    capture(command, input, timeout, max_stdout, kill_group)
}

#[cfg(unix)]
fn kill_group(child: &mut Child) {
    // SAFETY: a negative pid signals the process group; the child leads its own group, so its pid is the group id.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
}

#[cfg(not(unix))]
fn kill_group(child: &mut Child) {
    let _ = child.kill();
}

fn capture(mut command: Command, input: Option<&[u8]>, timeout: Duration, max_stdout: usize, kill: fn(&mut Child)) -> io::Result<Captured> {
    command.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn::spawn(&mut command)?;
    let out = Drain::start_capped(child.stdout.take(), max_stdout);
    let err = Drain::start(child.stderr.take());
    // A writer thread, so a child that fills its stdout before reading all its stdin cannot deadlock against us.
    let writer = match (input, child.stdin.take()) {
        (Some(bytes), Some(mut stdin)) => {
            let bytes = bytes.to_vec();
            Some(std::thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
            }))
        }
        _ => None,
    };
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            kill(&mut child);
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut, format!("did not finish in {} s", timeout.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    Ok(Captured { code: status.code().unwrap_or(-1), signal: ending_signal(&status), stdout: out.finish().0, stderr: err.finish().0 })
}

#[cfg(unix)]
fn ending_signal(status: &std::process::ExitStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(status)
}

#[cfg(not(unix))]
fn ending_signal(_status: &std::process::ExitStatus) -> Option<i32> {
    None
}

fn lossy(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).into_owned()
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
    /// `target` is a transport command (`hc machine add --via`), not an ssh target.
    #[serde(default)]
    pub via: bool,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    /// The herdr-core session core reaches there; None is that machine's default session.
    #[serde(default)]
    pub session: Option<String>,
}

pub(crate) const LIST_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const CHANGE_TIMEOUT: Duration = Duration::from_secs(180);

/// Core's machines that are not temporary, by name.
pub(crate) fn list(catalog: &dyn MachineCatalog) -> Result<Vec<CoreMachine>, RpcError> {
    let output = catalog.hc(&["machine", "ls", "--json"], None, LIST_TIMEOUT).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot run hc machine ls: {e}")))?;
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
    let message = parsed
        .as_ref()
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| [output.stderr.trim(), output.stdout.trim()].into_iter().find(|t| !t.is_empty()).unwrap_or("hc failed with no message").to_owned());
    let kind = parsed.as_ref().and_then(|e| e.get("kind")).and_then(Value::as_str).unwrap_or("");
    // Core 0.1.23 reports an unknown or changed host key, and a refused login, as `unreachable` with ssh's words
    // (seen against a real sshd, crates/ktrl/tests/box_ssh.rs). The machine-add mod offers a fix per reason, so name it.
    let reason = if matches!(kind, "unreachable" | "") { ssh_reason(&message).unwrap_or(kind) } else { kind }.to_owned();
    let kind = match reason.as_str() {
        "not_found" => ErrorKind::NotFound,
        "already_added" | "conflict" => ErrorKind::Conflict,
        "invalid" | "invalid_params" => ErrorKind::Invalid,
        _ => ErrorKind::Unavailable,
    };
    let error = RpcError::new(kind, format!("hc: {message}"));
    if reason.is_empty() { error } else { error.detail(serde_json::json!({ "reason": reason })) }
}

/// The reason ssh's own words name, in the machine-add mod's vocabulary.
fn ssh_reason(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    if lower.contains("host key verification failed") || lower.contains("remote host identification has changed") {
        Some("host_key")
    } else if lower.contains("permission denied") {
        Some("auth_failed")
    } else {
        None
    }
}

/// Where `ktrl` of this version goes on a machine. The shell on the machine expands `$HOME`, so nothing depends on its PATH.
pub(crate) fn remote_ktrl() -> String {
    remote_ktrl_at(env!("CARGO_PKG_VERSION"))
}

fn remote_ktrl_at(version: impl std::fmt::Display) -> String {
    format!("$HOME/.local/share/ktrlr/bin/ktrl-{version}")
}

/// `argv` with the path of ktrl `version` in place of this version's path on the machine, wherever the transport names it (its own
/// argument over ssh, inside the remote line for a via command).
pub(crate) fn with_remote_ktrl(argv: &[String], version: KtrlVersion) -> Vec<String> {
    let (ours, theirs) = (remote_ktrl(), remote_ktrl_at(version));
    argv.iter().map(|arg| arg.replace(&ours, &theirs)).collect()
}

/// `ssh` with the flags that make it fail instead of ask, up to and including the host. The `--` before the host keeps a target
/// that starts with `-` (`-oProxyCommand=...`) from being read as an option, and stops ssh reading options after the host.
pub(crate) fn ssh_base(target: &str) -> Vec<String> {
    let (host, port) = match target.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => (host, Some(port)),
        _ => (target, None),
    };
    let mut argv: Vec<String> =
        ["ssh", "-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3"].map(str::to_owned).to_vec();
    if let Some(port) = port {
        argv.extend(["-p".to_owned(), port.to_owned()]);
    }
    argv.extend(["--".to_owned(), host.to_owned()]);
    argv
}

/// `ssh -N -L` from this computer's 127.0.0.1:`local` to `localhost:remote` on the machine at `target`.
/// `KTRLR_SSH` names another ssh program: the tests' stand-in, or an ssh outside PATH.
pub(crate) fn forward_argv(target: &str, local: u16, remote: u16) -> Vec<String> {
    let mut argv = ssh_base(target);
    let host = argv.split_off(argv.len() - 2);
    argv.extend(["-N".to_owned(), "-o".to_owned(), "ExitOnForwardFailure=yes".to_owned(), "-L".to_owned(), format!("127.0.0.1:{local}:localhost:{remote}")]);
    argv.extend(host);
    if let Some(ssh) = std::env::var_os("KTRLR_SSH").filter(|s| !s.is_empty()) {
        argv[0] = ssh.to_string_lossy().into_owned();
    }
    argv
}

/// The command that reaches the machine's `ktrl daemon stdio` over ssh.
pub(crate) fn default_argv(target: &str) -> Vec<String> {
    let mut argv = ssh_base(target);
    argv.extend([remote_ktrl(), "daemon".to_owned(), "stdio".to_owned()]);
    argv
}

/// The command that reaches the machine's `ktrl daemon stdio` the way core reaches the machine:
/// over ssh to `target`, or, for a `--via` machine, by running core's transport command with the shell line as its last argument.
pub(crate) fn transport_argv(target: &str, via: bool) -> Vec<String> {
    if via { via_argv(target) } else { default_argv(target) }
}

/// The via command is a shell line of its own (`fly ssh console -a app --pty=false -C`), so the local shell splits it, as for core.
/// `$HOME` in the remote line is quoted here, so the machine's shell expands it, not this one.
fn via_argv(command: &str) -> Vec<String> {
    let line = format!("{} daemon stdio", remote_ktrl());
    if cfg!(windows) {
        vec!["cmd".to_owned(), "/d".to_owned(), "/s".to_owned(), "/c".to_owned(), format!("{command} \"{line}\"")]
    } else {
        vec!["sh".to_owned(), "-c".to_owned(), format!("{command} '{line}'")]
    }
}

/// The process for a transport `argv`. On Windows the line after `cmd /c` goes to cmd as written: Rust quotes an
/// argument with `\"`, which cmd does not read, so `via_argv`'s quoted remote line would reach the via command split
/// (std's `CommandExt::raw_arg` documents this for cmd).
pub(crate) fn transport_command(argv: &[String]) -> Option<std::process::Command> {
    let (program, args) = argv.split_first()?;
    let mut command = std::process::Command::new(program);
    #[cfg(windows)]
    {
        let stem = std::path::Path::new(program).file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        if let Some(c) = args.iter().position(|a| a.eq_ignore_ascii_case("/c")).filter(|_| stem.eq_ignore_ascii_case("cmd")) {
            use std::os::windows::process::CommandExt;
            command.args(&args[..=c]).raw_arg(args[c + 1..].join(" "));
            return Some(command);
        }
    }
    command.args(args);
    Some(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn an_hc_killed_by_a_signal_says_which_signal_ended_it() {
        let dir = tempfile::tempdir().unwrap();
        let hc = dir.path().join("hc");
        std::fs::write(&hc, "#!/bin/sh\nkill -9 $$\n").unwrap();
        std::fs::set_permissions(&hc, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let core = Arc::new(CoreLink::to(hc.clone(), Duration::from_secs(60)));
        let output = HcMachines { hc, core }.hc(&["machine", "add"], None, Duration::from_secs(60)).unwrap();
        assert_eq!(output.code, -1);
        assert_eq!(hc_error(&output).message, "hc: hc ended on signal 9");
    }

    /// An `hc` that, like the real one, starts a core that is down whatever it was asked, and logs that in `starts`. The start
    /// lasts until `go` exists.
    #[cfg(unix)]
    const SLOW_START_HC: &str = r#"#!/bin/sh
d=${0%/*}
if [ ! -e "$d/up" ]; then
  echo "$1" >> "$d/starts"
  while [ ! -e "$d/go" ]; do [ -d "$d" ] || exit 1; sleep 0.05; done
  : > "$d/up"
fi
case $1 in
  connect) read -r hello; echo '{"jsonrpc":"2.0","id":0,"result":{}}'; cat > /dev/null ;;
  machine) echo '{"machines":[]}' ;;
esac
"#;

    #[cfg(unix)]
    #[test]
    fn callers_that_give_up_on_a_slow_core_start_leave_it_running_for_the_next() {
        use crate::terminals::Terminals;
        let dir = tempfile::tempdir().unwrap();
        let hc = dir.path().join("hc");
        std::fs::write(&hc, SLOW_START_HC).unwrap();
        std::fs::set_permissions(&hc, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let starts = || std::fs::read_to_string(dir.path().join("starts")).unwrap_or_default();
        let brief = Duration::from_millis(100); // timing: callers that give up while the start still runs
        let core = Arc::new(CoreLink::to(hc.clone(), brief));
        let machines = HcMachines { hc, core: core.clone() };

        test_support::wait_for("the start", || machines.hc(&["machine", "ls", "--json"], None, brief).is_err() && !starts().is_empty());
        for _ in 0..2 {
            assert!(core.watch().is_err());
            assert!(core.send("t1", "hello", &Default::default()).is_err());
            assert!(machines.hc(&["machine", "ls", "--json"], None, brief).is_err());
        }
        assert_eq!(starts(), "connect\n", "nobody started the core again");
        let late = machines.hc(&["machine", "ls", "--json"], None, brief).err().unwrap();
        assert_eq!(late.kind(), io::ErrorKind::NotConnected, "hc never ran: {late}");
        std::fs::write(dir.path().join("go"), "").unwrap();
        test_support::wait_for("the machine list", || list(&machines).is_ok_and(|m| m.is_empty()));
        assert_eq!(starts(), "connect\n", "one start, by the shared connection");
    }

    #[test]
    fn only_an_hc_command_that_can_start_a_core_waits_for_one() {
        for args in [&["machine", "ls", "--json"][..], &["--json", "read", "t1"], &["exec", "--on", "box", "--", "x"], &["server", "status"]] {
            assert!(needs_core(args), "{args:?}");
        }
        for args in [&["--version"][..], &["help"], &["update"], &["server", "stop"], &["server", "restart", "--fresh"], &["server"], &[]] {
            assert!(!needs_core(args), "{args:?}");
        }
    }

    #[test]
    fn the_host_of_a_target_drops_the_user_and_port() {
        assert_eq!(host_of("vps"), "vps");
        assert_eq!(host_of("can@10.0.0.7"), "10.0.0.7");
        assert_eq!(host_of("can@10.0.0.7:2222"), "10.0.0.7");
    }

    #[test]
    fn a_forward_listens_on_loopback_here_and_reaches_localhost_there() {
        let argv = forward_argv("can@10.0.0.7:2222", 4000, 3000);
        assert!(argv.windows(2).any(|w| w == ["-L", "127.0.0.1:4000:localhost:3000"]), "{argv:?}");
        assert!(argv.windows(2).any(|w| w == ["-o", "ExitOnForwardFailure=yes"]) && argv.contains(&"-N".to_owned()), "{argv:?}");
        assert_eq!(&argv[argv.len() - 4..], ["-L", "127.0.0.1:4000:localhost:3000", "--", "can@10.0.0.7"], "the host comes last, with no command");
        assert!(argv.windows(2).any(|w| w == ["-p", "2222"]), "{argv:?}");
    }

    #[test]
    fn a_target_that_looks_like_an_option_stays_the_host() {
        for argv in [default_argv("-oProxyCommand=touch /tmp/pwned"), forward_argv("-oProxyCommand=touch /tmp/pwned", 4000, 3000)] {
            let host = argv.iter().position(|a| a == "-oProxyCommand=touch /tmp/pwned").unwrap();
            assert_eq!(argv[host - 1], "--", "{argv:?}");
            assert_eq!(argv.iter().filter(|a| *a == "--").count(), 1, "{argv:?}");
        }
    }

    #[test]
    fn the_default_argv_sets_the_port_and_names_the_remote_ktrl_by_absolute_path() {
        let argv = default_argv("can@10.0.0.7:2222");
        assert_eq!(&argv[..2], ["ssh", "-T"]);
        let at = argv.iter().position(|a| a == "-p").unwrap();
        assert_eq!(&argv[at + 1..at + 4], ["2222", "--", "can@10.0.0.7"]);
        assert!(argv.contains(&"BatchMode=yes".to_owned()) && argv.contains(&"StrictHostKeyChecking=yes".to_owned()));
        assert_eq!(&argv[argv.len() - 3..], [remote_ktrl().as_str(), "daemon", "stdio"]);
        assert!(remote_ktrl().starts_with("$HOME/"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_can_name_another_ktrl_on_the_machine_over_ssh_and_via() {
        let version = crate::machines::install::newest_of(["/home/can/.local/share/ktrlr/bin/ktrl-0.1.9"].into_iter()).unwrap();
        let other = "$HOME/.local/share/ktrlr/bin/ktrl-0.1.9";
        let ssh = with_remote_ktrl(&transport_argv("can@10.0.0.7", false), version);
        assert_eq!(&ssh[ssh.len() - 3..], [other, "daemon", "stdio"]);
        let via = with_remote_ktrl(&transport_argv("fly ssh console -a app --pty=false -C", true), version);
        assert!(via.last().unwrap().contains(&format!("{other} daemon stdio")), "{via:?}");
    }

    #[test]
    fn a_via_machine_runs_cores_command_with_the_remote_ktrl_line_last() {
        let argv = transport_argv("fly ssh console -a app --pty=false -C", true);
        // Each platform's local shell, with the quotes that shell reads, so `$HOME` stays for the machine's shell.
        let expected: &[&str] = if cfg!(windows) { &["cmd", "/d", "/s", "/c"] } else { &["sh", "-c"] };
        let line = if cfg!(windows) {
            format!("fly ssh console -a app --pty=false -C \"{} daemon stdio\"", remote_ktrl())
        } else {
            format!("fly ssh console -a app --pty=false -C '{} daemon stdio'", remote_ktrl())
        };
        let expected: Vec<String> = expected.iter().map(|s| (*s).to_owned()).chain([line]).collect();
        assert_eq!(argv, expected);
        assert_eq!(transport_argv("can@10.0.0.7", false), default_argv("can@10.0.0.7"));
    }

    #[cfg(unix)]
    #[test]
    fn the_via_line_reaches_the_command_as_one_argument_with_home_unexpanded() {
        let mut argv = via_argv("printf '%s\\n'");
        let out = spawn::output(Command::new(argv.remove(0)).args(argv).env("HOME", "/local-home")).unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), format!("{} daemon stdio\n", remote_ktrl()));
    }

    #[cfg(windows)]
    #[test]
    fn the_via_line_reaches_the_command_as_one_argument_through_cmd() {
        let argv = via_argv("echo");
        let out = spawn::output(&mut transport_command(&argv).unwrap()).unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), format!("\"{} daemon stdio\"", remote_ktrl()));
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

    #[test]
    fn an_unreachable_machine_whose_ssh_names_the_cause_gets_that_reason() {
        let core = |message: &str| HcOutput { code: 5, stdout: String::new(), stderr: serde_json::json!({"error": {"kind": "unreachable", "message": message}}).to_string() };
        let reason = |message: &str| hc_error(&core(message)).data.detail.unwrap()["reason"].clone();
        assert_eq!(reason("cannot reach box: Host key verification failed."), "host_key");
        assert_eq!(reason("cannot reach box: can@127.0.0.1: Permission denied (publickey)."), "auth_failed");
        assert_eq!(reason("cannot reach box: Connection refused"), "unreachable");
    }
}
