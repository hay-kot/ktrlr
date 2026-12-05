//! The ktrl daemon: the one process that opens the task database. Clients
//! talk JSON-RPC over a Unix socket (`ktrlr-proto`); every op is declared in
//! `ktrlr-ops` and bound to a handler here.

mod events;
mod platform;
mod router;
#[cfg(unix)]
mod server;
mod tasks;

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ktrlr_proto::Paths;
use ktrlr_tasks::{TaskStore, Timestamp};

pub use events::{EventHub, Subscription, snapshot};
pub use router::{Ctx, Router};
pub use tasks::task_handlers;

pub struct DaemonOptions {
    pub paths: Paths,
    /// Lines a subscriber may have queued before it counts as behind.
    pub queue_len: usize,
    pub heartbeat: Duration,
    pub write_timeout: Duration,
}

impl DaemonOptions {
    pub fn new(paths: Paths) -> Self {
        DaemonOptions { paths, queue_len: 1024, heartbeat: Duration::from_secs(15), write_timeout: Duration::from_secs(30) }
    }
}

pub struct State {
    pub tasks: TaskStore,
    pub hub: EventHub,
}

#[derive(Clone)]
pub struct Daemon {
    inner: Arc<Inner>,
}

struct Inner {
    state: Mutex<State>,
    router: Router,
    options: DaemonOptions,
    started_at: Timestamp,
    stopping: AtomicBool,
    /// Where `serve` listens, so `stop` can wake `accept` by connecting.
    socket: Mutex<Option<PathBuf>>,
    #[cfg(unix)]
    connections: Mutex<server::Connections>,
}

impl Inner {
    /// A panic in a handler must not take the daemon down with a poisoned lock.
    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Daemon {
    pub fn open(options: DaemonOptions) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&options.paths.data_home)?;
        let tasks = TaskStore::open(&options.paths.database())?;
        let mut router = Router::default();
        task_handlers(&mut router);
        let inner = Inner {
            state: Mutex::new(State { tasks, hub: EventHub::default() }),
            router,
            options,
            started_at: Timestamp::now(),
            stopping: AtomicBool::new(false),
            socket: Mutex::new(None),
            #[cfg(unix)]
            connections: Mutex::default(),
        };
        Ok(Daemon { inner: Arc::new(inner) })
    }
}

/// `ktrl daemon run`: take `daemon.lock`, refuse when a daemon answers, unlink
/// a stale socket, bind and serve until `daemon.stop`.
pub fn run(paths: Paths) -> anyhow::Result<()> {
    platform::run(paths)
}
