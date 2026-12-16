//! `debug.profile`: a CPU or memory capture of this machine's daemon, an app connected to it, or its herdr-core.
//!
//! On macOS it runs the system's own tools, which attach to a process of the same user without root or a new entitlement:
//! `sample` for CPU, `vmmap` and `heap` for memory. The raw capture stays in the data home for a person or an agent to read
//! in full; the answer is a summary of it.

mod heap;
mod sample;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use ktrlr_ops::core::debug::{CpuSummary, DebugProfile, DebugProfileIn, DebugProfileOut, FrameSamples, HeapRegion, HeapSize, HeapSummary, ProcessRole, ProfileKind, ProfileProcess, ThreadCpu};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::Value;

use crate::{Inner, Router};

/// How many captures the data home keeps.
const KEEP: usize = 20;
/// Rows in each ranked list of the answer.
const TOP: usize = 25;
/// What `sample` needs after its sampling ends to symbolicate, and `heap` to walk the heap of a large process.
const TOOL_MARGIN: Duration = Duration::from_secs(90);
const HANG_SAMPLE_SECONDS: u32 = 5;
const FOLDER: &str = "profiles";

pub fn handlers(router: &mut Router) {
    router.bind_free::<DebugProfile>(|inner, _, input| profile(inner, &input));
}

/// How much longer than a read a forwarded call may take.
pub(crate) fn wait(params: &Value) -> Duration {
    let seconds = params.get("seconds").and_then(Value::as_u64).unwrap_or(0);
    Duration::from_secs(seconds) + TOOL_MARGIN
}

pub(crate) fn capture_hang(inner: &Inner) -> Result<Option<PathBuf>, String> {
    if !cfg!(target_os = "macos") {
        return Ok(None);
    }
    let folder = inner.options.paths.data_home.join(FOLDER);
    std::fs::create_dir_all(&folder).map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
    let pid = std::process::id().to_string();
    let seconds = HANG_SAMPLE_SECONDS.to_string();
    let file = folder.join(format!("{}-daemon-hang-{}.txt", jiff::Timestamp::now().strftime("%Y%m%dT%H%M%S"), pid));
    let file_arg = file.display().to_string();
    tracing::warn!(file = %file.display(), "capturing daemon hang profile");
    run("sample", &[&pid, &seconds, "-mayDie", "-file", &file_arg], Duration::from_secs(HANG_SAMPLE_SECONDS.into()) + TOOL_MARGIN).map_err(|e| e.message)?;
    prune(&folder, KEEP);
    Ok(Some(file))
}

fn profile(inner: &Arc<Inner>, input: &DebugProfileIn) -> Result<DebugProfileOut, RpcError> {
    if !cfg!(target_os = "macos") {
        return Err(RpcError::new(ErrorKind::Unavailable, format!("debug.profile runs on macOS only, and this machine runs {}", std::env::consts::OS))
            .hint("debug.stats shows memory and CPU over time on every machine"));
    }
    let (role, pid) = target(inner, input)?;
    let name = crate::proc_stats::read(pid).map(|r| r.name).ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("process {pid} is gone")))?;
    let folder = inner.options.paths.data_home.join(FOLDER);
    std::fs::create_dir_all(&folder).map_err(|e| internal(format!("cannot make {}: {e}", folder.display())))?;
    let file = folder.join(format!("{}-{}-{pid}-{}.txt", jiff::Timestamp::now().strftime("%Y%m%dT%H%M%S"), role_word(role), kind_word(input.kind)));
    let mut out = DebugProfileOut { machine: LOCAL.to_owned(), role, pid, name: name.clone(), kind: input.kind, file: file.display().to_string(), cpu: None, heap: None };
    match input.kind {
        ProfileKind::Cpu => {
            let seconds = input.seconds.to_string();
            let pid_arg = pid.to_string();
            let file_arg = file.display().to_string();
            run("sample", &[&pid_arg, &seconds, "-mayDie", "-file", &file_arg], Duration::from_secs(input.seconds.into()) + TOOL_MARGIN)?;
            let report = std::fs::read_to_string(&file).map_err(|e| internal(format!("sample wrote no report at {}: {e}", file.display())))?;
            out.cpu = Some(cpu_summary(&sample::cpu_profile(&report, &name, TOP), input.seconds));
        }
        ProfileKind::Heap => {
            let pid_arg = pid.to_string();
            let vmmap = run("vmmap", &["--summary", &pid_arg], TOOL_MARGIN)?;
            let heap_report = run("heap", &[&pid_arg], TOOL_MARGIN)?;
            std::fs::write(&file, format!("{vmmap}\n\n{heap_report}")).map_err(|e| internal(format!("cannot write {}: {e}", file.display())))?;
            out.heap = Some(heap_summary(heap::summary(&vmmap, &heap_report, TOP)));
        }
    }
    prune(&folder, KEEP);
    Ok(out)
}

/// The process the input names. A `pid` must be one this daemon samples for that role.
fn target(inner: &Arc<Inner>, input: &DebugProfileIn) -> Result<(ProcessRole, u32), RpcError> {
    let candidates: Vec<(ProcessRole, u32)> = match input.process {
        ProfileProcess::Daemon => vec![(ProcessRole::Daemon, std::process::id())],
        ProfileProcess::App => crate::server::app_pids(inner).into_iter().map(|pid| (ProcessRole::App, pid)).collect(),
        ProfileProcess::Core => crate::debug_stats::core_processes(inner),
    };
    let found = match input.pid {
        Some(pid) => candidates.iter().copied().find(|(_, p)| *p == pid),
        None => candidates.first().copied(),
    };
    found.ok_or_else(|| {
        let listed: Vec<String> = candidates.iter().map(|(_, pid)| pid.to_string()).collect();
        let what = format!("{:?}", input.process).to_lowercase();
        match input.pid {
            Some(pid) => {
                RpcError::new(ErrorKind::NotFound, format!("{pid} is not a {what} process of this machine's ktrlr ({})", if listed.is_empty() { "none runs".to_owned() } else { listed.join(", ") }))
            }
            None => RpcError::new(ErrorKind::NotFound, format!("no {what} process runs on this machine")),
        }
        .hint("ktrl debug stats lists the processes with their pids")
    })
}

fn run(program: &str, args: &[&str], timeout: Duration) -> Result<String, RpcError> {
    let mut command = Command::new(program);
    command.args(args);
    let captured = crate::machines::capture_command_capped(command, None, timeout, usize::MAX).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot run {program}: {e}")))?;
    let stdout = String::from_utf8_lossy(&captured.stdout).into_owned();
    if captured.code != 0 {
        let stderr = String::from_utf8_lossy(&captured.stderr);
        return Err(RpcError::new(ErrorKind::Unavailable, format!("{program} failed: {}", stderr.lines().next().unwrap_or(stdout.lines().next().unwrap_or("no output")))));
    }
    Ok(stdout)
}

fn cpu_summary(profile: &sample::CpuProfile, seconds: u32) -> CpuSummary {
    let ticks = profile.threads.iter().map(|t| t.samples).max().unwrap_or(0);
    let percent = |part: u64, whole: u64| if whole == 0 { 0.0 } else { round(part as f64 / whole as f64 * 100.0) };
    let frames = |list: &[sample::Ranked]| {
        list.iter().map(|r| FrameSamples { function: r.frame.function.clone(), binary: r.frame.binary.clone(), samples: r.samples, percent: percent(r.samples, profile.busy) }).collect()
    };
    CpuSummary {
        seconds,
        samples: profile.samples,
        cpu_percent: percent(profile.busy, ticks),
        threads: profile.threads.iter().filter(|t| t.busy > 0).take(TOP).map(|t| ThreadCpu { name: t.name.clone(), cpu_percent: percent(t.busy, t.samples) }).collect(),
        top_self: frames(&profile.top_self),
        top_own: frames(&profile.top_own),
    }
}

fn heap_summary(summary: heap::HeapSummary) -> HeapSummary {
    HeapSummary {
        footprint: summary.footprint,
        footprint_peak: summary.footprint_peak,
        malloc_count: summary.malloc_count,
        malloc_bytes: summary.malloc_bytes,
        regions: summary.regions.into_iter().map(|r| HeapRegion { kind: r.kind, resident: r.resident, dirty: r.dirty, swapped: r.swapped }).collect(),
        sizes: summary.sizes.into_iter().map(|s| HeapSize { size: s.size, count: s.count, bytes: s.size * s.count }).collect(),
    }
}

fn round(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn role_word(role: ProcessRole) -> &'static str {
    match role {
        ProcessRole::Daemon => "daemon",
        ProcessRole::App => "app",
        ProcessRole::CoreServer => "core-server",
        ProcessRole::CoreHolder => "core-holder",
    }
}

fn kind_word(kind: ProfileKind) -> &'static str {
    match kind {
        ProfileKind::Cpu => "cpu",
        ProfileKind::Heap => "heap",
    }
}

/// Keeps the newest `keep` captures. Names start with their time, so they sort oldest first.
fn prune(folder: &Path, keep: usize) {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "txt")).collect();
    files.sort();
    let extra = files.len().saturating_sub(keep);
    for old in &files[..extra] {
        let _ = std::fs::remove_file(old);
    }
}

fn internal(message: String) -> RpcError {
    RpcError::new(ErrorKind::Internal, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_keeps_the_newest_captures() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["20261209T100000-app-1-cpu.txt", "20261209T110000-app-1-cpu.txt", "20261209T120000-app-1-cpu.txt", "notes.md"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        prune(dir.path(), 2);
        let mut left: Vec<String> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["20261209T110000-app-1-cpu.txt", "20261209T120000-app-1-cpu.txt", "notes.md"]);
    }

    #[test]
    fn a_forwarded_capture_waits_for_its_seconds_and_the_tools() {
        assert_eq!(wait(&serde_json::json!({"seconds": 30})), Duration::from_secs(30) + TOOL_MARGIN);
    }
}
