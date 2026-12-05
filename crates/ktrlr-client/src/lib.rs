//! The client side of the ktrl daemon: connect (starting or replacing the
//! daemon as needed), call methods, follow the event stream, and hand the raw
//! stream to the stdio relay. `ktrl` and the ktrlr app both use it, so they
//! agree on how a daemon starts and which one may be replaced.

use std::path::PathBuf;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

/// The version of this build. `ktrl`, the daemon and the app share it, so a
/// daemon's `hello.version` says which release started it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The executable that runs `<exe> daemon run` when no daemon answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launcher {
    pub exe: PathBuf,
    /// A daemon this launcher starts stops once that process is gone
    /// (`KTRLR_DAEMON_EXIT_WITH`).
    pub exit_with: Option<u32>,
}

impl Launcher {
    pub fn new(exe: impl Into<PathBuf>) -> Self {
        Launcher { exe: exe.into(), exit_with: None }
    }

    pub fn exit_with(mut self, pid: u32) -> Self {
        self.exit_with = Some(pid);
        self
    }
}

/// Which running daemon a client replaces with its own build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Any other version: the CLI and its daemon must be one build.
    ReplaceDifferent,
    /// Only an older version. A newer daemon may serve other clients that
    /// need it, so a client that is behind uses it as long as the protocol
    /// generation matches.
    ReplaceOlder,
}

/// What `connect` found and did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Connected {
    /// The version of the daemon this client talks to.
    pub version: String,
    /// This client started the daemon.
    pub started: bool,
    /// The version of the daemon this client stopped and replaced.
    pub replaced: Option<String>,
}

impl Connected {
    /// The daemon is newer than this build (only under [`Policy::ReplaceOlder`]).
    pub fn newer(&self) -> bool {
        is_newer(&self.version, VERSION)
    }
}

/// Whether a daemon at `version` gets replaced by this build: it is older, or
/// its version does not parse.
pub fn replaces(version: &str) -> bool {
    parse(version).is_none() || is_newer(VERSION, version)
}

/// Whether version `a` is newer than `b`, comparing dotted numbers. False
/// when either does not parse.
pub fn is_newer(a: &str, b: &str) -> bool {
    match (parse(a), parse(b)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

fn parse(version: &str) -> Option<(Vec<u64>, bool)> {
    let (core, pre) = match version.split_once('-') {
        Some((core, _)) => (core, true),
        None => (version, false),
    };
    let numbers = core
        .split('.')
        .map(|n| n.parse().ok())
        .collect::<Option<Vec<u64>>>()?;
    // A release sorts after its pre-releases.
    Some((numbers, !pre))
}

/// What `events.subscribe` streams after its reply.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    Event(ktrlr_proto::Event),
    /// The subscriber fell behind: replace the state of the machine the snapshot names.
    Missed(ktrlr_proto::Missed),
    /// The hub's copy of one machine's sessions and runs, sent when that
    /// machine's link comes up and when this subscriber starts later. It has
    /// the shape of `missed` and means the same: replace that machine's state.
    Snapshot(ktrlr_proto::Missed),
    Heartbeat,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number_and_releases_beat_pre_releases() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "1.0.0-rc.1"));
        assert!(!is_newer("1.0.0-rc.1", "1.0.0"));
        assert!(!is_newer("0.1.1", "0.1.1"));
        assert!(!is_newer("garbage", "0.1.0"));
        assert!(!is_newer("0.1.0", "garbage"));
        assert!(
            replaces("garbage") && replaces("0.0.1") && !replaces(VERSION) && !replaces("999.0.0")
        );
    }
}
