//! With KTRLR_DAEMON_BENCH=<file>, one JSON line every `EVERY` goes there for `scripts/bench.py`: time under the state
//! lock and waiting for it, git calls, process starts, and the size of replies and events. Labels are op names, places
//! in this source and program names, never params.

use std::io::Write;
use std::ops::{Deref, DerefMut};
use std::sync::MutexGuard;
use std::time::Duration;

use serde_json::{Map, Value, json};
use spawn::meter::{self, Span};

use crate::State;

/// Long enough that the writer itself does not show up in the idle wakeups.
const EVERY: Duration = Duration::from_secs(5);

pub(crate) fn start() {
    let Some(path) = std::env::var_os("KTRLR_DAEMON_BENCH") else { return };
    let file = match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        Ok(file) => file,
        Err(e) => return tracing::warn!(error = %e, "cannot open the bench file"),
    };
    meter::enable();
    let started = std::thread::Builder::new().name("bench-meter".into()).spawn(move || write(file));
    if let Err(e) = started {
        tracing::warn!(error = %e, "cannot start the bench writer");
    }
}

fn write(mut file: std::fs::File) {
    loop {
        std::thread::sleep(EVERY);
        let mut kinds = Map::new();
        for ((kind, label), tally) in meter::take() {
            let rows = kinds.entry(kind).or_insert_with(|| json!({}));
            rows[label] = json!({ "count": tally.count, "total": tally.total, "max": tally.max });
        }
        if writeln!(file, "{}", json!({ "t": crate::now_ms(), "kinds": kinds })).is_err() {
            return;
        }
    }
}

pub(crate) fn sent(kind: &'static str, label: &str, line: &Value) {
    if meter::on() {
        let bytes = serde_json::to_vec(line).map_or(0, |line| line.len() as u64);
        meter::add(kind, || label.to_owned(), bytes);
    }
}

/// The state lock. The fields drop in order, so the span ends once the lock is open again.
pub(crate) struct StateGuard<'a> {
    state: MutexGuard<'a, State>,
    _held: Option<Span>,
}

impl<'a> StateGuard<'a> {
    pub(crate) fn new(state: MutexGuard<'a, State>, held: Option<Span>) -> Self {
        StateGuard { state, _held: held }
    }
}

impl Deref for StateGuard<'_> {
    type Target = State;

    fn deref(&self) -> &State {
        &self.state
    }
}

impl DerefMut for StateGuard<'_> {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.state
    }
}
