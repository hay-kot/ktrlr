//! A line-delimited JSON-RPC 2.0 client over a [`Transport`], speaking the ktrl daemon's protocol.
//!
//! Nothing is retried or queued: when the stream ends, every pending call fails with `unavailable` and so does every later call.

use crate::transport::{BoxRead, BoxWrite, Link, Transport};
use ktrlr_proto::{ErrorKind, GENERATION, HelloParams, HelloResult, MAX_LINE, Message, RpcError, SubscribeParams, SubscribeResult, Topic, request};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};

type Reply = Result<Value, RpcError>;

/// A message the daemon sent without an id: `event`, `missed`, `snapshot` or `heartbeat`.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub method: String,
    pub params: Value,
}

pub type Notices = mpsc::UnboundedReceiver<Notice>;

/// `None` once the stream has ended: a call registered after that fails at once instead of waiting for a reply that cannot come.
type Pending = Mutex<Option<HashMap<u64, oneshot::Sender<Reply>>>>;

pub struct RpcClient {
    writer: tokio::sync::Mutex<BoxWrite>,
    pending: Arc<Pending>,
    next_id: AtomicU64,
    ended: watch::Receiver<bool>,
}

fn unavailable(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, message)
}

/// The failure of a call that went out and got no answer, marked as the daemon marks its own calls to another machine.
fn unanswered(message: impl Into<String>) -> RpcError {
    unavailable(message).detail(json!({"may_have_applied": true}))
}

impl RpcClient {
    /// Opens the transport and starts the reader task. Notifications arrive on the returned channel.
    pub async fn connect(transport: impl Transport) -> Result<(RpcClient, Notices), RpcError> {
        let link = transport.open().await.map_err(|e| unavailable(format!("cannot open the connection: {e}")))?;
        Ok(RpcClient::over(link))
    }

    /// Starts the reader task on a link that is already open.
    pub fn over(Link { read, write }: Link) -> (RpcClient, Notices) {
        let pending: Arc<Pending> = Arc::new(Mutex::new(Some(HashMap::new())));
        let (notices_tx, notices) = mpsc::unbounded_channel();
        let (ended_tx, ended) = watch::channel(false);
        tokio::spawn(read_loop(read, pending.clone(), notices_tx, ended_tx));
        let client = RpcClient { writer: tokio::sync::Mutex::new(write), pending, next_id: AtomicU64::new(1), ended };
        (client, notices)
    }

    /// Resolves once the stream has ended.
    pub async fn closed(&self) {
        let _ = self.ended.clone().wait_for(|ended| *ended).await;
    }

    pub async fn call(&self, method: &str, params: Value) -> Reply {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match self.pending.lock().unwrap().as_mut() {
            Some(map) => map.insert(id, tx),
            None => return Err(unavailable("the connection to the hub is closed")),
        };
        if let Err(e) = self.write_line(&request(json!(id), method, params)).await {
            self.forget(id);
            return Err(unanswered(format!("the connection to the hub failed: {e}")));
        }
        rx.await.unwrap_or_else(|_| Err(unanswered("the hub closed the connection")))
    }

    pub async fn hello(&self) -> Result<HelloResult, RpcError> {
        self.hello_from(None).await
    }

    /// As `hello`, naming the phone for the records of what the person does on it.
    pub async fn hello_from(&self, device: Option<String>) -> Result<HelloResult, RpcError> {
        let params = HelloParams { generation: Some(GENERATION), client: Some(ktrlr_proto::PHONE_CLIENT.to_owned()), device, ..HelloParams::default() };
        let reply = self.call("hello", serde_json::to_value(params).expect("hello params serialize")).await?;
        serde_json::from_value(reply).map_err(|e| unavailable(format!("bad hello reply: {e}")))
    }

    /// Empty `topics` means every topic. Events follow on the channel from `connect`.
    pub async fn subscribe(&self, topics: Vec<Topic>) -> Result<SubscribeResult, RpcError> {
        let reply = self.call("events.subscribe", serde_json::to_value(SubscribeParams { topics }).expect("subscribe params serialize")).await?;
        serde_json::from_value(reply).map_err(|e| unavailable(format!("bad subscribe reply: {e}")))
    }

    async fn write_line(&self, message: &Value) -> std::io::Result<()> {
        let mut line = serde_json::to_vec(message).expect("a json value serializes");
        line.push(b'\n');
        let mut writer = self.writer.lock().await;
        writer.write_all(&line).await?;
        writer.flush().await
    }

    fn forget(&self, id: u64) {
        if let Some(map) = self.pending.lock().unwrap().as_mut() {
            map.remove(&id);
        }
    }
}

async fn read_loop(read: BoxRead, pending: Arc<Pending>, notices: mpsc::UnboundedSender<Notice>, ended: watch::Sender<bool>) {
    let mut reader = BufReader::new(read);
    let mut line = Vec::new();
    let reason = loop {
        match read_line(&mut reader, &mut line).await {
            Ok(true) => {}
            Ok(false) => break "the hub closed the connection".to_owned(),
            Err(e) => break format!("the connection to the hub failed: {e}"),
        }
        match std::str::from_utf8(&line).map_err(|e| e.to_string()).and_then(|text| Message::parse(text).map_err(|e| e.message)) {
            Ok(message) => route(message, &pending, &notices),
            Err(e) => break format!("the hub sent a bad message: {e}"),
        }
    };
    fail_all(&pending, &reason);
    let _ = ended.send(true);
}

fn route(message: Message, pending: &Pending, notices: &mpsc::UnboundedSender<Notice>) {
    match message {
        Message::Response { id, result } => {
            let Some(id) = id.as_u64() else { return };
            let waiter = pending.lock().unwrap().as_mut().and_then(|map| map.remove(&id));
            if let Some(waiter) = waiter {
                let _ = waiter.send(result);
            }
        }
        Message::Notification { method, params } => {
            let _ = notices.send(Notice { method, params });
        }
        Message::Request { .. } => {}
    }
}

fn fail_all(pending: &Pending, reason: &str) {
    let waiting = pending.lock().unwrap().take().unwrap_or_default();
    for waiter in waiting.into_values() {
        let _ = waiter.send(Err(unanswered(reason)));
    }
}

/// Reads one line without its newline into `line`. False at a clean end of stream. A line over [`MAX_LINE`] is an error.
async fn read_line(reader: &mut BufReader<BoxRead>, line: &mut Vec<u8>) -> std::io::Result<bool> {
    line.clear();
    let mut limited = reader.take(MAX_LINE as u64 + 1);
    let read = limited.read_until(b'\n', line).await?;
    if read == 0 {
        return Ok(false);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
        return Ok(true);
    }
    if line.len() > MAX_LINE {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "a line is longer than the protocol allows"));
    }
    Ok(false)
}
