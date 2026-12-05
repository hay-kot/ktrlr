//! CPU time of the calling thread, the clock of the interpreter budgets.
//!
//! A budget stops a script that keeps the interpreter busy. Wall time also
//! counts the time the thread waits for a core, so on a loaded machine a short
//! render ran out of its budget while it waited (hc-bx4mmf6q). The time the
//! thread spent on a core counts only the script's own work.

use std::time::Duration;

/// The CPU time the calling thread has used since it started. Only differences between two reads on the same thread mean anything.
#[cfg(unix)]
pub(super) fn now() -> Duration {
    let mut spent = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `spent` is a valid timespec for the call to fill.
    let failed = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut spent) } != 0;
    if failed {
        return Duration::ZERO;
    }
    Duration::new(u64::try_from(spent.tv_sec).unwrap_or(0), u32::try_from(spent.tv_nsec).unwrap_or(0))
}

/// The CPU time the calling thread has used since it started. Only differences between two reads on the same thread mean anything.
#[cfg(windows)]
pub(super) fn now() -> Duration {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};

    let (mut created, mut exited, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: the pseudo handle of the current thread is always valid, and each pointer is a FILETIME for the call to fill.
    if unsafe { GetThreadTimes(GetCurrentThread(), &mut created, &mut exited, &mut kernel, &mut user) }.is_err() {
        return Duration::ZERO;
    }
    let ticks = |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    // FILETIME counts 100 ns ticks.
    Duration::from_nanos((ticks(kernel) + ticks(user)).saturating_mul(100))
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn a_thread_that_waits_spends_no_cpu_time() {
        let before = now();
        std::thread::sleep(Duration::from_millis(200));
        assert!(now() - before < Duration::from_millis(50), "sleeping counted {:?}", now() - before);
    }

    #[test]
    fn a_thread_that_works_spends_cpu_time() {
        let before = now();
        let started = Instant::now();
        let mut x = 0u64;
        while started.elapsed() < Duration::from_millis(100) {
            x = std::hint::black_box(x.wrapping_add(1));
        }
        assert!(now() - before > Duration::ZERO);
    }
}
