//! Reads the call graph that macOS `sample` writes and sums it into a CPU profile.
//!
//! `sample` looks at every thread every millisecond, also the ones blocked in the kernel, so most samples of an idle
//! process sit in a wait. A sample whose innermost frame is one of `WAITS` counts as waiting, not as CPU.

use std::collections::{HashMap, HashSet};

/// Innermost frames where a thread sleeps in the kernel: a lock, a condition variable, a read, a Mach message.
const WAITS: &[&str] = &[
    "__psynch_cvwait",
    "__psynch_mutexwait",
    "__psynch_rw_rdlock",
    "__psynch_rw_wrlock",
    "__workq_kernreturn",
    "start_wqthread",
    "mach_msg2_trap",
    "mach_msg_trap",
    "mach_msg_overwrite_trap",
    "semaphore_wait_trap",
    "semaphore_timedwait_trap",
    "__semwait_signal",
    "__ulock_wait",
    "__ulock_wait2",
    "read",
    "__read_nocancel",
    "pread",
    "readv",
    "recvfrom",
    "__recvfrom",
    "recvmsg",
    "__recvmsg",
    "__accept",
    "accept",
    "__select",
    "__pselect",
    "poll",
    "__poll",
    "kevent",
    "kevent64",
    "kevent_id",
    "__sigsuspend",
    "__wait4",
    "wait4",
    "__wait4_nocancel",
    "__sigwait",
    "nanosleep",
    "__nanosleep",
];

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Frame {
    /// Demangled, without the hash Rust appends.
    pub function: String,
    /// The binary or library the frame is in.
    pub binary: String,
}

#[derive(Debug, Default)]
struct Node {
    frame: Option<Frame>,
    count: u64,
    children: Vec<usize>,
    parent: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ThreadUse {
    pub name: String,
    pub samples: u64,
    /// Samples not in a wait.
    pub busy: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Ranked {
    pub frame: Frame,
    pub samples: u64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct CpuProfile {
    /// Every sample of every thread.
    pub samples: u64,
    /// Samples not in a wait.
    pub busy: u64,
    pub threads: Vec<ThreadUse>,
    /// Innermost frames of busy samples, most first.
    pub top_self: Vec<Ranked>,
    /// Frames in `own_binary` on the stack of busy samples, counted once per sample, most first.
    pub top_own: Vec<Ranked>,
}

/// Sums `sample`'s report. `own_binary` names the process's executable (`ktrl`, `Ktrlr`, `herdr-core`) for `top_own`.
pub(super) fn cpu_profile(report: &str, own_binary: &str, top: usize) -> CpuProfile {
    let nodes = parse_call_graph(report);
    let mut profile = CpuProfile::default();
    let mut self_samples: HashMap<(String, String), u64> = HashMap::new();
    let mut own_samples: HashMap<(String, String), u64> = HashMap::new();
    let roots: Vec<usize> = (0..nodes.len()).filter(|&i| nodes[i].parent.is_none()).collect();
    for root in roots {
        let mut thread = ThreadUse { name: nodes[root].frame.as_ref().map(|f| f.function.clone()).unwrap_or_default(), samples: nodes[root].count, busy: 0 };
        let mut stack = vec![root];
        while let Some(at) = stack.pop() {
            let node = &nodes[at];
            stack.extend(&node.children);
            let below: u64 = node.children.iter().map(|&c| nodes[c].count).sum();
            let own = node.count.saturating_sub(below);
            if own == 0 || at == root {
                continue;
            }
            let Some(frame) = &node.frame else { continue };
            if WAITS.contains(&frame.function.as_str()) {
                continue;
            }
            thread.busy += own;
            *self_samples.entry((frame.function.clone(), frame.binary.clone())).or_default() += own;
            let mut seen = HashSet::new();
            let mut up = Some(at);
            while let Some(i) = up {
                if let Some(f) = &nodes[i].frame
                    && i != root
                    && f.binary == own_binary
                    && !plumbing(&f.function)
                    && seen.insert(f.function.clone())
                {
                    *own_samples.entry((f.function.clone(), f.binary.clone())).or_default() += own;
                }
                up = nodes[i].parent;
            }
        }
        profile.samples += thread.samples;
        profile.busy += thread.busy;
        profile.threads.push(thread);
    }
    profile.threads.sort_by(|a, b| b.busy.cmp(&a.busy).then_with(|| a.name.cmp(&b.name)));
    profile.top_self = ranked(self_samples, top);
    profile.top_own = ranked(own_samples, top);
    profile
}

/// The standard library's frames linked into the executable: thread starts, panic guards and `Box<dyn Fn>` shims sit on
/// nearly every stack and would lead `top_own` without saying anything about the program.
fn plumbing(function: &str) -> bool {
    const PREFIXES: &[&str] = &["std::", "core::", "alloc::", "<std::", "<core::", "<alloc::", "__rust", "_rust", "rust_begin_unwind", "main"];
    PREFIXES.iter().any(|prefix| function.starts_with(prefix))
}

fn ranked(counts: HashMap<(String, String), u64>, top: usize) -> Vec<Ranked> {
    let mut list: Vec<Ranked> = counts.into_iter().map(|((function, binary), samples)| Ranked { frame: Frame { function, binary }, samples }).collect();
    list.sort_by(|a, b| b.samples.cmp(&a.samples).then_with(|| a.frame.function.cmp(&b.frame.function)));
    list.truncate(top);
    list
}

/// The "Call graph:" section as a tree. A thread is a root, named in its frame's `function`.
fn parse_call_graph(report: &str) -> Vec<Node> {
    let mut nodes: Vec<Node> = Vec::new();
    // The node open at each depth.
    let mut open: Vec<usize> = Vec::new();
    let mut lines = report.lines().skip_while(|l| !l.starts_with("Call graph:")).skip(1);
    for line in lines.by_ref() {
        if line.trim().is_empty() {
            break;
        }
        let Some(body) = line.strip_prefix("    ") else { break };
        let marks = body.find(|c: char| c.is_ascii_digit()).unwrap_or(0);
        if body[..marks].chars().any(|c| !matches!(c, '+' | '|' | ':' | '!' | ' ')) {
            continue;
        }
        let depth = marks / 2;
        let rest = &body[marks..];
        let (count, text) = rest.split_once(' ').unwrap_or((rest, ""));
        let Ok(count) = count.parse::<u64>() else { continue };
        open.truncate(depth);
        let parent = open.last().copied();
        let frame = if depth == 0 { Frame { function: thread_name(text), binary: String::new() } } else { frame(text) };
        let id = nodes.len();
        nodes.push(Node { frame: Some(frame), count, children: Vec::new(), parent });
        if let Some(parent) = parent {
            nodes[parent].children.push(id);
        }
        open.push(id);
    }
    nodes
}

/// `Thread_303884971: daemon-config-watch` or `Thread_303884952   DispatchQueue_1: com.apple.main-thread  (serial)`.
fn thread_name(text: &str) -> String {
    let text = text.trim();
    match text.split_once(": ") {
        Some((_, name)) => name.trim_end_matches("(serial)").trim().to_owned(),
        None => text.split_whitespace().next().unwrap_or(text).to_owned(),
    }
}

/// `_RNvMs_..._accept  (in ktrl) + 72  [0x101524aa4]`, or `???  (in Ktrlr)  load address 0x... + 0x...  [0x...]`.
fn frame(text: &str) -> Frame {
    let (function, after) = text.split_once("  (in ").unwrap_or((text, ""));
    let binary = after.split_once(')').map(|(b, _)| b).unwrap_or("").to_owned();
    Frame { function: demangle(function.trim()), binary }
}

fn demangle(symbol: &str) -> String {
    format!("{:#}", rustc_demangle::demangle(symbol))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn by_thread(profile: &CpuProfile) -> BTreeMap<String, (u64, u64)> {
        profile.threads.iter().map(|t| (t.name.clone(), (t.samples, t.busy))).collect()
    }

    const REPORT: &str = "\
Analysis of sampling ktrl (pid 77162) every 1 millisecond
Call graph:
    100 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)
    + 100 start  (in dyld) + 6992  [0x18a5f84e4]
    +   100 main  (in ktrl) + 52  [0x1000bdfd8]
    +     70 __accept  (in libsystem_kernel.dylib) + 8  [0x18a9886cc]
    +     30 _RNvCs7oi89Yl9NPc_4ktrl3run  (in ktrl) + 1832  [0x1000b4428]
    +       20 _RNvCs7oi89Yl9NPc_4ktrl5parse  (in ktrl) + 10  [0x1]
    +       ! 15 _platform_memmove  (in libsystem_platform.dylib) + 8  [0x2]
    100 Thread_2: file-watch
    + 100 thread_start  (in libsystem_pthread.dylib) + 8  [0x3]
    +   100 __psynch_cvwait  (in libsystem_kernel.dylib) + 8  [0x4]

Total number in stack (recursive counted multiple, when >=5):
";

    #[test]
    fn waits_are_not_cpu_and_frames_sum_to_their_own_samples() {
        let profile = cpu_profile(REPORT, "ktrl", 10);
        assert_eq!(profile.samples, 200);
        assert_eq!(profile.busy, 30, "70 in accept and 100 in a condition wait are waits");
        assert_eq!(by_thread(&profile), BTreeMap::from([("com.apple.main-thread".to_owned(), (100, 30)), ("file-watch".to_owned(), (100, 0))]));
        let top: Vec<(&str, u64)> = profile.top_self.iter().map(|r| (r.frame.function.as_str(), r.samples)).collect();
        assert_eq!(top, vec![("_platform_memmove", 15), ("ktrl::run", 10), ("ktrl::parse", 5)]);
        let own: Vec<(&str, u64)> = profile.top_own.iter().map(|r| (r.frame.function.as_str(), r.samples)).collect();
        assert_eq!(own, vec![("ktrl::run", 30), ("ktrl::parse", 20)], "main is on every stack and says nothing");
    }

    #[test]
    fn standard_library_frames_are_plumbing_and_program_frames_are_not() {
        for frame in ["<std::sys::thread::unix::Thread>::new::thread_start", "__rust_try", "<alloc::boxed::Box<dyn Fn()>>::call", "core::ops::function::FnOnce::call_once", "main"] {
            assert!(plumbing(frame), "{frame}");
        }
        for frame in ["<ktrlr_daemon::Daemon>::serve::{closure#2}", "ktrlr_daemon::drive::scan", "gpui::window::Window::draw"] {
            assert!(!plumbing(frame), "{frame}");
        }
    }

    #[test]
    fn a_report_without_a_call_graph_is_empty() {
        assert_eq!(cpu_profile("sample cannot examine process", "ktrl", 10), CpuProfile::default());
    }
}
