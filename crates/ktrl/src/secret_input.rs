//! `ktrl plugin secret set` and `ktrl cloud login`: the secret comes from stdin, never from an argument, so it stays out of `ps`,
//! shell history and agent transcripts. A pipe gives it whole (`op read ... | ktrl plugin secret set homelab grafana_token`); a
//! terminal asks for one line with echo off, which is how a person enters it over ssh on a headless machine.

use std::io::{BufRead, IsTerminal, Read, Write};

use ktrlr_proto::{ErrorKind, RpcError};

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

/// The value read from stdin, without the one line ending a pipe or a typed line adds. `prompt` names what a terminal asks for;
/// `empty_hint` says what to do instead of giving nothing.
pub fn read_value(prompt: &str, empty_hint: &str) -> Result<String, RpcError> {
    let stdin = std::io::stdin();
    let raw = if stdin.is_terminal() {
        eprint!("{prompt} (not shown): ");
        let _ = std::io::stderr().flush();
        let echo = Echo::off();
        let mut line = String::new();
        let read = stdin.lock().read_line(&mut line);
        drop(echo);
        eprintln!();
        read.map(|_| line)
    } else {
        let mut text = String::new();
        stdin.lock().read_to_string(&mut text).map(|_| text)
    }
    .map_err(|e| invalid(format!("cannot read the value from stdin: {e}")))?;
    let value = strip_line_ending(&raw);
    if value.is_empty() {
        return Err(invalid("no value on stdin: pipe it in, or type it when asked").hint(empty_hint));
    }
    Ok(value.to_owned())
}

fn strip_line_ending(text: &str) -> &str {
    let text = text.strip_suffix('\n').unwrap_or(text);
    text.strip_suffix('\r').unwrap_or(text)
}

/// Turns terminal echo off until dropped. `stty` acts on the terminal it gets as stdin, which is ours.
struct Echo {
    restore: bool,
}

impl Echo {
    fn off() -> Self {
        Echo { restore: stty("-echo") }
    }
}

impl Drop for Echo {
    fn drop(&mut self) {
        if self.restore {
            stty("echo");
        }
    }
}

#[cfg(unix)]
fn stty(setting: &str) -> bool {
    std::process::Command::new("stty").arg(setting).stdin(std::process::Stdio::inherit()).status().is_ok_and(|status| status.success())
}

// No stty on Windows: the value echoes there. ktrlr does not run headless daemons on Windows.
#[cfg(not(unix))]
fn stty(_setting: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_line_ending_comes_off() {
        assert_eq!(strip_line_ending("token\n"), "token");
        assert_eq!(strip_line_ending("token\r\n"), "token");
        assert_eq!(strip_line_ending("-----KEY-----\nabc\n-----END-----\n\n"), "-----KEY-----\nabc\n-----END-----\n");
        assert_eq!(strip_line_ending(" token "), " token ");
    }
}
