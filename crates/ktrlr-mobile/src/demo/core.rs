//! The demo's herdr-core: the framed protocol of `hc connect` over in-memory pipes, as far as the phone speaks it. Each
//! channel the hub opens gets a thread of its own, which ends when the hub shuts the channel down.

use super::link::Demo;
use super::terminals::Watcher;
use super::world::{LOCAL, World, text};
use crate::transport::{CoreStream, CoreStreams};
use core_client::{CLOSE, DATA, compat};
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Weak};
use std::time::Instant;

/// Channel, kind and payload length.
const HEADER: usize = 9;

pub(super) enum Inbound {
    /// What the client wrote.
    Bytes(Vec<u8>),
    /// What a watched shell printed.
    Output(u32, Vec<u8>),
    /// A watched terminal ended.
    Exited(u32),
    Hangup,
}

pub(super) struct DemoCores(pub(super) Arc<Demo>);

impl CoreStreams for DemoCores {
    fn open(&self) -> io::Result<CoreStream> {
        let (inbox_tx, inbox) = mpsc::channel();
        let (out, out_rx) = mpsc::channel();
        let connection = Connection {
            demo: Arc::downgrade(&self.0),
            id: self.0.world().next_id(),
            inbox_tx: inbox_tx.clone(),
            out,
            received: Vec::new(),
            greeted: false,
            channels: BTreeMap::new(),
            last_channel: 0,
        };
        std::thread::Builder::new().name("demo-core".into()).spawn(move || connection.serve(inbox))?;
        let hangup = inbox_tx.clone();
        Ok(CoreStream {
            reader: Box::new(PipeReader { chunks: out_rx, held: VecDeque::new() }),
            writer: Box::new(PipeWriter(inbox_tx)),
            shutdown: Box::new(move || {
                let _ = hangup.send(Inbound::Hangup);
            }),
            explain: None,
        })
    }
}

struct PipeReader {
    chunks: Receiver<Vec<u8>>,
    held: VecDeque<u8>,
}

impl Read for PipeReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.held.is_empty() {
            self.held.extend(self.chunks.recv().unwrap_or_default());
        }
        self.held.read(buffer)
    }
}

struct PipeWriter(Sender<Inbound>);

impl Write for PipeWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.send(Inbound::Bytes(bytes.to_vec())).map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Connection {
    /// Weak, so that a channel somebody forgot to shut down keeps nothing of the demo alive.
    demo: Weak<Demo>,
    id: u64,
    inbox_tx: Sender<Inbound>,
    out: Sender<Vec<u8>>,
    received: Vec<u8>,
    greeted: bool,
    /// The terminal each channel is attached to.
    channels: BTreeMap<u32, String>,
    last_channel: u32,
}

impl Connection {
    fn serve(mut self, inbox: Receiver<Inbound>) {
        while let Some(demo) = self.demo.upgrade() {
            let next_step = demo.world().advance_consoles(Instant::now());
            drop(demo);
            let message = match next_step {
                Some(wait) => inbox.recv_timeout(wait),
                None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(Inbound::Bytes(bytes)) => self.receive(&bytes),
                Ok(Inbound::Output(channel, bytes)) => self.send(channel, DATA, &bytes),
                Ok(Inbound::Exited(channel)) => {
                    self.channels.remove(&channel);
                    self.send(channel, CLOSE, json!({"reason": "exited"}).to_string().as_bytes());
                }
                Err(RecvTimeoutError::Timeout) => {}
                Ok(Inbound::Hangup) | Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if let Some(demo) = self.demo.upgrade() {
            demo.world().unwatch(self.id, None);
        }
    }

    /// A client that is gone reads nothing, and its shutdown ends the thread.
    fn write(&self, bytes: Vec<u8>) {
        let _ = self.out.send(bytes);
    }

    fn send(&self, channel: u32, kind: u8, payload: &[u8]) {
        let mut frame = Vec::with_capacity(HEADER + payload.len());
        frame.extend_from_slice(&channel.to_le_bytes());
        frame.push(kind);
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(payload);
        self.write(frame);
    }

    /// The hello is one line, and everything after it comes in frames.
    fn receive(&mut self, bytes: &[u8]) {
        self.received.extend_from_slice(bytes);
        if !self.greeted {
            let Some(end) = self.received.iter().position(|byte| *byte == b'\n') else { return };
            self.received.drain(..=end);
            self.greeted = true;
            self.hello();
        }
        while let Some((channel, kind, payload)) = self.take_frame() {
            self.frame(channel, kind, &payload);
        }
    }

    fn hello(&self) {
        let result = json!({"generation": compat::GENERATION, "version": compat::core_min(), "methods": compat::USES, "features": []});
        self.write(format!("{}\n", ktrlr_proto::reply(json!(0), Ok(result))).into_bytes());
    }

    fn take_frame(&mut self) -> Option<(u32, u8, Vec<u8>)> {
        let header = self.received.get(..HEADER)?;
        let channel = u32::from_le_bytes(header[0..4].try_into().ok()?);
        let kind = header[4];
        let length = u32::from_le_bytes(header[5..9].try_into().ok()?) as usize;
        let payload = self.received.get(HEADER..HEADER + length)?.to_vec();
        self.received.drain(..HEADER + length);
        Some((channel, kind, payload))
    }

    /// Credit, size, focus and facts need no answer: the phone sizes its own screen, and a demo shell never floods it.
    /// Automatic input is the screen's reply to a query, which the shell never makes.
    fn frame(&mut self, channel: u32, kind: u8, payload: &[u8]) {
        let Some(demo) = self.demo.upgrade() else { return };
        match (channel, kind) {
            (0, DATA) => self.call(&demo, payload),
            (_, DATA) => {
                if let Some(address) = self.channels.get(&channel) {
                    let _ = demo.world().type_into(address, payload);
                }
            }
            (_, CLOSE) => {
                self.channels.remove(&channel);
                demo.world().unwatch(self.id, Some(channel));
                self.send(channel, CLOSE, &[]);
            }
            _ => {}
        }
    }

    fn call(&mut self, demo: &Demo, payload: &[u8]) {
        let Ok(request) = serde_json::from_slice::<Value>(payload) else { return };
        let params = &request["params"];
        let mut paint = None;
        let result = match request["method"].as_str().unwrap_or_default() {
            "terminal.attach" => self.attach(&mut demo.world(), params).map(|(result, channel, screen)| {
                paint = Some((channel, screen));
                result
            }),
            method => call(&mut demo.world(), method, params),
        };
        let reply = match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": request["id"], "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": request["id"], "error": error}),
        };
        self.send(0, DATA, reply.to_string().as_bytes());
        if let Some((channel, screen)) = paint {
            self.send(channel, DATA, screen.as_bytes());
        }
    }

    fn attach(&mut self, world: &mut World, params: &Value) -> Result<(Value, u32, String), Value> {
        let address = text(params, "terminal");
        let row = world.terminal_row(address).map_err(failed)?;
        let channel = self.last_channel + 1;
        let screen = world.watch_terminal(address, Watcher { connection: self.id, channel, inbox: self.inbox_tx.clone() }).map_err(failed)?;
        self.last_channel = channel;
        self.channels.insert(channel, address.to_owned());
        Ok((json!({"channel": channel, "terminal": row, "size_control": false}), channel, screen))
    }
}

fn failed(error: RpcError) -> Value {
    json!(error)
}

/// The calls that only read and change the state.
fn call(world: &mut World, method: &str, params: &Value) -> Result<Value, Value> {
    let machine = params["on"].as_str().unwrap_or(LOCAL);
    match method {
        "terminal.run" => {
            let cwd = params["cwd"].as_str();
            let address = world.run_terminal(params["on"].as_str(), cwd, params["labels"].clone());
            // A real core's answer for a folder that is not there, which the hub rewords.
            let missing = || json!({"code": -32000, "message": "cannot start \"/bin/zsh\": No such file or directory", "data": {"kind": "spawn_failed"}});
            address.map(|address| json!({"address": address})).ok_or_else(missing)
        }
        "terminal.get" => world.terminal_row(text(params, "terminal")).map_err(failed),
        "terminal.kill" => world.kill_terminal(text(params, "terminal")).map(|()| json!({})).map_err(failed),
        "doc.get" => Ok(world.document(machine)),
        "doc.set" => {
            let version = world.set_document(machine, params["version"].as_u64().unwrap_or_default(), params["value"].clone());
            version.map(|version| json!({"version": version})).ok_or_else(|| failed(RpcError::new(ErrorKind::Conflict, "The document changed.")))
        }
        _ => Err(failed(RpcError::new(ErrorKind::UnknownMethod, format!("unknown method {method}")))),
    }
}
