//! The tokio runtime a daemon runs share work on. The daemon is thread-based and has no async code of its own, so this is
//! the one place it meets a future: two worker threads, a way to start a task, and a blocking call for the few steps
//! (binding the endpoint, asking the code server for a nameplate) that an op waits on.

use std::future::Future;
use std::io;
use std::time::Duration;

use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;

/// Two worker threads named `share-worker`, started when a share needs them and dropped when the last one ends.
pub struct ShareRuntime {
    runtime: Option<Runtime>,
}

/// A task started on the runtime. Dropping it leaves the task running.
pub struct Task(JoinHandle<()>);

impl Task {
    /// Stops the task at its next await point. Whatever it owns is dropped.
    pub fn abort(&self) {
        self.0.abort();
    }

    pub fn is_finished(&self) -> bool {
        self.0.is_finished()
    }

    /// Waits up to `limit` for the task to end.
    pub async fn finished(self, limit: Duration) {
        let _ = tokio::time::timeout(limit, self.0).await;
    }
}

impl ShareRuntime {
    pub fn start() -> io::Result<ShareRuntime> {
        let runtime = Builder::new_multi_thread().worker_threads(2).thread_name("share-worker").enable_all().build()?;
        Ok(ShareRuntime { runtime: Some(runtime) })
    }

    fn runtime(&self) -> &Runtime {
        self.runtime.as_ref().expect("the runtime lives until it is dropped or shut down")
    }

    pub fn spawn<F: Future<Output = ()> + Send + 'static>(&self, future: F) -> Task {
        Task(self.runtime().spawn(future))
    }

    /// Runs `future` to its end on the calling thread, with the runtime's tasks running meanwhile. Only off the daemon's
    /// state lock, since the call waits on the network, and never from a task of this runtime: tokio panics there.
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.runtime().block_on(future)
    }

    /// Stops the runtime and waits up to `wait` for its tasks and threads to end. A task that is still running after that
    /// is left behind, so this returns.
    pub fn shutdown(mut self, wait: Duration) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(wait);
        }
    }
}

impl Drop for ShareRuntime {
    /// Tasks stop at their next await point and the threads end on their own: a drop on the daemon's state lock never waits.
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn tasks_run_on_two_threads_named_for_the_share() {
        let runtime = ShareRuntime::start().unwrap();
        let (tx, rx) = mpsc::channel();
        for _ in 0..2 {
            let tx = tx.clone();
            runtime.spawn(async move {
                tx.send(std::thread::current().name().map(str::to_owned)).unwrap();
            });
        }
        for _ in 0..2 {
            let name = rx.recv_timeout(Duration::from_secs(30)).unwrap();
            assert_eq!(name.as_deref(), Some("share-worker"));
        }
        assert_eq!(runtime.runtime().metrics().num_workers(), 2);
    }

    #[test]
    fn block_on_returns_what_the_future_answers_while_a_spawned_task_runs() {
        let runtime = ShareRuntime::start().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        runtime.spawn(async move {
            tx.send(7).ok();
        });
        assert_eq!(runtime.block_on(async { rx.await.unwrap() }), 7);
    }

    #[test]
    fn an_aborted_task_ends_and_a_drop_does_not_wait_for_a_task_that_never_ends() {
        let runtime = ShareRuntime::start().unwrap();
        let task = runtime.spawn(std::future::pending());
        assert!(!task.is_finished());
        task.abort();
        test_wait(|| task.is_finished());
        runtime.spawn(std::future::pending());
        drop(runtime);
    }

    #[test]
    fn a_shutdown_gives_up_on_a_task_that_never_ends() {
        let runtime = ShareRuntime::start().unwrap();
        runtime.spawn(std::future::pending());
        runtime.shutdown(Duration::from_millis(1));
    }

    fn test_wait(mut done: impl FnMut() -> bool) {
        let started = std::time::Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(30), "the task did not end");
            std::thread::yield_now();
        }
    }
}
