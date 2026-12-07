//! The rules' setup commands of a session create, run in a terminal named
//! `setup` in the session's space, so a person can watch them. Core reports the
//! exit status of an ended program (`state` is `finished`, `exit_code` is set)
//! and keeps the terminal listed, so the daemon polls that and needs no status
//! file.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use core_client::types::Labels;
use ktrlr_proto::{ErrorKind, RpcError};
use runs::StepStatus;
use sessions::Session;
use sessions::view::{Role, SESSION_LABEL, TERMINAL_LABEL};

use crate::Inner;
use crate::agent_sessions::{login_shell, run_spec};
use crate::run_service::RunHandle;

pub(crate) const SETUP_TERMINAL: &str = "setup";

/// What the script prints before it exits on a failed command, so the daemon can name that command.
const FAILED_MARKER: &str = "ktrlr-setup: command ";
const POLL_INTERVAL: Duration = Duration::from_millis(150);
const SCREEN_LINES: usize = 200;
const SHOWN_LINES: usize = 12;

/// Single-quotes `text` for a POSIX shell.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// A POSIX script that runs each command in order and stops at the first failure
/// with that command's exit status. Each command goes through `eval`, so a
/// syntax error in one fails that command and not the whole script.
fn script(commands: &[String]) -> String {
    commands
        .iter()
        .enumerate()
        .map(|(i, command)| {
            let n = i + 1;
            format!(
                "printf '%s\\n' {shown}\neval {body}\nstatus=$?\nif [ \"$status\" -ne 0 ]; then printf '{FAILED_MARKER}{n} failed with exit code %s\\n' \"$status\"; exit \"$status\"; fi\n",
                shown = quote(&format!("$ {command}")),
                body = quote(command),
            )
        })
        .collect()
}

/// The login shell runs `sh` on the script, so the person's PATH setup (mise, nvm) applies and the script does not depend on the shell's syntax.
fn argv(shell: &str, script: &str) -> Vec<String> {
    let name = Path::new(shell).file_name().and_then(|s| s.to_str()).unwrap_or_default();
    let line = format!("exec sh -c {}", quote(script));
    match name {
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" => vec![shell.into(), "-lic".into(), line],
        _ => vec!["/bin/sh".into(), "-lc".into(), line],
    }
}

/// The 1-based number of the command the terminal named as failed.
fn failed_command(screen: &str) -> Option<usize> {
    screen.lines().rev().find_map(|line| line.trim().strip_prefix(FAILED_MARKER)?.split_whitespace().next()?.parse().ok())
}

enum Ended {
    Exited(Option<i32>),
    Closed,
    Cancelled,
}

/// Runs the commands in the `setup` terminal as the run's "Setup commands" step and waits for it to end.
/// A failed command fails only the step: the answer is `Ok`. Only a cancelled run is an error, after it ends the terminal.
pub(crate) fn run(inner: &Arc<Inner>, run: &RunHandle, session: &Session, commands: &[String], adopted: bool) -> Result<(), RpcError> {
    let step = run.step("Setup commands");
    if adopted {
        step.log(&format!("running in the adopted folder {}", session.path));
    }
    commands.iter().for_each(|command| step.log(&format!("$ {command}")));

    let labels = Labels::from([(SESSION_LABEL.to_owned(), session.id.clone()), (TERMINAL_LABEL.to_owned(), SETUP_TERMINAL.to_owned())]);
    // A retry finds the kept terminal of the failed attempt.
    if let Ok(old) = inner.terminals.list(&labels, true) {
        old.iter().for_each(|t| drop(inner.terminals.kill(&t.address)));
    }
    let shell = login_shell();
    let argv = if cfg!(windows) { crate::powershell::setup_argv(&shell, &crate::powershell::setup_script(commands, FAILED_MARKER)) } else { argv(&shell, &script(commands)) };
    let spec = run_spec(&inner.machines.machine_id, session, None, SETUP_TERMINAL, Role::Shell, argv);
    let address = match inner.terminals.run(&spec) {
        Ok(address) => address,
        Err(e) => {
            step.log(&format!("cannot start the setup terminal: {}", e.message));
            step.finish(StepStatus::Failed);
            return Ok(());
        }
    };
    step.log(&format!("started terminal {SETUP_TERMINAL} ({address})"));

    let (status, exit_code) = match wait(inner, run, &labels, &address) {
        Ended::Cancelled => {
            drop(inner.terminals.kill(&address));
            step.log("cancelled: ended the setup terminal");
            step.finish(StepStatus::Cancelled);
            return Err(RpcError::new(ErrorKind::Conflict, "the run was cancelled"));
        }
        Ended::Closed => {
            step.log("the setup terminal was closed before the commands ended");
            (StepStatus::Failed, None)
        }
        Ended::Exited(Some(0)) => {
            step.log("setup commands finished with exit code 0");
            (StepStatus::Succeeded, Some(0))
        }
        Ended::Exited(code) => {
            let screen = inner.terminals.read(&address, SCREEN_LINES).map(|r| r.text).unwrap_or_default();
            match (failed_command(&screen), code) {
                (Some(n), Some(code)) => step.log(&format!("setup command {n} failed with exit code {code}: {}", commands.get(n - 1).map_or("", String::as_str))),
                (None, Some(code)) => step.log(&format!("setup commands ended with exit code {code}")),
                (_, None) => step.log("setup commands ended by a signal"),
            }
            let tail: Vec<&str> = screen.lines().filter(|l| !l.trim().is_empty()).collect();
            tail[tail.len().saturating_sub(SHOWN_LINES)..].iter().for_each(|line| step.log(line));
            (StepStatus::Failed, code)
        }
    };
    if let Some(code) = exit_code {
        step.set_exit_code(code);
    }
    if status == StepStatus::Failed {
        step.log("the session still starts its agent and terminals");
    }
    step.finish(status);
    Ok(())
}

fn wait(inner: &Arc<Inner>, run: &RunHandle, labels: &Labels, address: &str) -> Ended {
    loop {
        if run.is_cancelled() {
            return Ended::Cancelled;
        }
        match inner.terminals.list(labels, true) {
            Ok(all) => match all.iter().find(|t| t.address == address) {
                Some(t) if t.state == "live" || t.state.is_empty() => {}
                Some(t) => return Ended::Exited(t.exit_code),
                None => return Ended::Closed,
            },
            // A list that fails now and then (the core reconnects) is not a reason to give up on the commands.
            Err(e) => tracing::warn!(terminal = address, "cannot list terminals while setup runs: {}", e.message),
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_stops_at_the_first_failure_and_names_it() {
        let text = script(&["mise trust".into(), "echo 'hi'".into()]);
        assert!(text.contains("eval 'mise trust'"), "{text}");
        assert!(text.contains(r"eval 'echo '\''hi'\'''"), "{text}");
        assert_eq!(text.matches("exit \"$status\"").count(), 2);
        assert!(text.contains("command 2 failed"));
    }

    #[test]
    fn the_script_runs_in_sh_and_stops_on_a_failure() {
        let text = script(&["echo one".into(), "exit 3".into(), "echo never".into()]);
        let out = std::process::Command::new("sh").arg("-c").arg(&text).output().unwrap();
        assert_eq!(out.status.code(), Some(3));
        let printed = String::from_utf8_lossy(&out.stdout);
        assert!(printed.contains("one") && !printed.contains("never"), "{printed}");
        let failing = std::process::Command::new("sh").arg("-c").arg(script(&["echo a".into(), "false".into(), "echo b".into()])).output().unwrap();
        let printed = String::from_utf8_lossy(&failing.stdout);
        assert_eq!(failing.status.code(), Some(1));
        assert_eq!(failed_command(&printed), Some(2), "{printed}");
    }

    #[test]
    fn the_failed_command_is_read_from_the_screen() {
        assert_eq!(failed_command("$ a\n$ b\nktrlr-setup: command 2 failed with exit code 4\n"), Some(2));
        assert_eq!(failed_command("nothing"), None);
    }

    #[test]
    fn a_login_shell_runs_the_script_through_sh() {
        assert_eq!(argv("/bin/zsh", "x")[..2], ["/bin/zsh", "-lic"]);
        assert_eq!(argv("/usr/bin/nu", "x")[..2], ["/bin/sh", "-lc"]);
    }
}
