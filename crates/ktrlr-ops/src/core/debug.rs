//! `debug.*`: how much memory, CPU, threads and files a machine's ktrlr processes use, as that machine's daemon measures them.

use clap::Args;
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::machines::LOCAL;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "machines";

/// The longest history `debug.stats` keeps, in minutes.
pub const STATS_HISTORY_MAX_MINUTES: u32 = 60;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DebugStatsIn {
    /// The machine to ask. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// How many minutes of samples to return, up to 60. Default: 10.
    #[serde(default = "default_minutes")]
    #[arg(long, default_value_t = default_minutes())]
    pub minutes: u32,
}

fn default_minutes() -> u32 {
    10
}

impl Validate for DebugStatsIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
        }
        if self.minutes == 0 || self.minutes > STATS_HISTORY_MAX_MINUTES {
            return Err(RpcError::new(ErrorKind::Invalid, format!("minutes must be 1 to {STATS_HISTORY_MAX_MINUTES}, not {}", self.minutes)));
        }
        Ok(())
    }
}

/// What a process is to ktrlr.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProcessRole {
    /// The daemon that answered.
    Daemon,
    /// A ktrlr app connected to that daemon.
    App,
    /// The herdr-core server the daemon uses.
    CoreServer,
    /// A herdr-core holder: it keeps the terminals' programs alive.
    CoreHolder,
}

/// One look at a process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProcessSample {
    /// Unix time in milliseconds.
    pub at_ms: i64,
    /// Resident memory in bytes.
    pub rss: u64,
    /// Physical footprint in bytes: resident plus compressed memory, the number Activity Monitor shows. macOS only.
    #[serde(default)]
    pub footprint: Option<u64>,
    /// CPU used since the sample before, in percent of one core (200 is two cores busy). None for the first sample of a process.
    #[serde(default)]
    pub cpu_percent: Option<f64>,
    #[serde(default)]
    pub threads: Option<u32>,
    /// Open file descriptors, sockets and pipes included.
    #[serde(default)]
    pub fds: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProcessStats {
    pub role: ProcessRole,
    /// The process id on the machine that answered.
    pub pid: u32,
    /// The process's name, as the OS reports it.
    pub name: String,
    /// Oldest first; the last one is the newest.
    pub samples: Vec<ProcessSample>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DebugStatsOut {
    /// The machine that answered.
    pub machine: String,
    /// Seconds between samples.
    pub every_s: u64,
    /// Every process the daemon watches now, and those that ended within the history asked for.
    pub processes: Vec<ProcessStats>,
}

pub struct DebugStats;

impl Op for DebugStats {
    const SPEC: Spec = Spec {
        name: "debug.stats",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Show memory, CPU, thread and file counts over time for a machine's daemon, app and herdr-core",
        guidance: "Answers for one machine: the hub forwards a call with another machine to that machine's daemon. \
                   The daemon samples itself and each ktrlr app connected to it every every_s seconds and keeps the last hour; its herdr-core (server and holders) \
                   joins from the first debug.stats or debug.profile call on. The answer is the last `minutes` of it, oldest sample first. rss and footprint are bytes; footprint (resident plus compressed) is macOS only. \
                   cpu_percent is per core since the sample before. On an OS other than macOS and Linux the list is empty.",
    };
    type In = DebugStatsIn;
    type Out = DebugStatsOut;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minutes_must_fit_the_history() {
        let input = |minutes| DebugStatsIn { machine: LOCAL.into(), minutes };
        assert!(input(10).validate().is_ok());
        assert!(input(STATS_HISTORY_MAX_MINUTES).validate().is_ok());
        assert!(input(0).validate().is_err());
        assert!(input(STATS_HISTORY_MAX_MINUTES + 1).validate().is_err());
    }
}
