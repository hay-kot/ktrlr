//! `debug.stats`: the daemon samples its own process, the ktrlr apps connected to it and its herdr-core every `EVERY`
//! and keeps an hour, so an agent can see how memory and CPU moved under real use, not only how they stand now.
//!
//! Core joins from the first `debug.stats` or `debug.profile` call on: finding its processes runs `hc server status`, and a
//! daemon that nobody profiles runs no hc of its own (tests count the hc calls a daemon makes).

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use ktrlr_ops::core::debug::{DebugStats, DebugStatsIn, DebugStatsOut, DebugTerminalCpu, DebugTerminalCpuIn, DebugTerminalCpuOut, ProcessRole, ProcessSample, ProcessStats, STATS_HISTORY_MAX_MINUTES};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde::Deserialize;

use crate::proc_stats::{self, Reading};
use crate::{Inner, Router, lock, now_ms};

/// Each look costs a few system calls per process.
pub(crate) const EVERY: Duration = Duration::from_secs(10);
const KEEP: usize = (STATS_HISTORY_MAX_MINUTES as u64 * 60 / EVERY.as_secs()) as usize;
/// How often the core's processes are asked for again while they live: a holder can start at any time. A core
/// process that is gone is asked for at the next look.
const CORE_LOOK_EVERY: Duration = Duration::from_secs(300);
const HC_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct Stats {
    tracked: Mutex<Tracked>,
}

#[derive(Default)]
struct Tracked {
    processes: BTreeMap<(ProcessRole, u32), Track>,
    core: Vec<(ProcessRole, u32)>,
    core_looked: Option<Instant>,
    core_wanted: bool,
}

struct Track {
    name: String,
    samples: VecDeque<ProcessSample>,
    last_cpu: Option<(Instant, Duration)>,
}

pub fn handlers(router: &mut Router) {
    router.bind_free::<DebugStats>(|inner, _, input| {
        if !std::mem::replace(&mut lock(&inner.debug_stats.tracked).core_wanted, true) {
            look(inner, Instant::now(), now_ms());
        }
        Ok(report(&inner.debug_stats, &input, now_ms()))
    });
    router.bind_free::<DebugTerminalCpu>(|inner, _, input| terminal_cpu(inner, &input));
}

fn terminal_cpu(inner: &Inner, input: &DebugTerminalCpuIn) -> Result<DebugTerminalCpuOut, RpcError> {
    let address = input.terminal.strip_prefix("local/").unwrap_or(&input.terminal);
    let terminal = inner.terminals.get(address)?;
    // Core answers for a machine this daemon has no link to, and the pid in that answer is a process over there.
    let machine = sessions::machine_of(&terminal.address);
    if machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Unavailable, format!("terminal {address} runs on {machine}, whose daemon is not connected")));
    }
    let (program, pid) = crate::terminals::foreground(&terminal).ok_or_else(|| RpcError::new(ErrorKind::Unavailable, format!("herdr-core names no program in front of terminal {address}")))?;
    let (used, window) = cpu_over(pid, Duration::from_millis(u64::from(input.window_ms)))
        .ok_or_else(|| RpcError::new(ErrorKind::Unavailable, format!("cannot read the CPU time of {program} in terminal {address}")))?;
    Ok(DebugTerminalCpuOut { machine: LOCAL.to_owned(), program, cpu_ms: used.as_millis() as u64, window_ms: window.as_millis() as u64 })
}

/// The CPU time process `pid` uses over `window`, and how long the window was.
fn cpu_over(pid: u32, window: Duration) -> Option<(Duration, Duration)> {
    let before = proc_stats::read(pid)?.cpu;
    let started = Instant::now();
    std::thread::sleep(window);
    let after = proc_stats::read(pid)?.cpu;
    Some((after.saturating_sub(before), started.elapsed()))
}

/// The core's server and holders, sampled from now on.
pub(crate) fn core_processes(inner: &Inner) -> Vec<(ProcessRole, u32)> {
    lock(&inner.debug_stats.tracked).core_wanted = true;
    core_targets(inner, Instant::now())
}

pub(crate) fn start(inner: &Arc<Inner>) {
    let weak = Arc::downgrade(inner);
    if let Err(e) = std::thread::Builder::new().name("debug-stats".into()).spawn(move || run(&weak)) {
        tracing::warn!(error = %e, "cannot start the process sampler; debug.stats stays empty");
    }
}

fn run(weak: &Weak<Inner>) {
    loop {
        let Some(inner) = weak.upgrade() else { return };
        if inner.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        look(&inner, Instant::now(), now_ms());
        inner.nap(EVERY);
    }
}

fn look(inner: &Inner, now: Instant, at_ms: i64) {
    let core = core_targets(inner, now);
    let mut targets = vec![(ProcessRole::Daemon, std::process::id())];
    targets.extend(crate::server::app_pids(inner).into_iter().map(|pid| (ProcessRole::App, pid)));
    targets.extend(core);
    record_all(&inner.debug_stats, targets, now, at_ms);
}

fn record_all(stats: &Stats, targets: Vec<(ProcessRole, u32)>, now: Instant, at_ms: i64) {
    let readings: Vec<_> = targets.into_iter().map(|target| (target, proc_stats::read(target.1))).collect();
    let mut tracked = lock(&stats.tracked);
    for (target, reading) in readings {
        match reading {
            Some(reading) => record(tracked.processes.entry(target).or_insert_with(|| Track::new(&reading)), reading, now, at_ms),
            // A core process that went away: ask core again at the next look.
            None if matches!(target.0, ProcessRole::CoreServer | ProcessRole::CoreHolder) => tracked.core_looked = None,
            None => {}
        }
    }
    let oldest = at_ms - i64::from(STATS_HISTORY_MAX_MINUTES) * 60_000;
    tracked.processes.retain(|_, track| track.samples.back().is_some_and(|newest| newest.at_ms >= oldest));
}

impl Track {
    fn new(reading: &Reading) -> Self {
        Track { name: reading.name.clone(), samples: VecDeque::new(), last_cpu: None }
    }
}

fn record(track: &mut Track, reading: Reading, now: Instant, at_ms: i64) {
    let cpu_percent = track.last_cpu.and_then(|(then, cpu)| {
        let wall = now.checked_duration_since(then)?.as_secs_f64();
        (wall > 0.0).then(|| reading.cpu.saturating_sub(cpu).as_secs_f64() / wall * 100.0)
    });
    track.last_cpu = Some((now, reading.cpu));
    track.name = reading.name;
    if track.samples.len() == KEEP {
        track.samples.pop_front();
    }
    track.samples.push_back(ProcessSample { at_ms, rss: reading.rss, footprint: reading.footprint, cpu_percent, threads: reading.threads, fds: reading.fds });
}

/// The core's server and holders, from `hc server status`. A daemon without a core (unit tests, a machine where core is not
/// installed) has none.
fn core_targets(inner: &Inner, now: Instant) -> Vec<(ProcessRole, u32)> {
    let stale = {
        let tracked = lock(&inner.debug_stats.tracked);
        if !tracked.core_wanted {
            return Vec::new();
        }
        tracked.core_looked.is_none_or(|looked| now.duration_since(looked) >= CORE_LOOK_EVERY)
    };
    if stale {
        let found = inner.machines.catalog().map(|catalog| ask_core(&*catalog)).unwrap_or_default();
        let mut tracked = lock(&inner.debug_stats.tracked);
        tracked.core = found;
        tracked.core_looked = Some(now);
    }
    lock(&inner.debug_stats.tracked).core.clone()
}

#[derive(Deserialize)]
struct ServerStatus {
    pid: Option<u32>,
    #[serde(default)]
    holders: Vec<Holder>,
}

#[derive(Deserialize)]
struct Holder {
    pid: Option<u32>,
}

fn ask_core(catalog: &dyn crate::MachineCatalog) -> Vec<(ProcessRole, u32)> {
    let output = match catalog.hc(&["server", "status"], None, HC_TIMEOUT) {
        Ok(output) if output.code == 0 => output,
        Ok(output) => {
            tracing::debug!(code = ?output.code, stderr = %output.stderr, "hc server status failed; debug.stats lists no core");
            return Vec::new();
        }
        Err(e) => {
            tracing::debug!(error = %e, "cannot run hc server status; debug.stats lists no core");
            return Vec::new();
        }
    };
    core_pids(&output.stdout)
}

fn core_pids(status: &str) -> Vec<(ProcessRole, u32)> {
    let Ok(status) = serde_json::from_str::<ServerStatus>(status.trim()) else { return Vec::new() };
    let server = status.pid.map(|pid| (ProcessRole::CoreServer, pid));
    let holders = status.holders.into_iter().filter_map(|h| h.pid).map(|pid| (ProcessRole::CoreHolder, pid));
    server.into_iter().chain(holders).collect()
}

fn report(stats: &Stats, input: &DebugStatsIn, now_ms: i64) -> DebugStatsOut {
    let since = now_ms - i64::from(input.minutes) * 60_000;
    let tracked = lock(&stats.tracked);
    let processes = tracked
        .processes
        .iter()
        .filter_map(|(&(role, pid), track)| {
            let samples: Vec<ProcessSample> = track.samples.iter().filter(|s| s.at_ms >= since).cloned().collect();
            (!samples.is_empty()).then(|| ProcessStats { role, pid, name: track.name.clone(), samples })
        })
        .collect();
    DebugStatsOut { machine: LOCAL.to_owned(), every_s: EVERY.as_secs(), processes }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(cpu_ms: u64) -> Reading {
        Reading { name: "ktrl".into(), rss: 100, footprint: Some(150), cpu: Duration::from_millis(cpu_ms), threads: Some(4), fds: Some(9) }
    }

    #[test]
    fn cpu_percent_is_cpu_time_over_wall_time_since_the_sample_before() {
        let start = Instant::now();
        let mut track = Track::new(&reading(0));
        record(&mut track, reading(1_000), start, 0);
        record(&mut track, reading(1_500), start + Duration::from_secs(10), 10_000);
        let percents: Vec<_> = track.samples.iter().map(|s| s.cpu_percent).collect();
        assert_eq!(percents[0], None, "the first sample has nothing to compare with");
        assert!((percents[1].unwrap() - 5.0).abs() < 1e-9, "0.5 s of CPU in 10 s is 5%: {percents:?}");
    }

    #[test]
    fn a_track_keeps_one_hour_of_samples() {
        let start = Instant::now();
        let mut track = Track::new(&reading(0));
        for i in 0..(KEEP as u64 + 5) {
            record(&mut track, reading(i), start + EVERY * i as u32, (i * 10_000) as i64);
        }
        assert_eq!(track.samples.len(), KEEP);
        assert_eq!(track.samples.front().unwrap().at_ms, 50_000, "the oldest five went");
    }

    #[test]
    fn core_pids_come_from_the_server_and_its_holders() {
        let status = r#"{"core":{"id":"x"},"pid":78025,"holder":{"pid":7434},"holders":[{"current":true,"pid":7434},{"current":false,"pid":981}],"version":"0.1.23"}"#;
        assert_eq!(core_pids(status), vec![(ProcessRole::CoreServer, 78025), (ProcessRole::CoreHolder, 7434), (ProcessRole::CoreHolder, 981)]);
        assert_eq!(core_pids("not json"), Vec::new());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_process_is_sampled_and_reported_for_the_minutes_asked_for() {
        let stats = Stats::default();
        let start = Instant::now();
        let me = vec![(ProcessRole::Daemon, std::process::id())];
        record_all(&stats, me.clone(), start, 0);
        record_all(&stats, me, start + EVERY, 600_000);
        let report = |minutes| report(&stats, &DebugStatsIn { machine: LOCAL.into(), minutes }, 600_000);
        let all = report(STATS_HISTORY_MAX_MINUTES);
        let own = all.processes.iter().find(|p| p.role == ProcessRole::Daemon).expect("this process reads itself");
        assert_eq!(own.pid, std::process::id());
        assert_eq!(own.samples.len(), 2, "{own:?}");
        assert!(own.samples[1].rss > 0);
        let recent = report(1);
        assert_eq!(recent.processes.iter().find(|p| p.role == ProcessRole::Daemon).unwrap().samples.len(), 1, "only the last minute");
    }
}
