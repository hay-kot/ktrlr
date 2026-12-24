//! Captures what a test logs through `tracing`.

thread_local! {
    static CAPTURED: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

/// Returns what `run` logged on this thread.
///
/// A thread-local `with_default` subscriber is not enough: tests on other threads hit the same callsites (the `mod`
/// span of every script call, a shared `warn!`) with no subscriber, and tracing's process-wide callsite cache then
/// drops this thread's span or event now and then. One global subscriber, installed once, keeps every callsite enabled and writes only to the thread
/// that is capturing.
pub(crate) fn capture_logs(run: impl FnOnce()) -> String {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let subscriber = tracing_subscriber::fmt().with_writer(|| ThreadLog).with_ansi(false).finish();
        tracing::subscriber::set_global_default(subscriber).expect("no other global subscriber in the ktrlr-shell tests");
    });
    CAPTURED.with_borrow_mut(|captured| *captured = Some(Vec::new()));
    run();
    let bytes = CAPTURED.with_borrow_mut(Option::take).unwrap_or_default();
    String::from_utf8(bytes).expect("UTF-8 log")
}

struct ThreadLog;

impl std::io::Write for ThreadLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        CAPTURED.with_borrow_mut(|captured| captured.as_mut().map(|captured| captured.extend_from_slice(bytes)));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
