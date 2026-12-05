use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The one core release ktrlr installs. It may be newer than the oldest core
/// ktrlr accepts (`compat::core_min`).
pub fn pinned_version() -> &'static str {
    include_str!("../../../distribution/core-pin").trim()
}

/// The folder with the `hc` and `herdr-core` links to the pinned core.
pub fn pinned_dir(home: &Path) -> PathBuf {
    home.join(".local/share/ktrlr/bin")
}

/// ktrlr's core session. A ktrl daemon on another machine starts with no
/// `KTRLR_HC_SESSION`, so its terminals are in this session there, and a hub
/// adds the machine to its own core with this session (`--session`).
pub const SESSION: &str = "ktrlr";

/// herdr-core keeps one terminal set per session. ktrlr uses its own, so its
/// terminals never mix with another herdr-core client's. `KTRLR_HC_SESSION`
/// picks another (tests and the sandbox).
pub fn session_name() -> OsString {
    std::env::var_os("KTRLR_HC_SESSION").filter(|s| !s.is_empty()).unwrap_or_else(|| SESSION.into())
}
