//! Test helpers shared by ktrlr's crates. Add it under `[dev-dependencies]`
//! only; the async [`eventually`] needs the `tokio` feature.
//!
//! Every wait polls a condition it can see and gives up after [`PATIENCE`].
//! The deadline only matters when a test fails: tests share the machine with
//! other builds, so it is long enough that load alone never trips it.

use std::time::{Duration, Instant};

/// How long a wait polls before it fails the test.
pub const PATIENCE: Duration = Duration::from_secs(60);

const EVERY: Duration = Duration::from_millis(50);

/// Polls `probe` every 50 ms until it holds, and panics naming `what` after [`PATIENCE`].
#[track_caller]
pub fn wait_for(what: &str, mut probe: impl FnMut() -> bool) {
    poll(what, EVERY, || probe().then_some(()))
}

/// Polls `probe` every 50 ms until it returns `Some`, and returns that value.
#[track_caller]
pub fn wait_for_some<T>(what: &str, probe: impl FnMut() -> Option<T>) -> T {
    poll(what, EVERY, probe)
}

/// [`wait_for_some`] with its own interval, for a probe that costs a process
/// or a round trip each time it runs.
#[track_caller]
pub fn poll<T>(what: &str, every: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(found) = probe() {
            return found;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(every);
    }
}

/// The async [`wait_for`]: awaits `check` every 50 ms on tokio's clock.
#[cfg(feature = "tokio")]
pub async fn eventually(what: &str, mut check: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !check().await {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_for_some_returns_the_first_value_the_probe_finds() {
        let mut turns = 0;
        let found = wait_for_some("the third turn", || {
            turns += 1;
            (turns == 3).then_some(turns)
        });
        assert_eq!(found, 3);
    }
}
