//! Why ssh refused a key: an ssh agent that does not answer.
//!
//! ssh prints only "no such identity" and "Permission denied (publickey)" when the agent it is told to use is down: it
//! logs the refused agent connection at debug level. A locked or restarting agent (1Password restarts after an update)
//! then reads as a key problem. So after a refused login the link asks ssh which agent it uses and tries that socket.

use std::path::PathBuf;
use std::process::Command;

/// A sentence for the link's error when `argv` is an ssh command whose agent does not answer; None otherwise.
pub(super) fn unreachable_agent(argv: &[String], name: &str) -> Option<String> {
    let path = agent_of(argv)?;
    let error = refusal(&path)?;
    Some(format!("the ssh agent at {} does not answer ({error}): unlock or start it, then run ktrl machine connect {name}", path.display()))
}

fn agent_of(argv: &[String]) -> Option<PathBuf> {
    let program = argv.first()?;
    if std::path::Path::new(program).file_name()? != "ssh" {
        return None;
    }
    let output = spawn::output(Command::new(program).arg("-G").args(&argv[1..])).ok()?;
    if !output.status.success() {
        return None;
    }
    configured_agent(&String::from_utf8_lossy(&output.stdout), std::env::var("SSH_AUTH_SOCK").ok().as_deref())
}

/// The agent socket from `ssh -G` output: its `identityagent` line, or the environment's socket when the line is
/// missing or names `SSH_AUTH_SOCK`. None when ssh uses no agent.
fn configured_agent(ssh_g: &str, env_sock: Option<&str>) -> Option<PathBuf> {
    let configured = ssh_g.lines().find_map(|line| line.strip_prefix("identityagent ")).map(str::trim);
    let path = match configured {
        Some("none") => return None,
        Some("SSH_AUTH_SOCK") | None => env_sock?,
        Some(path) => path,
    };
    Some(PathBuf::from(path)).filter(|p| !p.as_os_str().is_empty())
}

#[cfg(unix)]
fn refusal(path: &std::path::Path) -> Option<String> {
    std::os::unix::net::UnixStream::connect(path).err().map(|e| e.to_string())
}

/// Windows agents listen on named pipes, which this check does not open.
#[cfg(not(unix))]
fn refusal(_: &std::path::Path) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_comes_from_ssh_config_then_the_environment() {
        let out = "hostname 10.0.0.2\nidentityagent /home/me/agent.sock\nuser me\n";
        assert_eq!(configured_agent(out, Some("/tmp/env.sock")), Some(PathBuf::from("/home/me/agent.sock")));
        assert_eq!(configured_agent("hostname 10.0.0.2\n", Some("/tmp/env.sock")), Some(PathBuf::from("/tmp/env.sock")));
        assert_eq!(configured_agent("identityagent SSH_AUTH_SOCK\n", Some("/tmp/env.sock")), Some(PathBuf::from("/tmp/env.sock")));
        assert_eq!(configured_agent("identityagent none\n", Some("/tmp/env.sock")), None);
        assert_eq!(configured_agent("hostname 10.0.0.2\n", None), None);
    }

    #[test]
    fn only_an_ssh_command_is_asked_for_its_agent() {
        let argv = ["orb".to_owned(), "-m".to_owned(), "box".to_owned()];
        assert_eq!(unreachable_agent(&argv, "box"), None);
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_socket_nobody_listens_on_is_refused_and_a_live_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("live.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&live).unwrap();
        assert_eq!(refusal(&live), None);

        // A socket file left behind by an agent that quit: what 1Password's restart leaves.
        let stale = dir.path().join("stale.sock");
        drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
        // Another test thread that forks between the bind and the drop holds a copy of the listener until its child
        // execs, so the socket answers for that moment. Wait for the copy to close.
        test_support::wait_for("the stale socket to refuse", || refusal(&stale).is_some());
        assert!(refusal(&dir.path().join("missing.sock")).is_some());
    }
}
