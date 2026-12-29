//! `debug.*`: how much memory, CPU, threads and files a machine's ktrlr processes use, as that machine's daemon measures them.

use clap::{Args, ValueEnum};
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

/// The longest `debug.profile` CPU capture, in seconds.
pub const PROFILE_SECONDS_MAX: u32 = 60;

/// Which ktrlr process `debug.profile` captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ProfileProcess {
    Daemon,
    /// A ktrlr app connected to the daemon.
    App,
    /// herdr-core: its server, or a holder named by `pid`.
    Core,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ProfileKind {
    /// Where the threads spend CPU time, from stack samples every millisecond.
    Cpu,
    /// Memory by region and malloc allocations by size.
    Heap,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DebugProfileIn {
    /// The machine whose process to capture. Default: local, the daemon's own machine.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = LOCAL)]
    pub machine: String,
    /// The process: daemon, app or core. Default: daemon.
    #[serde(default = "default_process")]
    #[arg(long, value_enum, default_value_t = default_process())]
    pub process: ProfileProcess,
    /// cpu or heap. Default: cpu.
    #[serde(default = "default_kind")]
    #[arg(long, value_enum, default_value_t = default_kind())]
    pub kind: ProfileKind,
    /// How long a CPU capture samples, 1 to 60 seconds. Default: 5. A heap capture ignores it.
    #[serde(default = "default_seconds")]
    #[arg(long, default_value_t = default_seconds())]
    pub seconds: u32,
    /// One process of that kind when several run (another app, a core holder), from `debug.stats`. Default: the first app, the core server.
    #[serde(default)]
    #[arg(long)]
    pub pid: Option<u32>,
}

fn default_process() -> ProfileProcess {
    ProfileProcess::Daemon
}

fn default_kind() -> ProfileKind {
    ProfileKind::Cpu
}

fn default_seconds() -> u32 {
    5
}

impl Validate for DebugProfileIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.machine.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "give the machine's name"));
        }
        if self.seconds == 0 || self.seconds > PROFILE_SECONDS_MAX {
            return Err(RpcError::new(ErrorKind::Invalid, format!("seconds must be 1 to {PROFILE_SECONDS_MAX}, not {}", self.seconds)));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FrameSamples {
    /// The function, demangled, without Rust's hash.
    pub function: String,
    /// The executable or library it is in.
    pub binary: String,
    pub samples: u64,
    /// Of the busy samples.
    pub percent: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ThreadCpu {
    pub name: String,
    /// Of one core, over the capture.
    pub cpu_percent: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CpuSummary {
    pub seconds: u32,
    /// Every stack sample of every thread, waiting ones included.
    pub samples: u64,
    /// The process's CPU over the capture, in percent of one core: samples not waiting in the kernel.
    pub cpu_percent: f64,
    /// Threads that used CPU, most first.
    pub threads: Vec<ThreadCpu>,
    /// Functions the busy samples were in, innermost frame only, most first.
    pub top_self: Vec<FrameSamples>,
    /// Functions of the process's own code on the stack of busy samples, each counted once per sample, most first. Standard library frames are left out.
    pub top_own: Vec<FrameSamples>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HeapRegion {
    /// vmmap's region type (`MALLOC_SMALL`, `Stack`, `__DATA`).
    pub kind: String,
    pub resident: u64,
    pub dirty: u64,
    pub swapped: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HeapSize {
    /// Bytes per allocation, as `heap` rounds them.
    pub size: u64,
    pub count: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HeapSummary {
    /// Bytes, as Activity Monitor counts them.
    #[serde(default)]
    pub footprint: Option<u64>,
    #[serde(default)]
    pub footprint_peak: Option<u64>,
    /// Live malloc allocations.
    #[serde(default)]
    pub malloc_count: Option<u64>,
    #[serde(default)]
    pub malloc_bytes: Option<u64>,
    /// Region types by dirty plus swapped bytes, most first.
    pub regions: Vec<HeapRegion>,
    /// Allocation sizes by the bytes they hold, most first.
    pub sizes: Vec<HeapSize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DebugProfileOut {
    /// The machine that answered.
    pub machine: String,
    pub role: ProcessRole,
    /// The process id on that machine.
    pub pid: u32,
    pub name: String,
    pub kind: ProfileKind,
    /// The full capture, a text file on that machine (`sample`'s report, or `vmmap` and `heap`). The newest 20 stay.
    pub file: String,
    #[serde(default)]
    pub cpu: Option<CpuSummary>,
    #[serde(default)]
    pub heap: Option<HeapSummary>,
}

pub struct DebugProfile;

impl Op for DebugProfile {
    const SPEC: Spec = Spec {
        name: "debug.profile",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Capture where a machine's daemon, app or herdr-core spends CPU, or what memory it holds",
        guidance: "Answers for one machine: the hub forwards a call with another machine to that machine's daemon, and the capture runs and stays there. macOS only. \
                   kind cpu samples every thread's stack every millisecond for `seconds` (macOS `sample`); cpu_percent counts the samples not waiting in the kernel, \
                   top_self ranks the innermost functions of those samples and top_own the process's own functions (not the standard library's) anywhere on their stacks. \
                   kind heap reads `vmmap --summary` and `heap`: footprint, the regions that hold the most dirty memory and the malloc sizes that hold the most bytes. \
                   heap pauses the process while it walks the heap, about a second for a large app. file is the full capture on that machine; read it with file.read.",
    };
    type In = DebugProfileIn;
    type Out = DebugProfileOut;
}

/// The longest `debug.terminal_cpu` measurement, in milliseconds.
pub const TERMINAL_CPU_WINDOW_MAX_MS: u32 = 5000;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct DebugTerminalCpuIn {
    /// The terminal's address.
    #[arg(index = 1)]
    pub terminal: String,
    /// How long to measure, 10 to 5000 milliseconds. Default: 200.
    #[serde(default = "default_window_ms")]
    #[arg(long, default_value_t = default_window_ms())]
    pub window_ms: u32,
}

fn default_window_ms() -> u32 {
    200
}

impl Validate for DebugTerminalCpuIn {
    fn validate(&self) -> Result<(), RpcError> {
        if !(10..=TERMINAL_CPU_WINDOW_MAX_MS).contains(&self.window_ms) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("window_ms must be 10 to {TERMINAL_CPU_WINDOW_MAX_MS}, not {}", self.window_ms)));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DebugTerminalCpuOut {
    /// The machine that answered.
    pub machine: String,
    /// The name of the program in front of the terminal.
    pub program: String,
    /// CPU time that program used in the window, all its threads together: more than window_ms when it kept several cores busy.
    pub cpu_ms: u64,
    /// The time between the two looks, at least what was asked for.
    pub window_ms: u64,
}

pub struct DebugTerminalCpu;

impl Op for DebugTerminalCpu {
    const SPEC: Spec = Spec {
        name: "debug.terminal_cpu",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Measure the CPU time the program in front of a terminal uses",
        guidance: "Measures on the machine of the terminal, and answers after window_ms. A program that shows no key while it uses about all of the window is busy itself; \
                   one that uses next to none waits for something. Programs it started do not count. unavailable on an OS other than macOS and Linux.",
    };
    type In = DebugTerminalCpuIn;
    type Out = DebugTerminalCpuOut;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_samples_one_to_sixty_seconds() {
        let input = |seconds| DebugProfileIn { machine: LOCAL.into(), process: ProfileProcess::Daemon, kind: ProfileKind::Cpu, seconds, pid: None };
        assert!(input(5).validate().is_ok());
        assert!(input(0).validate().is_err());
        assert!(input(PROFILE_SECONDS_MAX + 1).validate().is_err());
    }

    #[test]
    fn minutes_must_fit_the_history() {
        let input = |minutes| DebugStatsIn { machine: LOCAL.into(), minutes };
        assert!(input(10).validate().is_ok());
        assert!(input(STATS_HISTORY_MAX_MINUTES).validate().is_ok());
        assert!(input(0).validate().is_err());
        assert!(input(STATS_HISTORY_MAX_MINUTES + 1).validate().is_err());
    }
}
