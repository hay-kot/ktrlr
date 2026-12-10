//! What the OS says about a process of the same user: memory, CPU time, threads and open files.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

/// One reading of a process.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reading {
    pub name: String,
    pub rss: u64,
    pub footprint: Option<u64>,
    /// User plus system CPU time since the process started.
    pub cpu: std::time::Duration,
    pub threads: Option<u32>,
    pub fds: Option<u32>,
}

/// None when the process is gone, belongs to someone else, or the OS has no reader here.
pub(crate) fn read(pid: u32) -> Option<Reading> {
    #[cfg(target_os = "macos")]
    return macos::read(pid);
    #[cfg(target_os = "linux")]
    return linux::read(pid);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = pid;
        None
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn reads_this_process() {
        // Busy until the CPU time shows, not for a wall time: a process descheduled under load gets little CPU in 50 ms.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let reading = loop {
            for _ in 0..100_000 {
                std::hint::black_box(0u64.wrapping_add(1));
            }
            let reading = read(std::process::id()).expect("this process can read itself");
            if reading.cpu >= std::time::Duration::from_millis(10) || std::time::Instant::now() >= deadline {
                break reading;
            }
        };
        assert!(!reading.name.is_empty(), "{reading:?}");
        assert!(reading.rss > 1 << 20, "a test binary uses more than 1 MiB: {reading:?}");
        assert!(reading.cpu >= std::time::Duration::from_millis(10), "the busy loop counts as CPU time: {reading:?}");
        assert!(reading.threads.is_some_and(|n| n >= 1), "{reading:?}");
        assert!(reading.fds.is_some_and(|n| n >= 3), "stdin, stdout and stderr at least: {reading:?}");
        if cfg!(target_os = "macos") {
            assert!(reading.footprint.is_some_and(|f| f > 0), "{reading:?}");
        }
    }

    #[test]
    fn a_missing_process_reads_as_none() {
        assert_eq!(read(u32::MAX - 1), None);
    }
}
