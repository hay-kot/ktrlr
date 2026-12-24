//! The hostile-machine harness (remote-machines design, test plan). A relay that
//! sits between the hub and a remote daemon's `Scratch::stdio_argv()` and
//! misbehaves on command. It runs as the machine's argv override, so the hub
//! meets it the way it meets a bad ssh session.
//!
//! The relay reads a control file at every line, so a test changes its
//! behavior while the link is up. Keys of the control file:
//!
//! - `exit`: exit at once, before any line (unreachable).
//! - `banner`: text printed before the first relayed line (noisy login shell).
//! - `delay_ms`: wait this long before each line sent to the hub (slow).
//! - `freeze_on`: a method name. From the first request with that method, this relay forwards nothing in either direction (frozen).
//! - `drop_reply_to`: a method name. The first reply to a request with that method is not forwarded, once per relay process.
//! - `close_on`: a method name. The reply to a request with that method is cut in half and the relay exits (closed mid-reply).
//! - `flood`: a count. After the reply to `events.subscribe`, sends that many task events of 1 MiB, titled 1, 2, ... (sends faster than the hub applies).
//! - `generation`: replaces the protocol generation in the reply to `hello`.

use std::path::PathBuf;

use super::Scratch;

/// A relay in front of one remote daemon, steered by its control file.
pub struct Hostile {
    control: PathBuf,
    pub argv: Vec<String>,
}

impl Hostile {
    /// Installs the relay into `home` and wraps `remote_argv`. The relay starts as a plain relay.
    pub fn new(home: &Scratch, remote_argv: &[String]) -> Hostile {
        let relay = home.install_tool("hostile-relay");
        let control = home.path("hostile-control.json");
        std::fs::write(&control, "{}").unwrap();
        let mut argv = vec![relay.display().to_string(), control.display().to_string()];
        argv.extend(remote_argv.iter().cloned());
        Hostile { control, argv }
    }

    /// Replaces the control file. A relay that is already running reads it at its next line.
    pub fn set(&self, control: serde_json::Value) {
        let part = self.control.with_extension("part");
        std::fs::write(&part, control.to_string()).unwrap();
        std::fs::rename(&part, &self.control).unwrap();
    }

    /// Waits until a relay has frozen on `freeze_on`, so a call is in flight and unanswered.
    pub fn wait_frozen(&self) {
        let marker = PathBuf::from(format!("{}.frozen", self.control.display()));
        test_support::wait_for("the relay to freeze", || marker.exists());
    }

    /// Waits until a relay has handed its whole `flood` to the hub.
    pub fn wait_flooded(&self) {
        let marker = PathBuf::from(format!("{}.flooded", self.control.display()));
        test_support::wait_for("the relay to send its flood", || marker.exists());
    }

    pub fn behave(&self) {
        self.set(serde_json::json!({}));
    }
}
