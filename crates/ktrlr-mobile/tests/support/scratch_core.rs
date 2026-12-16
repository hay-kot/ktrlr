//! The pinned herdr-core a test runs on a scratch session of its own, never the default one.

use std::path::PathBuf;
use std::process::Command;

pub fn pinned_hc() -> PathBuf {
    let hc = std::env::var_os("KTRLR_POKE_HC").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").expect("HOME is not set")).join(".local/share/ktrlr/bin/hc"));
    assert!(hc.exists(), "the pinned hc is missing at {}: run the ktrlr app once to unpack it, or set KTRLR_POKE_HC", hc.display());
    hc
}

pub fn hc_command(session: &str) -> Command {
    let mut command = Command::new(pinned_hc());
    command.env("HC_SESSION", session);
    command
}

/// Stops the core of the session when the test ends, however it ends.
pub struct StopScratchCore(pub &'static str);

impl Drop for StopScratchCore {
    fn drop(&mut self) {
        let _ = hc_command(self.0).args(["server", "stop"]).output();
    }
}
