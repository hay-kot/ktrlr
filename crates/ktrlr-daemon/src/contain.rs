//! Keeps one job's panic inside that job. The inbox poller and the scheduler each run every job of the machine on one thread, so a
//! panic reached through one workflow or schedule would otherwise stop all of them until the daemon restarts, with nothing shown.

use std::panic::{AssertUnwindSafe, catch_unwind};

/// Runs `job` and turns a panic into an error that names `what`, for the caller to record as that job's problem before it goes on
/// with the next job. After a panic the job's own values may be half changed: the caller drops what the job held (a script runtime,
/// say), which is what makes the `AssertUnwindSafe` true. Shared state behind the daemon's mutexes stays usable, because `lock`
/// takes a poisoned mutex as it is.
pub(crate) fn contain<T>(what: &str, job: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(job)).map_err(|payload| {
        let message = payload
            .downcast_ref::<&str>()
            .map(|text| (*text).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no message".to_owned());
        tracing::error!(what, %message, "a job panicked; the others go on");
        format!("{what} failed inside ktrlr: {message}")
    })
}

#[cfg(test)]
mod tests {
    use super::contain;

    #[test]
    fn a_panic_is_an_error_with_its_message_and_a_result_passes_through() {
        assert_eq!(contain("job", || 7), Ok(7));
        let error = contain("the poll of ci/builds", || -> u8 { panic!("boom {}", 1) }).unwrap_err();
        assert_eq!(error, "the poll of ci/builds failed inside ktrlr: boom 1");
        assert!(contain("job", || std::panic::panic_any(5_u8)).unwrap_err().ends_with("no message"));
    }
}
