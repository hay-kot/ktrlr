//! Serves an exec channel with a real `ktrl` child process, for the tests and the demo hub: the child's stdout and stdin are the channel.

use super::ssh_server::ExecResult;
use std::ffi::OsString;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::process::Command;

/// What a `ktrl` child runs with. Every variable is set by the caller, so a scratch run never reaches the real home or core session.
pub struct KtrlProcess {
    pub ktrl: OsString,
    pub env: Vec<(&'static str, OsString)>,
    /// Counts the children that have ended, so a test can wait for a channel's command to be gone.
    pub ended: Arc<AtomicUsize>,
}

impl KtrlProcess {
    pub fn run(&self, args: &[&str]) -> ExecResult {
        let mut command = Command::new(&self.ktrl);
        command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true);
        for (name, value) in &self.env {
            command.env(name, value);
        }
        match command.spawn() {
            Ok(mut child) => {
                let stdin = child.stdin.take().unwrap();
                let stdout = child.stdout.take().unwrap();
                let ended = self.ended.clone();
                tokio::spawn(async move {
                    let _ = child.wait().await;
                    ended.fetch_add(1, Ordering::SeqCst);
                });
                ExecResult::Run(Box::new(stdout), Box::new(stdin))
            }
            Err(error) => ExecResult::Exit { code: 127, stderr: format!("cannot start {}: {error}\n", self.ktrl.to_string_lossy()) },
        }
    }
}
