//! The demo daemon's end of the wire: one task per connection the hub opens, all over one state.

use super::core::DemoCores;
use super::ops;
use super::seed;
use super::world::World;
use crate::transport::{DuplexTransport, Link, LinkFactory, Transport};
use ktrlr_proto::{Message, notification, reply};
use serde_json::{Value, json};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{Instant, interval_at};

/// As often as the real daemon's: the hub drops a link that stays silent for 45 s.
const HEARTBEAT: Duration = Duration::from_secs(15);

pub(super) struct Demo {
    world: Mutex<World>,
    tasks: Mutex<JoinSet<()>>,
}

impl Demo {
    pub(super) fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap()
    }

    pub(super) fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = self.tasks.lock().unwrap();
        while tasks.try_join_next().is_some() {}
        tasks.spawn(task);
    }
}

pub(super) struct DemoLinks(Arc<Demo>);

impl DemoLinks {
    pub(super) fn new() -> DemoLinks {
        DemoLinks(Arc::new(Demo { world: Mutex::new(seed::world()), tasks: Mutex::default() }))
    }

    /// The core channel over the same state.
    pub(super) fn cores(&self) -> DemoCores {
        DemoCores(self.0.clone())
    }

    #[cfg(test)]
    pub(super) fn state(&self) -> std::sync::Weak<Demo> {
        Arc::downgrade(&self.0)
    }
}

impl Drop for DemoLinks {
    /// The tasks own the state they serve, so only ending them frees it.
    fn drop(&mut self) {
        self.0.tasks.lock().unwrap().abort_all();
    }
}

impl LinkFactory for DemoLinks {
    fn open(&self) -> Pin<Box<dyn Future<Output = io::Result<Link>> + Send + '_>> {
        let (client, daemon) = DuplexTransport::pair();
        self.0.spawn(serve(self.0.clone(), daemon));
        Box::pin(client.open())
    }
}

type Events = Option<mpsc::UnboundedReceiver<Value>>;

async fn next_event(events: &mut Events) -> Option<Value> {
    match events {
        Some(events) => events.recv().await,
        None => std::future::pending().await,
    }
}

async fn serve(demo: Arc<Demo>, stream: DuplexStream) {
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read).lines();
    let mut events: Events = None;
    let mut heartbeat = interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
    loop {
        let message = tokio::select! {
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { return };
                let Some(answer) = handle(&demo, &line, &mut events) else { continue };
                answer
            }
            Some(event) = next_event(&mut events) => event,
            _ = heartbeat.tick(), if events.is_some() => notification("heartbeat", json!({"seq": demo.world().seq()})),
        };
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        if write.write_all(&line).await.is_err() {
            return;
        }
    }
}

fn handle(demo: &Arc<Demo>, line: &str, events: &mut Events) -> Option<Value> {
    let Ok(Message::Request { id, method, params }) = Message::parse(line) else { return None };
    if method == "events.subscribe" {
        *events = Some(demo.world().subscribe());
    }
    Some(reply(id, ops::call(demo, &method, &params)))
}
